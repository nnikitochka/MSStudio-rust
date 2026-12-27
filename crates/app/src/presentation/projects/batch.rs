//! Общая координация групповых файловых операций. UI передаёт ограниченное
//! намерение, worker проверяет и закрепляет настоящие записи до подтверждения.
use super::{path_display::display_path, *};
use crate::{
    domain::{
        project_files::ProjectTree,
        projects::{
            BatchError, BatchOutcome, BatchTarget, BatchUndoOutcome, EntryKind, EntryOperand,
            MAX_BATCH_ENTRIES, PrefixChange, PreparedEntries, PreparedTreeBatch, SelectionRequest,
            TreeChange, TreeOperation, UndoChange, UndoFailure, UndoReceipt, UndoRequest,
        },
    },
    workspace::{FolderId, TreeId, TreePanel},
};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TreeBatchSeed {
    pub panel: TreePanel,
    pub epoch: u64,
    pub revision: u64,
    /// Группа захватывается по выбранной строке; иначе одна строка.
    pub anchor: TreeId,
    pub group: bool,
    selection_revision: u32,
}

/// Однократная нормализация при начале жеста. Путь/identity остаются
/// внутри модели, UI держит ограниченный непрозрачный снимок.
#[derive(Debug)]
pub struct TreeBatchDragProof {
    seed: TreeBatchSeed,
    operands: Vec<EntryOperand>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TreeBatchIntent {
    pub seed: TreeBatchSeed,
    pub folder: Option<FolderId>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BatchCommand {
    Copy,
    Cut,
    Delete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BatchOwner {
    epoch: u64,
    pub panel: TreePanel,
    pub project: ProjectId,
    serial: u64,
}

#[derive(Clone, Debug)]
pub struct BatchReceipts(pub Arc<Vec<UndoReceipt>>);

impl PartialEq for BatchReceipts {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for BatchReceipts {}

#[derive(Debug, PartialEq)]
pub enum BatchInput {
    New(SelectionRequest, TreeOperation),
    Clipboard(Arc<PreparedEntries>),
}

#[derive(Debug, PartialEq)]
pub enum BatchWork {
    Clipboard {
        owner: BatchOwner,
        request: SelectionRequest,
        operation: TreeOperation,
    },
    Prepare {
        owner: BatchOwner,
        input: BatchInput,
        target: BatchTarget,
        protected: Vec<ProjectFileId>,
        aliases: Vec<ProjectFileId>,
    },
    Commit {
        owner: BatchOwner,
        prepared: Box<PreparedTreeBatch>,
        expected: Project,
        protected: Vec<ProjectFileId>,
        loaded_roots: Vec<ServerRootId>,
    },
    Undo {
        owner: BatchOwner,
        receipts: BatchReceipts,
        request: UndoRequest,
        loaded_roots: Vec<ServerRootId>,
    },
}

impl BatchWork {
    pub fn status(&self) -> Key {
        match self {
            Self::Clipboard { .. } | Self::Prepare { .. } => Key::ProjectBatchChecking,
            Self::Commit { .. } => Key::ProjectBatchRunning,
            Self::Undo { .. } => Key::ProjectUndoRunning,
        }
    }

    pub fn mutates_files(&self) -> bool {
        matches!(self, Self::Commit { .. } | Self::Undo { .. })
    }
}

type Trees = Vec<(ServerRootId, Result<ProjectTree, ProjectError>)>;

pub enum BatchCompletion {
    Clipboard(BatchOwner, Result<Arc<PreparedEntries>, ProjectError>),
    Prepared(BatchOwner, Result<Box<PreparedTreeBatch>, ProjectError>),
    Committed(BatchOwner, BatchOutcome, Trees, bool),
    Undone(BatchOwner, BatchUndoOutcome, Trees, bool),
}

pub(super) struct BatchClipboard {
    epoch: u64,
    prepared: Arc<PreparedEntries>,
    marks: HashSet<ProjectFileId>,
}

impl BatchClipboard {
    fn new(epoch: u64, prepared: Arc<PreparedEntries>) -> Self {
        let marks = if prepared.operation() == TreeOperation::Move {
            prepared
                .request()
                .sources
                .iter()
                .map(|operand| operand.id.clone())
                .collect()
        } else {
            HashSet::new()
        };
        Self {
            epoch,
            prepared,
            marks,
        }
    }
}

#[derive(Default)]
pub(super) enum BatchState {
    #[default]
    Idle,
    Preparing {
        owner: BatchOwner,
        capture_clipboard: bool,
        from_clipboard: bool,
    },
    Confirming {
        owner: BatchOwner,
        prepared: Box<PreparedTreeBatch>,
        clipboard: bool,
    },
    Committing {
        owner: BatchOwner,
        operation: TreeOperation,
        clipboard: bool,
        items: Vec<crate::domain::projects::BatchItem>,
        paths: Vec<String>,
    },
    UndoConfirming {
        owner: BatchOwner,
        receipts: BatchReceipts,
    },
    Undoing {
        owner: BatchOwner,
        paths: Vec<String>,
    },
    Result {
        title: Key,
        body: Key,
        paths: Vec<String>,
        forget: Option<BatchReceipts>,
    },
}

pub struct BatchDialogModel {
    pub title: Key,
    pub body: Key,
    pub paths: Vec<String>,
    pub confirm: Option<Key>,
    pub cancel: Key,
    pub destructive: bool,
    pub forget: Option<Key>,
}

impl Presentation {
    fn batch_owner(&mut self, panel: TreePanel) -> Option<BatchOwner> {
        self.projects.batch_serial = self.projects.batch_serial.wrapping_add(1);
        Some(BatchOwner {
            epoch: self.workspace.epoch(),
            panel,
            project: self.workspace.project_id()?,
            serial: self.projects.batch_serial,
        })
    }

    fn batch_owner_current(&self, owner: BatchOwner) -> bool {
        owner.epoch == self.workspace.epoch() && self.workspace.project_id() == Some(owner.project)
    }

    pub fn tree_batch_seed(&self, panel: TreePanel, anchor: TreeId) -> Option<TreeBatchSeed> {
        if !self.file_tree_enabled()
            || !self.root_actions_available()
            || !self.tree_panel_visible(panel)
        {
            return None;
        }
        let root = self.workspace.active_root()?;
        let (source, _) = self.workspace.tree_entry(anchor)?;
        if source.root_id() != root || !self.tree_selection_rows(panel).contains(&anchor) {
            return None;
        }
        let group = self.workspace.tree_selected(panel, anchor)
            && self.workspace.tree_selection_count(panel) > 1;
        Some(TreeBatchSeed {
            panel,
            anchor,
            epoch: self.workspace.epoch(),
            revision: self.workspace.root_binding(root)?.revision(),
            group,
            selection_revision: self.workspace.tree_selection_revision(panel),
        })
    }

    pub fn tree_batch_seed_current(&self, seed: TreeBatchSeed) -> bool {
        // Runtime ID якоря однозначно относится к корню в течение epoch;
        // хранить повторно root в каждом Copy Action не нужно.
        let Some((source, _)) = self.workspace.tree_entry(seed.anchor) else {
            return false;
        };
        let root = source.root_id();
        self.root_actions_available()
            && self.tree_panel_visible(seed.panel)
            && self.workspace.active_root() == Some(root)
            && self.workspace.epoch() == seed.epoch
            && self
                .workspace
                .root_binding(root)
                .is_some_and(|b| b.revision() == seed.revision)
            && (!seed.group
                || (self.workspace.tree_selected(seed.panel, seed.anchor)
                    && self.workspace.tree_selection_revision(seed.panel)
                        == seed.selection_revision))
    }

    pub fn tree_batch_drag_label(&self, seed: TreeBatchSeed, label: Arc<str>) -> Arc<str> {
        if seed.group {
            self.localization
                .text(Key::ProjectBatchSelectedCount)
                .replace(
                    "{count}",
                    &self.workspace.tree_selection_count(seed.panel).to_string(),
                )
                .into()
        } else {
            label
        }
    }

    pub fn tree_selection_group(&self, panel: TreePanel, anchor: TreeId) -> bool {
        self.workspace.tree_selected(panel, anchor)
            && self.workspace.tree_selection_count(panel) > 1
    }

    fn selected_operands(&self, seed: TreeBatchSeed) -> Result<Vec<EntryOperand>, Key> {
        if !self.tree_batch_seed_current(seed) {
            return Err(Key::ProjectBatchChanged);
        }
        let root = self
            .workspace
            .active_root()
            .ok_or(Key::ProjectBatchChanged)?;
        let visible = self.tree_selection_rows(seed.panel);
        let ids = if seed.group {
            let ids: Vec<_> = visible
                .iter()
                .copied()
                .filter(|id| self.workspace.tree_selected(seed.panel, *id))
                .collect();
            // При фильтрации нельзя выполнить незаметно только часть группы.
            if ids.len() != self.workspace.tree_selection_count(seed.panel) {
                return Err(Key::ProjectBatchHiddenSelection);
            }
            ids
        } else {
            if !visible.contains(&seed.anchor) {
                return Err(Key::ProjectBatchChanged);
            }
            vec![seed.anchor]
        };
        let mut entries = Vec::new();
        let mut directories = HashSet::new();
        for id in ids {
            let Some((path, kind)) = self.workspace.tree_entry(id) else {
                return Err(Key::ProjectBatchChanged);
            };
            if path.root_id() != root {
                return Err(Key::ProjectBatchChanged);
            }
            if kind == EntryKind::Directory {
                directories.insert(path.relative_path());
            }
            entries.push((path, kind));
        }
        let binding = self
            .workspace
            .root_binding(root)
            .ok_or(Key::ProjectBatchChanged)?;
        let mut operands = Vec::new();
        for (path, kind) in entries {
            if path
                .relative_path()
                .ancestors()
                .skip(1)
                .any(|parent| directories.contains(parent))
            {
                continue;
            }
            if operands.len() == MAX_BATCH_ENTRIES {
                return Err(Key::ProjectBatchLimit);
            }
            operands.push(EntryOperand {
                id: path.clone(),
                binding: binding.clone(),
                kind,
            });
        }
        if operands.is_empty() {
            Err(Key::ProjectBatchChanged)
        } else {
            Ok(operands)
        }
    }

    fn batch_request(
        &self,
        seed: TreeBatchSeed,
        operation: TreeOperation,
    ) -> Result<SelectionRequest, Key> {
        let sources = self.selected_operands(seed)?;
        if operation == TreeOperation::Copy
            && sources
                .iter()
                .any(|entry| entry.kind == EntryKind::Directory)
        {
            return Err(Key::ProjectBatchDirectoryCopy);
        }
        let expected = self
            .projects
            .active_project()
            .ok_or(Key::ProjectBatchChanged)?
            .clone();
        let alias_candidates = self
            .workspace
            .batch_alias_candidates(sources.iter().map(|entry| &entry.id))
            .ok_or(Key::ProjectBatchLimit)?;
        Ok(SelectionRequest {
            expected,
            sources,
            protected: self.workspace.pending_sources(),
            alias_candidates,
        })
    }

    fn batch_error(&mut self, key: Key) -> Effect {
        self.projects.notice = Some(key);
        self.notify_error(NotificationSource::Files, key);
        Effect::Changed
    }

    pub(super) fn batch_clipboard_current(&self) -> Option<&BatchClipboard> {
        let clipboard = self.projects.batch_clipboard.as_ref()?;
        let project = self.projects.active_project()?;
        (clipboard.epoch == self.workspace.epoch()
            && project
                .check_catalog_snapshot(&clipboard.prepared.request().expected)
                .is_ok())
        .then_some(clipboard)
    }

    pub fn tree_cut_mark(&self, node: TreeId) -> bool {
        self.batch_clipboard_current().is_some_and(|clipboard| {
            self.workspace
                .tree_entry(node)
                .is_some_and(|(path, _)| clipboard.marks.contains(path))
        })
    }

    pub fn has_tree_cut(&self) -> bool {
        self.batch_clipboard_current()
            .is_some_and(|clipboard| clipboard.prepared.operation() == TreeOperation::Move)
    }

    /// Явно изменённый путь не должен оставаться отметкой старого
    /// физического объекта после регистрации новой записи по тому же имени.
    pub(super) fn invalidate_batch_clipboard<'a>(
        &mut self,
        changed: impl IntoIterator<Item = &'a ProjectFileId>,
    ) {
        let affected = self
            .projects
            .batch_clipboard
            .as_ref()
            .is_some_and(|clipboard| {
                changed.into_iter().any(|prefix| {
                    clipboard.prepared.request().sources.iter().any(|entry| {
                        entry.id.root_id() == prefix.root_id()
                            && (entry.id.relative_path().starts_with(prefix.relative_path())
                                || (entry.kind == EntryKind::Directory
                                    && prefix
                                        .relative_path()
                                        .starts_with(entry.id.relative_path())))
                    })
                })
            });
        if affected {
            self.clear_batch_clipboard();
        }
    }

    pub(super) fn invalidate_batch_clipboard_for_completion(
        &mut self,
        completion: &ProjectCompletion,
    ) {
        use crate::domain::projects::{DeleteFailure, MoveFailure, NameChange, NameFailure};
        if self.projects.batch_clipboard.is_none() {
            return;
        }
        match completion {
            ProjectCompletion::Moved(update) => match &update.result {
                Ok(aliases) => self.invalidate_batch_clipboard(
                    aliases
                        .source_aliases
                        .iter()
                        .chain(&aliases.destination_aliases),
                ),
                Err(MoveFailure::Uncertain) => self.clear_batch_clipboard(),
                Err(MoveFailure::Refused(
                    ProjectError::MoveChanged | ProjectError::RootBindingChanged,
                )) => self.invalidate_batch_clipboard(
                    update
                        .prepared_aliases
                        .source_aliases
                        .iter()
                        .chain(&update.prepared_aliases.destination_aliases),
                ),
                _ => {}
            },
            ProjectCompletion::Deleted(update) => match &update.result {
                Ok(aliases) => self.invalidate_batch_clipboard(aliases),
                Err(DeleteFailure::Uncertain { .. } | DeleteFailure::Unknown) => {
                    self.clear_batch_clipboard()
                }
                Err(DeleteFailure::Refused(
                    ProjectError::DeleteChanged | ProjectError::RootBindingChanged,
                )) => self.invalidate_batch_clipboard(&update.aliases),
                _ => {}
            },
            ProjectCompletion::Named(update) => match &update.result {
                Ok(entry) => match &entry.change {
                    NameChange::RenamedFile(aliases) => self.invalidate_batch_clipboard(
                        aliases
                            .source_aliases
                            .iter()
                            .chain(&aliases.destination_aliases),
                    ),
                    NameChange::Prefixes(prefixes) => {
                        self.invalidate_batch_clipboard(prefixes.iter().flat_map(|prefix| {
                            prefix
                                .source
                                .iter()
                                .chain(std::iter::once(&prefix.destination))
                        }))
                    }
                },
                Err(NameFailure::Uncertain) => self.clear_batch_clipboard(),
                _ => {}
            },
            ProjectCompletion::Pasted(update) => match &update.result {
                Ok(copied) => self.invalidate_batch_clipboard(&copied.aliases),
                Err(ProjectError::ImportRollbackFailed) => self.clear_batch_clipboard(),
                _ => {}
            },
            ProjectCompletion::Undone(update) => match &update.result {
                Ok(outcome) => match &outcome.change {
                    UndoChange::Moved { aliases, .. }
                    | UndoChange::MovedDirectory { aliases, .. } => self
                        .invalidate_batch_clipboard(
                            aliases
                                .source_aliases
                                .iter()
                                .chain(&aliases.destination_aliases),
                        ),
                    UndoChange::Restored { aliases, .. } | UndoChange::Removed(aliases) => {
                        self.invalidate_batch_clipboard(aliases)
                    }
                },
                Err(UndoFailure::Uncertain { .. }) => self.clear_batch_clipboard(),
                _ => {}
            },
            ProjectCompletion::Imported {
                result: Ok(files), ..
            } => self.invalidate_batch_clipboard(files),
            ProjectCompletion::Imported {
                result: Err(ProjectError::ImportRollbackFailed),
                ..
            } => self.clear_batch_clipboard(),
            _ => {}
        }
    }

    pub(in crate::presentation) fn cancel_tree_cut(&mut self) -> Effect {
        if !self.has_tree_cut() {
            return Effect::None;
        }
        self.clear_batch_clipboard();
        self.projects.notice = None;
        Effect::Changed
    }

    pub(in crate::presentation) fn ambiguous_batch_paste(&mut self) -> Effect {
        self.batch_error(Key::ProjectBatchChooseDestination)
    }

    pub(super) fn clear_batch_clipboard(&mut self) {
        self.projects.batch_clipboard = None;
    }

    pub(in crate::presentation) fn request_tree_batch(
        &mut self,
        seed: TreeBatchSeed,
        command: BatchCommand,
    ) -> Effect {
        let operation = match command {
            BatchCommand::Copy => TreeOperation::Copy,
            BatchCommand::Cut => TreeOperation::Move,
            BatchCommand::Delete => TreeOperation::Trash,
        };
        let request = match self.batch_request(seed, operation) {
            Ok(request) => request,
            Err(key) => return self.batch_error(key),
        };
        let Some(owner) = self.batch_owner(seed.panel) else {
            return Effect::None;
        };
        if command == BatchCommand::Delete {
            let aliases = request.alias_candidates.clone();
            let protected = request.protected.clone();
            self.projects.batch = BatchState::Preparing {
                owner,
                capture_clipboard: false,
                from_clipboard: false,
            };
            self.projects
                .request(ProjectOperation::Batch(Box::new(BatchWork::Prepare {
                    owner,
                    input: BatchInput::New(request, operation),
                    target: BatchTarget::Trash,
                    protected,
                    aliases,
                })))
        } else {
            self.projects.file_clipboard = None;
            self.clear_batch_clipboard();
            self.projects.batch = BatchState::Preparing {
                owner,
                capture_clipboard: true,
                from_clipboard: false,
            };
            self.projects
                .request(ProjectOperation::Batch(Box::new(BatchWork::Clipboard {
                    owner,
                    request,
                    operation,
                })))
        }
    }

    pub fn tree_batch_drag_proof(&self, seed: TreeBatchSeed) -> Option<Arc<TreeBatchDragProof>> {
        Some(Arc::new(TreeBatchDragProof {
            seed,
            operands: self.selected_operands(seed).ok()?,
        }))
    }

    pub fn tree_batch_drag_target_valid(
        &self,
        proof: &TreeBatchDragProof,
        folder: Option<FolderId>,
    ) -> bool {
        self.batch_target_for_operands(proof.seed, &proof.operands, folder)
    }

    fn batch_target_for_operands(
        &self,
        seed: TreeBatchSeed,
        operands: &[EntryOperand],
        folder: Option<FolderId>,
    ) -> bool {
        if !self.tree_batch_seed_current(seed) {
            return false;
        }
        let Some(root) = self.workspace.active_root() else {
            return false;
        };
        let parent = match folder {
            Some(folder) => match self.workspace.folder_path(root, folder) {
                Some(path) => path,
                None => return false,
            },
            None if seed.panel == TreePanel::Files => PathBuf::new(),
            None => return false,
        };
        if seed.panel == TreePanel::Plugins && !parent.starts_with("plugins") {
            return false;
        }
        operands.iter().all(|operand| {
            let path = operand.id.relative_path();
            path.parent() != Some(parent.as_path())
                && (operand.kind != EntryKind::Directory || !parent.starts_with(path))
        })
    }

    pub fn tree_batch_target_valid(&self, intent: TreeBatchIntent) -> bool {
        self.selected_operands(intent.seed).is_ok_and(|operands| {
            self.batch_target_for_operands(intent.seed, &operands, intent.folder)
        })
    }

    pub(in crate::presentation) fn request_batch_move(
        &mut self,
        intent: TreeBatchIntent,
    ) -> Effect {
        let request = match self.batch_request(intent.seed, TreeOperation::Move) {
            Ok(request) => request,
            Err(key) => return self.batch_error(key),
        };
        if !self.batch_target_for_operands(intent.seed, &request.sources, intent.folder) {
            return self.batch_error(Key::ProjectBatchChanged);
        }
        let folder = intent.folder.and_then(|folder| {
            self.workspace
                .folder_path(request.sources[0].binding.id(), folder)
        });
        let binding = request.sources[0].binding.clone();
        let aliases = request.alias_candidates.clone();
        let protected = request.protected.clone();
        let Some(owner) = self.batch_owner(intent.seed.panel) else {
            return Effect::None;
        };
        self.projects.batch = BatchState::Preparing {
            owner,
            capture_clipboard: false,
            from_clipboard: false,
        };
        self.projects
            .request(ProjectOperation::Batch(Box::new(BatchWork::Prepare {
                owner,
                input: BatchInput::New(request, TreeOperation::Move),
                target: BatchTarget::Folder {
                    binding,
                    relative: folder,
                },
                protected,
                aliases,
            })))
    }

    pub(super) fn request_batch_paste(&mut self, target: Option<TreeId>) -> Effect {
        if !self.root_actions_available() {
            return Effect::None;
        }
        let Some(clipboard) = self.batch_clipboard_current() else {
            self.clear_batch_clipboard();
            return self.batch_error(Key::ProjectBatchChanged);
        };
        let prepared = clipboard.prepared.clone();
        let Some((_, binding, relative)) = self.destination(target) else {
            return self.batch_error(Key::ProjectBatchChanged);
        };
        if prepared.operation() == TreeOperation::Move
            && prepared
                .request()
                .sources
                .iter()
                .any(|source| source.binding.id() != binding.id())
        {
            return self.batch_error(Key::ProjectBatchSameRoot);
        }
        let panel = self.tree_operation_panel();
        if panel == TreePanel::Plugins
            && relative
                .as_ref()
                .is_none_or(|path| !path.starts_with("plugins"))
        {
            return self.batch_error(Key::ProjectBatchChanged);
        }
        let Some(aliases) = self
            .workspace
            .batch_alias_candidates(prepared.request().sources.iter().map(|entry| &entry.id))
        else {
            return self.batch_error(Key::ProjectBatchLimit);
        };
        let Some(owner) = self.batch_owner(panel) else {
            return Effect::None;
        };
        self.projects.batch = BatchState::Preparing {
            owner,
            capture_clipboard: false,
            from_clipboard: true,
        };
        self.projects
            .request(ProjectOperation::Batch(Box::new(BatchWork::Prepare {
                owner,
                input: BatchInput::Clipboard(prepared),
                target: BatchTarget::Folder { binding, relative },
                protected: self.workspace.pending_sources(),
                aliases,
            })))
    }

    pub(in crate::presentation) fn batch_active(&self) -> bool {
        !matches!(self.projects.batch, BatchState::Idle)
    }

    pub(super) fn batch_running(&self) -> bool {
        matches!(
            self.projects.batch,
            BatchState::Committing { .. } | BatchState::Undoing { .. }
        )
    }

    pub fn batch_progress(&self) -> Option<Key> {
        match self.projects.batch {
            BatchState::Preparing { .. } => Some(Key::ProjectBatchChecking),
            BatchState::Committing { .. } => Some(Key::ProjectBatchRunning),
            BatchState::Undoing { .. } => Some(Key::ProjectUndoRunning),
            _ => None,
        }
    }

    fn batch_display_path(&self, file: &ProjectFileId) -> String {
        let path = display_path(file.relative_path());
        self.projects
            .active_project()
            .and_then(|project| {
                project
                    .roots()
                    .iter()
                    .find(|root| root.id() == file.root_id())
            })
            .map_or(path.clone(), |root| format!("{}: {path}", root.name()))
    }

    fn batch_item_path(&self, item: &crate::domain::projects::BatchItem) -> String {
        let source = self.batch_display_path(&item.source.id);
        item.destination
            .as_ref()
            .map_or(source.clone(), |destination| {
                format!("{source} → {}", self.batch_display_path(destination))
            })
    }

    fn batch_receipt_path(&self, receipt: &UndoReceipt) -> String {
        let source = self.batch_display_path(receipt.file());
        receipt.original().map_or(source.clone(), |destination| {
            format!("{source} → {}", self.batch_display_path(destination))
        })
    }

    pub fn batch_dialog_model(&self) -> Option<BatchDialogModel> {
        let mut model = BatchDialogModel {
            title: Key::ProjectBatchTitle,
            body: Key::ProjectBatchExplain,
            paths: Vec::new(),
            confirm: Some(Key::ProjectBatchConfirm),
            cancel: Key::ProjectImportCancel,
            destructive: false,
            forget: None,
        };
        match &self.projects.batch {
            BatchState::Confirming { prepared, .. } => {
                let (title, confirm) = match prepared.operation() {
                    TreeOperation::Move => (Key::ProjectBatchMove, Key::ProjectMoveConfirm),
                    TreeOperation::Copy => (Key::ProjectBatchCopy, Key::ProjectBatchConfirm),
                    TreeOperation::Trash => (Key::ProjectBatchDelete, Key::ProjectDeleteConfirm),
                };
                model.title = title;
                model.confirm = Some(confirm);
                model.destructive = prepared.operation() == TreeOperation::Trash;
                if model.destructive {
                    model.body = Key::ProjectBatchDeleteExplain;
                }
                model.paths = prepared
                    .items()
                    .iter()
                    .map(|item| self.batch_item_path(item))
                    .collect();
            }
            BatchState::UndoConfirming { receipts, .. } => {
                model.title = Key::ProjectBatchUndo;
                model.confirm = Some(Key::ProjectUndoConfirm);
                model.paths = receipts
                    .0
                    .iter()
                    .rev()
                    .map(|receipt| self.batch_receipt_path(receipt))
                    .collect();
            }
            BatchState::Result {
                title,
                body,
                paths,
                forget,
            } => {
                model.title = *title;
                model.body = *body;
                model.paths = paths.clone();
                model.confirm = None;
                model.cancel = Key::ProjectBatchClose;
                model.forget = forget.as_ref().map(|_| Key::ProjectUndoForget);
            }
            _ => return None,
        }
        Some(model)
    }

    pub(in crate::presentation) fn resolve_batch(&mut self, confirm: bool) -> Effect {
        let state = std::mem::take(&mut self.projects.batch);
        match state {
            BatchState::Confirming {
                owner,
                prepared,
                clipboard,
            } if confirm => {
                if !self.batch_owner_current(owner) {
                    return self.batch_error(Key::ProjectBatchChanged);
                }
                let Some(expected) = self.projects.active_project().cloned() else {
                    return Effect::None;
                };
                let paths = prepared
                    .items()
                    .iter()
                    .map(|item| self.batch_item_path(item))
                    .collect();
                self.projects.batch = BatchState::Committing {
                    owner,
                    operation: prepared.operation(),
                    clipboard,
                    items: prepared.items().to_vec(),
                    paths,
                };
                self.projects
                    .request(ProjectOperation::Batch(Box::new(BatchWork::Commit {
                        owner,
                        prepared,
                        expected,
                        protected: self.workspace.pending_sources(),
                        loaded_roots: self.workspace.loaded_root_ids(),
                    })))
            }
            BatchState::UndoConfirming { owner, receipts } if confirm => {
                let Some(aliases) =
                    self.workspace
                        .batch_alias_candidates(receipts.0.iter().flat_map(|receipt| {
                            std::iter::once(receipt.file()).chain(receipt.original())
                        }))
                else {
                    return self.batch_error(Key::ProjectBatchLimit);
                };
                self.projects.batch = BatchState::Undoing {
                    owner,
                    paths: receipts
                        .0
                        .iter()
                        .map(|receipt| self.batch_receipt_path(receipt))
                        .collect(),
                };
                self.projects
                    .request(ProjectOperation::Batch(Box::new(BatchWork::Undo {
                        owner,
                        receipts,
                        request: UndoRequest {
                            protected: self.workspace.pending_sources(),
                            alias_candidates: aliases,
                        },
                        loaded_roots: self.workspace.loaded_root_ids(),
                    })))
            }
            BatchState::Confirming { .. }
            | BatchState::UndoConfirming { .. }
            | BatchState::Result { .. } => Effect::Changed,
            other => {
                self.projects.batch = other;
                Effect::None
            }
        }
    }

    pub(super) fn request_group_undo(&mut self, receipts: BatchReceipts) -> Effect {
        let Some(first) = receipts.0.first() else {
            return Effect::None;
        };
        if self
            .projects
            .active_project()
            .is_none_or(|project| project.check_catalog_snapshot(first.expected()).is_err())
        {
            return self.batch_error(Key::ProjectBatchChanged);
        }
        let Some(owner) = self.batch_owner(self.tree_operation_panel()) else {
            return Effect::None;
        };
        self.projects.batch = BatchState::UndoConfirming { owner, receipts };
        Effect::Changed
    }

    pub(super) fn complete_batch(&mut self, completion: BatchCompletion) -> Effect {
        let state = std::mem::take(&mut self.projects.batch);
        match (state, completion) {
            (
                BatchState::Preparing {
                    owner,
                    capture_clipboard: true,
                    ..
                },
                BatchCompletion::Clipboard(actual, result),
            ) if owner == actual && self.batch_owner_current(owner) => match result {
                Ok(prepared) => {
                    let key = if prepared.operation() == TreeOperation::Move {
                        Key::ProjectBatchCutReady
                    } else {
                        Key::ProjectBatchCopied
                    };
                    self.projects.batch_clipboard =
                        Some(BatchClipboard::new(owner.epoch, prepared));
                    self.projects.notice = Some(key);
                    Effect::Changed
                }
                Err(error) => self.batch_error(batch_error_key(error)),
            },
            (
                BatchState::Preparing {
                    owner,
                    capture_clipboard: false,
                    from_clipboard,
                },
                BatchCompletion::Prepared(actual, result),
            ) if owner == actual && self.batch_owner_current(owner) => {
                match result {
                    Ok(prepared) => {
                        // Clipboard move остаётся отмеченным до результата
                        // подтверждённой операции, не в момент подготовки.
                        let from_cut =
                            from_clipboard && prepared.operation() == TreeOperation::Move;
                        self.projects.batch = BatchState::Confirming {
                            owner,
                            prepared,
                            clipboard: from_cut,
                        };
                        Effect::Changed
                    }
                    Err(error) => {
                        if from_clipboard && invalidates_clipboard(error) {
                            self.clear_batch_clipboard();
                        }
                        self.batch_error(batch_error_key(error))
                    }
                }
            }
            (
                BatchState::Committing {
                    owner,
                    operation,
                    clipboard,
                    items,
                    paths,
                },
                BatchCompletion::Committed(actual, outcome, trees, scan_failed),
            ) if owner == actual && self.batch_owner_current(owner) => self.complete_batch_commit(
                owner,
                operation,
                clipboard,
                (items, paths),
                (outcome, trees, scan_failed),
            ),
            (
                BatchState::Undoing { owner, paths },
                BatchCompletion::Undone(actual, outcome, trees, scan_failed),
            ) if owner == actual && self.batch_owner_current(owner) => {
                self.complete_batch_undo(owner, paths, outcome, trees, scan_failed)
            }
            _ => {
                self.undo_barrier();
                self.clear_batch_clipboard();
                self.batch_error(Key::ProjectBatchChanged)
            }
        }
    }

    fn complete_batch_commit(
        &mut self,
        owner: BatchOwner,
        operation: TreeOperation,
        clipboard: bool,
        plan: (Vec<crate::domain::projects::BatchItem>, Vec<String>),
        report: (BatchOutcome, Trees, bool),
    ) -> Effect {
        let (outcome, trees, scan_failed) = report;
        let (items, paths) = plan;
        let mut moves = Vec::new();
        let mut invalidated = Vec::new();
        let mut destinations = Vec::new();
        let mut completed = Vec::new();
        let mut receipts = Vec::new();
        let mut receipt_missing = false;
        for entry in outcome.completed {
            let id = entry.item.source.id;
            let destination = entry.item.destination;
            match entry.change {
                TreeChange::Copied { aliases } => invalidated.extend(aliases),
                TreeChange::Moved(aliases) => {
                    invalidated.extend(
                        aliases
                            .source_aliases
                            .iter()
                            .chain(&aliases.destination_aliases)
                            .cloned(),
                    );
                    if let Some(dest) = destination.as_ref() {
                        moves.extend(aliases.source_aliases.into_iter().map(|source| {
                            PrefixChange {
                                source: Some(source),
                                destination: dest.clone(),
                            }
                        }));
                    }
                }
                TreeChange::MovedDirectory { aliases, prefixes } => {
                    invalidated.extend(
                        aliases
                            .source_aliases
                            .into_iter()
                            .chain(aliases.destination_aliases),
                    );
                    moves.extend(prefixes);
                }
                TreeChange::Removed(aliases) => invalidated.extend(aliases),
            }
            completed.push(id);
            if let Some(dest) = destination {
                destinations.push(dest);
            }
            if let Some(receipt) = entry.receipt {
                receipts.push(receipt);
            } else {
                receipt_missing = true;
            }
        }
        let uncertain = outcome
            .failure
            .as_ref()
            .is_some_and(|failure| matches!(failure.error, BatchError::Uncertain { .. }));
        self.publish_batch_changes(
            owner.panel,
            &moves,
            &invalidated,
            &destinations,
            &trees,
            scan_failed || uncertain,
        );
        if uncertain || receipt_missing {
            self.undo_barrier();
        }
        if !receipts.is_empty() && !uncertain {
            self.record_group_undo(receipts);
        }
        if receipt_missing {
            self.notify_error(NotificationSource::Files, Key::ProjectBatchUndoIncomplete);
        }
        let completed_count = completed.len();
        let binding_changed = outcome.failure.as_ref().is_some_and(|failure| {
            matches!(
                failure.error,
                BatchError::Refused(
                    ProjectError::RootBindingChanged
                        | ProjectError::RootNotFound
                        | ProjectError::ProjectNotFound
                        | ProjectError::RootUnavailable(_)
                )
            )
        });
        if clipboard && operation == TreeOperation::Move {
            if let Some(failure) = &outcome.failure
                && matches!(failure.error, BatchError::Refused(error) if invalidates_clipboard(error))
            {
                completed.push(failure.item.source.id.clone());
            }
            let remaining = self
                .projects
                .batch_clipboard
                .take()
                .and_then(|current| current.prepared.remaining(&completed));
            if !uncertain
                && !binding_changed
                && let Some(remaining) = remaining
            {
                self.projects.batch_clipboard =
                    Some(BatchClipboard::new(owner.epoch, Arc::new(remaining)));
            }
        } else if uncertain {
            self.clear_batch_clipboard();
        }
        self.invalidate_batch_clipboard(&invalidated);
        if let Some(failure) = outcome.failure {
            let failed = items.iter().position(|item| item == &failure.item);
            let (body, extra) = match failure.error {
                BatchError::Refused(error) => (batch_error_key(error), Vec::new()),
                BatchError::Uncertain { paths } => (
                    Key::ProjectBatchUncertain,
                    paths.iter().map(|path| display_path(path)).collect(),
                ),
            };
            self.batch_result(body, &paths, completed_count, failed, extra, None);
        } else {
            self.projects.notice = Some(Key::ProjectBatchDone);
        }
        Effect::Changed
    }

    fn complete_batch_undo(
        &mut self,
        owner: BatchOwner,
        paths: Vec<String>,
        outcome: BatchUndoOutcome,
        trees: Trees,
        scan_failed: bool,
    ) -> Effect {
        let mut moves = Vec::new();
        let mut invalidated = Vec::new();
        let mut destinations = Vec::new();
        let count = outcome.completed.len();
        let mut rebases = Vec::new();
        for entry in outcome.completed {
            if let Some(rebase) = entry.outcome.rebase {
                rebases.push(rebase);
            }
            match entry.outcome.change {
                UndoChange::Moved {
                    destination,
                    aliases,
                } => {
                    invalidated.extend(
                        aliases
                            .source_aliases
                            .iter()
                            .chain(&aliases.destination_aliases)
                            .cloned(),
                    );
                    moves.extend(
                        aliases
                            .source_aliases
                            .into_iter()
                            .map(|source| PrefixChange {
                                source: Some(source),
                                destination: destination.clone(),
                            }),
                    );
                    destinations.push(destination);
                }
                UndoChange::MovedDirectory {
                    destination,
                    aliases,
                    prefixes,
                } => {
                    invalidated.extend(
                        aliases
                            .source_aliases
                            .into_iter()
                            .chain(aliases.destination_aliases),
                    );
                    moves.extend(prefixes);
                    destinations.push(destination);
                }
                UndoChange::Removed(aliases) => invalidated.extend(aliases),
                UndoChange::Restored { file, aliases } => {
                    invalidated.extend(aliases);
                    destinations.push(file);
                }
            }
        }
        let uncertain = outcome
            .failure
            .as_ref()
            .is_some_and(|failure| matches!(failure.error, UndoFailure::Uncertain { .. }));
        if uncertain {
            self.undo_barrier();
            self.clear_batch_clipboard();
        } else {
            self.finish_group_undo(count, &rebases);
        }
        self.publish_batch_changes(
            owner.panel,
            &moves,
            &invalidated,
            &destinations,
            &trees,
            scan_failed || uncertain,
        );
        self.invalidate_batch_clipboard(&invalidated);
        if let Some(failure) = outcome.failure {
            let failed = paths.len().checked_sub(failure.index + 1);
            let forget = if uncertain {
                None
            } else {
                self.group_undo_top()
            };
            if matches!(
                failure.error,
                UndoFailure::Refused(ProjectError::UndoChanged | ProjectError::RootBindingChanged)
            ) {
                self.clear_batch_clipboard();
            }
            let (body, extra) = match failure.error {
                UndoFailure::Refused(error) => (batch_error_key(error), Vec::new()),
                UndoFailure::Uncertain { additional } => (
                    Key::ProjectBatchUncertain,
                    additional.iter().map(|path| display_path(path)).collect(),
                ),
            };
            let reverse: Vec<_> = paths.into_iter().rev().collect();
            self.batch_result(body, &reverse, count, failed, extra, forget);
        } else {
            self.projects.notice = Some(Key::ProjectBatchDone);
        }
        Effect::Changed
    }

    fn publish_batch_changes(
        &mut self,
        panel: TreePanel,
        moves: &[PrefixChange],
        invalidated: &[ProjectFileId],
        destinations: &[ProjectFileId],
        trees: &Trees,
        incomplete: bool,
    ) {
        if incomplete {
            for root in self.workspace.loaded_root_ids() {
                if trees.iter().any(|(id, tree)| *id == root && tree.is_ok()) {
                    self.workspace.refresh_import_root(root);
                } else {
                    // После неоднозначной записи без проверенного снимка
                    // не используем старое дерево для следующей операции.
                    self.workspace.apply_root_failure(
                        root,
                        ProjectError::RootUnavailable(std::io::ErrorKind::Other),
                    );
                }
            }
        }
        if !moves.is_empty() || !invalidated.is_empty() || !trees.is_empty() {
            let complete = self.workspace.apply_batch_prefixes(
                moves,
                invalidated,
                destinations,
                trees,
                panel,
                true,
            );
            if !complete || incomplete {
                self.notify_error(NotificationSource::Files, Key::ProjectBatchRefresh);
            }
            self.close_search();
            self.session_changed();
        }
    }

    fn batch_result(
        &mut self,
        body: Key,
        paths: &[String],
        count: usize,
        failed: Option<usize>,
        mut extra: Vec<String>,
        forget: Option<BatchReceipts>,
    ) {
        let uncertain = body == Key::ProjectBatchUncertain;
        let mut lines: Vec<_> = paths
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let key = if index < count {
                    Key::ProjectBatchCompletedEntry
                } else if failed == Some(index) {
                    if uncertain {
                        Key::ProjectBatchUnknownEntry
                    } else {
                        Key::ProjectBatchFailedEntry
                    }
                } else if uncertain && failed.is_none() {
                    Key::ProjectBatchUnknownEntry
                } else {
                    Key::ProjectBatchRemainingEntry
                };
                format!("{}: {path}", self.localization.text(key))
            })
            .collect();
        lines.append(&mut extra);
        self.notify_error(NotificationSource::Files, body);
        self.projects.batch = BatchState::Result {
            title: Key::ProjectBatchPartial,
            body,
            paths: lines,
            forget,
        };
    }

    pub(in crate::presentation) fn forget_batch_undo(&mut self) -> Effect {
        let state = std::mem::take(&mut self.projects.batch);
        match state {
            BatchState::Result {
                forget: Some(expected),
                ..
            } => {
                if self.forget_group_undo(&expected) {
                    self.projects.notice = Some(Key::ProjectUndoForgotten);
                }
                Effect::Changed
            }
            other => {
                self.projects.batch = other;
                Effect::None
            }
        }
    }

    pub(super) fn batch_worker_failed(&mut self) -> bool {
        let state = std::mem::take(&mut self.projects.batch);
        match state {
            BatchState::Preparing { .. } => {
                self.batch_error(Key::ProjectBatchChanged);
                true
            }
            BatchState::Committing { paths, .. } | BatchState::Undoing { paths, .. } => {
                self.undo_barrier();
                self.clear_batch_clipboard();
                for root in self.workspace.loaded_root_ids() {
                    self.workspace.apply_root_failure(
                        root,
                        ProjectError::RootUnavailable(std::io::ErrorKind::Other),
                    );
                }
                self.session_changed();
                self.batch_result(
                    Key::ProjectBatchUncertain,
                    &paths,
                    0,
                    None,
                    Vec::new(),
                    None,
                );
                true
            }
            other => {
                self.projects.batch = other;
                false
            }
        }
    }
}

fn batch_error_key(error: ProjectError) -> Key {
    match error {
        ProjectError::BatchLimit | ProjectError::DeleteAliasLimit => Key::ProjectBatchLimit,
        _ => error_key(error),
    }
}

fn invalidates_clipboard(error: ProjectError) -> bool {
    matches!(
        error,
        ProjectError::MoveChanged
            | ProjectError::CopyChanged
            | ProjectError::DeleteChanged
            | ProjectError::RootBindingChanged
            | ProjectError::RootNotFound
            | ProjectError::ProjectNotFound
            | ProjectError::RootUnavailable(_)
    )
}
