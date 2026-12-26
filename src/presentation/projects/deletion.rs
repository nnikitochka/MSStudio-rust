//! Типизированные действия удаления. Путь/версия фиксируются до модального
//! подтверждения; worker повторяет доменные проверки перед переносом.
use super::path_display::display_path;
use std::path::PathBuf;

use msstudio::{
    project_files::ProjectTree,
    projects::{DeleteFailure, DeleteRequest, PreparedDelete, ProjectError, ServerRootId},
};

use super::*;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum DeleteDecision {
    Trash,
    Cancel,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DeleteTask {
    pub(crate) loaded_roots: Vec<ServerRootId>,
    pub(crate) epoch: u64,
    pub(crate) file: FileId,
    pub(crate) request: DeleteRequest,
}

pub(crate) struct DeleteUpdate {
    pub(crate) receipt: Option<msstudio::projects::UndoReceipt>,
    pub(crate) task: Box<DeleteTask>,
    pub(crate) result: Result<Vec<msstudio::projects::ProjectFileId>, DeleteFailure>,
    pub(crate) aliases: Vec<msstudio::projects::ProjectFileId>,
    pub(crate) trees: Vec<(ServerRootId, Result<ProjectTree, ProjectError>)>,
    pub(crate) scan_failed: bool,
}

pub(super) struct PendingDelete {
    task: Box<DeleteTask>,
    prepared: Box<PreparedDelete>,
}

pub(super) struct DeleteUncertain {
    original: PathBuf,
    trash_path: Option<PathBuf>,
}

#[derive(Default)]
pub(super) enum DeleteState {
    #[default]
    Idle,
    Preparing(Box<DeleteTask>),
    Confirming(PendingDelete),
    Moving(Box<DeleteTask>),
    Uncertain(DeleteUncertain),
}

pub(crate) struct DeleteDialogModel {
    pub(crate) path: String,
    pub(crate) root: String,
    pub(crate) confirm: Action,
    pub(crate) cancel: Action,
}

pub(crate) struct DeleteUncertainModel {
    pub(crate) original: String,
    pub(crate) trash_path: Option<String>,
    pub(crate) close: Action,
}

impl Presentation {
    pub(in crate::presentation) fn delete_active(&self) -> bool {
        !matches!(self.projects.delete, DeleteState::Idle)
    }
    pub(crate) fn delete_moving(&self) -> bool {
        matches!(self.projects.delete, DeleteState::Moving(_))
    }
    pub(crate) fn delete_progress(&self) -> Option<Key> {
        match self.projects.delete {
            DeleteState::Preparing(_) => Some(Key::ProjectDeleteChecking),
            DeleteState::Moving(_) => Some(Key::ProjectDeleteMoving),
            _ => None,
        }
    }

    pub(in crate::presentation) fn delete_available(&self, file: FileId) -> bool {
        cfg!(any(target_os = "linux", windows))
            && self.root_actions_available()
            && self.registered_file(file).is_some()
    }

    fn delete_task_current(&self, task: &DeleteTask) -> bool {
        self.workspace.epoch() == task.epoch
            && self.workspace.project_id() == Some(task.request.project())
            && self
                .registered_file(task.file)
                .is_some_and(|(project, root, source)| {
                    root.binding() == task.request.binding
                        && source == &task.request.source
                        && project
                            .check_catalog_snapshot(&task.request.expected)
                            .is_ok()
                })
    }

    fn delete_has_pending(&self, task: &DeleteTask) -> bool {
        task.request
            .expected
            .file_aliases(&task.request.source)
            .map_or(true, |sources| {
                self.workspace.sources_have_pending_data(&sources)
            })
    }

    pub(in crate::presentation) fn request_delete(&mut self, file: FileId) -> Effect {
        if !self.delete_available(file) {
            return Effect::None;
        }
        let Some((project, root, source)) = self.registered_file(file) else {
            return Effect::None;
        };
        let Some(alias_candidates) = self.workspace.file_alias_candidates(source) else {
            self.projects.delete_notice = Some((project.id(), Key::ProjectDeleteAliasLimit));
            return Effect::Changed;
        };
        let task = DeleteTask {
            loaded_roots: self.workspace.loaded_root_ids(),
            epoch: self.workspace.epoch(),
            file,
            request: DeleteRequest {
                expected: project.clone(),
                binding: root.binding(),
                source: source.clone(),
                protected: self.workspace.pending_sources(),
                alias_candidates,
            },
        };
        self.projects.delete_notice = None;
        self.projects.move_notice = None;
        if self.delete_has_pending(&task) {
            self.projects.delete_notice =
                Some((task.request.project(), Key::ProjectDeleteHasDraft));
            return Effect::Changed;
        }
        self.close_search();
        self.switcher = None;
        self.show_menu = false;
        self.projects.delete = DeleteState::Preparing(Box::new(task.clone()));
        self.projects
            .request(ProjectOperation::PrepareDelete(Box::new(task)))
    }

    pub(crate) fn delete_dialog_model(&self) -> Option<DeleteDialogModel> {
        let DeleteState::Confirming(pending) = &self.projects.delete else {
            return None;
        };
        let root = pending
            .task
            .request
            .expected
            .roots()
            .iter()
            .find(|r| r.id() == pending.task.request.binding.id())?;
        Some(DeleteDialogModel {
            path: display_path(pending.prepared.request().source.relative_path()),
            root: root.name().into(),
            confirm: Action::ResolveDelete(DeleteDecision::Trash),
            cancel: Action::ResolveDelete(DeleteDecision::Cancel),
        })
    }

    pub(crate) fn delete_uncertain_model(&self) -> Option<DeleteUncertainModel> {
        let DeleteState::Uncertain(uncertain) = &self.projects.delete else {
            return None;
        };
        Some(DeleteUncertainModel {
            original: display_path(&uncertain.original),
            trash_path: uncertain.trash_path.as_deref().map(display_path),
            close: Action::DismissDeleteUncertain,
        })
    }

    pub(in crate::presentation) fn dismiss_delete_uncertain(&mut self) -> Effect {
        if matches!(self.projects.delete, DeleteState::Uncertain(_)) {
            self.projects.delete = DeleteState::Idle;
            Effect::Changed
        } else {
            Effect::None
        }
    }

    pub(in crate::presentation) fn resolve_delete(&mut self, decision: DeleteDecision) -> Effect {
        if !matches!(self.projects.delete, DeleteState::Confirming(_)) {
            return Effect::None;
        }
        let DeleteState::Confirming(pending) = std::mem::take(&mut self.projects.delete) else {
            unreachable!()
        };
        if decision == DeleteDecision::Cancel {
            return Effect::Changed;
        }
        if self.project_busy() || !self.delete_task_current(&pending.task) {
            self.projects.delete_notice =
                Some((pending.task.request.project(), Key::ProjectDeleteChanged));
            return Effect::Changed;
        }
        if self.delete_has_pending(&pending.task)
            || self
                .workspace
                .pending_sources()
                .iter()
                .any(|source| !pending.task.request.protected.contains(source))
        {
            self.projects.delete_notice =
                Some((pending.task.request.project(), Key::ProjectDeleteHasDraft));
            return Effect::Changed;
        }
        self.projects.delete = DeleteState::Moving(pending.task.clone());
        self.projects.request(ProjectOperation::MoveToTrash {
            task: pending.task,
            prepared: pending.prepared,
        })
    }

    pub(super) fn complete_delete_prepare(
        &mut self,
        task: Box<DeleteTask>,
        result: Result<Box<PreparedDelete>, ProjectError>,
    ) -> Effect {
        let state = std::mem::take(&mut self.projects.delete);
        if !matches!(state, DeleteState::Preparing(expected) if expected == task)
            || !self.delete_task_current(&task)
        {
            return Effect::Changed;
        }
        let project = task.request.project();
        match result {
            Ok(prepared) if !self.delete_has_pending(&task) => {
                self.projects.delete = DeleteState::Confirming(PendingDelete { task, prepared })
            }
            Ok(_) => self.projects.delete_notice = Some((project, Key::ProjectDeleteHasDraft)),
            Err(error) => {
                self.notify_project_failure(NotificationSource::Files, error);
                if self
                    .workspace
                    .apply_root_failure(task.request.binding.id(), error)
                {
                    self.session_changed();
                }
                self.projects.delete_notice = Some((project, error_key(error)));
            }
        }
        Effect::Changed
    }

    pub(super) fn complete_delete(&mut self, update: DeleteUpdate) -> Effect {
        let state = std::mem::take(&mut self.projects.delete);
        if !matches!(state, DeleteState::Moving(expected) if expected == update.task) {
            return Effect::Changed;
        }
        let project = update.task.request.project();
        if self.workspace.epoch() != update.task.epoch
            || self.workspace.project_id() != Some(project)
        {
            return Effect::Changed;
        }
        if update.result.is_ok() {
            self.record_undo(update.receipt);
        } else if matches!(
            update.result,
            Err(DeleteFailure::Uncertain { .. } | DeleteFailure::Unknown)
        ) {
            self.undo_barrier();
        }
        let mut changed = false;
        if let Ok(aliases) = &update.result {
            self.workspace.remove_deleted_sources(aliases);
            self.workspace.refresh_imported_files(&update.aliases);
            changed = true;
        } else if matches!(
            update.result,
            Err(DeleteFailure::Uncertain { .. }
                | DeleteFailure::Unknown
                | DeleteFailure::Refused(ProjectError::DeleteChanged))
        ) {
            self.workspace.refresh_imported_files(&update.aliases);
            changed = true;
        }
        for (root, tree) in &update.trees {
            self.workspace
                .replace_root_snapshot(*root, tree.as_ref().map(Some).map_err(|e| *e));
            changed = true;
        }
        if changed {
            self.close_search();
            self.switcher = None;
            self.reveal_caret = None;
            self.session_changed();
        }
        match update.result {
            Ok(_) => {
                self.projects.delete_notice = Some((
                    project,
                    if update.scan_failed {
                        Key::ProjectDeleteScanFailed
                    } else {
                        Key::ProjectFileTrashed
                    },
                ))
            }
            Err(DeleteFailure::Refused(error)) => {
                self.notify_project_failure(NotificationSource::Files, error);
                if self
                    .workspace
                    .apply_root_failure(update.task.request.binding.id(), error)
                {
                    self.session_changed();
                }
                self.projects.delete_notice = Some((project, error_key(error)))
            }
            Err(DeleteFailure::Uncertain { trash_path }) => {
                self.notify_error(NotificationSource::Files, Key::ProjectDeleteUncertainTitle);
                self.note_uncertain(&update.task, Some(trash_path));
            }
            Err(DeleteFailure::Unknown) => {
                self.notify_error(NotificationSource::Files, Key::ProjectDeleteUncertainTitle);
                self.note_uncertain(&update.task, None);
            }
        }
        Effect::Changed
    }

    fn note_uncertain(&mut self, task: &DeleteTask, trash_path: Option<PathBuf>) {
        let Some(root) = task
            .request
            .expected
            .roots()
            .iter()
            .find(|root| root.id() == task.request.binding.id())
        else {
            return;
        };
        self.projects.delete = DeleteState::Uncertain(DeleteUncertain {
            original: root.path().join(task.request.source.relative_path()),
            trash_path,
        });
    }

    pub(super) fn delete_worker_failed(&mut self) -> bool {
        match std::mem::take(&mut self.projects.delete) {
            DeleteState::Preparing(task) => {
                self.projects.delete_notice = Some((task.request.project(), Key::ProjectIoError));
                true
            }
            DeleteState::Moving(task) => {
                self.undo_barrier();
                self.note_uncertain(&task, None);
                true
            }
            state => {
                self.projects.delete = state;
                false
            }
        }
    }

    pub(super) fn delete_notice(&self) -> Option<Key> {
        let (project, key) = self.projects.delete_notice?;
        (self.workspace.project_id() == Some(project)).then_some(key)
    }
}
