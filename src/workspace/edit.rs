//! Буфер редактирования и порядок сохранения не зависят от egui.
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use msstudio::{
    editor_engine::{DocumentSnapshot, TextLimit},
    projects::{ProjectError, ProjectFileId, ProjectId, RecoveryDraft, validate_text},
};

use super::{FileId, PreviewText, Workspace};

pub(super) mod experimental;
use experimental::ExperimentalState;

pub(crate) const MAX_EDIT_BYTES: usize = msstudio::projects::MAX_FILE_BYTES as usize;
const SAVE_DELAY: Duration = Duration::from_millis(250);
const SAVE_MAX_DELAY: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TextEncoding {
    Lf { bom: bool },
    Crlf { bom: bool },
    Mixed,
}

impl TextEncoding {
    fn detect(raw: &str) -> Self {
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

    fn decode(self, raw: Arc<str>) -> Arc<str> {
        match self {
            Self::Lf { bom: false } | Self::Mixed => raw,
            Self::Lf { bom: true } => Arc::from(raw.strip_prefix('\u{feff}').unwrap_or(&raw)),
            Self::Crlf { bom: _ } => Arc::from(
                raw.strip_prefix('\u{feff}')
                    .unwrap_or(&raw)
                    .replace("\r\n", "\n"),
            ),
        }
    }

    fn encode(self, text: Arc<str>) -> Option<Arc<str>> {
        self.encode_with(&text, || text.clone())
    }

    fn encode_with(self, text: &str, unmodified: impl FnOnce() -> Arc<str>) -> Option<Arc<str>> {
        if text.contains('\r') || validate_text(text).is_err() {
            return None;
        }
        let (bom, crlf) = match self {
            Self::Lf { bom: false } => return (text.len() <= MAX_EDIT_BYTES).then(unmodified),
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
        if size > MAX_EDIT_BYTES {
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

pub(crate) struct LoadedDocument {
    pub preview: PreviewText,
    state: EditState,
}

impl LoadedDocument {
    pub(crate) fn new(
        disk: String,
        recovery: Result<Option<RecoveryDraft>, ProjectError>,
        path: &Path,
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
        let preview = PreviewText::for_path_arc(source, path);
        Self {
            preview,
            state: EditState {
                base,
                raw: Some(raw),
                experimental: None,
                written_revision: recovered_draft.then_some(1),
                encoding,
                revision: u64::from(recovered_draft),
                saved_revision: 0,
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
    pub(crate) fn conflict(draft: RecoveryDraft, path: &Path) -> Self {
        let baseline = draft.baseline.into();
        let raw: Arc<str> = draft.text.into();
        let encoding = TextEncoding::detect(&raw);
        let source = encoding.decode(raw.clone());
        Self {
            preview: PreviewText::for_path_arc(source, path),
            state: EditState {
                base: baseline,
                raw: Some(raw.clone()),
                experimental: None,
                written_revision: Some(0),
                encoding,
                revision: 0,
                saved_revision: 0,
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
    base: Arc<str>,
    raw: Option<Arc<str>>,
    experimental: Option<Box<ExperimentalState>>,
    written_revision: Option<u64>,
    encoding: TextEncoding,
    revision: u64,
    saved_revision: u64,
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
        cfg!(target_os = "linux") && self.encoding != TextEncoding::Mixed
            // Чужое изменение и восстановленный конфликт не заменяем новым черновиком.
            && (self.failure.is_none() || self.dirty())
    }

    fn experimental_limit(&self) -> Option<TextLimit> {
        // При восстановлении конфликта сохраняем доступ к черновику,
        // но не меняем правила записи и не помечаем его редактируемым.
        let recovered_conflict = self.failure == Some(ProjectError::SaveConflict) && !self.dirty();
        if !(cfg!(target_os = "linux") && (self.editable() || recovered_conflict)) {
            return None;
        }
        match self.encoding {
            TextEncoding::Lf { bom } => Some(TextLimit::new(MAX_EDIT_BYTES, false, bom)),
            TextEncoding::Crlf { bom } => Some(TextLimit::new(MAX_EDIT_BYTES, true, bom)),
            TextEncoding::Mixed => None,
        }
    }

    fn durable(&self) -> bool {
        if self.experimental.is_some() {
            self.written_revision == Some(self.revision) && self.written.is_some()
        } else {
            self.written.is_some() && self.written == self.raw
        }
    }

    fn begin_revision(&mut self, now: Instant) {
        self.revision = self.revision.wrapping_add(1);
        self.failure = None;
        self.recovered = false;
        let since = *self.since.get_or_insert(now);
        self.due = Some((now + SAVE_DELAY).min(since + SAVE_MAX_DELAY));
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
pub(crate) enum SavePhase {
    Record,
    Commit,
}

#[derive(Clone)]
pub(crate) struct SaveJob {
    pub epoch: u64,
    pub project: ProjectId,
    pub file: FileId,
    pub generation: u64,
    pub source: ProjectFileId,
    pub binding: msstudio::projects::RootBinding,
    pub revision: u64,
    pub phase: SavePhase,
    pub baseline: Arc<str>,
    pub previous: Option<Arc<str>>,
    payload: SavePayload,
}

#[derive(Clone)]
enum SavePayload {
    Legacy {
        raw: Arc<str>,
        source: Arc<str>,
    },
    Experimental {
        snapshot: DocumentSnapshot,
        encoding: TextEncoding,
        recorded: Option<Arc<str>>,
    },
}

impl SaveJob {
    pub(crate) fn encoded(&self) -> Option<Arc<str>> {
        match &self.payload {
            SavePayload::Legacy { raw, .. } => Some(raw.clone()),
            SavePayload::Experimental {
                snapshot,
                encoding,
                recorded,
            } => recorded
                .clone()
                .or_else(|| encoding.encode_with(snapshot.text(), || snapshot.text().into())),
        }
    }

    pub(crate) fn analyze(&self) -> PreviewText {
        match &self.payload {
            SavePayload::Legacy { source, .. } => {
                PreviewText::for_path_arc(source.clone(), self.source.relative_path())
            }
            SavePayload::Experimental { snapshot, .. } => {
                PreviewText::for_engine_snapshot(snapshot.clone(), self.source.relative_path())
            }
        }
    }
}

pub(crate) struct SaveResult {
    pub job: SaveJob,
    pub result: Result<(), ProjectError>,
    pub analysis: Option<PreviewText>,
    pub encoded: Option<Arc<str>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EditStatus {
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

impl Workspace {
    pub(crate) fn insert_loaded(&mut self, id: FileId, mut document: LoadedDocument) -> bool {
        if self.experimental_editor
            && !document.preview.pathological_editor_size()
            && let Some(limit) = document.state.experimental_limit()
            && let Some(candidate) = ExperimentalState::new(&document.preview, limit)
        {
            document.state.experimental = Some(Box::new(candidate));
            document.state.raw = None;
        }
        let bytes = document.state.experimental.as_ref().map_or_else(
            || document.preview.bytes() + document.state.bytes_extra(&document.preview),
            |candidate| candidate.retained_bytes() + document.state.disk_snapshot_bytes(),
        );
        if !self.can_open_tab(id)
            || !self.can_refresh_from_disk(id)
            || !self.reserve_preview(id, bytes)
        {
            return false;
        }
        if document.state.experimental.is_none() {
            self.previews.insert(id, document.preview);
        } else {
            self.previews.remove(&id);
        }
        self.edits.generation = self.edits.generation.wrapping_add(1);
        document.state.generation = self.edits.generation;
        self.edits.states.insert(id, document.state);
        self.images.remove(&id);
        self.track_resident(id);
        self.restore_text_metadata(id);
        self.open(id);
        // Позиция лёгкой вкладки может оказаться за новым концом файла.
        let caret = self.caret(id);
        self.set_caret(id, caret.0, caret.1);
        true
    }

    pub(crate) fn can_refresh_from_disk(&self, id: FileId) -> bool {
        self.edits.states.get(&id).is_none_or(EditState::can_drop)
    }

    pub(super) fn edit_evictable(&self, id: FileId) -> bool {
        self.files
            .get(&id)
            .is_some_and(|meta| meta.source.is_some())
            && self.edits.states.get(&id).is_some_and(EditState::can_drop)
    }

    pub(crate) fn tab_has_pending_data(&self, id: FileId) -> bool {
        self.edits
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
        self.edits.states.get(&id).is_some_and(EditState::dirty)
    }

    pub(crate) fn can_edit(&self, id: FileId) -> bool {
        self.edits.states.get(&id).is_some_and(EditState::editable)
            && self
                .document(id)
                .is_some_and(|doc| !doc.pathological_editor_size())
    }

    pub(crate) fn edit_generation(&self, id: FileId) -> u64 {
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
        } else if !state.editable() {
            EditStatus::ReadOnly
        } else if state.recovered {
            EditStatus::Recovered
        } else if state.dirty() {
            EditStatus::Pending
        } else {
            EditStatus::Clean
        }
    }

    /// Принять только новую версию текущей вкладки. Оригинальные байты
    /// не меняются до команды рабочего потока и подтверждения записи.
    pub(crate) fn replace_document(
        &mut self,
        id: FileId,
        mut preview: PreviewText,
        now: Instant,
    ) -> bool {
        if self.active_file != Some(id)
            || self
                .previews
                .get(&id)
                .is_none_or(|old| *old.text == *preview.text)
            || preview.analysis().is_some()
        {
            return false;
        }
        let Some(state) = self.edits.states.get(&id).filter(|state| state.editable()) else {
            return false;
        };
        let Some(raw) = state.encoding.encode(preview.text.shared_str()) else {
            return false;
        };
        if preview.pathological_editor_size() {
            return false;
        }
        // При нехватке места временная подсветка не должна препятствовать
        // вводу: сначала освобождаем только её; ограничения текста прежние.
        let extra_bytes =
            raw.len() + state.base.len() + state.written.as_ref().map_or(0, |draft| draft.len());
        if !self.reserve_preview(id, extra_bytes + preview.bytes()) {
            preview.drop_projection();
            if !self.reserve_preview(id, extra_bytes + preview.bytes()) {
                return false;
            }
        }
        let state = self.edits.states.get_mut(&id).expect("known editor");
        state.raw = Some(raw);
        state.begin_revision(now);
        self.previews.insert(id, preview);
        true
    }

    /// Сначала пишется страховая копия, затем (после паузы) оригинал.
    /// При продолжающемся вводе в очереди остаётся только свежая версия.
    pub(crate) fn next_save(
        &self,
        now: Instant,
        flush: bool,
    ) -> (Option<SaveJob>, Option<Instant>) {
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
            let payload = if let Some(candidate) = state.experimental.as_ref() {
                SavePayload::Experimental {
                    snapshot: candidate.buffer.view().clone(),
                    encoding: state.encoding,
                    recorded: if phase == SavePhase::Commit {
                        state.written.clone()
                    } else {
                        None
                    },
                }
            } else {
                let (Some(raw), Some(preview)) = (state.raw.as_ref(), self.previews.get(&file))
                else {
                    continue;
                };
                SavePayload::Legacy {
                    raw: raw.clone(),
                    source: preview.text.shared_str(),
                }
            };
            return (
                Some(SaveJob {
                    epoch: self.epoch,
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

    pub(crate) fn finish_save(&mut self, result: SaveResult) -> bool {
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
        if latest && let Some(preview) = analysis {
            let bytes = state.experimental.as_ref().map_or_else(
                || preview.bytes() + state.bytes_extra(&preview),
                |candidate| {
                    candidate.retained_with_metadata(&preview.metadata)
                        + state.disk_snapshot_bytes()
                },
            );
            if self.reserve_preview(job.file, bytes) {
                if let Some(candidate) = self
                    .edits
                    .states
                    .get_mut(&job.file)
                    .and_then(|state| state.experimental.as_mut())
                {
                    if candidate.buffer.view().revision()
                        == match &preview.text {
                            super::TextSource::Experimental(snapshot) => snapshot.revision(),
                            super::TextSource::Legacy(_) => return true,
                        }
                    {
                        candidate.metadata = preview.metadata;
                    }
                } else {
                    self.previews.insert(job.file, preview);
                }
            }
        }
        true
    }

    pub(crate) fn retry_save(&mut self, file: FileId) {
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
    pub(crate) fn stale_exit_files(&self, files: &[FileId]) -> Option<Vec<FileId>> {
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

    pub(crate) fn edit_blockers(&self, files: &[FileId]) -> (bool, bool) {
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
