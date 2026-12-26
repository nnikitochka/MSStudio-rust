//! Проекция NBT живёт в редакторе, но никогда не становится текстовым черновиком.
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use msstudio::{
    editor_engine::{DocumentSnapshot, Revision, TextLimit},
    nbt::{
        MAX_JSON_BYTES, NbtChoices, NbtDocument, NbtError, NbtJsonAnalysis, NbtJsonError,
        NbtTypeChoice,
    },
    projects::{NbtSnapshot, ProjectError, ProjectRepository},
};

use crate::localization::Key;

use super::{FileId, FileKind, PreviewText, Workspace, edit::buffer::BufferState};

const ANALYSIS_DELAY: Duration = Duration::from_millis(150);

pub(crate) enum NbtState {
    Ready(Arc<NbtDocument>),
    Editable(Box<NbtEditSession>),
    Failed(NbtError),
}

impl NbtState {
    pub(crate) fn from_snapshot(source: NbtSnapshot) -> Self {
        if cfg!(target_os = "linux")
            && let Ok(projected) = source.document().project_json()
        {
            let view = PreviewText::for_path(projected.text, json_path());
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
                    serial: 0,
                    dirty: false,
                    due: None,
                    choices: None,
                    analysis: Some(analysis),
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

    pub(super) fn changed(&mut self, now: Instant) {
        self.dirty = self.editor.buffer.text() != self.saved.text();
        self.choices = None;
        self.invalidate(now + ANALYSIS_DELAY);
    }

    fn invalidate(&mut self, due: Instant) {
        self.serial = self.serial.wrapping_add(1);
        self.due = Some(due);
        self.analysis = None;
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
    source: NbtSnapshot,
    text: DocumentSnapshot,
    choices: Option<NbtChoices>,
}

pub(crate) enum NbtOutcome {
    Analyzed(Result<(NbtJsonAnalysis, PreviewText), NbtJsonError>),
    Saved(NbtSnapshot),
    Failed(Key),
}

fn json_path() -> &'static Path {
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

fn json_error(error: NbtJsonError) -> Key {
    match error {
        NbtJsonError::MissingType(_) => Key::NbtMissingType,
        NbtJsonError::Limit => Key::EditorDocumentLimit,
        _ => Key::NbtInvalidJson,
    }
}

impl NbtJob {
    pub(crate) fn execute(self, repository: Result<ProjectRepository, ProjectError>) -> NbtOutcome {
        let text = self.text.text();
        if self.id.save {
            let result = self
                .source
                .document()
                .prepare_json(text, self.choices.as_ref());
            let prepared = match result {
                Ok(prepared) => prepared,
                Err(error) => return NbtOutcome::Failed(json_error(error)),
            };
            // Читаем актуальную привязку корня внутри той же операции репозитория.
            match repository.and_then(|repo| {
                repo.with_project(&self.source.project(), |project| {
                    project.save_nbt(&self.source, prepared)
                })
            }) {
                Ok(source) => NbtOutcome::Saved(source),
                Err(
                    ProjectError::SaveConflict
                    | ProjectError::RootBindingChanged
                    | ProjectError::RootNotFound
                    | ProjectError::ProjectNotFound,
                ) => NbtOutcome::Failed(Key::NbtSaveConflict),
                Err(ProjectError::SaveUnsupported) => NbtOutcome::Failed(Key::NbtSaveUnsupported),
                Err(_) => NbtOutcome::Failed(Key::NbtSaveFailed),
            }
        } else {
            let analysis = self
                .source
                .document()
                .analyze_json(text, self.choices.as_ref());
            NbtOutcome::Analyzed(analysis.map(|analysis| {
                (
                    analysis,
                    PreviewText::for_engine_snapshot(self.text, json_path()),
                )
            }))
        }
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

    pub(crate) fn request_nbt_save(&mut self, file: FileId) -> bool {
        if self.active_file != Some(file) {
            return false;
        }
        let Some(edit) = self
            .nbt_edit_mut(file)
            .filter(|edit| !edit.saving && edit.dirty)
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
            NbtOutcome::Analyzed(Ok((analysis, mut preview))) if !edit.saving => {
                preview.metadata.full_edit_limit = Some(MAX_JSON_BYTES);
                let bytes = edit.editor.retained_with_metadata(&preview.metadata)
                    + edit.extra_bytes()
                    + analysis_bytes(&analysis);
                if self.reserve_preview(job.file, bytes) {
                    NbtOutcome::Analyzed(Ok((analysis, preview)))
                } else {
                    NbtOutcome::Failed(Key::EditorDocumentLimit)
                }
            }
            outcome => outcome,
        };
        let edit = self
            .nbt_edit_mut(job.file)
            .expect("активное состояние защищено от вытеснения");
        if job.save {
            edit.saving = false;
        }
        match outcome {
            NbtOutcome::Analyzed(Ok((mut analysis, preview))) if !edit.saving => {
                analysis.hints.sort_by_key(|hint| hint.range.start);
                edit.analysis = Some(Arc::new(analysis));
                edit.editor.metadata = preview.metadata;
                edit.editor.refresh_folds();
                edit.notice = None;
            }
            NbtOutcome::Analyzed(Err(error)) if !edit.saving => {
                edit.notice = Some(json_error(error));
            }
            NbtOutcome::Saved(source) => {
                edit.source = source;
                edit.saved = edit.editor.buffer.view().clone();
                edit.dirty = false;
                edit.choices = None;
                edit.invalidate(Instant::now());
            }
            NbtOutcome::Failed(notice) if job.save => {
                // Если быстрое Ctrl+S опередило анализ, всё равно нужны
                // варианты типов. Саму запись никогда не повторяем.
                edit.due =
                    (notice == Key::NbtMissingType && edit.analysis.is_none()).then(Instant::now);
                edit.notice = Some(notice);
            }
            NbtOutcome::Failed(notice) if !edit.saving => edit.notice = Some(notice),
            _ => return false,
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
