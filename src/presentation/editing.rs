//! Намерения закрытия, изменения документа и состояние автосохранения.
use std::time::Instant;

use super::{Action, Effect, FocusTarget, Presentation, ProjectAction, WindowAction};
use crate::{
    localization::Key,
    workspace::{EditStatus, FileId, PreviewText, SaveJob, SaveResult, TabGroup},
};
use msstudio::projects::ProjectError;

pub(crate) enum EditExit {
    Action(Action),
    Project(ProjectAction),
}

impl Presentation {
    pub(crate) fn configure_experimental_editor(&mut self, enabled: bool) {
        self.experimental_editor = enabled;
        self.workspace.configure_experimental_editor(enabled);
    }

    pub(crate) fn end_experimental_typing(&mut self) {
        self.workspace.end_experimental_typing();
    }

    /// Только токен владельца: быстрый ввод не удерживает снимок текста
    /// перед правкой и не строит старую модель кадра.
    pub(crate) fn experimental_input_target(&self) -> Option<(super::ExperimentalInput, bool)> {
        if !self.experimental_editor
            || self.focus != FocusTarget::Editor
            || self.maximized_panel.is_some()
            || self.show_menu
            || !self.can_open_search()
        {
            return None;
        }
        let id = self.workspace.active_file()?;
        let revision = self.workspace.experimental_document(id)?.revision;
        Some((
            super::ExperimentalInput {
                id,
                epoch: self.workspace.epoch(),
                generation: self.workspace.edit_generation(id),
                revision,
                commands: Vec::new(),
            },
            self.workspace.can_edit(id),
        ))
    }

    pub(crate) fn apply_experimental_input(
        &mut self,
        input: super::ExperimentalInput,
        now: Instant,
    ) -> super::ExperimentalFeedback {
        if self.project_busy()
            || self.project_is_modal()
            || self.show_menu
            || self.search.is_some()
            || self.switcher.is_some()
        {
            return super::ExperimentalFeedback::default();
        }
        let id = input.id;
        let feedback = self.workspace.apply_experimental_input(input, now);
        if feedback.reveal_caret {
            self.reveal_caret = Some(id);
        }
        if feedback.changed {
            self.set_focus(FocusTarget::Editor);
            self.session_changed();
        }
        if let Some(error) = feedback.error {
            use msstudio::editor_engine::EditError;
            self.session_notice(match error {
                EditError::InvalidText => Key::ProjectInvalidText,
                EditError::StaleRevision => Key::EditorExperimentalInputInterrupted,
                _ => Key::EditorDocumentLimit,
            });
        }
        feedback
    }

    pub(crate) fn edit_action_files(&self, action: Action) -> Option<Vec<FileId>> {
        let open = self.workspace.open_files();
        let files = match action {
            Action::Window(WindowAction::Close) => open.to_vec(),
            Action::CloseFile(file) => vec![file],
            Action::CloseFocusedContent if self.focus == FocusTarget::Editor => {
                self.workspace.active_file().into_iter().collect()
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

    pub(crate) fn edit_project_files(&self, action: &ProjectAction) -> Option<Vec<FileId>> {
        if matches!(action, ProjectAction::Open(_) | ProjectAction::Create) {
            let open = self.workspace.open_files();
            return self.workspace.edits_need_save(open).then(|| open.to_vec());
        }
        None
    }

    pub(crate) fn stale_exit_files(&self, files: &[FileId]) -> Option<Vec<(FileId, String)>> {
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

    pub(crate) fn copy_stale_draft(&self, file: FileId) -> Effect {
        self.workspace
            .stale_draft_text(file)
            .map_or(Effect::None, Effect::Clipboard)
    }

    pub(crate) fn edit_blockers(&self, files: &[FileId]) -> (bool, bool) {
        self.workspace.edit_blockers(files)
    }

    pub(crate) fn edit_pending(&self, files: &[FileId]) -> bool {
        self.workspace.edits_need_save(files)
    }

    pub(crate) fn edit_retry(&mut self, files: &[FileId]) {
        for &file in files {
            self.workspace.retry_save(file);
        }
    }

    #[cfg(test)]
    pub(crate) fn update_text(&mut self, id: FileId, text: String, now: Instant) -> bool {
        let Some(old) = self.workspace.document(id) else {
            return false;
        };
        self.update_document(
            id,
            self.workspace.epoch(),
            self.workspace.edit_generation(id),
            old.edited(text.into()),
            now,
        )
    }

    pub(crate) fn update_document(
        &mut self,
        id: FileId,
        epoch: u64,
        generation: u64,
        document: PreviewText,
        now: Instant,
    ) -> bool {
        if self.workspace.epoch() != epoch || self.workspace.edit_generation(id) != generation {
            return false;
        }
        if !self.workspace.replace_document(id, document, now) {
            self.session_notice(Key::EditorDocumentLimit);
            return false;
        }
        self.set_focus(FocusTarget::Editor);
        true
    }

    pub(crate) fn next_save(
        &self,
        now: Instant,
        flush: bool,
    ) -> (Option<SaveJob>, Option<Instant>) {
        self.workspace.next_save(now, flush)
    }

    pub(crate) fn finish_save(&mut self, result: SaveResult) -> bool {
        self.workspace.finish_save(result)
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
