//! Проекция NBT живёт в редакторе, но никогда не становится текстовым черновиком.
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use msstudio::{
    editor_engine::{DocumentSnapshot, Revision, TextLimit},
    nbt::{
        MAX_JSON_BYTES, NbtChoices, NbtDocument, NbtError, NbtJsonAnalysis, NbtJsonError,
        NbtTypeChoice,
    },
    projects::NbtSnapshot,
};

use crate::localization::Key;

use super::{FileId, FileKind, PreviewText, Workspace, edit::buffer::BufferState};

mod paint;
use paint::project_paint;

const ANALYSIS_DELAY: Duration = Duration::from_millis(150);
static NBT_CHOICE_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_choice_generation() -> u64 {
    NBT_CHOICE_GENERATION.fetch_add(1, Ordering::Relaxed)
}

pub(crate) enum NbtState {
    Ready(Arc<NbtDocument>),
    Editable(Box<NbtEditSession>),
    Failed(NbtError),
}

impl NbtState {
    pub(crate) fn from_snapshot(source: NbtSnapshot, recovery_verified: bool) -> Self {
        if recovery_verified
            && cfg!(target_os = "linux")
            && let Ok(projected) = source.document().project_json()
        {
            let view = PreviewText::for_path_arc(projected.text.into(), nbt_json_path());
            if !view.pathological_editor_size()
                && let Some(editor) =
                    BufferState::new(&view, Some(TextLimit::new(MAX_JSON_BYTES, false, false)))
            {
                let saved = editor.buffer.view().clone();
                let mut hints = projected.hints;
                hints.sort_by_key(|hint| hint.range.start);
                let analysis = Arc::new(NbtJsonAnalysis {
                    revision: projected.revision,
                    hints,
                    unresolved: Vec::new(),
                    limited: false,
                });
                return Self::Editable(Box::new(NbtEditSession {
                    source,
                    editor,
                    saved,
                    generation: 0,
                    serial: next_choice_generation(),
                    dirty: false,
                    due: None,
                    choices: None,
                    analysis: Some(analysis),
                    paint: None,
                    paint_anchor: None,
                    saving: false,
                    notice: None,
                }));
            }
        }
        Self::Ready(source.document().clone())
    }
}

pub(crate) struct NbtEditSession {
    pub(super) editor: BufferState,
    source: NbtSnapshot,
    saved: DocumentSnapshot,
    pub(crate) generation: u64,
    serial: u64,
    dirty: bool,
    due: Option<Instant>,
    choices: Option<NbtChoices>,
    pub(crate) analysis: Option<Arc<NbtJsonAnalysis>>,
    // Только визуальные диапазоны. Любое действие использует свежий analysis.
    pub(crate) paint: Option<Arc<NbtJsonAnalysis>>,
    // Невидимый диапазон изменяемого литерала: следующая правка того же
    // значения сохраняет доказательство стабильности соседних подсказок.
    paint_anchor: Option<std::ops::Range<usize>>,
    pub(crate) saving: bool,
    pub(crate) notice: Option<Key>,
}

impl NbtEditSession {
    pub(crate) fn choice_generation(&self) -> u64 {
        self.serial
    }

    pub(crate) fn pending(&self) -> bool {
        self.dirty || self.saving
    }

    pub(super) fn changed(&mut self, now: Instant, previous: Option<&str>) {
        self.dirty = self.editor.buffer.text() != self.saved.text();
        self.choices = None;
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
        doc.decoded_len()
            + doc.node_count() * 128
            + self.saved.text().len() * 2
            + self
                .analysis
                .as_ref()
                .or(self.paint.as_ref())
                .map_or(0, |analysis| analysis_bytes(analysis))
            + self
                .choices
                .as_ref()
                .map_or(0, |choices| choices.selections.capacity() * 24)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct NbtJobId {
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

pub(crate) struct NbtJob {
    pub(crate) id: NbtJobId,
    pub(crate) source: NbtSnapshot,
    pub(crate) text: DocumentSnapshot,
    pub(crate) choices: Option<NbtChoices>,
}

pub(crate) enum NbtOutcome {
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

    pub(crate) fn nbt_edit(&self, id: FileId) -> Option<&NbtEditSession> {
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

    pub(crate) fn nbt_source_binding(
        &self,
        id: FileId,
    ) -> Option<&msstudio::projects::RootBinding> {
        Some(self.nbt_edit(id)?.source.binding())
    }

    pub(crate) fn nbt_saving_for(&self, binding: &msstudio::projects::RootBinding) -> bool {
        self.nbts.values().any(|state| match state {
            NbtState::Editable(edit) if edit.saving => {
                let current = edit.source.binding().path();
                let target = binding.path();
                current.starts_with(target) || target.starts_with(current)
            }
            _ => false,
        })
    }

    pub(crate) fn nbt_pending(&self, id: FileId) -> bool {
        self.nbt_edit(id).is_some_and(NbtEditSession::pending)
    }

    pub(crate) fn discard_nbt_edits(&mut self, ids: &[FileId]) {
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
        let Some(edit) = self.nbt_edit_mut(file).filter(|edit| {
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
        let Some(ty) = analysis
            .unresolved
            .iter()
            .find(|issue| issue.range.start == at)
            .and_then(|issue| issue.options.get(usize::from(option)))
            .copied()
        else {
            return false;
        };
        let choices = edit.choices.get_or_insert_with(|| NbtChoices {
            revision: analysis.revision,
            selections: Vec::new(),
        });
        if choices.revision != analysis.revision {
            return false;
        }
        choices.selections.retain(|choice| choice.at != at);
        choices.selections.push(NbtTypeChoice { at, ty });
        edit.dirty = true;
        edit.invalidate(Instant::now());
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
            .nbt_edit_mut(file)
            .filter(|edit| !edit.saving && edit.dirty && edit.analysis.is_some())
        else {
            return false;
        };
        edit.saving = true;
        edit.notice = None;
        true
    }

    pub(crate) fn next_nbt_job(&mut self, now: Instant) -> (Option<NbtJob>, Option<Instant>) {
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
                choices: edit.choices.clone(),
            }),
            None,
        )
    }

    pub(crate) fn finish_nbt_job(&mut self, job: NbtJobId, outcome: NbtOutcome) -> bool {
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
        }
        match outcome {
            NbtOutcome::Analyzed(analysis, preview) if !edit.saving => {
                // Проверка синтаксиса обычного JSON публикуется независимо
                // от успешности типизации NBT, для одной точной ревизии.
                edit.editor.metadata = preview.metadata;
                edit.editor.refresh_folds();
                match analysis {
                    Ok(mut analysis) => {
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
                edit.dirty = false;
                edit.choices = None;
                edit.invalidate(Instant::now());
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
