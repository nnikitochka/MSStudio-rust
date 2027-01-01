//! Буфер редактирования и порядок сохранения не зависят от egui.
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::domain::{
    editor_engine::{DocumentSnapshot, SourceMap, TextLimit},
    projects::{
        MAX_FULL_EDIT_BYTES, ProjectError, ProjectFileId, ProjectId, RecoveryDraft,
        validate_edit_text,
    },
};

use super::{FileId, PreviewText, TextSource, Workspace};

pub(super) mod buffer;
use buffer::BufferState;

pub(super) fn elapsed_map(editor: &BufferState, completed: &PreviewText) -> Option<SourceMap> {
    match &completed.text {
        TextSource::Buffer(source) => editor.buffer.projection_from(source),
        TextSource::Static(_) => None,
    }
}

pub const MAX_EDIT_BYTES: usize = crate::domain::projects::MAX_FILE_BYTES as usize;
// A writable large document reserves base + current + confirmed draft, 4MiB
// history, line index/metadata. Other documents cannot borrow this headroom.
const FULL_OVERHEAD: usize = 5 * 1024 * 1024;

pub(crate) fn full_edit_limit(size: usize, available: usize) -> Option<usize> {
    let limit = MAX_FULL_EDIT_BYTES
        .min(available.saturating_sub(FULL_OVERHEAD) / 3)
        .min(size.saturating_add((size / 4).max(MAX_EDIT_BYTES)));
    (size > MAX_EDIT_BYTES && size <= limit).then_some(limit)
}

pub fn recovery_full_limit(size: usize) -> Option<usize> {
    full_edit_limit(size, super::MAX_PREVIEW_BYTES)
}

fn full_weight(limit: usize) -> usize {
    3 * limit + FULL_OVERHEAD
}
const SAVE_DELAY: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextEncoding {
    Lf { bom: bool },
    Crlf { bom: bool },
    Mixed,
}

impl TextEncoding {
    pub(crate) fn detect(raw: &str) -> Self {
        let bom = raw.starts_with('\u{feff}');
        let mut crlf = false;
        let mut lf = false;
        for (index, byte) in raw.bytes().enumerate() {
            if byte == b'\n' {
                if index > 0 && raw.as_bytes()[index - 1] == b'\r' {
                    crlf = true;
                } else {
                    lf = true;
                }
            } else if byte == b'\r' && raw.as_bytes().get(index + 1) != Some(&b'\n') {
                return Self::Mixed;
            }
        }
        match (crlf, lf) {
            (true, true) => Self::Mixed,
            (true, false) => Self::Crlf { bom },
            _ => Self::Lf { bom },
        }
    }

    pub(crate) fn decode_view(self, raw: &str) -> std::borrow::Cow<'_, str> {
        use std::borrow::Cow;
        match self {
            Self::Lf { bom: false } | Self::Mixed => Cow::Borrowed(raw),
            Self::Lf { bom: true } => Cow::Borrowed(raw.strip_prefix('\u{feff}').unwrap_or(raw)),
            Self::Crlf { .. } => Cow::Owned(
                raw.strip_prefix('\u{feff}')
                    .unwrap_or(raw)
                    .replace("\r\n", "\n"),
            ),
        }
    }

    pub(crate) fn decode(self, raw: Arc<str>) -> Arc<str> {
        match self {
            Self::Lf { bom: false } | Self::Mixed => raw,
            _ => self.decode_view(&raw).into(),
        }
    }

    fn encode_with(
        self,
        text: &str,
        limit: usize,
        unmodified: impl FnOnce() -> Arc<str>,
    ) -> Option<Arc<str>> {
        if text.contains('\r') || validate_edit_text(text).is_err() {
            return None;
        }
        let (bom, crlf) = match self {
            Self::Lf { bom: false } => return (text.len() <= limit).then(unmodified),
            Self::Lf { bom: true } => (true, false),
            Self::Crlf { bom } => (bom, true),
            Self::Mixed => return None,
        };
        let size = text.len()
            + if bom { 3 } else { 0 }
            + if crlf {
                text.bytes().filter(|&b| b == b'\n').count()
            } else {
                0
            };
        if size > limit {
            return None;
        }
        let mut raw = String::with_capacity(size);
        if bom {
            raw.push('\u{feff}');
        }
        if crlf {
            for part in text.split_inclusive('\n') {
                if let Some(line) = part.strip_suffix('\n') {
                    raw.push_str(line);
                    raw.push_str("\r\n");
                } else {
                    raw.push_str(part);
                }
            }
        } else {
            raw.push_str(text);
        }
        Some(raw.into())
    }
}

pub struct LoadedDocument {
    pub preview: PreviewText,
    state: EditState,
}

impl LoadedDocument {
    pub fn new(
        disk: String,
        recovery: Result<Option<RecoveryDraft>, ProjectError>,
        path: &Path,
    ) -> Self {
        Self::new_with_limit(disk, recovery, path, None, false)
    }

    pub(crate) fn new_full(
        disk: String,
        recovery: Result<Option<RecoveryDraft>, ProjectError>,
        path: &Path,
        limit: usize,
    ) -> Result<Self, ProjectError> {
        if disk.len() > limit
            || limit > MAX_FULL_EDIT_BYTES
            || TextEncoding::detect(&disk) == TextEncoding::Mixed
        {
            return Err(ProjectError::FileTooLarge);
        }
        let mut document = Self::new_with_limit(disk, recovery, path, Some(limit), false);
        // Already verified on the worker, no expensive full editor creation
        // in the frame that publishes the result.
        document.prepare_buffer();
        if !document.state.has_writable_buffer() && document.state.failure.is_none() {
            return Err(ProjectError::SaveUnsupported);
        }
        Ok(document)
    }

    pub(crate) fn new_large_recovered(
        disk: String,
        draft: RecoveryDraft,
        path: &Path,
        limit: Option<usize>,
    ) -> Self {
        Self::new_with_limit(disk, Ok(Some(draft)), path, limit, limit.is_none())
    }

    fn new_with_limit(
        disk: String,
        recovery: Result<Option<RecoveryDraft>, ProjectError>,
        path: &Path,
        full_limit: Option<usize>,
        locked_recovery: bool,
    ) -> Self {
        let disk: Arc<str> = disk.into();
        let mut failure = None;
        let mut recovered_draft = false;
        let (base, raw, written) = match recovery {
            Ok(Some(draft)) if draft.baseline == *disk => {
                recovered_draft = true;
                let raw: Arc<str> = draft.text.into();
                (disk, raw.clone(), Some(raw))
            }
            Ok(Some(draft)) => return Self::conflict(draft, path),
            Err(error) => {
                failure = Some(error);
                (disk.clone(), disk, None)
            }
            Ok(None) => (disk.clone(), disk, None),
        };
        let encoding = TextEncoding::detect(&raw);
        let source = encoding.decode(raw.clone());
        let preview = if full_limit.is_some() || locked_recovery {
            PreviewText::new_arc(source)
        } else {
            PreviewText::for_path_arc(source, path)
        };
        Self {
            preview,
            state: EditState {
                full_limit,
                locked_recovery,
                base,
                raw: Some(raw),
                editor_buffer: None,
                written_revision: recovered_draft.then_some(1),
                encoding,
                revision: u64::from(recovered_draft),
                saved_revision: 0,
                published_revision: 0,
                written,
                due: recovered_draft.then(Instant::now),
                since: recovered_draft.then(Instant::now),
                failure,
                recovered: recovered_draft,
                generation: 0,
            },
        }
    }
    /// Внешний файл не заменяем. Данные черновика доступны для копирования.
    pub fn conflict(draft: RecoveryDraft, path: &Path) -> Self {
        let baseline = draft.baseline.into();
        let raw: Arc<str> = draft.text.into();
        let encoding = TextEncoding::detect(&raw);
        let source = encoding.decode(raw.clone());
        Self {
            preview: PreviewText::for_path_arc(source, path),
            state: EditState {
                full_limit: None,
                locked_recovery: false,
                base: baseline,
                raw: Some(raw.clone()),
                editor_buffer: None,
                written_revision: Some(0),
                encoding,
                revision: 0,
                saved_revision: 0,
                published_revision: 0,
                written: Some(raw),
                due: None,
                since: None,
                failure: Some(ProjectError::SaveConflict),
                recovered: false,
                generation: 0,
            },
        }
    }
}

struct EditState {
    full_limit: Option<usize>,
    locked_recovery: bool,
    base: Arc<str>,
    raw: Option<Arc<str>>,
    editor_buffer: Option<Box<BufferState>>,
    written_revision: Option<u64>,
    encoding: TextEncoding,
    revision: u64,
    saved_revision: u64,
    // Не тождественно сохранённым байтам: граф может завершиться позже записи.
    published_revision: u64,
    // Последняя подтверждённая локальная копия. Сравнение на диске не позволяет
    // заменить независимую копию, созданную другим экземпляром MS Studio.
    written: Option<Arc<str>>,
    due: Option<Instant>,
    since: Option<Instant>,
    failure: Option<ProjectError>,
    recovered: bool,
    generation: u64,
}

impl EditState {
    fn dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    /// Не удаляем несохранённый снимок, страховую копию или конфликт.
    fn can_drop(&self) -> bool {
        !self.dirty() && self.failure.is_none() && self.written.is_none() && !self.recovered
    }

    fn editable(&self) -> bool {
        cfg!(any(target_os = "linux", windows))
            && !self.locked_recovery
            && (self.full_limit.is_none() || crate::domain::projects::FULL_EDIT_SUPPORTED)
            && self.encoding != TextEncoding::Mixed
            // Чужое изменение и восстановленный конфликт не заменяем новым черновиком.
            && (self.failure.is_none() || self.dirty())
    }

    fn write_limit(&self) -> Option<TextLimit> {
        if !self.editable() {
            return None;
        }
        let limit = self.full_limit.unwrap_or(MAX_EDIT_BYTES);
        match self.encoding {
            TextEncoding::Lf { bom } => Some(TextLimit::new(limit, false, bom)),
            TextEncoding::Crlf { bom } => Some(TextLimit::new(limit, true, bom)),
            TextEncoding::Mixed => None,
        }
    }

    fn has_writable_buffer(&self) -> bool {
        self.editable()
            && self
                .editor_buffer
                .as_ref()
                .is_some_and(|editor| !editor.buffer.is_read_only())
    }

    fn durable(&self) -> bool {
        if self.editor_buffer.is_some() {
            self.written_revision == Some(self.revision) && self.written.is_some()
        } else {
            self.written.is_some() && self.written == self.raw
        }
    }

    fn begin_revision(&mut self, now: Instant) {
        self.revision = self.revision.wrapping_add(1);
        self.failure = None;
        self.recovered = false;
        self.due = Some(super::publication::bounded_due(
            now,
            &mut self.since,
            SAVE_DELAY,
        ));
    }

    fn bytes_extra(&self, preview: &PreviewText) -> usize {
        let mut bytes = 0;
        for (index, chunk) in [Some(&self.base), self.raw.as_ref(), self.written.as_ref()]
            .into_iter()
            .enumerate()
        {
            if let Some(chunk) = chunk
                && !preview.text.shares_str(chunk)
                && !(index > 0 && Arc::ptr_eq(chunk, &self.base))
                && !(index == 2 && self.raw.as_ref().is_some_and(|raw| Arc::ptr_eq(chunk, raw)))
            {
                bytes += chunk.len();
            }
        }
        bytes
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SavePhase {
    Record,
    Commit,
}

#[derive(Clone)]
pub struct SaveJob {
    pub epoch: u64,
    pub full_limit: Option<usize>,
    pub project: ProjectId,
    pub file: FileId,
    pub generation: u64,
    pub source: ProjectFileId,
    pub binding: crate::domain::projects::RootBinding,
    pub revision: u64,
    pub phase: SavePhase,
    pub baseline: Arc<str>,
    pub previous: Option<Arc<str>>,
    payload: SavePayload,
}

#[derive(Clone)]
enum SavePayload {
    // Уже записанные байты восстанавливаем из журнала даже тогда,
    // когда документ не удовлетворяет условиям редактирования.
    RecoveryRaw {
        raw: Arc<str>,
        source: TextSource,
    },
    Editable {
        snapshot: DocumentSnapshot,
        encoding: TextEncoding,
        recorded: Option<Arc<str>>,
    },
}

impl SaveJob {
    pub fn encoded(&self) -> Option<Arc<str>> {
        match &self.payload {
            SavePayload::RecoveryRaw { raw, .. } => Some(raw.clone()),
            SavePayload::Editable {
                snapshot,
                encoding,
                recorded,
            } => recorded.clone().or_else(|| {
                encoding.encode_with(
                    snapshot.text(),
                    self.full_limit.unwrap_or(MAX_EDIT_BYTES),
                    || snapshot.text().into(),
                )
            }),
        }
    }

    pub(crate) fn analyze(&self) -> PreviewText {
        match &self.payload {
            SavePayload::RecoveryRaw { source, .. } => match source {
                TextSource::Static(text) => {
                    PreviewText::for_path_arc(text.clone(), self.source.relative_path())
                }
                TextSource::Buffer(snapshot) => {
                    PreviewText::for_engine_snapshot(snapshot.clone(), self.source.relative_path())
                }
            },
            SavePayload::Editable { snapshot, .. } => {
                PreviewText::for_engine_snapshot(snapshot.clone(), self.source.relative_path())
            }
        }
    }
}

pub struct SaveResult {
    pub job: SaveJob,
    pub result: Result<(), ProjectError>,
    pub analysis: Option<PreviewText>,
    pub encoded: Option<Arc<str>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditStatus {
    ReadOnly,
    Mixed,
    Large,
    Clean,
    Recovered,
    Pending,
    Failure { error: ProjectError, durable: bool },
}

#[derive(Default)]
pub(super) struct Documents {
    states: std::collections::HashMap<FileId, EditState>,
    generation: u64,
}

impl LoadedDocument {
    pub(crate) fn configuration_projection(
        &self,
    ) -> Option<crate::configuration::ConfigurationProjection> {
        use sha2::{Digest, Sha256};
        let raw = self.state.raw.as_deref()?;
        let mut snapshot = self.preview.configuration()?.clone();
        if raw.len() > crate::configuration::MAX_CONFIG_BYTES
            || self.state.base.len() > crate::configuration::MAX_CONFIG_BYTES
        {
            return None;
        }
        let fields = snapshot
            .fields
            .iter()
            .filter(|field| {
                crate::configuration::configuration_field_supported(
                    &self.preview,
                    Some(self.state.encoding),
                    &snapshot,
                    field,
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        snapshot.fields = fields.into();
        let mut hash = Sha256::new();
        hash.update(self.state.base.len().to_le_bytes());
        hash.update(self.state.base.as_bytes());
        hash.update(raw.as_bytes());
        Some(crate::configuration::ConfigurationProjection {
            snapshot,
            digest: hash.finalize().into(),
            editable: self.state.failure.is_none()
                && self.state.write_limit().is_some()
                && !self.preview.pathological_editor_size(),
        })
    }

    pub(crate) fn prepare_buffer(&mut self) {
        if self.state.editor_buffer.is_none()
            && !self.preview.pathological_editor_size()
            && let Some(editor) = BufferState::new(&self.preview, self.state.write_limit())
        {
            // Keep the exact durable raw for a dirty read-only recovery.
            if !(editor.buffer.is_read_only() && self.state.dirty()) {
                self.state.raw = None;
            }
            self.preview = editor.preview();
            self.state.editor_buffer = Some(Box::new(editor));
        }
    }
}

impl Workspace {
    pub(crate) fn full_edit_capacity(&self, id: FileId, size: usize) -> Option<usize> {
        if !crate::domain::projects::FULL_EDIT_SUPPORTED {
            return None;
        }
        let protected = self
            .previews
            .keys()
            .copied()
            .chain(self.edits.buffer_files())
            .filter(|&file| {
                file != id && (self.active_file == Some(file) || !self.edit_evictable(file))
            })
            .filter_map(|file| self.preview_storage_bytes(file))
            .sum::<usize>();
        full_edit_limit(size, super::MAX_PREVIEW_BYTES.saturating_sub(protected))
    }

    pub(crate) fn reserve_full_editor(&mut self, id: FileId, limit: usize) -> bool {
        self.reserve_preview(id, full_weight(limit))
    }

    pub(crate) fn editor_full_mode(&self, id: FileId) -> bool {
        self.edits
            .states
            .get(&id)
            .is_some_and(|state| state.full_limit.is_some() || state.locked_recovery)
    }

    pub fn insert_loaded(&mut self, id: FileId, document: LoadedDocument) -> bool {
        self.insert_loaded_with_origin(id, document, false, true)
    }

    pub(crate) fn insert_configuration_document(
        &mut self,
        id: FileId,
        document: LoadedDocument,
    ) -> bool {
        // Уже явно открытая вкладка не становится фоновой при перечитывании.
        let background = !self.open_files.contains(&id) || self.background_files.contains(&id);
        self.insert_loaded_with_origin(id, document, background, false)
    }

    fn insert_loaded_with_origin(
        &mut self,
        id: FileId,
        mut document: LoadedDocument,
        background: bool,
        activate: bool,
    ) -> bool {
        document.prepare_buffer();
        let bytes = document
            .state
            .editor_buffer
            .as_ref()
            .map_or_else(
                || document.preview.bytes() + document.state.bytes_extra(&document.preview),
                |editor| editor.retained_bytes() + document.state.disk_snapshot_bytes(),
            )
            .max(document.state.full_limit.map_or(0, full_weight));
        if !self.can_open_tab(id)
            || !self.can_refresh_from_disk(id)
            || !self.reserve_preview(id, bytes)
        {
            return false;
        }
        if document.state.editor_buffer.is_none() {
            self.previews.insert(id, document.preview);
        } else {
            self.previews.remove(&id);
        }
        self.edits.generation = self.edits.generation.wrapping_add(1);
        document.state.generation = self.edits.generation;
        self.edits.states.insert(id, document.state);
        self.images.remove(&id);
        self.nbts.remove(&id);
        self.large_texts.remove(&id);
        self.track_resident(id);
        self.restore_text_metadata(id);
        if activate {
            self.open(id);
        } else {
            if !self.open_files.contains(&id) {
                self.open_files.push(id);
            }
            if background {
                self.background_files.insert(id);
            }
        }
        // Позиция лёгкой вкладки может оказаться за новым концом файла.
        let caret = self.caret(id);
        self.set_caret(id, caret.0, caret.1);
        true
    }

    pub(super) fn next_edit_generation(&mut self) -> u64 {
        self.edits.generation = self.edits.generation.wrapping_add(1);
        self.edits.generation
    }

    pub(crate) fn can_refresh_from_disk(&self, id: FileId) -> bool {
        !self.nbt_pending(id) && self.edits.states.get(&id).is_none_or(EditState::can_drop)
    }

    pub(super) fn edit_evictable(&self, id: FileId) -> bool {
        self.files
            .get(&id)
            .is_some_and(|meta| meta.source.is_some())
            && self.edits.states.get(&id).is_some_and(EditState::can_drop)
    }

    pub(crate) fn tab_has_pending_data(&self, id: FileId) -> bool {
        self.nbt_pending(id)
            || self
                .edits
                .states
                .get(&id)
                .is_some_and(|state| state.dirty() || state.written.is_some())
            || self.deferred_tab(id).is_some_and(|tab| tab.recovery)
    }

    pub(super) fn document_extra_bytes(&self, id: FileId, preview: &PreviewText) -> usize {
        self.edits
            .states
            .get(&id)
            .map_or(0, |state| state.bytes_extra(preview))
    }

    pub(super) fn forget_edit(&mut self, id: FileId) {
        self.edits.states.remove(&id);
    }

    pub(super) fn retain_open_edits(&mut self) {
        self.edits
            .states
            .retain(|file, _| self.open_files.contains(file));
    }

    pub(crate) fn edit_dirty(&self, id: FileId) -> bool {
        self.nbt_pending(id) || self.edits.states.get(&id).is_some_and(EditState::dirty)
    }

    pub(crate) fn can_edit(&self, id: FileId) -> bool {
        if let Some(edit) = self.nbt_edit(id) {
            return !edit.saving;
        }
        self.edits
            .states
            .get(&id)
            .is_some_and(EditState::has_writable_buffer)
            && self
                .document(id)
                .is_some_and(|doc| !doc.pathological_editor_size())
    }

    pub(super) fn elapsed_source_map(
        &self,
        file: FileId,
        completed: &PreviewText,
    ) -> Option<SourceMap> {
        elapsed_map(
            self.edits.states.get(&file)?.editor_buffer.as_ref()?,
            completed,
        )
    }

    pub(crate) fn can_publish_revision(&self, file: FileId, sequence: u64) -> bool {
        self.edits
            .states
            .get(&file)
            .is_some_and(|s| sequence >= s.published_revision && sequence <= s.revision)
    }

    pub(crate) fn record_published_revision(&mut self, file: FileId, sequence: u64) {
        if let Some(state) = self.edits.states.get_mut(&file) {
            state.published_revision = state.published_revision.max(sequence);
        }
    }

    pub(crate) fn hocon_edit_sequence(&self, file: FileId) -> u64 {
        self.edits.states.get(&file).map_or(0, |s| s.revision)
    }

    pub fn edit_generation(&self, id: FileId) -> u64 {
        if let Some(edit) = self.nbt_edit(id) {
            return edit.generation;
        }
        self.edits
            .states
            .get(&id)
            .map_or(0, |state| state.generation)
    }

    pub(crate) fn edit_encoding(&self, id: FileId) -> Option<TextEncoding> {
        self.edits.states.get(&id).map(|state| state.encoding)
    }

    pub(crate) fn edit_status(&self, id: FileId) -> EditStatus {
        let Some(state) = self.edits.states.get(&id) else {
            return EditStatus::ReadOnly;
        };
        if let Some(error) = state.failure {
            return EditStatus::Failure {
                error,
                durable: state.durable(),
            };
        }
        if self
            .document(id)
            .is_some_and(|preview| preview.pathological_editor_size())
        {
            EditStatus::Large
        } else if state.encoding == TextEncoding::Mixed {
            EditStatus::Mixed
        } else if !state.has_writable_buffer() {
            EditStatus::ReadOnly
        } else if state.recovered {
            EditStatus::Recovered
        } else if state.dirty() {
            EditStatus::Pending
        } else {
            EditStatus::Clean
        }
    }

    pub(crate) fn waits_for_preview_analysis(&self, id: FileId) -> bool {
        // Только Record рабочего буфера может опубликовать новый анализ.
        self.project.is_some()
            && self.open_files.contains(&id)
            && self.edits.states.get(&id).is_some_and(|state| {
                state.has_writable_buffer()
                    && state.dirty()
                    && !state.durable()
                    && state.failure.is_none()
            })
            && self
                .files
                .get(&id)
                .and_then(|meta| meta.source.as_ref())
                .is_some_and(|source| self.root_binding(source.root_id()).is_some())
    }

    /// Сначала пишется страховая копия, затем (после паузы) оригинал.
    /// При продолжающемся вводе в очереди остаётся только свежая версия.
    pub fn next_save(&self, now: Instant, flush: bool) -> (Option<SaveJob>, Option<Instant>) {
        let Some(project) = self.project else {
            return (None, None);
        };
        let mut wake = None;
        for &file in &self.open_files {
            let Some(state) = self.edits.states.get(&file) else {
                continue;
            };
            if !state.dirty() || state.failure.is_some() {
                continue;
            }
            let phase = if !state.durable() {
                SavePhase::Record
            } else if flush || state.due.is_none_or(|due| now >= due) {
                SavePhase::Commit
            } else {
                wake = match (wake, state.due) {
                    (Some(a), Some(b)) => Some(std::cmp::min(a, b)),
                    (None, candidate) => candidate,
                    (existing, None) => existing,
                };
                continue;
            };
            let Some(source) = self.files.get(&file).and_then(|meta| meta.source.clone()) else {
                continue;
            };
            let Some(binding) = self.root_binding(source.root_id()).cloned() else {
                continue;
            };
            let payload = if let Some(editor) = state.editor_buffer.as_ref()
                && !editor.buffer.is_read_only()
            {
                SavePayload::Editable {
                    snapshot: editor.buffer.view().clone(),
                    encoding: state.encoding,
                    recorded: if phase == SavePhase::Commit {
                        state.written.clone()
                    } else {
                        None
                    },
                }
            } else {
                let (Some(raw), Some(preview)) = (state.raw.as_ref(), self.document(file)) else {
                    continue;
                };
                SavePayload::RecoveryRaw {
                    raw: raw.clone(),
                    source: preview.text,
                }
            };
            return (
                Some(SaveJob {
                    epoch: self.epoch,
                    full_limit: state.full_limit,
                    project,
                    file,
                    generation: state.generation,
                    source,
                    binding,
                    revision: state.revision,
                    phase,
                    baseline: state.base.clone(),
                    previous: state.written.clone(),
                    payload,
                }),
                wake,
            );
        }
        (None, wake)
    }

    pub fn finish_save(&mut self, result: SaveResult) -> bool {
        let SaveResult {
            job,
            result,
            analysis,
            encoded,
        } = result;
        if self.project != Some(job.project) || self.epoch != job.epoch {
            return false;
        }
        let Some(state) = self.edits.states.get_mut(&job.file) else {
            return false;
        };
        if state.generation != job.generation {
            return false;
        }
        let latest = state.revision == job.revision;
        let ordered = job.revision >= state.published_revision;
        match (job.phase, result, encoded) {
            (SavePhase::Record, Ok(()), Some(raw)) => {
                state.written = Some(raw);
                state.written_revision = Some(job.revision);
            }
            (SavePhase::Commit, Ok(()), Some(raw)) => {
                state.base = raw;
                state.written = None;
                state.written_revision = None;
                state.saved_revision = job.revision;
                if latest {
                    state.due = None;
                    state.since = None;
                    state.recovered = false;
                }
            }
            (_, Err(error), _) if latest => state.failure = Some(error),
            (_, Ok(()), None) if latest => state.failure = Some(ProjectError::InvalidText),
            _ => {}
        }
        if !latest
            && ordered
            && let Some(completed) = analysis.as_ref()
            && completed.hocon_candidate_pin().is_none()
            && self.active_file == Some(job.file)
            && let Some(editor) = state.editor_buffer.as_ref()
        {
            let mut projected = editor.preview();
            let map = elapsed_map(editor, completed);
            projected.publish_elapsed_analysis(completed, map.as_ref());
            let bytes =
                editor.retained_with_metadata(&projected.metadata) + state.disk_snapshot_bytes();
            if self.reserve_preview(job.file, bytes) {
                self.replace_hocon_metadata(job.file, projected.metadata);
                self.record_published_revision(job.file, job.revision);
            }
            return true;
        }
        if latest && let Some(mut preview) = analysis {
            // Отсутствие достоверной структуры (например, недописанная
            // кавычка) не отменяет уже перенесённую геометрию этой ревизии.
            // Подтверждённый пустой индекс, напротив, заменяет прежний.
            if let Some(editor) = state.editor_buffer.as_ref()
                && matches!(&preview.text, super::TextSource::Buffer(snapshot) if snapshot.revision() == editor.buffer.revision())
            {
                preview.accept_local_projection(&editor.preview());
            }
            let bytes = state
                .editor_buffer
                .as_ref()
                .map_or_else(
                    || preview.bytes() + state.bytes_extra(&preview),
                    |editor| {
                        editor.retained_with_metadata(&preview.metadata)
                            + state.disk_snapshot_bytes()
                    },
                )
                .max(state.full_limit.map_or(0, full_weight));
            if self.reserve_preview(job.file, bytes) {
                if preview.hocon_candidate_pin().is_none() {
                    self.record_published_revision(job.file, job.revision);
                }
                if let Some(editor) = self
                    .edits
                    .states
                    .get_mut(&job.file)
                    .and_then(|state| state.editor_buffer.as_mut())
                {
                    if editor.buffer.view().revision()
                        == match &preview.text {
                            super::TextSource::Buffer(snapshot) => snapshot.revision(),
                            super::TextSource::Static(_) => return true,
                        }
                    {
                        editor.metadata = preview.metadata;
                        editor.refresh_folds();
                    }
                } else {
                    self.previews.insert(job.file, preview);
                }
            }
        }
        true
    }

    pub fn retry_save(&mut self, file: FileId) {
        if let Some(state) = self.edits.states.get_mut(&file)
            && state.dirty()
        {
            state.failure = None;
            state.due = Some(Instant::now());
        }
    }

    pub(crate) fn edits_need_save(&self, files: &[FileId]) -> bool {
        files.iter().any(|&file| self.edit_dirty(file))
    }

    /// Только подтверждённый конфликт версии привязки. Обычная ошибка
    /// записи/конфликт содержимого не разрешает отказаться от RAM-буфера.
    pub fn stale_exit_files(&self, files: &[FileId]) -> Option<Vec<FileId>> {
        let mut stale = Vec::new();
        for &file in files {
            let Some(state) = self.edits.states.get(&file).filter(|state| state.dirty()) else {
                continue;
            };
            if state.failure != Some(ProjectError::RootBindingChanged) {
                return None;
            }
            stale.push(file);
        }
        (!stale.is_empty()).then_some(stale)
    }

    pub(crate) fn stale_draft_text(&self, file: FileId) -> Option<String> {
        self.stale_exit_files(&[file])?;
        Some(self.document(file)?.text.as_ref().to_owned())
    }

    pub fn edit_blockers(&self, files: &[FileId]) -> (bool, bool) {
        let mut failure = false;
        let mut can_leave = true;
        for &file in files {
            if let Some(state) = self.edits.states.get(&file)
                && state.dirty()
            {
                failure |= state.failure.is_some();
                can_leave &= state.durable();
            }
        }
        (failure, can_leave)
    }
}

impl Workspace {
    pub(crate) fn invalidate_language_preview(&mut self, id: FileId) -> bool {
        let Some(mut preview) = self.document(id) else {
            return false;
        };
        if !preview.invalidate_language_profile() {
            return false;
        }
        self.publish_language_preview(id, preview)
    }

    pub(crate) fn defer_language_workspace(&mut self, id: FileId) -> bool {
        let Some(mut preview) = self.document(id) else {
            return false;
        };
        if !preview.defer_language_workspace() {
            return false;
        }
        self.publish_language_preview(id, preview)
    }

    pub(crate) fn publish_elapsed_language_preview(
        &mut self,
        id: FileId,
        completed: &PreviewText,
    ) -> bool {
        let Some(mut current) = self.document(id) else {
            return false;
        };
        if current.diagnostics_current() {
            return false;
        }
        let Some(map) = self.elapsed_source_map(id, completed) else {
            return false;
        };
        current.publish_elapsed_analysis(completed, Some(&map));
        self.publish_language_preview(id, current)
    }

    pub(crate) fn publish_language_preview(&mut self, id: FileId, preview: PreviewText) -> bool {
        let Some(old) = self.editor_metadata(id) else {
            return false;
        };
        let bytes = self
            .preview_storage_bytes(id)
            .unwrap_or_default()
            .saturating_sub(old.bytes())
            .saturating_add(preview.metadata.bytes());
        if !self.reserve_preview(id, bytes) {
            return false;
        }
        if let Some(editor) = self
            .edits
            .states
            .get_mut(&id)
            .and_then(|state| state.editor_buffer.as_mut())
        {
            editor.metadata = preview.metadata;
            editor.refresh_folds();
            true
        } else if let Some(current) = self.previews.get_mut(&id) {
            current.metadata = preview.metadata;
            true
        } else {
            false
        }
    }

    pub(super) fn editor_metadata(&self, id: FileId) -> Option<&super::PreviewMetadata> {
        self.edits
            .states
            .get(&id)
            .and_then(|state| state.editor_buffer.as_ref())
            .map(|editor| &editor.metadata)
            .or_else(|| self.previews.get(&id).map(|preview| &preview.metadata))
    }

    pub(super) fn replace_hocon_metadata(&mut self, id: FileId, metadata: super::PreviewMetadata) {
        if let Some(editor) = self
            .edits
            .states
            .get_mut(&id)
            .and_then(|state| state.editor_buffer.as_mut())
        {
            editor.metadata = metadata;
            // Меняются только ссылки и семантическая диагностика. Структура/складки того же текста прежние.
        } else if let Some(preview) = self.previews.get_mut(&id) {
            preview.metadata = metadata;
        }
    }
}
