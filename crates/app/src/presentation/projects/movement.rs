//! Типизированное намерение из жеста; подготовка и подтверждение отделены
//! от UI hit-test и фактического Linux rename.
use std::path::PathBuf;

use super::{path_display::display_path, *};
use crate::domain::{
    project_files::ProjectTree,
    projects::{
        MoveFailure, MoveRequest, MovedFile, PreparedMove, ProjectError, ProjectFileId,
        ServerRootId,
    },
};
use crate::workspace::{FolderId, TreePanel};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TreeMoveSeed {
    pub epoch: u64,
    pub root: ServerRootId,
    pub revision: u64,
    pub file: FileId,
    pub panel: TreePanel,
}
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TreeMoveIntent {
    pub seed: TreeMoveSeed,
    pub folder: Option<FolderId>,
}
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MoveDecision {
    Move,
    Cancel,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MoveTask {
    pub(crate) loaded_roots: Vec<ServerRootId>,
    pub request: MoveRequest,
    pub seed: TreeMoveSeed,
    pub folder: Option<FolderId>,
}
pub struct MoveUpdate {
    pub(crate) receipt: Option<crate::domain::projects::UndoReceipt>,
    pub task: Box<MoveTask>,
    pub result: Result<MovedFile, MoveFailure>,
    pub prepared_aliases: MovedFile,
    pub trees: Vec<(ServerRootId, Result<ProjectTree, ProjectError>)>,
    pub scan_failed: bool,
}
pub(super) struct PendingMove {
    task: Box<MoveTask>,
    prepared: Box<PreparedMove>,
}
#[derive(Default)]
pub(super) enum MoveState {
    #[default]
    Idle,
    Preparing(Box<MoveTask>),
    Confirming(PendingMove),
    Moving(Box<MoveTask>),
    Uncertain {
        source: PathBuf,
        destination: PathBuf,
    },
}
pub struct MoveDialogModel {
    pub source: String,
    pub destination: String,
    pub confirm: Action,
    pub cancel: Action,
}
pub struct MoveUncertainModel {
    pub source: String,
    pub destination: String,
    pub close: Action,
}

impl Presentation {
    pub(in crate::presentation) fn move_active(&self) -> bool {
        !matches!(self.projects.movement, MoveState::Idle)
    }
    pub fn file_mutation_running(&self) -> bool {
        self.batch_running()
            || self.delete_moving()
            || self.naming_running()
            || self.undo_running()
            || self.paste_running()
            || matches!(self.projects.movement, MoveState::Moving(_))
    }
    pub fn move_progress(&self) -> Option<Key> {
        match self.projects.movement {
            MoveState::Preparing(_) => Some(Key::ProjectMoveChecking),
            MoveState::Moving(_) => Some(Key::ProjectMoveMoving),
            _ => None,
        }
    }

    pub fn tree_move_seed(&self, file: FileId) -> Option<TreeMoveSeed> {
        self.tree_move_seed_in(TreePanel::Files, file)
    }

    pub fn tree_move_seed_in(&self, panel: TreePanel, file: FileId) -> Option<TreeMoveSeed> {
        if !cfg!(any(target_os = "linux", windows))
            || !self.root_actions_available()
            || self.search.is_some()
            || self.switcher.is_some()
            || self.show_menu
        {
            return None;
        }
        let (_, root, source) = self.registered_file(file)?;
        if self.workspace.active_root() != Some(root.id())
            || (panel == TreePanel::Plugins
                && (!self.tree_panel_visible(panel)
                    || !source.relative_path().starts_with("plugins")
                    || source.relative_path().components().count() < 3))
            || source
                .relative_path()
                .components()
                .any(|c| c.as_os_str() == ".msstudio")
        {
            return None;
        }
        Some(TreeMoveSeed {
            epoch: self.workspace.epoch(),
            root: root.id(),
            revision: root.binding().revision(),
            file,
            panel,
        })
    }

    fn move_destination(
        &self,
        seed: TreeMoveSeed,
        folder: Option<FolderId>,
    ) -> Option<ProjectFileId> {
        let (_, root, source) = self.registered_file(seed.file)?;
        if self.workspace.epoch() != seed.epoch
            || self.workspace.active_root() != Some(seed.root)
            || root.id() != seed.root
            || root.binding().revision() != seed.revision
        {
            return None;
        }
        let parent = match folder {
            Some(id) => self.workspace.folder_path(seed.root, id)?,
            None => PathBuf::new(),
        };
        if seed.panel == TreePanel::Plugins && !parent.starts_with("plugins") {
            return None;
        }
        let destination =
            ProjectFileId::new(seed.root, parent.join(source.relative_path().file_name()?));
        (destination != *source
            && !destination
                .relative_path()
                .components()
                .any(|c| c.as_os_str() == ".msstudio"))
        .then_some(destination)
    }

    pub fn tree_move_target_valid(&self, intent: TreeMoveIntent) -> bool {
        self.tree_move_seed_in(intent.seed.panel, intent.seed.file) == Some(intent.seed)
            && self.move_destination(intent.seed, intent.folder).is_some()
    }

    fn move_task_current(&self, task: &MoveTask) -> bool {
        let Some((project, root, source)) = self.registered_file(task.seed.file) else {
            return false;
        };
        root.binding() == task.request.binding
            && source == &task.request.source
            && project
                .check_catalog_snapshot(&task.request.expected)
                .is_ok()
            && self.move_destination(task.seed, task.folder).as_ref()
                == Some(&task.request.destination)
    }
    fn move_has_pending(&self, task: &MoveTask) -> bool {
        [&task.request.source, &task.request.destination]
            .into_iter()
            .any(|file| {
                task.request
                    .expected
                    .file_aliases(file)
                    .map_or(true, |aliases| {
                        self.workspace.sources_have_pending_data(&aliases)
                    })
            })
    }

    pub(in crate::presentation) fn request_move(&mut self, intent: TreeMoveIntent) -> Effect {
        if !self.tree_move_target_valid(intent) {
            return Effect::None;
        }
        let Some(destination) = self.move_destination(intent.seed, intent.folder) else {
            return Effect::None;
        };
        let Some((project, root, source)) = self.registered_file(intent.seed.file) else {
            return Effect::None;
        };
        let Some(alias_candidates) = self.workspace.file_alias_candidates(source) else {
            self.projects.move_notice = Some((project.id(), Key::ProjectDeleteAliasLimit));
            return Effect::Changed;
        };
        let task = MoveTask {
            loaded_roots: self.workspace.loaded_root_ids(),
            seed: intent.seed,
            folder: intent.folder,
            request: MoveRequest {
                expected: project.clone(),
                binding: root.binding(),
                source: source.clone(),
                destination,
                protected: self.workspace.pending_sources(),
                alias_candidates,
            },
        };
        self.projects.move_notice = None;
        self.projects.delete_notice = None;
        if self.move_has_pending(&task) {
            self.projects.move_notice = Some((task.request.project(), Key::ProjectMoveHasDraft));
            return Effect::Changed;
        }
        self.close_search();
        self.switcher = None;
        self.show_menu = false;
        self.projects.movement = MoveState::Preparing(Box::new(task.clone()));
        self.projects
            .request(ProjectOperation::PrepareMove(Box::new(task)))
    }

    pub fn move_dialog_model(&self) -> Option<MoveDialogModel> {
        let MoveState::Confirming(pending) = &self.projects.movement else {
            return None;
        };
        let request = pending.prepared.request();
        Some(MoveDialogModel {
            source: display_path(request.source.relative_path()),
            destination: display_path(request.destination.relative_path()),
            confirm: Action::ResolveMove(MoveDecision::Move),
            cancel: Action::ResolveMove(MoveDecision::Cancel),
        })
    }
    pub fn move_uncertain_model(&self) -> Option<MoveUncertainModel> {
        let MoveState::Uncertain {
            source,
            destination,
        } = &self.projects.movement
        else {
            return None;
        };
        Some(MoveUncertainModel {
            source: display_path(source),
            destination: display_path(destination),
            close: Action::DismissMoveUncertain,
        })
    }

    pub(in crate::presentation) fn resolve_move(&mut self, decision: MoveDecision) -> Effect {
        if !matches!(self.projects.movement, MoveState::Confirming(_)) {
            return Effect::None;
        }
        let MoveState::Confirming(pending) = std::mem::take(&mut self.projects.movement) else {
            unreachable!()
        };
        if decision == MoveDecision::Cancel {
            return Effect::Changed;
        }
        let project = pending.task.request.project();
        if self.project_busy() || !self.move_task_current(&pending.task) {
            self.projects.move_notice = Some((project, Key::ProjectMoveChanged));
            return Effect::Changed;
        }
        if self.move_has_pending(&pending.task)
            || self
                .workspace
                .pending_sources()
                .iter()
                .any(|file| !pending.task.request.protected.contains(file))
        {
            self.projects.move_notice = Some((project, Key::ProjectMoveHasDraft));
            return Effect::Changed;
        }
        self.projects.movement = MoveState::Moving(pending.task.clone());
        self.projects.request(ProjectOperation::MoveFile {
            task: pending.task,
            prepared: pending.prepared,
        })
    }
    pub(in crate::presentation) fn dismiss_move_uncertain(&mut self) -> Effect {
        if matches!(self.projects.movement, MoveState::Uncertain { .. }) {
            self.projects.movement = MoveState::Idle;
            Effect::Changed
        } else {
            Effect::None
        }
    }
    pub(super) fn complete_move_prepare(
        &mut self,
        task: Box<MoveTask>,
        result: Result<Box<PreparedMove>, ProjectError>,
    ) -> Effect {
        let state = std::mem::take(&mut self.projects.movement);
        if !matches!(state, MoveState::Preparing(expected) if expected == task)
            || !self.move_task_current(&task)
        {
            return Effect::Changed;
        }
        let project = task.request.project();
        match result {
            Ok(prepared) if !self.move_has_pending(&task) => {
                self.projects.movement = MoveState::Confirming(PendingMove { task, prepared })
            }
            Ok(_) => self.projects.move_notice = Some((project, Key::ProjectMoveHasDraft)),
            Err(error) => {
                self.notify_project_failure(NotificationSource::Files, error);
                if self.workspace.apply_root_failure(task.seed.root, error) {
                    self.session_changed();
                }
                self.projects.move_notice = Some((project, error_key(error)));
            }
        }
        Effect::Changed
    }

    pub(super) fn complete_move(&mut self, update: MoveUpdate) -> Effect {
        let state = std::mem::take(&mut self.projects.movement);
        if !matches!(state, MoveState::Moving(expected) if expected == update.task)
            || self.workspace.epoch() != update.task.seed.epoch
            || self.workspace.project_id() != Some(update.task.request.project())
        {
            return Effect::Changed;
        }

        if update.result.is_ok() {
            self.record_undo(update.receipt);
        } else if matches!(update.result, Err(MoveFailure::Uncertain)) {
            self.undo_barrier();
        }
        let project = update.task.request.project();
        let mut scan_failed = update.scan_failed;
        let mut refreshed = update.prepared_aliases.source_aliases.clone();
        refreshed.extend(update.prepared_aliases.destination_aliases.iter().cloned());
        if let Ok(aliases) = &update.result {
            scan_failed |= !self.workspace.apply_moved_file(
                &update.task.request.destination,
                aliases,
                &update.trees,
                update.task.seed.panel,
            );
            self.workspace.refresh_imported_files(&refreshed);
        } else if matches!(
            update.result,
            Err(MoveFailure::Uncertain
                | MoveFailure::Refused(
                    ProjectError::MoveChanged | ProjectError::MoveDestinationExists
                ))
        ) {
            // Неподтверждённое имя: не называем его перемещённой вкладкой.
            self.workspace.refresh_imported_files(&refreshed);
            for (root, tree) in &update.trees {
                self.workspace
                    .replace_root_snapshot(*root, tree.as_ref().map(Some).map_err(|e| *e));
            }
        }
        self.close_search();
        self.switcher = None;
        self.reveal_caret = None;
        self.session_changed();
        match update.result {
            Ok(_) => {
                self.projects.move_notice = Some((
                    project,
                    if scan_failed {
                        Key::ProjectMoveScanFailed
                    } else {
                        Key::ProjectFileMoved
                    },
                ))
            }
            Err(MoveFailure::Refused(error)) => {
                self.notify_project_failure(NotificationSource::Files, error);
                if self
                    .workspace
                    .apply_root_failure(update.task.seed.root, error)
                {
                    self.session_changed();
                }
                self.projects.move_notice = Some((project, error_key(error)))
            }
            Err(MoveFailure::Uncertain) => {
                self.notify_error(NotificationSource::Files, Key::ProjectMoveUncertainTitle);
                self.note_move_uncertain(&update.task);
            }
        }
        Effect::Changed
    }

    fn note_move_uncertain(&mut self, task: &MoveTask) {
        let Some(root) = task
            .request
            .expected
            .roots()
            .iter()
            .find(|r| r.id() == task.request.binding.id())
            .map(|r| r.path())
        else {
            return;
        };
        self.projects.movement = MoveState::Uncertain {
            source: root.join(task.request.source.relative_path()),
            destination: root.join(task.request.destination.relative_path()),
        };
    }
    pub(super) fn move_worker_failed(&mut self) -> bool {
        match std::mem::take(&mut self.projects.movement) {
            MoveState::Preparing(task) => {
                self.projects.move_notice = Some((task.request.project(), Key::ProjectIoError));
                true
            }
            MoveState::Moving(task) => {
                self.undo_barrier();
                let roots: Vec<_> = task
                    .request
                    .expected
                    .roots()
                    .iter()
                    .map(|r| r.id())
                    .collect();
                for root in roots {
                    self.workspace.refresh_import_root(root);
                }
                self.close_search();
                self.session_changed();
                self.note_move_uncertain(&task);
                true
            }
            state => {
                self.projects.movement = state;
                false
            }
        }
    }
    pub(super) fn move_notice(&self) -> Option<Key> {
        let (project, key) = self.projects.move_notice?;
        (self.workspace.project_id() == Some(project)).then_some(key)
    }
}
