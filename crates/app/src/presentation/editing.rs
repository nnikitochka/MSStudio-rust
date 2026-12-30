//! Намерения закрытия, изменения документа и состояние автосохранения.
use std::time::Instant;

use super::{
    Action, Effect, FocusTarget, NotificationSource, Presentation, ProjectAction, WindowAction,
};
use crate::domain::projects::ProjectError;
use crate::{
    localization::Key,
    workspace::{EditStatus, FileId, SaveJob, SaveResult, TabGroup},
};

pub enum EditExit {
    Action(Action),
    Project(ProjectAction),
}

impl Presentation {
    pub fn end_editor_typing(&mut self) {
        self.workspace.end_editor_typing();
    }

    /// Только токен владельца: быстрый ввод не удерживает снимок текста
    /// перед правкой и не строит старую модель кадра.
    pub fn editor_input_target(&self) -> Option<(super::EditorBatch, bool)> {
        if self.virtual_editor_active()
            || self.focus != FocusTarget::Editor
            || self.maximized_panel.is_some()
            || self.show_menu
            || !self.can_open_search()
        {
            return None;
        }
        let id = self.workspace.active_file()?;
        let revision = self.workspace.editor_buffer_view(id)?.revision;
        Some((
            super::EditorBatch {
                id,
                epoch: self.workspace.epoch(),
                generation: self.workspace.edit_generation(id),
                revision,
                commands: Vec::new(),
            },
            self.workspace.can_edit(id),
        ))
    }

    pub fn apply_editor_batch(
        &mut self,
        input: super::EditorBatch,
        now: Instant,
    ) -> super::EditorFeedback {
        if self.project_busy()
            || self.project_is_modal()
            || self.virtual_editor_active()
            || self.show_menu
            || self.search.is_some()
            || self.switcher.is_some()
        {
            return super::EditorFeedback::default();
        }
        let id = input.id;
        let feedback = self.workspace.apply_editor_batch(input, now);
        if feedback.text_changed {
            self.hocon_buffer_changed(id);
        }
        if feedback.reveal_caret {
            self.reveal_caret = Some(id);
        }
        if feedback.changed {
            self.set_focus(FocusTarget::Editor);
            self.session_changed();
        }
        if let Some(error) = feedback.error {
            use crate::domain::editor_engine::EditError;
            self.session_notice(match error {
                EditError::InvalidText => Key::ProjectInvalidText,
                EditError::StaleRevision => Key::EditorInputInterrupted,
                _ => Key::EditorDocumentLimit,
            });
        }
        feedback
    }

    pub(super) fn nbt_editor_actions_allowed(&self) -> bool {
        !self.project_busy()
            && !self.project_is_modal()
            && !self.show_menu
            && self.search.is_none()
            && self.switcher.is_none()
            && !self.virtual_editor_active()
            && self.focus == FocusTarget::Editor
    }

    pub fn nbt_source_binding(
        &self,
        file: FileId,
    ) -> Option<&crate::domain::projects::RootBinding> {
        self.workspace.nbt_source_binding(file)
    }

    pub fn nbt_saving_for(&self, binding: &crate::domain::projects::RootBinding) -> bool {
        self.workspace.nbt_saving_for(binding)
    }

    pub fn nbt_pending_exit(&self, files: &[FileId]) -> bool {
        files.iter().any(|&file| self.workspace.nbt_pending(file))
    }

    pub fn nbt_busy_exit(&self, files: &[FileId]) -> bool {
        files.iter().any(|&file| {
            self.workspace
                .nbt_edit(file)
                .is_some_and(|edit| edit.saving)
        })
    }

    pub fn discard_nbt_edits(&mut self, files: &[FileId]) {
        self.workspace.discard_nbt_edits(files);
    }

    pub fn next_nbt_job(
        &mut self,
        now: Instant,
    ) -> (Option<crate::workspace::NbtJob>, Option<Instant>) {
        self.workspace.next_nbt_job(now)
    }

    pub fn finish_nbt_job(
        &mut self,
        job: crate::workspace::NbtJobId,
        outcome: crate::workspace::NbtOutcome,
    ) -> bool {
        let current = self.workspace.nbt_job_is_current(job);
        let notice = match &outcome {
            crate::workspace::NbtOutcome::Failed(key) if job.is_save() => Some(*key),
            crate::workspace::NbtOutcome::Analyzed(Err(error), _) if job.is_save() => {
                Some(crate::workspace::nbt_snbt_notice(*error))
            }
            _ => None,
        };
        let changed = self.workspace.finish_nbt_job(job, outcome);
        if changed && current {
            if let Some(key) = notice {
                self.session_notice(key);
            } else if !job.is_save()
                && matches!(
                    self.projects.notice,
                    Some(
                        Key::NbtInvalidSnbt
                            | Key::NbtSnbtNumber
                            | Key::NbtSnbtMixedList
                            | Key::NbtSaveUnsupported
                    )
                )
            {
                // Убираем разовый ответ на Ctrl+S после принятия ответа
                // анализатора. Точная ошибка остаётся в самом редакторе.
                self.projects.notice = None;
            }
        }
        changed
    }

    pub fn edit_action_files(&self, action: Action) -> Option<Vec<FileId>> {
        let open = self.workspace.open_files();
        let files = match action {
            Action::Window(WindowAction::Close) => open.to_vec(),
            Action::CloseFile(file) => vec![file],
            Action::CloseFocusedContent
                if self.focus == FocusTarget::Editor && !self.virtual_editor_active() =>
            {
                self.workspace.active_file().into_iter().collect()
            }
            Action::PluginBoard(root, super::PluginBoardAction::CloseGroup(group))
                if self.plugin_board_root() == Some(root) && group != TabGroup::Right =>
            {
                open.to_vec()
            }
            Action::CloseFileGroup(file, group) => {
                let index = open.iter().position(|&id| id == file)?;
                match group {
                    TabGroup::Others => open.iter().copied().filter(|&id| id != file).collect(),
                    TabGroup::Left => open[..index].to_vec(),
                    TabGroup::Right => open[index + 1..].to_vec(),
                    TabGroup::All => open.to_vec(),
                }
            }
            _ => return None,
        };
        self.workspace.edits_need_save(&files).then_some(files)
    }

    pub fn edit_project_files(&self, action: &ProjectAction) -> Option<Vec<FileId>> {
        if matches!(action, ProjectAction::Open(_) | ProjectAction::Create) {
            let open = self.workspace.open_files();
            return self.workspace.edits_need_save(open).then(|| open.to_vec());
        }
        None
    }

    pub fn stale_exit_files(&self, files: &[FileId]) -> Option<Vec<(FileId, String)>> {
        Some(
            self.workspace
                .stale_exit_files(files)?
                .into_iter()
                .map(|file| {
                    let name = self
                        .workspace
                        .file(file)
                        .map_or_else(String::new, |meta| meta.name.to_string());
                    (file, name)
                })
                .collect(),
        )
    }

    pub fn copy_stale_draft(&self, file: FileId) -> Effect {
        self.workspace
            .stale_draft_text(file)
            .map_or(Effect::None, Effect::Clipboard)
    }

    pub fn edit_blockers(&self, files: &[FileId]) -> (bool, bool) {
        self.workspace.edit_blockers(files)
    }

    pub fn edit_pending(&self, files: &[FileId]) -> bool {
        self.workspace.edits_need_save(files)
    }

    pub fn edit_retry(&mut self, files: &[FileId]) {
        for &file in files {
            self.workspace.retry_save(file);
        }
    }

    // Фикстуры сохранения используют тот же реальный транзакционный
    // путь, а не второй буфер редактирования только для тестов.
    #[cfg(any(test, feature = "test-support"))]
    pub fn update_text(&mut self, id: FileId, text: String, now: Instant) -> bool {
        let Some(document) = self.workspace.document(id) else {
            return false;
        };
        let Some(model) = self.workspace.editor_buffer_view(id) else {
            return false;
        };
        let input = super::EditorBatch {
            id,
            epoch: self.workspace.epoch(),
            generation: self.workspace.edit_generation(id),
            revision: model.revision,
            commands: vec![super::EditorInput::ReplaceRange {
                range: 0..document.text.len(),
                text,
            }],
        };
        let feedback = self.workspace.apply_editor_batch(input, now);
        if feedback.text_changed {
            self.hocon_buffer_changed(id);
        }
        if feedback.text_changed {
            self.set_focus(FocusTarget::Editor);
        }
        feedback.text_changed
    }

    pub fn next_save(&self, now: Instant, flush: bool) -> (Option<SaveJob>, Option<Instant>) {
        self.workspace.next_save(now, flush)
    }

    pub fn finish_save(&mut self, result: SaveResult) -> bool {
        let file = result.job.file;
        let can_fail = result.result.is_err() || result.encoded.is_none();
        let before = can_fail.then(|| self.workspace.edit_status(file));
        let stage = result
            .analysis
            .as_ref()
            .filter(|preview| {
                self.workspace.active_file() == Some(file)
                    && preview.hocon_candidate_pin().is_some()
            })
            .map(|preview| {
                let stale = self.workspace.hocon_edit_sequence(file) != result.job.revision;
                (result.job.clone(), stale.then(|| preview.clone()))
            });
        let accepted = self.workspace.finish_save(result);
        if accepted
            && let Some((job, staged)) = stage
            && let Some(preview) = staged.or_else(|| self.workspace.document(file))
        {
            self.stage_hocon_save(&job, &preview);
        }
        // Поздний результат может обновить базу, но не публикует ошибку
        // старой ревизии. Источник истины — принятый статус документа.
        if accepted
            && let Some(before) = before
            && let after @ EditStatus::Failure { .. } = self.workspace.edit_status(file)
            && before != after
        {
            self.notify_error(NotificationSource::Autosave, status_label(after));
        }
        accepted
    }
}

pub(super) fn status_label(status: EditStatus) -> Key {
    match status {
        EditStatus::Clean => Key::EditorAutosave,
        EditStatus::Pending => Key::EditorSaving,
        EditStatus::Recovered => Key::EditorRecovered,
        EditStatus::ReadOnly => Key::EditorReadOnly,
        EditStatus::Mixed => Key::EditorMixedEndings,
        EditStatus::Large => Key::EditorLarge,
        EditStatus::Failure {
            error: ProjectError::SaveConflict,
            ..
        } => Key::EditorSaveConflict,
        EditStatus::Failure {
            error: ProjectError::RootBindingChanged,
            ..
        } => Key::EditorStaleStatus,
        EditStatus::Failure { durable: true, .. } => Key::EditorDraftPreserved,
        EditStatus::Failure { durable: false, .. } => Key::EditorRecoveryError,
    }
}
