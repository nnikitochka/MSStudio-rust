//! SNBT имеет обычный текстовый буфер, но сохраняется только как двоичный NBT.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    domain::{
        editor_engine::{DocumentSnapshot, Revision, TextLimit},
        nbt::{
            MAX_SNBT_BYTES, MAX_SNBT_NODES, NbtDocument, NbtError, NbtSnbtError, NbtSnbtLimitation,
            analyze_snbt,
        },
        projects::NbtSnapshot,
        snbt,
    },
    localization::Key,
};

use super::{
    FileId, FileKind, PreviewText, SyntaxAnalysis, TextSource, Workspace,
    edit::{buffer::BufferState, elapsed_map},
    publication::bounded_due,
};

const _: () = {
    assert!(crate::domain::nbt::MAX_SNBT_LINES == super::MAX_EDITOR_LINES);
    assert!(crate::domain::nbt::MAX_SNBT_LINE_COLUMNS == super::MAX_EDITOR_LINE_COLUMNS);
};

const ANALYSIS_DELAY: Duration = Duration::from_millis(150);

pub enum NbtState {
    Ready(Arc<NbtDocument>, Key),
    Editable(Box<NbtEditSession>),
    Failed(NbtError),
}

impl NbtState {
    pub(crate) fn from_snapshot(source: NbtSnapshot, recovery_verified: bool) -> Self {
        let doc = source.document();
        let fallback = |key| Self::Ready(doc.clone(), key);
        if !cfg!(target_os = "linux") {
            return fallback(Key::NbtReadOnly);
        }
        if !recovery_verified {
            return fallback(Key::NbtRecoveryBlocked);
        }
        let text = match doc.project_snbt() {
            Ok(text) => text,
            Err(error) => return fallback(nbt_snbt_notice(error)),
        };
        let mut view = PreviewText::new_arc(text.into());
        if view.pathological_editor_size() {
            return fallback(Key::NbtSnbtLimit);
        }
        let analysis = analyze_snbt(&view.text);
        if analysis.error.is_some() {
            return fallback(Key::NbtSnbtUnrepresentable);
        }
        let node_count = analysis.node_count;
        view.set_syntax_analysis(SyntaxAnalysis::Snbt(snbt::editor_analysis(
            &view.text, analysis,
        )));
        view.metadata.full_edit_limit = Some(MAX_SNBT_BYTES);
        let Some(editor) =
            BufferState::new(&view, Some(TextLimit::new(MAX_SNBT_BYTES, false, false)))
        else {
            return fallback(Key::NbtSnbtLimit);
        };
        let saved = editor.buffer.view().clone();
        Self::Editable(Box::new(NbtEditSession {
            editor,
            source,
            saved,
            generation: 0,
            dirty: false,
            due: None,
            since: None,
            analysis_job: None,
            validated_nodes: Some(node_count),
            saving: false,
            save_reserve: 0,
            notice: None,
        }))
    }
}

pub struct NbtEditSession {
    pub(super) editor: BufferState,
    source: NbtSnapshot,
    saved: DocumentSnapshot,
    pub(crate) generation: u64,
    dirty: bool,
    due: Option<Instant>,
    since: Option<Instant>,
    analysis_job: Option<Revision>,
    validated_nodes: Option<usize>,
    pub(crate) saving: bool,
    save_reserve: usize,
    pub(crate) notice: Option<Key>,
}

impl NbtEditSession {
    pub(crate) fn can_save(&self) -> bool {
        self.dirty && !self.saving && (self.validated_nodes.is_some() || self.notice.is_none())
    }

    pub fn pending(&self) -> bool {
        self.dirty || self.saving
    }

    pub(super) fn changed(&mut self, now: Instant) {
        self.dirty = self.editor.buffer.text() != self.saved.text();
        self.due = Some(bounded_due(now, &mut self.since, ANALYSIS_DELAY));
        self.validated_nodes = None;
        self.notice = None;
    }

    pub(super) fn extra_bytes(&self) -> usize {
        let document = self.source.document();
        document.decoded_len()
            + document.node_count() * size_of::<crate::domain::nbt::NbtNode>()
            + self.saved.text().len() * 2
            + self.save_reserve
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct NbtJobId {
    epoch: u64,
    file: FileId,
    generation: u64,
    revision: Revision,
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
}

pub enum NbtOutcome {
    Analyzed(Result<usize, NbtSnbtError>, PreviewText),
    Saved(NbtSnapshot),
    Failed(Key),
}

pub(crate) fn nbt_snbt_notice(error: NbtSnbtError) -> Key {
    match error {
        NbtSnbtError::Limit => Key::NbtSnbtLimit,
        NbtSnbtError::InvalidNumber(_) => Key::NbtSnbtNumber,
        NbtSnbtError::MixedList(_) => Key::NbtSnbtMixedList,
        NbtSnbtError::Syntax(_) => Key::NbtInvalidSnbt,
        NbtSnbtError::Encoding(_) => Key::NbtEncoding,
        NbtSnbtError::Unrepresentable(_) => Key::NbtSnbtUnrepresentable,
        NbtSnbtError::Compression => Key::NbtSaveFailed,
        NbtSnbtError::ReadOnly(NbtSnbtLimitation::NonFinite) => Key::NbtSnbtNonFinite,
        NbtSnbtError::ReadOnly(NbtSnbtLimitation::TypedEmptyList) => Key::NbtSnbtTypedEmpty,
        NbtSnbtError::ReadOnly(NbtSnbtLimitation::EmptyKey) => Key::NbtSnbtEmptyKey,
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
                let state = NbtState::Ready(edit.source.document().clone(), Key::NbtReadOnly);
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

    pub(crate) fn nbt_blocked_save_notice(&self, file: FileId) -> Option<Key> {
        (self.active_file == Some(file)).then_some(())?;
        let edit = self.nbt_edit(file)?;
        if edit.dirty && !edit.saving && edit.validated_nodes.is_none() {
            edit.notice
        } else {
            None
        }
    }

    pub(crate) fn request_nbt_save(&mut self, file: FileId) -> bool {
        if self.active_file != Some(file) {
            return false;
        }
        let Some(edit) = self.nbt_edit(file).filter(|edit| edit.can_save()) else {
            return false;
        };
        // MUTF-8 может расширить исходный UTF-8. Заголовки тегов и новая
        // арена входят в резерв одновременно со старым снимком.
        let text_len = edit.editor.buffer.text().len();
        let nodes = edit.validated_nodes.unwrap_or(text_len.min(MAX_SNBT_NODES));
        let reserve = text_len * 2
            + text_len.saturating_sub(edit.saved.text().len()) * 2
            + nodes * (size_of::<crate::domain::nbt::NbtNode>() + 16)
            + 65_538;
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
        edit.due = None;
        edit.since = None;
        edit.analysis_job = None;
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
            if edit.analysis_job.is_some() {
                return (None, None);
            }
            match edit.due {
                Some(due) if now < due => return (None, Some(due)),
                None => return (None, None),
                _ => {}
            }
            edit.due = None;
            edit.since = None;
            edit.analysis_job = Some(edit.editor.buffer.revision());
        }
        (
            Some(NbtJob {
                id: NbtJobId {
                    epoch,
                    file,
                    generation: edit.generation,
                    revision: edit.editor.buffer.revision(),
                    save: edit.saving,
                },
                source: edit.source.clone(),
                text: edit.editor.buffer.view().clone(),
            }),
            None,
        )
    }

    pub(crate) fn nbt_job_is_current(&self, job: NbtJobId) -> bool {
        self.epoch == job.epoch
            && self.nbt_edit(job.file).is_some_and(|edit| {
                edit.generation == job.generation
                    && edit.editor.buffer.revision() == job.revision
                    && edit.saving == job.save
                    && (job.save || edit.analysis_job == Some(job.revision))
            })
    }

    pub fn finish_nbt_job(&mut self, job: NbtJobId, outcome: NbtOutcome) -> bool {
        if self.epoch != job.epoch {
            return false;
        }
        let Some(edit) = self.nbt_edit_mut(job.file).filter(|edit| {
            edit.generation == job.generation
                && edit.saving == job.save
                && (job.save || edit.analysis_job == Some(job.revision))
        }) else {
            return false;
        };
        let latest = edit.editor.buffer.revision() == job.revision;
        if !job.save {
            // Ровно один ответ на взятый снимок. Ctrl+S отзывает этот
            // идентификатор; устаревшие и повторные ответы не меняют запись.
            edit.analysis_job = None;
        }
        if !latest {
            return !job.save && self.publish_elapsed_nbt(job, outcome);
        }
        let edit = self
            .nbt_edit(job.file)
            .expect("состояние только что проверено");
        let outcome = match outcome {
            NbtOutcome::Analyzed(analysis, mut preview) => {
                preview.metadata.full_edit_limit = Some(MAX_SNBT_BYTES);
                let bytes =
                    edit.editor.retained_with_metadata(&preview.metadata) + edit.extra_bytes();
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
                edit.editor.metadata = preview.metadata;
                edit.editor.refresh_folds();
                edit.validated_nodes = analysis.ok();
                if let Err(error) = analysis {
                    edit.notice = Some(nbt_snbt_notice(error));
                }
            }
            NbtOutcome::Saved(source) => {
                edit.source = source;
                edit.saved = edit.editor.buffer.view().clone();
                edit.dirty = false;
                if edit.validated_nodes.is_none() {
                    edit.due = Some(Instant::now());
                }
                edit.notice = None;
            }
            NbtOutcome::Failed(notice) if job.save => {
                // Запись никогда не повторяем автоматически.
                // После корректного SNBT, но неудавшейся записи, проверка
                // нужна лишь для подсветки и не повторяет запись.
                if edit.validated_nodes.is_none() {
                    edit.due = Some(Instant::now());
                }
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

    fn publish_elapsed_nbt(&mut self, job: NbtJobId, outcome: NbtOutcome) -> bool {
        if self.active_file != Some(job.file) {
            return false;
        }
        let NbtOutcome::Analyzed(_, completed) = outcome else {
            return false;
        };
        if !matches!(&completed.text, TextSource::Buffer(source) if source.revision() == job.revision)
        {
            return false;
        }
        let Some(edit) = self.nbt_edit(job.file) else {
            return false;
        };
        let mut projected = edit.editor.preview();
        let map = elapsed_map(&edit.editor, &completed);
        projected.publish_elapsed_analysis(&completed, map.as_ref());
        let bytes = edit.editor.retained_with_metadata(&projected.metadata) + edit.extra_bytes();
        if !self.reserve_preview(job.file, bytes) {
            return false;
        }
        let edit = self
            .nbt_edit_mut(job.file)
            .expect("активное состояние защищено от вытеснения");
        // Только рисунок и счётчики: не переносим notice/validated_nodes
        // и не снимаем блокировку сохранения по предыдущему тексту.
        edit.editor.metadata = projected.metadata;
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
                state = NbtState::Ready(edit.source.document().clone(), Key::EditorDocumentLimit);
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
        meta.language = "SNBT";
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
