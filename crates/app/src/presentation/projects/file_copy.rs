//! Внутренний буфер файлов проекта, отдельно от системного текстового.
use super::*;
use crate::domain::{
    project_files::ProjectTree,
    projects::{
        CopiedFile, CopyRequest, PasteRequest, PreparedCopy, Project, ProjectError, ServerRootId,
    },
};
use crate::workspace::{TreeId, TreePanel};
use std::{path::PathBuf, sync::Arc};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CopyTask {
    pub epoch: u64,
    pub request: CopyRequest,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PasteTask {
    pub(crate) loaded_roots: Vec<ServerRootId>,
    pub epoch: u64,
    pub request: PasteRequest,
    pub(crate) panel: TreePanel,
}
pub struct PasteUpdate {
    pub(crate) receipt: Option<crate::domain::projects::UndoReceipt>,
    pub task: Box<PasteTask>,
    pub result: Result<CopiedFile, ProjectError>,
    pub trees: Vec<(ServerRootId, Result<ProjectTree, ProjectError>)>,
    pub scan_failed: bool,
}
pub(super) enum CopyPending {
    Preparing(Box<CopyTask>),
    Pasting(Box<PasteTask>),
}

impl Presentation {
    fn clipboard_current(&self) -> Option<&Arc<PreparedCopy>> {
        let (epoch, prepared) = self.projects.file_clipboard.as_ref()?;
        let project = self.projects.active_project()?;
        (*epoch == self.workspace.epoch()
            && self.workspace.project_id() == Some(prepared.project())
            && project
                .check_catalog_snapshot(&prepared.request().expected)
                .is_ok())
        .then_some(prepared)
    }
    pub fn file_tree_enabled(&self) -> bool {
        cfg!(any(target_os = "linux", windows))
            && self.workspace.project_id().is_some()
            && self.workspace.active_root().is_some_and(|root| {
                self.workspace
                    .root_health(root)
                    .is_some_and(|h| h.indexed())
            })
    }
    pub fn file_keyboard_focus(&self) -> bool {
        self.file_tree_enabled()
            && matches!(
                self.focus,
                FocusTarget::Panel(PanelId::Project | PanelId::Plugins)
            )
            && !self.project_is_modal()
            && self.search.is_none()
            && self.switcher.is_none()
            && !self.show_menu
    }
    pub fn tree_cut_action(&self) -> Option<Action> {
        if !self.file_keyboard_focus() {
            return None;
        }
        let panel = self.tree_operation_panel();
        let seed = self.tree_batch_seed(panel, self.focused_tree_node()?)?;
        Some(Action::PrepareTreeBatch(seed, BatchCommand::Cut))
    }

    pub fn tree_clipboard_actions(&self, copy: bool, paste: bool) -> Vec<Action> {
        let target = self.focused_tree_node();
        let panel = self.tree_operation_panel();
        let mut actions = Vec::new();
        if copy && let Some(target) = target {
            if let Some(seed) = self.tree_batch_seed(panel, target)
                && seed.group
            {
                actions.push(Action::PrepareTreeBatch(seed, BatchCommand::Copy));
            } else if let TreeId::File(file) = target {
                actions.push(Action::CopyTreeFile(file));
            }
        }
        if paste {
            if self.workspace.tree_selection_count(panel) > 1 {
                actions.push(Action::TreePasteAmbiguous);
                return actions;
            }
            match (self.focus, target) {
                (_, Some(target)) => actions.push(Action::PasteTreeFile(Some(target))),
                (FocusTarget::Panel(PanelId::Project), None) => {
                    actions.push(Action::PasteTreeFile(None))
                }
                (FocusTarget::Panel(PanelId::Plugins), None) => {
                    if let Some(folder) = self.plugin_root_folder() {
                        actions.push(Action::PasteTreeFile(Some(TreeId::Folder(folder))));
                    }
                }
                _ => {}
            }
        }
        actions
    }
    pub(super) fn paste_running(&self) -> bool {
        matches!(self.projects.copy_pending, Some(CopyPending::Pasting(_)))
    }

    pub(in crate::presentation) fn file_copy_available(&self, file: FileId) -> bool {
        cfg!(any(target_os = "linux", windows))
            && self.root_actions_available()
            && self.registered_file(file).is_some_and(|(_, root, _)| {
                self.workspace.active_root() == Some(root.id())
                    && self
                        .workspace
                        .root_health(root.id())
                        .is_some_and(|health| health.indexed())
            })
    }

    pub(super) fn destination(
        &self,
        target: Option<TreeId>,
    ) -> Option<(&Project, RootBinding, Option<PathBuf>)> {
        let root = self.workspace.active_root()?;
        if self
            .workspace
            .root_health(root)
            .is_none_or(|health| !health.indexed())
        {
            return None;
        }
        let project = self.projects.active_project()?;
        let binding = self.workspace.root_binding(root)?.clone();
        if project.check_binding(&binding).is_err() {
            return None;
        }
        let folder = match target {
            None => None,
            Some(TreeId::Folder(id)) => Some(self.workspace.folder_path(root, id)?),
            Some(TreeId::File(id)) => {
                let (_, actual_root, source) = self.registered_file(id)?;
                if actual_root.id() != root {
                    return None;
                }
                let parent = source.relative_path().parent()?;
                (!parent.as_os_str().is_empty()).then(|| parent.to_path_buf())
            }
        };
        Some((project, binding, folder))
    }

    pub(in crate::presentation) fn file_paste_available(&self, target: Option<TreeId>) -> bool {
        cfg!(any(target_os = "linux", windows))
            && self.root_actions_available()
            && (self.clipboard_current().is_some() || self.batch_clipboard_current().is_some())
            && self.destination(target).is_some()
    }

    pub(in crate::presentation) fn request_file_copy(&mut self, file: FileId) -> Effect {
        if !self.file_copy_available(file) {
            return Effect::None;
        }
        let Some((project, root, source)) = self.registered_file(file) else {
            return Effect::None;
        };
        let request = CopyRequest {
            expected: project.clone(),
            binding: root.binding(),
            source: source.clone(),
            protected: self.workspace.pending_sources(),
        };
        let pending = request
            .expected
            .file_aliases(&request.source)
            .map_or(true, |aliases| {
                self.workspace.sources_have_pending_data(&aliases)
            });
        self.projects.file_clipboard = None;
        self.clear_batch_clipboard();
        self.projects.delete_notice = None;
        self.projects.move_notice = None;
        if pending {
            self.projects.notice = Some(Key::ProjectCopyHasDraft);
            return Effect::Changed;
        }
        let task = Box::new(CopyTask {
            epoch: self.workspace.epoch(),
            request,
        });
        self.projects.copy_pending = Some(CopyPending::Preparing(task.clone()));
        self.projects.request(ProjectOperation::PrepareCopy(task))
    }

    pub(in crate::presentation) fn request_paste(&mut self, target: Option<TreeId>) -> Effect {
        if !self.root_actions_available() {
            return Effect::None;
        }
        if self.projects.batch_clipboard.is_some() {
            return self.request_batch_paste(target);
        }
        let Some(clipboard) = self.clipboard_current().cloned() else {
            if self.projects.file_clipboard.take().is_some() {
                self.projects.notice = Some(Key::ProjectCopyChanged);
                return Effect::Changed;
            }
            return Effect::None;
        };
        let Some((project, binding, folder)) = self.destination(target) else {
            return Effect::None;
        };
        let Some(alias_candidates) = self
            .workspace
            .file_alias_candidates(&clipboard.request().source)
        else {
            self.projects.notice = Some(Key::ProjectDeleteAliasLimit);
            return Effect::Changed;
        };
        let request = PasteRequest {
            expected: project.clone(),
            binding,
            folder,
            protected: self.workspace.pending_sources(),
            alias_candidates,
        };
        let task = Box::new(PasteTask {
            loaded_roots: self.workspace.loaded_root_ids(),
            epoch: self.workspace.epoch(),
            request,
            panel: self.tree_operation_panel(),
        });
        self.projects.delete_notice = None;
        self.projects.move_notice = None;
        self.close_search();
        self.switcher = None;
        self.show_menu = false;
        self.projects.copy_pending = Some(CopyPending::Pasting(task.clone()));
        self.projects
            .request(ProjectOperation::PasteFile { clipboard, task })
    }

    pub(super) fn complete_copy_prepare(
        &mut self,
        task: Box<CopyTask>,
        result: Result<Arc<PreparedCopy>, ProjectError>,
    ) -> Effect {
        if !matches!(self.projects.copy_pending.take(), Some(CopyPending::Preparing(expected)) if expected == task)
            || self.workspace.epoch() != task.epoch
            || self.workspace.project_id() != Some(task.request.expected.id())
        {
            return Effect::Changed;
        }
        match result {
            Ok(prepared) => {
                self.projects.file_clipboard = Some((task.epoch, prepared));
                self.projects.notice = Some(Key::ProjectCopyReady);
            }
            Err(error) => {
                self.notify_project_failure(NotificationSource::Files, error);
                if self
                    .workspace
                    .apply_root_failure(task.request.binding.id(), error)
                {
                    self.session_changed();
                }
                self.projects.notice = Some(error_key(error));
            }
        }
        Effect::Changed
    }

    pub(super) fn complete_paste(&mut self, update: PasteUpdate) -> Effect {
        if !matches!(self.projects.copy_pending.take(), Some(CopyPending::Pasting(expected)) if expected == update.task)
            || self.workspace.epoch() != update.task.epoch
            || self.workspace.project_id() != Some(update.task.request.expected.id())
        {
            return Effect::Changed;
        }
        if let Err(error) = &update.result {
            self.notify_project_failure(NotificationSource::Files, *error);
        }
        if update.result.is_ok() {
            self.record_undo(update.receipt);
        } else if matches!(update.result, Err(ProjectError::ImportRollbackFailed)) {
            self.undo_barrier();
        }
        let mut changed = false;
        match &update.result {
            Ok(copied) => {
                self.workspace.remove_deleted_sources(&copied.aliases);
                changed = true;
            }
            Err(ProjectError::ImportRollbackFailed) => {
                for root in update.task.request.expected.roots() {
                    self.workspace.refresh_import_root(root.id());
                }
                changed = true;
            }
            Err(ProjectError::CopyChanged | ProjectError::RootBindingChanged) => {
                self.projects.file_clipboard = None;
            }
            Err(error) => {
                changed |= self
                    .workspace
                    .apply_root_failure(update.task.request.binding.id(), *error);
            }
        }
        for (root, tree) in &update.trees {
            self.workspace
                .replace_root_snapshot(*root, tree.as_ref().map(Some).map_err(|e| *e));
            changed = true;
        }
        self.projects.notice = Some(match update.result {
            Ok(copied) => {
                let id = self.workspace.file_ids().iter().copied().find(|&id| {
                    self.workspace
                        .file(id)
                        .and_then(|meta| meta.source.as_ref())
                        == Some(&copied.destination)
                });
                if let Some(id) = id {
                    self.workspace
                        .reveal_tree_file(&copied.destination, id, update.task.panel);
                }
                if update.scan_failed || id.is_none() {
                    Key::ProjectImportScanFailed
                } else {
                    Key::ProjectCopyPasted
                }
            }
            Err(error) => error_key(error),
        });
        if changed {
            self.close_search();
            self.switcher = None;
            self.session_changed();
        }
        Effect::Changed
    }

    pub(super) fn copy_worker_failed(&mut self) -> bool {
        match self.projects.copy_pending.take() {
            Some(CopyPending::Preparing(_)) => {
                self.projects.notice = Some(Key::ProjectIoError);
                true
            }
            Some(CopyPending::Pasting(task)) => {
                self.undo_barrier();
                for root in task.request.expected.roots() {
                    self.workspace.refresh_import_root(root.id());
                }
                self.close_search();
                self.session_changed();
                self.projects.notice = Some(Key::ProjectImportRollbackFailed);
                true
            }
            None => false,
        }
    }
}
