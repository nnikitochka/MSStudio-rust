//! Форма имени привязана к рабочему снимку и фоновому pin.
use super::{path_display::display_path, *};
use crate::domain::projects::{
    EntryKind, NameChange, NameFailure, NameInput, NameIntent, NameRequest, NamedEntry,
    PreparedName, valid_entry_name,
};
use crate::workspace::{TreeId, TreePanel};
use std::ffi::OsStr;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NameTask {
    pub(crate) loaded_roots: Vec<ServerRootId>,
    pub epoch: u64,
    pub request: NameRequest,
    pub(crate) panel: TreePanel,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NameRun {
    pub task: NameTask,
    pub prepared: Arc<PreparedName>,
    pub input: NameInput,
}

pub struct NameUpdate {
    pub run: Box<NameRun>,
    pub result: Result<NamedEntry, NameFailure>,
    pub trees: Vec<(ServerRootId, Result<ProjectTree, ProjectError>)>,
    pub scan_failed: bool,
}

pub enum NameAction {
    Edit(String),
    Submit,
    Cancel,
}

#[derive(Default)]
pub(super) enum NameState {
    #[default]
    Idle,
    Preparing(NameTask),
    Editing {
        task: NameTask,
        prepared: Arc<PreparedName>,
        name: String,
        error: Option<Key>,
    },
    Running(Box<NameRun>),
    Uncertain(Vec<String>),
}
pub enum NameModel<'a> {
    Progress(Key),
    Editing {
        title: Key,
        context: String,
        name: &'a str,
        select_end: usize,
        enabled: bool,
        error: Option<Key>,
        folder_barrier: bool,
        original: Option<&'a str>,
    },
    Uncertain(&'a [String]),
}

impl Presentation {
    pub(in crate::presentation) fn naming_active(&self) -> bool {
        !matches!(self.projects.naming, NameState::Idle)
    }
    pub(super) fn naming_running(&self) -> bool {
        matches!(self.projects.naming, NameState::Running(_))
    }

    fn rename_source(&self, target: TreeId) -> Option<(ProjectFileId, EntryKind)> {
        let root = self.workspace.active_root()?;
        match target {
            TreeId::File(file) => {
                let (_, registered, source) = self.registered_file(file)?;
                (registered.id() == root).then(|| (source.clone(), EntryKind::File))
            }
            TreeId::Folder(folder) => Some((
                ProjectFileId::new(root, self.workspace.folder_path(root, folder)?),
                EntryKind::Directory,
            )),
        }
    }

    pub(in crate::presentation) fn new_entry_available(&self, target: Option<TreeId>) -> bool {
        self.file_tree_enabled()
            && self.root_actions_available()
            && self.destination(target).is_some()
    }
    pub(in crate::presentation) fn rename_available(&self, target: TreeId) -> bool {
        self.file_tree_enabled()
            && self.root_actions_available()
            && self.rename_source(target).is_some()
    }

    pub fn rename_shortcut(&self) -> Option<Action> {
        self.file_keyboard_focus()
            .then(|| self.focused_tree_node())
            .flatten()
            .filter(|target| {
                !self.tree_selection_group(self.tree_operation_panel(), *target)
                    && self.rename_available(*target)
            })
            .map(Action::RenameEntry)
    }

    pub(in crate::presentation) fn request_new_entry(
        &mut self,
        target: Option<TreeId>,
        kind: EntryKind,
    ) -> Effect {
        if !self.new_entry_available(target) {
            return Effect::None;
        }
        let Some((project, binding, parent)) = self.destination(target) else {
            return Effect::None;
        };
        let request = NameRequest {
            expected: project.clone(),
            binding,
            intent: NameIntent::Create {
                parent: parent.unwrap_or_default(),
                kind,
            },
        };
        self.start_name(request)
    }
    pub(in crate::presentation) fn request_rename(&mut self, target: TreeId) -> Effect {
        if !self.rename_available(target) {
            return Effect::None;
        }
        let Some((source, kind)) = self.rename_source(target) else {
            return Effect::None;
        };
        if source
            .relative_path()
            .file_name()
            .and_then(OsStr::to_str)
            .is_none()
        {
            self.projects.notice = Some(Key::ProjectPathNotUnicode);
            return Effect::Changed;
        }
        let Some(project) = self.projects.active_project() else {
            return Effect::None;
        };
        let Some(binding) = self.workspace.root_binding(source.root_id()).cloned() else {
            return Effect::None;
        };
        self.start_name(NameRequest {
            expected: project.clone(),
            binding,
            intent: NameIntent::Rename { source, kind },
        })
    }

    fn start_name(&mut self, request: NameRequest) -> Effect {
        let task = NameTask {
            loaded_roots: self.workspace.loaded_root_ids(),
            epoch: self.workspace.epoch(),
            request,
            panel: self.tree_operation_panel(),
        };
        self.close_search();
        self.switcher = None;
        self.show_menu = false;
        self.projects.move_notice = None;
        self.projects.delete_notice = None;
        self.projects.naming = NameState::Preparing(task.clone());
        self.projects
            .request(ProjectOperation::PrepareName(Box::new(task)))
    }

    fn name_task_current(&self, task: &NameTask) -> bool {
        self.workspace.epoch() == task.epoch
            && self.workspace.project_id() == Some(task.request.expected.id())
            && self.workspace.root_binding(task.request.binding.id()) == Some(&task.request.binding)
            && self
                .projects
                .active_project()
                .is_some_and(|p| p.check_catalog_snapshot(&task.request.expected).is_ok())
    }

    pub fn name_model(&self) -> Option<NameModel<'_>> {
        Some(match &self.projects.naming {
            NameState::Idle => return None,
            NameState::Preparing(_) => NameModel::Progress(Key::ProjectNameChecking),
            NameState::Running(_) => NameModel::Progress(Key::ProjectNameRunning),
            NameState::Uncertain(paths) => NameModel::Uncertain(paths),
            NameState::Editing {
                task, name, error, ..
            } => {
                let intent = &task.request.intent;
                let original = intent
                    .source()
                    .and_then(|file| file.relative_path().file_name())
                    .and_then(OsStr::to_str);
                let title = match intent {
                    NameIntent::Create {
                        kind: EntryKind::File,
                        ..
                    } => Key::ProjectNewFileTitle,
                    NameIntent::Create {
                        kind: EntryKind::Directory,
                        ..
                    } => Key::ProjectNewFolderTitle,
                    NameIntent::Rename {
                        kind: EntryKind::File,
                        ..
                    } => Key::ProjectRenameFileTitle,
                    NameIntent::Rename {
                        kind: EntryKind::Directory,
                        ..
                    } => Key::ProjectRenameFolderTitle,
                };
                let select_end =
                    if intent.kind() == EntryKind::File && original == Some(name.as_str()) {
                        std::path::Path::new(name)
                            .file_stem()
                            .and_then(OsStr::to_str)
                            .map_or(name.chars().count(), |stem| stem.chars().count())
                    } else {
                        name.chars().count()
                    };
                let context = intent
                    .source()
                    .map(|file| file.relative_path())
                    .unwrap_or(intent.parent());
                NameModel::Editing {
                    title,
                    context: if context.as_os_str().is_empty() {
                        ".".into()
                    } else {
                        display_path(context)
                    },
                    name,
                    select_end,
                    enabled: valid_entry_name(name) && original != Some(name.as_str()),
                    error: error.or_else(|| {
                        (!name.is_empty() && !valid_entry_name(name))
                            .then_some(Key::ProjectEntryNameInvalid)
                    }),
                    folder_barrier: intent.kind() == EntryKind::Directory,
                    original,
                }
            }
        })
    }

    pub fn dispatch_name(&mut self, action: NameAction) -> Effect {
        match action {
            NameAction::Cancel => {
                if matches!(
                    self.projects.naming,
                    NameState::Editing { .. } | NameState::Uncertain(_)
                ) {
                    self.projects.naming = NameState::Idle;
                    return Effect::Changed;
                }
                Effect::None
            }
            NameAction::Edit(value) => {
                if let NameState::Editing { name, error, .. } = &mut self.projects.naming {
                    *name = value.chars().take(256).collect();
                    *error = None;
                    Effect::Changed
                } else {
                    Effect::None
                }
            }
            NameAction::Submit => self.submit_name(),
        }
    }

    fn submit_name(&mut self) -> Effect {
        let NameState::Editing {
            task,
            prepared,
            name,
            ..
        } = &self.projects.naming
        else {
            return Effect::None;
        };
        if self.project_busy() || !self.name_task_current(task) {
            if let NameState::Editing { error, .. } = &mut self.projects.naming {
                *error = Some(Key::ProjectNameChanged);
            }
            return Effect::Changed;
        }
        if !valid_entry_name(name) {
            return Effect::None;
        }
        let intent = &task.request.intent;
        let destination = ProjectFileId::new(task.request.binding.id(), intent.parent().join(name));
        if intent.source() == Some(&destination) {
            return Effect::None;
        }
        let aliases = if let Some(source) = intent.source()
            && intent.kind() == EntryKind::File
        {
            self.workspace
                .file_alias_candidates_for(source, Some(&destination))
        } else {
            self.workspace.name_prefix_candidates(
                intent
                    .source()
                    .and_then(|file| file.relative_path().file_name()),
                OsStr::new(name),
            )
        };
        let Some(alias_candidates) = aliases else {
            if let NameState::Editing { error, .. } = &mut self.projects.naming {
                *error = Some(Key::ProjectDeleteAliasLimit);
            }
            return Effect::Changed;
        };
        let run = Box::new(NameRun {
            task: task.clone(),
            prepared: prepared.clone(),
            input: NameInput {
                name: name.clone(),
                protected: self.workspace.pending_sources(),
                alias_candidates,
            },
        });
        self.projects.naming = NameState::Running(run.clone());
        self.projects.request(ProjectOperation::CommitName(run))
    }

    pub(super) fn complete_name_prepare(
        &mut self,
        task: NameTask,
        result: Result<Arc<PreparedName>, ProjectError>,
    ) -> Effect {
        if !matches!(&self.projects.naming, NameState::Preparing(expected) if expected == &task) {
            return Effect::Changed;
        }
        self.projects.naming = NameState::Idle;
        if !self.name_task_current(&task) {
            return Effect::Changed;
        }
        match result {
            Ok(prepared) => {
                let name = task
                    .request
                    .intent
                    .source()
                    .and_then(|file| file.relative_path().file_name())
                    .and_then(OsStr::to_str)
                    .unwrap_or_default()
                    .into();
                self.projects.naming = NameState::Editing {
                    task,
                    prepared,
                    name,
                    error: None,
                };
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

    pub(super) fn complete_name(&mut self, update: NameUpdate) -> Effect {
        if !matches!(&self.projects.naming, NameState::Running(expected) if **expected == *update.run)
        {
            return Effect::Changed;
        }
        self.projects.naming = NameState::Idle;
        if !self.name_task_current(&update.run.task) {
            self.undo_barrier();
            return Effect::Changed;
        }
        let run = update.run;
        match update.result {
            Ok(entry) => {
                let undoable = entry.receipt.is_some();
                self.record_undo(entry.receipt);
                let ok = match &entry.change {
                    NameChange::RenamedFile(aliases) => self.workspace.apply_moved_file(
                        &entry.destination,
                        aliases,
                        &update.trees,
                        run.task.panel,
                    ),
                    NameChange::Prefixes(aliases) => self.workspace.apply_named_prefixes(
                        &entry.destination,
                        aliases,
                        &update.trees,
                        run.task.panel,
                    ),
                };
                self.close_search();
                self.switcher = None;
                self.reveal_caret = None;
                self.projects.notice = Some(if update.scan_failed || !ok {
                    if undoable {
                        Key::ProjectNameScanFailed
                    } else {
                        Key::ProjectNameFolderPartialBarrier
                    }
                } else if !undoable {
                    Key::ProjectNameFolderBarrier
                } else {
                    Key::ProjectNameDone
                });
                self.session_changed();
            }
            Err(NameFailure::Refused(error)) => {
                self.notify_project_failure(NotificationSource::Files, error);
                if self
                    .workspace
                    .apply_root_failure(run.task.request.binding.id(), error)
                {
                    self.session_changed();
                }
                if matches!(
                    error,
                    ProjectError::NameChanged
                        | ProjectError::NameExists
                        | ProjectError::MoveChanged
                        | ProjectError::MoveDestinationExists
                ) {
                    let request = &run.task.request;
                    let dest = ProjectFileId::new(
                        request.binding.id(),
                        request.intent.parent().join(&run.input.name),
                    );
                    let mut prefixes = request.expected.file_aliases(&dest).unwrap_or_default();
                    if let Some(source) = request.intent.source() {
                        prefixes.extend(request.expected.file_aliases(source).unwrap_or_default());
                    }
                    // Физические алиасы до syscall не доказаны при отказе;
                    // освежаем ограниченный кандидатный набор, не закрывая
                    // вкладки и не затрагивая dirty/другие имена.
                    prefixes.extend(run.input.alias_candidates.iter().cloned());
                    self.workspace.refresh_name_prefixes(&prefixes);
                }
                for (root, tree) in &update.trees {
                    self.workspace.replace_root_snapshot(
                        *root,
                        tree.as_ref().map(Some).map_err(|error| *error),
                    );
                }
                if !update.trees.is_empty() {
                    self.session_changed();
                }
                self.projects.naming = NameState::Editing {
                    task: run.task,
                    prepared: run.prepared,
                    name: run.input.name,
                    error: Some(error_key(error)),
                };
            }
            Err(NameFailure::Uncertain) => {
                self.notify_error(NotificationSource::Files, Key::ProjectNameUncertainTitle);
                for (root, tree) in &update.trees {
                    self.workspace.refresh_import_root(*root);
                    self.workspace.replace_root_snapshot(
                        *root,
                        tree.as_ref().map(Some).map_err(|error| *error),
                    );
                }
                self.name_uncertain(&run);
            }
        }
        Effect::Changed
    }

    fn name_uncertain(&mut self, run: &NameRun) {
        self.undo_barrier();
        for root in run.task.request.expected.roots() {
            self.workspace.refresh_import_root(root.id());
        }
        self.close_search();
        self.session_changed();
        let intent = &run.task.request.intent;
        let root = run
            .task
            .request
            .expected
            .roots()
            .iter()
            .find(|r| r.id() == run.task.request.binding.id());
        let paths = root
            .map(|root| {
                let mut paths = Vec::new();
                if let Some(source) = intent.source() {
                    paths.push(display_path(&root.path().join(source.relative_path())));
                }
                paths.push(display_path(
                    &root.path().join(intent.parent()).join(&run.input.name),
                ));
                paths
            })
            .unwrap_or_default();
        self.projects.naming = NameState::Uncertain(paths);
    }

    pub(super) fn name_worker_failed(&mut self) -> bool {
        match std::mem::take(&mut self.projects.naming) {
            NameState::Preparing(_) => {
                self.projects.notice = Some(Key::ProjectIoError);
                true
            }
            NameState::Running(run) => {
                self.name_uncertain(&run);
                true
            }
            state => {
                self.projects.naming = state;
                false
            }
        }
    }
}
