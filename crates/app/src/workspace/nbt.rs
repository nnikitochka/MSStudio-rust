//! Проекция NBT живёт в редакторе, но никогда не становится текстовым черновиком.
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crate::domain::{
    editor_engine::{DocumentSnapshot, Revision, TextLimit},
    nbt::{MAX_JSON_BYTES, NbtDocument, NbtError, NbtJsonAnalysis, NbtJsonError, NbtTypeAnchor},
    projects::NbtSnapshot,
};

use crate::localization::Key;

use super::{FileId, FileKind, PreviewText, Workspace, edit::buffer::BufferState};

mod paint;
mod types;
use paint::project_paint;
pub(in crate::workspace) use types::TypeHistory;

const ANALYSIS_DELAY: Duration = Duration::from_millis(150);
static NBT_CHOICE_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_choice_generation() -> u64 {
    NBT_CHOICE_GENERATION.fetch_add(1, Ordering::Relaxed)
}

pub enum NbtState {
    Ready(Arc<NbtDocument>),
    Editable(Box<NbtEditSession>),
    Failed(NbtError),
}

impl NbtState {
    pub(crate) fn from_snapshot(source: NbtSnapshot, recovery_verified: bool) -> Self {
        if recovery_verified
            && cfg!(target_os = "linux")
            && let Ok(text) = source
                .document()
                .project_json()
                .map(|projection| projection.text)
        {
            let view = PreviewText::for_path_arc(text.into(), nbt_json_path());
            if !view.pathological_editor_size()
                && let Some(editor) =
                    BufferState::new(&view, Some(TextLimit::new(MAX_JSON_BYTES, false, false)))
            {
                let saved = editor.buffer.view().clone();
                let Ok(analysis) = source.document().analyze_anchored_json(saved.text(), &[])
                else {
                    return Self::Ready(source.document().clone());
                };
                let origin = source.document().clone();
                return Self::Editable(Box::new(NbtEditSession {
                    source,
                    origin,
                    editor,
                    saved,
                    saved_types: Arc::default(),
                    types: TypeHistory::default(),
                    generation: 0,
                    serial: next_choice_generation(),
                    dirty: false,
                    due: None,
                    analysis: Some(Arc::new(analysis)),
                    paint: None,
                    paint_anchor: None,
                    saving: false,
                    save_reserve: 0,
                    notice: None,
                }));
            }
        }
        Self::Ready(source.document().clone())
    }
}

pub struct NbtEditSession {
    pub(super) editor: BufferState,
    source: NbtSnapshot,
    origin: Arc<NbtDocument>,
    saved: DocumentSnapshot,
    saved_types: Arc<[NbtTypeAnchor]>,
    pub(super) types: TypeHistory,
    pub(crate) generation: u64,
    serial: u64,
    dirty: bool,
    due: Option<Instant>,
    pub(crate) analysis: Option<Arc<NbtJsonAnalysis>>,
    // Только визуальные диапазоны. Любое действие использует свежий analysis.
    pub(crate) paint: Option<Arc<NbtJsonAnalysis>>,
    // Невидимый диапазон изменяемого литерала: следующая правка того же
    // значения сохраняет доказательство стабильности соседних подсказок.
    paint_anchor: Option<std::ops::Range<usize>>,
    pub(crate) saving: bool,
    save_reserve: usize,
    pub(crate) notice: Option<Key>,
}

impl NbtEditSession {
    pub(crate) fn choice_generation(&self) -> u64 {
        self.serial
    }

    pub fn pending(&self) -> bool {
        self.dirty || self.saving
    }

    pub(super) fn changed(&mut self, now: Instant, previous: Option<&str>) {
        self.refresh_dirty();
        self.invalidate(now + ANALYSIS_DELAY);
        self.paint = self.paint.take().and_then(|paint| {
            project_paint(
                paint,
                previous?,
                self.editor.buffer.text(),
                &mut self.paint_anchor,
            )
        });
        if self.paint.is_none() {
            self.paint_anchor = None;
        }
    }

    pub(super) fn metadata_changed(&mut self, now: Instant) {
        self.refresh_dirty();
        self.invalidate(now);
    }

    fn refresh_dirty(&mut self) {
        self.dirty = self.editor.buffer.text() != self.saved.text()
            || self.types.current(&self.editor.buffer) != self.saved_types.as_ref();
    }

    fn invalidate(&mut self, due: Instant) {
        self.serial = next_choice_generation();
        self.due = Some(due);
        // При выборе типа текст не изменяется. До готовности новой
        // ревизии показывается прежняя целостная раскладка подсказок.
        if let Some(analysis) = self.analysis.take() {
            self.paint = Some(analysis);
        }
        self.notice = None;
    }

    pub(super) fn extra_bytes(&self) -> usize {
        let doc = self.source.document();
        fn document_bytes(doc: &NbtDocument) -> usize {
            doc.decoded_len() + doc.node_count() * 128
        }

        document_bytes(doc)
            + if Arc::ptr_eq(doc, &self.origin) {
                0
            } else {
                document_bytes(&self.origin)
            }
            + self.saved.text().len() * 2
            + std::mem::size_of_val(self.saved_types.as_ref())
            + self.types.bytes()
            + self.save_reserve
            + self
                .analysis
                .as_ref()
                .or(self.paint.as_ref())
                .map_or(0, |analysis| analysis_bytes(analysis))
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct NbtJobId {
    epoch: u64,
    file: FileId,
    generation: u64,
    revision: Revision,
    serial: u64,
    save: bool,
}

impl NbtJobId {
    pub(crate) fn is_save(self) -> bool {
        self.save
    }
}

pub struct NbtJob {
    pub(crate) id: NbtJobId,
    pub(crate) source: NbtSnapshot,
    pub(crate) text: DocumentSnapshot,
    pub(crate) origin: Arc<NbtDocument>,
    pub(crate) choices: Arc<[NbtTypeAnchor]>,
}

pub enum NbtOutcome {
    Analyzed(Result<NbtJsonAnalysis, NbtJsonError>, PreviewText),
    Saved(NbtSnapshot),
    Failed(Key),
}

pub(crate) fn nbt_json_path() -> &'static Path {
    Path::new("nbt.json")
}

fn analysis_bytes(analysis: &NbtJsonAnalysis) -> usize {
    analysis.hints.capacity() * 64
        + analysis.unresolved.capacity() * 64
        + analysis.anchors.capacity() * size_of::<NbtTypeAnchor>()
        + analysis
            .unresolved
            .iter()
            .map(|issue| issue.options.capacity() * 8)
            .sum::<usize>()
}

pub(crate) fn nbt_json_notice(error: NbtJsonError) -> Key {
    match error {
        NbtJsonError::MissingType(_) => Key::NbtMissingType,
        NbtJsonError::Limit => Key::EditorDocumentLimit,
        NbtJsonError::Unsupported(_) | NbtJsonError::Codec(_) => Key::NbtSaveUnsupported,
        _ => Key::NbtInvalidJson,
    }
}

impl Workspace {
    pub(crate) fn nbt_tab(&self, id: FileId) -> Option<&NbtState> {
        self.nbts.get(&id)
    }

    pub fn nbt_edit(&self, id: FileId) -> Option<&NbtEditSession> {
        match self.nbts.get(&id)? {
            NbtState::Editable(edit) => Some(edit),
            _ => None,
        }
    }

    pub(super) fn nbt_edit_mut(&mut self, id: FileId) -> Option<&mut NbtEditSession> {
        match self.nbts.get_mut(&id)? {
            NbtState::Editable(edit) => Some(edit),
            _ => None,
        }
    }

    pub fn nbt_source_binding(&self, id: FileId) -> Option<&crate::domain::projects::RootBinding> {
        Some(self.nbt_edit(id)?.source.binding())
    }

    pub fn nbt_saving_for(&self, binding: &crate::domain::projects::RootBinding) -> bool {
        self.nbts.values().any(|state| match state {
            NbtState::Editable(edit) if edit.saving => {
                let current = edit.source.binding().path();
                let target = binding.path();
                current.starts_with(target) || target.starts_with(current)
            }
            _ => false,
        })
    }

    pub fn nbt_pending(&self, id: FileId) -> bool {
        self.nbt_edit(id).is_some_and(NbtEditSession::pending)
    }

    pub fn discard_nbt_edits(&mut self, ids: &[FileId]) {
        for &id in ids {
            if let Some(edit) = self.nbt_edit(id).filter(|edit| edit.dirty && !edit.saving) {
                let state = NbtState::Ready(edit.source.document().clone());
                // Страхуем контекст, если следующее действие (например,
                // открытие другого проекта) не удастся.
                if self.active_file != Some(id) {
                    self.nbts.remove(&id);
                    self.defer_tab(id, false);
                } else {
                    self.nbts.insert(id, state);
                }
            }
        }
    }

    pub(crate) fn select_nbt_type(
        &mut self,
        file: FileId,
        generation: u64,
        revision: Revision,
        at: u32,
        option: u16,
    ) -> bool {
        if self.active_file != Some(file) {
            return false;
        }
        let Some(edit) = self.nbt_edit(file).filter(|edit| {
            edit.choice_generation() == generation
                && edit.editor.buffer.revision() == revision
                && !edit.saving
        }) else {
            return false;
        };
        let Some(analysis) = edit.analysis.as_ref() else {
            return false;
        };
        let at = at as usize;
        let Ok(index) = analysis
            .hints
            .binary_search_by_key(&at, |hint| hint.range.start)
        else {
            return false;
        };
        let hint = &analysis.hints[index];
        let Some(ty) = hint.alternatives.iter().nth(usize::from(option)) else {
            return false;
        };
        let current = edit.types.current(&edit.editor.buffer);
        let needed = edit.editor.retained_bytes()
            + edit.extra_bytes()
            + TypeHistory::additional_bytes(current.len() + 1);
        let choice = NbtTypeAnchor {
            range: hint.range.clone(),
            exact: true,
            origin: hint.origin,
            ty,
        };
        if !self.reserve_preview(file, needed) {
            if let Some(edit) = self.nbt_edit_mut(file) {
                edit.notice = Some(Key::EditorDocumentLimit);
            }
            return false;
        }
        let edit = self
            .nbt_edit_mut(file)
            .expect("активное состояние защищено");
        let mut choices = edit.types.current(&edit.editor.buffer).to_vec();
        choices.retain(|old| {
            !(old.exact && old.range.start == at
                || choice
                    .origin
                    .is_some_and(|origin| old.origin == Some(origin)))
        });
        choices.push(choice);
        let Ok(state) = edit.editor.buffer.record_metadata_change(revision) else {
            return false;
        };
        edit.types.record(state, choices.into());
        edit.types.prune(&edit.editor.buffer);
        edit.metadata_changed(Instant::now());
        true
    }

    pub(crate) fn nbt_blocked_save_notice(&self, file: FileId) -> Option<Key> {
        (self.active_file == Some(file)).then_some(())?;
        let edit = self.nbt_edit(file)?;
        (edit.dirty && !edit.saving && edit.analysis.is_none())
            .then_some(edit.notice.unwrap_or(Key::NbtAnalysisPending))
    }

    pub(crate) fn request_nbt_save(&mut self, file: FileId) -> bool {
        if self.active_file != Some(file) {
            return false;
        }
        let Some(edit) = self
            .nbt_edit(file)
            .filter(|edit| !edit.saving && edit.dirty)
        else {
            return false;
        };
        let Some(analysis) = edit.analysis.as_ref() else {
            return false;
        };
        // Резервируем готовый дисковый снимок до запуска записи. Два байта
        // на исходный байт покрывают MUTF-8; скрытое имя корня ограничено
        // u16, на тег закладываем заголовок, числовое значение и арену.
        let reserve = if analysis.unresolved.is_empty() {
            let text_len = edit.editor.buffer.text().len();
            text_len * 2
                + text_len.saturating_sub(edit.saved.text().len()) * 2
                + analysis.hints.len() * 144
                + 65_538
        } else {
            0
        };
        let can_save = self.reserve_preview(
            file,
            edit.editor.retained_bytes() + edit.extra_bytes() + reserve,
        );
        let edit = self
            .nbt_edit_mut(file)
            .expect("активное состояние защищено");
        if !can_save {
            edit.notice = Some(Key::EditorDocumentLimit);
            return true;
        }
        edit.saving = true;
        edit.save_reserve = reserve;
        edit.notice = None;
        true
    }

    pub fn next_nbt_job(&mut self, now: Instant) -> (Option<NbtJob>, Option<Instant>) {
        // Явная запись обгоняет анализ и завершается и на неактивной вкладке.
        let file = self
            .nbts
            .iter()
            .find_map(|(&file, state)| match state {
                NbtState::Editable(edit) if edit.saving => Some(file),
                _ => None,
            })
            .or(self.active_file);
        let Some(file) = file else {
            return (None, None);
        };
        let epoch = self.epoch;
        let Some(edit) = self.nbt_edit_mut(file) else {
            return (None, None);
        };
        if !edit.saving {
            match edit.due {
                Some(due) if now < due => return (None, Some(due)),
                None => return (None, None),
                _ => {}
            }
            edit.due = None;
        }
        (
            Some(NbtJob {
                id: NbtJobId {
                    epoch,
                    file,
                    generation: edit.generation,
                    revision: edit.editor.buffer.revision(),
                    serial: edit.serial,
                    save: edit.saving,
                },
                source: edit.source.clone(),
                text: edit.editor.buffer.view().clone(),
                origin: edit.origin.clone(),
                choices: edit.types.snapshot(&edit.editor.buffer),
            }),
            None,
        )
    }

    pub fn finish_nbt_job(&mut self, job: NbtJobId, outcome: NbtOutcome) -> bool {
        if self.epoch != job.epoch {
            return false;
        }
        let Some(edit) = self.nbt_edit(job.file).filter(|edit| {
            edit.generation == job.generation
                && edit.editor.buffer.revision() == job.revision
                && edit.serial == job.serial
        }) else {
            return false;
        };
        let outcome = match outcome {
            NbtOutcome::Analyzed(analysis, mut preview) if !edit.saving => {
                preview.metadata.full_edit_limit = Some(MAX_JSON_BYTES);
                let bytes = edit.editor.retained_with_metadata(&preview.metadata)
                    + edit.extra_bytes()
                    + analysis.as_ref().map_or(0, analysis_bytes);
                if self.reserve_preview(job.file, bytes) {
                    NbtOutcome::Analyzed(analysis, preview)
                } else {
                    NbtOutcome::Failed(Key::EditorDocumentLimit)
                }
            }
            outcome => outcome,
        };
        let release_clean =
            matches!(outcome, NbtOutcome::Saved(_)) && self.active_file != Some(job.file);
        let edit = self
            .nbt_edit_mut(job.file)
            .expect("активное состояние защищено от вытеснения");
        if job.save {
            edit.saving = false;
            edit.save_reserve = 0;
        }
        match outcome {
            NbtOutcome::Analyzed(analysis, preview) if !edit.saving => {
                // Проверка синтаксиса обычного JSON публикуется независимо
                // от успешности типизации NBT, для одной точной ревизии.
                edit.editor.metadata = preview.metadata;
                edit.editor.refresh_folds();
                match analysis {
                    Ok(mut analysis) => {
                        let anchors = std::mem::take(&mut analysis.anchors);
                        if analysis.unresolved.is_empty()
                            && anchors != edit.types.current(&edit.editor.buffer)
                        {
                            edit.types
                                .record(edit.editor.buffer.history_state(), anchors.into());
                            edit.refresh_dirty();
                        }
                        analysis.hints.sort_by_key(|hint| hint.range.start);
                        edit.analysis = Some(Arc::new(analysis));
                        edit.paint = None;
                        edit.paint_anchor = None;
                        edit.notice = None;
                    }
                    Err(error) => {
                        edit.notice = Some(nbt_json_notice(error));
                    }
                }
            }
            NbtOutcome::Saved(source) => {
                edit.source = source;
                edit.saved = edit.editor.buffer.view().clone();
                edit.saved_types = edit.types.snapshot(&edit.editor.buffer);
                edit.dirty = false;
                edit.notice = None;
            }
            NbtOutcome::Failed(notice) if job.save => {
                // Запись никогда не повторяем. Синтаксис и варианты
                // выбора уже принадлежат текущему подтверждённому анализу.
                edit.due = None;
                edit.notice = Some(notice);
            }
            NbtOutcome::Failed(notice) if !edit.saving => edit.notice = Some(notice),
            _ => return false,
        }
        if release_clean {
            self.nbts.remove(&job.file);
            self.defer_tab(job.file, false);
        }
        true
    }

    pub(crate) fn insert_nbt(&mut self, id: FileId, mut state: NbtState) -> bool {
        if !self.can_open_tab(id) || !self.can_refresh_from_disk(id) {
            return false;
        }
        if let NbtState::Editable(edit) = &mut state {
            let bytes = edit.editor.retained_bytes() + edit.extra_bytes();
            if self.reserve_preview(id, bytes) {
                edit.generation = self.next_edit_generation();
            } else {
                state = NbtState::Ready(edit.source.document().clone());
            }
        }
        self.previews.remove(&id);
        self.images.remove(&id);
        self.large_texts.remove(&id);
        self.forget_edit(id);
        self.forget_cached_file(id);
        self.carets.remove(&id);
        self.editor_scroll.remove(&id);
        self.restore_editor_scroll.remove(&id);
        let meta = self.files.get_mut(&id).expect("зарегистрированный файл");
        meta.kind = FileKind::Nbt;
        meta.language = "NBT";
        self.nbts.insert(id, state);
        self.open(id);
        true
    }

    pub(super) fn release_active_nbt(&mut self) {
        if let Some(id) = self.active_file
            && !self.nbt_pending(id)
            && self.nbts.remove(&id).is_some()
            && self.open_files.contains(&id)
        {
            self.defer_tab(id, false);
        }
    }
}
