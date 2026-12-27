//! Рабочая, ограниченная LIFO-история подтверждённых действий. Не хранится
//! в сессии, не восстанавливает данные при Drop. Подтверждение и worker
//! оперируют одним receipt, отказ не перепрыгивает к более старому шагу.
use super::{path_display::display_path, *};
use crate::domain::{
    project_files::ProjectTree,
    projects::{
        ServerRootId, UndoChange, UndoFailure, UndoKind, UndoOutcome, UndoReceipt, UndoRequest,
    },
};
use crate::workspace::TreePanel;
use std::sync::Arc;

const MAX_UNDO: usize = 16;

#[derive(Clone, Debug)]
pub(super) struct UndoEntry {
    epoch: u64,
    receipt: Arc<UndoReceipt>,
}
#[derive(Clone, Debug)]
pub(super) enum UndoHistoryEntry {
    Single(UndoEntry),
    Group(super::batch::BatchReceipts),
}

impl UndoHistoryEntry {
    fn single(&self) -> Option<&UndoEntry> {
        match self {
            Self::Single(entry) => Some(entry),
            _ => None,
        }
    }

    fn count(&self) -> usize {
        match self {
            Self::Single(_) => 1,
            Self::Group(receipts) => receipts.0.len(),
        }
    }

    fn rebase(&mut self, update: &crate::domain::projects::UndoRebase) {
        match self {
            Self::Single(entry) => {
                if let Some(receipt) = Arc::get_mut(&mut entry.receipt) {
                    receipt.rebase(update);
                }
            }
            Self::Group(receipts) => {
                if let Some(receipts) = Arc::get_mut(&mut receipts.0) {
                    for receipt in receipts {
                        receipt.rebase(update);
                    }
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct UndoTask {
    pub(crate) loaded_roots: Vec<ServerRootId>,
    pub epoch: u64,
    pub receipt: Arc<UndoReceipt>,
    pub request: UndoRequest,
    pub(crate) panel: TreePanel,
}
impl PartialEq for UndoTask {
    fn eq(&self, other: &Self) -> bool {
        self.epoch == other.epoch
            && self.loaded_roots == other.loaded_roots
            && Arc::ptr_eq(&self.receipt, &other.receipt)
            && self.request == other.request
            && self.panel == other.panel
    }
}
impl Eq for UndoTask {}

pub struct UndoUpdate {
    pub task: Box<UndoTask>,
    pub result: Result<UndoOutcome, UndoFailure>,
    pub trees: Vec<(ServerRootId, Result<ProjectTree, ProjectError>)>,
    pub scan_failed: bool,
}
#[derive(Default)]
pub(super) enum UndoState {
    #[default]
    Idle,
    Confirming {
        entry: UndoEntry,
        panel: TreePanel,
        error: Option<Key>,
    },
    Running(Box<UndoTask>),
    Uncertain(Vec<String>),
}
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum UndoDecision {
    Confirm,
    Cancel,
    Forget,
}

pub struct UndoDialogModel {
    pub root: String,
    pub path: String,
    pub destination: Option<String>,
    pub body: Key,
    pub error: Option<Key>,
    pub confirm: Action,
    pub cancel: Action,
    pub forget: Option<Action>,
}
pub struct UndoUncertainModel {
    pub paths: Vec<String>,
    pub close: Action,
}

fn undo_error(error: ProjectError) -> Key {
    match error {
        ProjectError::DeleteChanged
        | ProjectError::MoveChanged
        | ProjectError::MoveInvalid
        | ProjectError::DeleteInvalidFile
        | ProjectError::RootBindingChanged
        | ProjectError::UndoChanged => Key::ProjectUndoChanged,
        ProjectError::MoveDestinationExists | ProjectError::UndoDestinationExists => {
            Key::ProjectUndoExists
        }
        ProjectError::MoveHasDraft | ProjectError::DeleteHasDraft | ProjectError::UndoHasDraft => {
            Key::ProjectUndoHasDraft
        }
        ProjectError::MoveDraftUnverifiable
        | ProjectError::DeleteDraftUnverifiable
        | ProjectError::UndoDraftUnverifiable => Key::ProjectUndoDraftUnverifiable,
        ProjectError::MoveUnavailable
        | ProjectError::DeleteTrashUnavailable
        | ProjectError::UndoUnavailable => Key::ProjectUndoUnavailable,
        other => error_key(other),
    }
}
impl Presentation {
    pub(super) fn record_undo(&mut self, receipt: Option<UndoReceipt>) {
        let Some(receipt) = receipt else {
            self.undo_barrier();
            return;
        };
        if self.workspace.project_id() != Some(receipt.project()) {
            self.undo_barrier();
            return;
        }
        self.push_undo(UndoHistoryEntry::Single(UndoEntry {
            epoch: self.workspace.epoch(),
            receipt: Arc::new(receipt),
        }));
    }

    fn push_undo(&mut self, entry: UndoHistoryEntry) {
        // Каждая запись удерживает физические доказательства. Ограничиваем
        // и число действий, и число receipt, не обрезая отдельную группу.
        const MAX_RECEIPTS: usize = 128;
        let history = &mut self.projects.undo_history;
        while !history.is_empty()
            && (history.len() >= MAX_UNDO
                || history.iter().map(UndoHistoryEntry::count).sum::<usize>() + entry.count()
                    > MAX_RECEIPTS)
        {
            history.remove(0);
        }
        if entry.count() <= MAX_RECEIPTS {
            history.push(entry);
        }
    }

    pub(super) fn record_group_undo(&mut self, receipts: Vec<UndoReceipt>) {
        if receipts.is_empty()
            || receipts
                .iter()
                .any(|receipt| Some(receipt.project()) != self.workspace.project_id())
        {
            self.undo_barrier();
            return;
        }
        self.push_undo(UndoHistoryEntry::Group(super::batch::BatchReceipts(
            Arc::new(receipts),
        )));
    }

    pub(super) fn group_undo_top(&self) -> Option<super::batch::BatchReceipts> {
        match self.projects.undo_history.last()? {
            UndoHistoryEntry::Group(receipts) => Some(receipts.clone()),
            UndoHistoryEntry::Single(_) => None,
        }
    }

    pub(super) fn forget_group_undo(&mut self, expected: &super::batch::BatchReceipts) -> bool {
        if self.group_undo_top().as_ref() != Some(expected) {
            return false;
        }
        self.projects.undo_history.pop();
        true
    }

    pub(super) fn finish_group_undo(
        &mut self,
        count: usize,
        rebases: &[crate::domain::projects::UndoRebase],
    ) {
        let Some(UndoHistoryEntry::Group(receipts)) = self.projects.undo_history.last_mut() else {
            self.undo_barrier();
            return;
        };
        let Some(receipts) = Arc::get_mut(&mut receipts.0) else {
            self.undo_barrier();
            return;
        };
        if count > receipts.len() {
            self.undo_barrier();
            return;
        }
        receipts.truncate(receipts.len() - count);
        if receipts.is_empty() {
            self.projects.undo_history.pop();
        }
        for rebase in rebases {
            for entry in &mut self.projects.undo_history {
                entry.rebase(rebase);
            }
        }
    }

    pub(super) fn undo_barrier(&mut self) {
        self.projects.undo_history.clear();
    }
    pub(in crate::presentation) fn undo_active(&self) -> bool {
        !matches!(self.projects.undo, UndoState::Idle)
    }
    pub(super) fn undo_running(&self) -> bool {
        matches!(self.projects.undo, UndoState::Running(_))
    }
    pub fn undo_progress(&self) -> Option<Key> {
        self.undo_running().then_some(Key::ProjectUndoRunning)
    }
    fn undo_entry_current(&self, entry: &UndoEntry) -> bool {
        entry.epoch == self.workspace.epoch()
            && self.workspace.project_id() == Some(entry.receipt.project())
            && self.projects.undo_history.last().is_some_and(|top| {
                top.single()
                    .is_some_and(|top| Arc::ptr_eq(&top.receipt, &entry.receipt))
            })
            && self
                .projects
                .active_project()
                .is_some_and(|p| p.check_catalog_snapshot(entry.receipt.expected()).is_ok())
    }
    pub(in crate::presentation) fn request_undo(&mut self) -> Effect {
        if !self.file_keyboard_focus() || !self.root_actions_available() {
            return Effect::None;
        }
        self.projects.move_notice = None;
        self.projects.delete_notice = None;
        let Some(entry) = self.projects.undo_history.last().cloned() else {
            self.projects.notice = Some(Key::ProjectUndoEmpty);
            return Effect::Changed;
        };
        let entry = match entry {
            UndoHistoryEntry::Single(entry) => entry,
            UndoHistoryEntry::Group(receipts) => return self.request_group_undo(receipts),
        };
        let error = (!self.undo_entry_current(&entry)).then_some(Key::ProjectUndoChanged);
        self.close_search();
        self.switcher = None;
        self.show_menu = false;
        let panel = self.tree_operation_panel();
        self.projects.undo = UndoState::Confirming {
            entry,
            panel,
            error,
        };
        Effect::Changed
    }

    pub fn undo_dialog_model(&self) -> Option<UndoDialogModel> {
        let UndoState::Confirming { entry, error, .. } = &self.projects.undo else {
            return None;
        };
        let receipt = &entry.receipt;
        let root = receipt
            .expected()
            .roots()
            .iter()
            .find(|r| r.id() == receipt.binding().id())?;
        let body = match receipt.kind() {
            UndoKind::Copy => Key::ProjectUndoCopyBody,
            UndoKind::Create => Key::ProjectUndoCreateBody,
            UndoKind::Move => Key::ProjectUndoMoveBody,
            UndoKind::Delete => Key::ProjectUndoDeleteBody,
        };
        Some(UndoDialogModel {
            root: root.name().into(),
            path: display_path(receipt.file().relative_path()),
            destination: receipt
                .original()
                .map(|file| display_path(file.relative_path())),
            body,
            error: *error,
            confirm: Action::ResolveUndo(UndoDecision::Confirm),
            cancel: Action::ResolveUndo(UndoDecision::Cancel),
            forget: error
                .is_some()
                .then_some(Action::ResolveUndo(UndoDecision::Forget)),
        })
    }

    pub(in crate::presentation) fn resolve_undo(&mut self, decision: UndoDecision) -> Effect {
        if !matches!(self.projects.undo, UndoState::Confirming { .. }) {
            return Effect::None;
        }
        let UndoState::Confirming {
            entry,
            panel,
            error,
        } = std::mem::take(&mut self.projects.undo)
        else {
            unreachable!()
        };
        match decision {
            UndoDecision::Cancel => return Effect::Changed,
            UndoDecision::Forget if error.is_some() => {
                if self.projects.undo_history.last().is_some_and(|top| {
                    top.single()
                        .is_some_and(|top| Arc::ptr_eq(&top.receipt, &entry.receipt))
                }) {
                    self.projects.undo_history.pop();
                }
                self.projects.notice = Some(Key::ProjectUndoForgotten);
                return Effect::Changed;
            }
            UndoDecision::Forget => {
                self.projects.undo = UndoState::Confirming {
                    entry,
                    panel,
                    error,
                };
                return Effect::None;
            }
            UndoDecision::Confirm => {}
        }
        if self.project_busy() || !self.undo_entry_current(&entry) {
            self.projects.undo = UndoState::Confirming {
                entry,
                panel,
                error: Some(Key::ProjectUndoChanged),
            };
            return Effect::Changed;
        }
        let Some(alias_candidates) = self
            .workspace
            .file_alias_candidates_for(entry.receipt.file(), entry.receipt.original())
        else {
            self.projects.undo = UndoState::Confirming {
                entry,
                panel,
                error: Some(Key::ProjectDeleteAliasLimit),
            };
            return Effect::Changed;
        };
        let task = Box::new(UndoTask {
            loaded_roots: self.workspace.loaded_root_ids(),
            epoch: entry.epoch,
            receipt: entry.receipt,
            panel,
            request: UndoRequest {
                protected: self.workspace.pending_sources(),
                alias_candidates,
            },
        });
        self.projects.undo = UndoState::Running(task.clone());
        self.projects.request(ProjectOperation::UndoFile(task))
    }

    pub fn undo_uncertain_model(&self) -> Option<UndoUncertainModel> {
        let UndoState::Uncertain(paths) = &self.projects.undo else {
            return None;
        };
        Some(UndoUncertainModel {
            paths: paths.clone(),
            close: Action::DismissUndoUncertain,
        })
    }
    pub(in crate::presentation) fn dismiss_undo_uncertain(&mut self) -> Effect {
        if matches!(self.projects.undo, UndoState::Uncertain(_)) {
            self.projects.undo = UndoState::Idle;
            Effect::Changed
        } else {
            Effect::None
        }
    }
    fn undo_uncertain(&mut self, task: &UndoTask, additional: Option<PathBuf>) {
        self.undo_barrier();
        let mut paths = task.receipt.diagnostic_paths();
        if let Some(path) = additional
            && !paths.contains(&path)
        {
            paths.push(path);
        }
        self.projects.undo =
            UndoState::Uncertain(paths.iter().map(|path| display_path(path)).collect());
    }

    pub(super) fn complete_undo(&mut self, update: UndoUpdate) -> Effect {
        let state = std::mem::take(&mut self.projects.undo);
        if !matches!(state, UndoState::Running(expected) if expected == update.task)
            || update.task.epoch != self.workspace.epoch()
            || self.workspace.project_id() != Some(update.task.receipt.project())
        {
            self.undo_barrier();
            return Effect::Changed;
        }

        match update.result {
            Ok(outcome) => {
                if self.projects.undo_history.last().is_some_and(|entry| {
                    entry
                        .single()
                        .is_some_and(|entry| Arc::ptr_eq(&entry.receipt, &update.task.receipt))
                }) {
                    self.projects.undo_history.pop();
                    if let Some(rebase) = outcome.rebase {
                        for entry in &mut self.projects.undo_history {
                            entry.rebase(&rebase);
                        }
                    }
                } else {
                    self.undo_barrier();
                }

                let mut scan_failed = update.scan_failed;
                match outcome.change {
                    UndoChange::Moved {
                        destination,
                        aliases,
                    } => {
                        scan_failed |= !self.workspace.apply_moved_file(
                            &destination,
                            &aliases,
                            &update.trees,
                            update.task.panel,
                        );
                    }
                    UndoChange::MovedDirectory {
                        destination,
                        aliases,
                        prefixes,
                    } => {
                        let invalidated: Vec<_> = aliases
                            .source_aliases
                            .into_iter()
                            .chain(aliases.destination_aliases)
                            .collect();
                        scan_failed |= !self.workspace.apply_batch_prefixes(
                            &prefixes,
                            &invalidated,
                            &[destination],
                            &update.trees,
                            update.task.panel,
                            true,
                        );
                    }
                    UndoChange::Removed(aliases) => {
                        self.workspace.remove_deleted_sources(&aliases);
                        for (root, tree) in &update.trees {
                            self.workspace.replace_root_snapshot(
                                *root,
                                tree.as_ref().map(Some).map_err(|e| *e),
                            );
                        }
                    }
                    UndoChange::Restored { file, aliases } => {
                        self.workspace.remove_deleted_sources(&aliases);
                        for (root, tree) in &update.trees {
                            self.workspace.replace_root_snapshot(
                                *root,
                                tree.as_ref().map(Some).map_err(|e| *e),
                            );
                        }
                        let id = self.workspace.file_ids().iter().copied().find(|&id| {
                            self.workspace.file(id).and_then(|m| m.source.as_ref()) == Some(&file)
                        });
                        if let Some(id) = id {
                            self.workspace
                                .reveal_tree_file(&file, id, update.task.panel);
                        } else {
                            scan_failed = true;
                        }
                    }
                }
                self.close_search();
                self.switcher = None;
                self.reveal_caret = None;
                self.projects.notice = Some(if scan_failed {
                    Key::ProjectUndoScanFailed
                } else {
                    Key::ProjectUndoDone
                });
                self.session_changed();
            }
            Err(UndoFailure::Refused(error)) => {
                self.notify_project_failure(NotificationSource::Files, error);
                let mut changed = self
                    .workspace
                    .apply_root_failure(update.task.receipt.binding().id(), error);
                if !update.trees.is_empty() || update.scan_failed {
                    self.workspace
                        .refresh_imported_files(update.task.receipt.affected());
                    for (root, tree) in &update.trees {
                        self.workspace
                            .replace_root_snapshot(*root, tree.as_ref().map(Some).map_err(|e| *e));
                    }
                    changed = true;
                }
                if changed {
                    self.close_search();
                    self.session_changed();
                }
                self.projects.undo = UndoState::Confirming {
                    entry: UndoEntry {
                        epoch: update.task.epoch,
                        receipt: update.task.receipt.clone(),
                    },
                    panel: update.task.panel,
                    error: Some(undo_error(error)),
                };
            }
            Err(UndoFailure::Uncertain { additional }) => {
                self.notify_error(NotificationSource::Files, Key::ProjectUndoUncertainTitle);
                for root in update.task.receipt.expected().roots() {
                    self.workspace.refresh_import_root(root.id());
                }
                for (root, tree) in &update.trees {
                    self.workspace
                        .replace_root_snapshot(*root, tree.as_ref().map(Some).map_err(|e| *e));
                }
                self.close_search();
                self.session_changed();
                self.undo_uncertain(&update.task, additional);
            }
        }
        Effect::Changed
    }

    pub(super) fn undo_worker_failed(&mut self) -> bool {
        match std::mem::take(&mut self.projects.undo) {
            UndoState::Running(task) => {
                for root in task.receipt.expected().roots() {
                    self.workspace.refresh_import_root(root.id());
                }
                self.close_search();
                self.session_changed();
                self.undo_uncertain(&task, None);
                true
            }
            state => {
                self.projects.undo = state;
                false
            }
        }
    }
}
