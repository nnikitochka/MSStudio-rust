//! Пользовательские намерения, форма и состояние операций над проектами.
//! Доступ к файловой системе выполняет отдельный адаптер project_io.

use std::{io::ErrorKind, path::PathBuf, sync::Arc};

use crate::domain::{
    image_preview::ImagePreviewError,
    project_files::ProjectTree,
    projects::{
        MaterialCatalog, MaterialError, PreparedCopy, PreparedDelete, PreparedMove, Project,
        ProjectError, ProjectFileId, ProjectId, RootBinding, ServerRoot, ServerRootId,
    },
    session::ProjectSessionState,
};

use crate::{
    localization::Key,
    workspace::{FileId, LoadedFile, TreePanel, Workspace},
};

use super::{
    Action, Effect, ExternalOpenTarget, FilePathKind, FocusTarget, NotificationSource, PanelId,
    Presentation,
};

mod batch;
pub use batch::{
    BatchCommand, BatchCompletion, BatchDialogModel, BatchInput, BatchOwner, BatchWork,
    TreeBatchDragProof, TreeBatchIntent, TreeBatchSeed,
};
mod deletion;
mod large_text;
pub use large_text::{LargeDialogModel, LargePageAction, LargeReadRequest};
mod file_copy;
pub use file_copy::{CopyTask, PasteTask, PasteUpdate};
mod materials;
mod movement;
mod naming;
pub use materials::{MaterialAction, MaterialDialogModel, MaterialDialogState, MaterialTask};
pub use naming::{NameAction, NameModel, NameRun, NameTask, NameUpdate};
mod path_display;
pub use path_display::display_native_path;
mod tree_path;
pub use tree_path::TreePathOwner;
mod run_settings;
mod undo;
pub use deletion::{
    DeleteDecision, DeleteDialogModel, DeleteTask, DeleteUncertainModel, DeleteUpdate,
};
pub use movement::{
    MoveDecision, MoveDialogModel, MoveTask, MoveUncertainModel, MoveUpdate, TreeMoveIntent,
    TreeMoveSeed,
};
pub use run_settings::{
    ArgumentTable, HeapKind, JavaCatalogEvent, JavaCatalogRequest, JavaDownloadAction,
    JavaDownloadModel, JavaDownloadSignal, RunSettingsAction, RunSettingsModel, RunSettingsTab,
    RunSettingsTask,
};
pub use undo::{UndoDecision, UndoDialogModel, UndoTask, UndoUncertainModel, UndoUpdate};

/// Внешний запуск не занимает очередь открытия проекта и автосохранения.
#[derive(Debug, PartialEq)]
pub struct ExternalOpenRequest {
    pub project: ProjectId,
    pub source: ProjectFileId,
    pub binding: RootBinding,
    pub target: ExternalOpenTarget,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExternalOpenOutcome {
    RequestDispatched,
    RevealRequested,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExternalOpenError {
    FileUnavailable,
    PathUnsupported,
    HandlerUnavailable,
    HandlerFailed,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ImportResolution {
    Replace,
    Rename,
    Cancel,
}

pub struct ImportConflictModel {
    pub count: usize,
    pub replace: Action,
    pub rename: Action,
    pub cancel: Action,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportTarget {
    pub(crate) panel: TreePanel,
    pub(crate) project: ProjectId,
    pub(crate) epoch: u64,
    pub(crate) root: ServerRootId,
    pub(crate) revision: u64,
    pub(crate) folder: Option<PathBuf>,
}

impl ImportTarget {
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

#[derive(Debug, PartialEq)]
pub enum ProjectOperation {
    List,
    LoadMaterials(MaterialTask),
    LoadRunSettings(RunSettingsTask),
    DiscoverRunJava(RunSettingsTask),
    LoadJavaCatalog {
        task: RunSettingsTask,
        kind: crate::domain::java_download::JavaKind,
        feature: Option<u32>,
        force: bool,
        signal: JavaDownloadSignal,
    },
    ChooseJavaInstallLocation {
        task: RunSettingsTask,
        title: &'static str,
    },
    InstallDownloadedJava {
        task: RunSettingsTask,
        package: Box<crate::domain::java_download::JavaPackage>,
        destination: PathBuf,
        signal: JavaDownloadSignal,
    },
    AddRunJavaPath {
        task: RunSettingsTask,
        path: PathBuf,
    },
    BrowseRunJava {
        task: RunSettingsTask,
        title: &'static str,
    },
    SaveRunSettings {
        task: RunSettingsTask,
        expected: Option<crate::domain::projects::ServerRunSettings>,
        settings: crate::domain::projects::ServerRunSettings,
    },
    PrepareName(Box<NameTask>),
    CommitName(Box<NameRun>),
    Create(String),
    Open {
        id: ProjectId,
        restore: Option<Box<ProjectSessionState>>,
    },
    AddRoot {
        expected: Project,
        name: String,
        path: PathBuf,
    },
    ProbeRoot {
        project: ProjectId,
        binding: RootBinding,
    },
    MaintainRoot {
        expected: Project,
        root: ServerRootId,
        change: RootChange,
    },
    ReadConfiguration(Box<super::ConfigurationRead>),
    ReadFile {
        reference: Option<Box<super::ReferenceRead>>,
        binding: RootBinding,
        project: ProjectId,
        id: FileId,
        source: ProjectFileId,
    },
    ReadFullFile {
        id: FileId,
        handle: Arc<crate::domain::projects::LargeText>,
        limit: usize,
    },
    LoadImage {
        binding: RootBinding,
        project: ProjectId,
        id: FileId,
        source: ProjectFileId,
    },
    BrowseDirectory(&'static str),
    UndoFile(Box<UndoTask>),
    Batch(Box<BatchWork>),
    PrepareCopy(Box<CopyTask>),
    PasteFile {
        clipboard: Arc<PreparedCopy>,
        task: Box<PasteTask>,
    },
    PrepareMove(Box<MoveTask>),
    MoveFile {
        task: Box<MoveTask>,
        prepared: Box<PreparedMove>,
    },
    PrepareDelete(Box<DeleteTask>),
    MoveToTrash {
        task: Box<DeleteTask>,
        prepared: Box<PreparedDelete>,
    },
    CheckImport {
        panel: TreePanel,
        binding: RootBinding,
        project: ProjectId,
        root: crate::domain::projects::ServerRootId,
        target: Option<PathBuf>,
        sources: Vec<PathBuf>,
    },
    Import {
        panel: TreePanel,
        binding: RootBinding,
        project: ProjectId,
        root: crate::domain::projects::ServerRootId,
        target: Option<PathBuf>,
        sources: Vec<PathBuf>,
        mode: crate::domain::projects::ImportMode,
    },
}

#[derive(Debug, PartialEq)]
pub enum RootChange {
    Retry,
    Relink(PathBuf),
    Remove,
}

pub enum RootUpdate {
    Scanned {
        project: Project,
        root: ServerRootId,
        tree: Result<ProjectTree, ProjectError>,
    },
    Removed {
        project: Project,
        root: ServerRootId,
    },
}

pub enum ProjectCompletion {
    Listed(Result<Vec<Project>, ProjectError>),
    NamePrepared {
        task: Box<NameTask>,
        result: Result<Arc<crate::domain::projects::PreparedName>, ProjectError>,
    },
    Named(NameUpdate),
    RunSettingsLoaded {
        task: RunSettingsTask,
        result: Result<Option<crate::domain::projects::ServerRunSettings>, ProjectError>,
        configured_java: Option<crate::domain::projects::JavaCandidate>,
    },
    RunJavaDiscovered {
        task: RunSettingsTask,
        candidates: Vec<crate::domain::projects::JavaCandidate>,
    },
    JavaInstallLocationPicked {
        task: RunSettingsTask,
        result: Result<Option<PathBuf>, ()>,
    },
    JavaInstalled {
        task: RunSettingsTask,
        result: Result<
            crate::domain::projects::JavaCandidate,
            crate::domain::java_download::JavaDownloadError,
        >,
    },
    RunJavaPicked {
        task: RunSettingsTask,
        result: Result<
            Option<crate::domain::projects::JavaCandidate>,
            crate::domain::projects::RunSettingsError,
        >,
    },
    RunSettingsSaved {
        task: RunSettingsTask,
        result: Result<Project, ProjectError>,
    },
    MaterialsLoaded {
        task: MaterialTask,
        result: Result<MaterialCatalog, MaterialError>,
    },
    Opened(Result<(Project, Workspace), ProjectError>),
    Created(Result<(Project, Workspace), ProjectError>),
    Added(Result<(Project, ServerRoot, Result<ProjectTree, ProjectError>), ProjectError>),
    RootMaintained(Result<RootUpdate, ProjectError>),
    RootProbed {
        root: ServerRootId,
        result: Result<(), ProjectError>,
    },
    ConfigurationRead(super::ConfigurationReadResult),
    ReadFile {
        reference: Option<Box<super::ReferenceRead>>,
        project: ProjectId,
        id: FileId,
        result: Result<LoadedFile, ImagePreviewError>,
    },
    FullFileRead {
        id: FileId,
        handle: Arc<crate::domain::projects::LargeText>,
        result: Result<Box<crate::workspace::LoadedDocument>, ProjectError>,
    },
    ImageLoaded {
        project: ProjectId,
        id: FileId,
        result: Result<LoadedFile, ImagePreviewError>,
    },
    Picked(Result<Option<PathBuf>, ()>),
    Undone(UndoUpdate),
    Batch(BatchCompletion),
    CopyPrepared {
        task: Box<CopyTask>,
        result: Result<Arc<PreparedCopy>, ProjectError>,
    },
    Pasted(PasteUpdate),
    MovePrepared {
        task: Box<MoveTask>,
        result: Result<Box<PreparedMove>, ProjectError>,
    },
    Moved(MoveUpdate),
    DeletePrepared {
        task: Box<DeleteTask>,
        result: Result<Box<PreparedDelete>, ProjectError>,
    },
    Deleted(DeleteUpdate),
    ImportChecked {
        panel: TreePanel,
        binding: RootBinding,
        project: ProjectId,
        root: crate::domain::projects::ServerRootId,
        target: Option<PathBuf>,
        sources: Vec<PathBuf>,
        result: Result<crate::domain::projects::ImportConflicts, ProjectError>,
    },
    Imported {
        panel: TreePanel,
        project: ProjectId,
        root: crate::domain::projects::ServerRootId,
        tree: Result<ProjectTree, ProjectError>,
        result: Result<Vec<ProjectFileId>, ProjectError>,
    },
    Failed,
}

impl ProjectCompletion {
    pub fn changes_tree(&self) -> bool {
        matches!(
            self,
            Self::Named(_)
                | Self::Added(_)
                | Self::RootMaintained(_)
                | Self::Undone(_)
                | Self::Pasted(_)
                | Self::Moved(_)
                | Self::Deleted(_)
                | Self::Imported { .. }
        )
    }
}

pub enum ProjectAction {
    EditProjectName(String),
    EditRootName(String),
    EditRootPath(String),
    Create,
    Open(ProjectId),
    AddRoot,
    ConfirmRootChange,
    ManageRoot(ServerRootId, bool),
    CheckRoot(ServerRootId),
    Materials(ServerRootId),
    Browse,
    Close,
}

/// В списке выбора достаточно имени и идентификатора. Корни и снимки
/// JAR-артефактов принадлежат только открытому проекту.
pub struct ProjectListEntry {
    id: ProjectId,
    name: String,
}

impl ProjectListEntry {
    pub fn from_project(project: &Project) -> Self {
        Self {
            id: project.id(),
            name: project.name().into(),
        }
    }

    pub fn id(&self) -> ProjectId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

#[derive(Default)]
pub(super) struct Projects {
    list: Vec<ProjectListEntry>,
    active: Option<Project>,
    pub(super) visible: bool,
    add_root_only: bool,
    root_dialog: Option<RootDialog>,
    pub(super) materials: Option<materials::MaterialDialog>,
    pub(super) run_settings: Option<run_settings::RunSettingsDialog>,
    run_settings_serial: u64,
    java_cache: Option<run_settings::JavaDiscoverySnapshot>,
    project_name: String,
    root_name: String,
    root_path: String,
    picked_path: Option<PathBuf>,
    busy: Option<Key>,
    pending_read: Option<(FileId, bool)>,
    pub(super) large_confirmation: Option<large_text::LargeConfirmation>,
    large_serial: u64,
    undo_history: Vec<undo::UndoHistoryEntry>,
    batch_serial: u64,
    batch: batch::BatchState,
    batch_clipboard: Option<batch::BatchClipboard>,
    undo: undo::UndoState,
    file_clipboard: Option<(u64, Arc<PreparedCopy>)>,
    copy_pending: Option<file_copy::CopyPending>,
    delete: deletion::DeleteState,
    movement: movement::MoveState,
    naming: naming::NameState,
    move_notice: Option<(ProjectId, Key)>,
    delete_notice: Option<(ProjectId, Key)>,
    opening_external: Option<ProjectId>,
    external_notice: Option<(ProjectId, Key)>,
    pub(super) notice: Option<Key>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RootDialog {
    pub root: ServerRootId,
    pub remove: bool,
}

pub struct ProjectManagerModel<'a> {
    pub add_root_only: bool,
    pub root_dialog: Option<RootDialog>,
    pub root_management_enabled: bool,
    pub projects: &'a [ProjectListEntry],
    pub active: Option<&'a Project>,
    pub project_name: &'a str,
    pub root_name: &'a str,
    pub root_path: &'a str,
    pub busy: Option<Key>,
    pub notice: Option<Key>,
}

impl Projects {
    pub(super) fn active_project(&self) -> Option<&Project> {
        self.active.as_ref()
    }

    /// Явное добавление Java или установка новой JVM делает снимок поиска устаревшим.
    /// Видимый список не очищаем: очередное раскрытие обновит его атомарно.
    pub(super) fn invalidate_java_discovery(&mut self) {
        self.java_cache = None;
    }

    pub(super) fn invalidate_build_artifacts(
        &mut self,
        scope: &crate::domain::projects::WatchScope,
    ) -> bool {
        self.active.as_mut().is_some_and(|project| {
            project.id() == scope.project && project.invalidate_artifacts(&scope.binding)
        })
    }

    pub(super) fn update_build_artifacts(
        &mut self,
        scope: &crate::domain::projects::WatchScope,
        artifacts: crate::domain::projects::BuildArtifacts,
    ) -> bool {
        self.active.as_mut().is_some_and(|project| {
            project.id() == scope.project && project.update_artifacts(&scope.binding, artifacts)
        })
    }

    pub(super) fn request(&mut self, operation: ProjectOperation) -> Effect {
        // Каталог не изменяет файлы проекта и имеет отдельные worker-очереди.
        if matches!(&operation, ProjectOperation::LoadJavaCatalog { .. }) {
            return Effect::Project(operation);
        }
        if self.busy.is_some() {
            return Effect::None;
        }
        self.notice = None;
        self.busy = Some(match &operation {
            ProjectOperation::List => Key::ProjectsLoading,
            ProjectOperation::LoadMaterials(_) => Key::MaterialsLoading,
            ProjectOperation::LoadRunSettings(_) => Key::RunSettingsLoading,
            ProjectOperation::DiscoverRunJava(_) => Key::RunSettingsDiscovering,
            ProjectOperation::LoadJavaCatalog { .. } => {
                unreachable!("catalog has an independent worker")
            }
            ProjectOperation::ChooseJavaInstallLocation { .. } => Key::JavaDownloadChoosingLocation,
            ProjectOperation::InstallDownloadedJava { .. } => Key::JavaDownloadInstalling,
            ProjectOperation::AddRunJavaPath { .. } => Key::RunSettingsCheckingJava,
            ProjectOperation::BrowseRunJava { .. } => Key::RunSettingsChoosingJava,
            ProjectOperation::SaveRunSettings { .. } => Key::RunSettingsSaving,
            ProjectOperation::PrepareName(_) => Key::ProjectNameChecking,
            ProjectOperation::CommitName(_) => Key::ProjectNameRunning,
            ProjectOperation::Open { .. } => Key::ProjectOpening,
            ProjectOperation::Create(_) => Key::ProjectCreating,
            ProjectOperation::AddRoot { .. } => Key::ProjectAddingRoot,
            ProjectOperation::MaintainRoot { .. } | ProjectOperation::ProbeRoot { .. } => {
                Key::ProjectRootChecking
            }
            ProjectOperation::ReadConfiguration(_) => Key::ConfigurationUpdating,
            ProjectOperation::ReadFile { .. }
            | ProjectOperation::LoadImage { .. }
            | ProjectOperation::ReadFullFile { .. } => Key::ProjectReadingFile,
            ProjectOperation::BrowseDirectory(_) => Key::ProjectChoosingFolder,
            ProjectOperation::UndoFile(_) => Key::ProjectUndoRunning,
            ProjectOperation::Batch(work) => work.status(),
            ProjectOperation::PrepareCopy(_) => Key::ProjectCopyChecking,
            ProjectOperation::PasteFile { .. } => Key::ProjectCopyPasting,
            ProjectOperation::PrepareMove(_) => Key::ProjectMoveChecking,
            ProjectOperation::MoveFile { .. } => Key::ProjectMoveMoving,
            ProjectOperation::PrepareDelete(_) => Key::ProjectDeleteChecking,
            ProjectOperation::MoveToTrash { .. } => Key::ProjectDeleteMoving,
            ProjectOperation::CheckImport { .. } => Key::ProjectImportChecking,
            ProjectOperation::Import { .. } => Key::ProjectImporting,
        });
        Effect::Project(operation)
    }

    fn remember(&mut self, project: Project) {
        self.list.retain(|entry| entry.id() != project.id());
        self.list.push(ProjectListEntry::from_project(&project));
        self.list
            .sort_by_cached_key(|entry| (entry.name().to_lowercase(), entry.id()));
        self.active = Some(project);
    }
}

impl Presentation {
    fn notify_file_preview_failure(&mut self, error: ImagePreviewError) {
        match error {
            ImagePreviewError::Project(error) => {
                self.notify_project_failure(NotificationSource::Files, error)
            }
            ImagePreviewError::DecodeFailed => {
                self.notify_error(NotificationSource::Files, image_error_key(&error))
            }
            _ => {}
        }
    }

    pub fn import_target(
        &self,
        epoch: u64,
        root: ServerRootId,
        folder: Option<crate::workspace::FolderId>,
    ) -> Option<ImportTarget> {
        self.import_target_in(TreePanel::Files, epoch, root, folder)
    }

    pub fn import_target_in(
        &self,
        panel: TreePanel,
        epoch: u64,
        root: ServerRootId,
        folder: Option<crate::workspace::FolderId>,
    ) -> Option<ImportTarget> {
        if self.workspace.epoch() != epoch
            || self.workspace.active_root() != Some(root)
            || self.project_is_modal()
            || self
                .workspace
                .root_health(root)
                .is_none_or(|health| !health.indexed())
            || self.search.is_some()
            || self.switcher.is_some()
            || self.show_menu
        {
            return None;
        }
        let folder = match folder {
            Some(folder) => Some(self.workspace.folder_path(root, folder)?),
            None => None,
        };
        if panel == TreePanel::Plugins
            && (!self.tree_panel_visible(panel)
                || folder
                    .as_ref()
                    .is_none_or(|path| !path.starts_with("plugins")))
        {
            return None;
        }
        Some(ImportTarget {
            panel,
            project: self.workspace.project_id()?,
            epoch,
            root,
            revision: self.workspace.root_binding(root)?.revision(),
            folder,
        })
    }

    pub fn import_target_current(&self, target: &ImportTarget) -> bool {
        self.workspace.epoch() == target.epoch
            && self.workspace.project_id() == Some(target.project)
            && self
                .workspace
                .root_binding(target.root)
                .is_some_and(|binding| binding.revision() == target.revision)
            && self
                .workspace
                .root_health(target.root)
                .is_some_and(|health| health.indexed())
            && self
                .projects
                .active_project()
                .is_some_and(|project| project.roots().iter().any(|root| root.id() == target.root))
    }

    pub fn can_start_import(&self) -> bool {
        !self.project_busy()
            && !self.project_is_modal()
            && self.search.is_none()
            && self.switcher.is_none()
            && !self.show_menu
    }

    pub fn import_dropped(&mut self, target: ImportTarget, sources: Vec<PathBuf>) -> Effect {
        if !self.can_start_import() || !self.import_target_current(&target) || sources.is_empty() {
            return Effect::None;
        }
        let Some(binding) = self.workspace.root_binding(target.root).cloned() else {
            return Effect::None;
        };
        self.projects.request(ProjectOperation::CheckImport {
            panel: target.panel,
            binding,
            project: target.project,
            root: target.root,
            target: target.folder,
            sources,
        })
    }

    pub fn import_conflict_model(&self) -> Option<ImportConflictModel> {
        self.pending_import
            .as_ref()
            .map(|pending| ImportConflictModel {
                count: pending.conflicts.count(),
                replace: Action::ResolveImport(ImportResolution::Replace),
                rename: Action::ResolveImport(ImportResolution::Rename),
                cancel: Action::ResolveImport(ImportResolution::Cancel),
            })
    }

    pub(super) fn resolve_import(&mut self, resolution: ImportResolution) -> Effect {
        let Some(pending) = self.pending_import.take() else {
            return Effect::None;
        };
        let mode = match resolution {
            ImportResolution::Replace => {
                crate::domain::projects::ImportMode::Replace(pending.conflicts)
            }
            ImportResolution::Rename => crate::domain::projects::ImportMode::Rename,
            ImportResolution::Cancel => return Effect::Changed,
        };
        self.projects.request(ProjectOperation::Import {
            panel: pending.panel,
            binding: pending.binding,
            project: pending.project,
            root: pending.root,
            target: pending.target,
            sources: pending.sources,
            mode,
        })
    }
    pub fn project_manager_model(&self) -> Option<ProjectManagerModel<'_>> {
        let session = &self.projects;
        session.visible.then_some(ProjectManagerModel {
            add_root_only: session.add_root_only,
            root_dialog: session.root_dialog,
            root_management_enabled: session.busy.is_none() && session.opening_external.is_none(),
            projects: &session.list,
            active: session.active.as_ref(),
            project_name: &session.project_name,
            root_name: &session.root_name,
            root_path: &session.root_path,
            busy: session.busy,
            notice: session.notice,
        })
    }

    pub fn project_status(&self) -> Option<(Key, bool)> {
        let session = &self.projects;
        if session.visible {
            return None;
        }
        session
            .busy
            .map(|key| (key, false))
            .or_else(|| self.move_notice().map(|key| (key, true)))
            .or_else(|| self.delete_notice().map(|key| (key, true)))
            .or_else(|| session.notice.map(|key| (key, true)))
            .or_else(|| self.external_notice().map(|key| (key, true)))
            .or_else(|| {
                session
                    .opening_external
                    .is_some_and(|id| self.workspace.project_id() == Some(id))
                    .then_some((Key::ProjectOpeningExternal, false))
            })
    }

    pub(super) fn project_is_modal(&self) -> bool {
        self.project_has_blocking_modal()
    }

    pub(super) fn project_has_blocking_modal(&self) -> bool {
        self.settings_open()
            || self.projects.visible
            || self.pending_import.is_some()
            || self.delete_active()
            || self.move_active()
            || self.undo_active()
            || self.batch_active()
            || self.projects.materials.is_some()
            || self.projects.run_settings.is_some()
            || self.naming_active()
            || self.projects.large_confirmation.is_some()
    }
    pub(super) fn project_busy(&self) -> bool {
        self.projects.busy.is_some()
    }

    pub(super) fn registered_file(
        &self,
        id: FileId,
    ) -> Option<(&Project, &ServerRoot, &ProjectFileId)> {
        let project = self.projects.active_project()?;
        let source = self.workspace.file(id)?.source.as_ref()?;
        let root = project
            .roots()
            .iter()
            .find(|root| root.id() == source.root_id())?;
        self.workspace
            .root_binding(root.id())
            .is_some_and(|binding| root.matches_binding(binding))
            .then_some((project, root, source))
    }

    pub(super) fn copy_project_file_path(&mut self, file: FileId, kind: FilePathKind) -> Effect {
        let Some((_, root, source)) = self.registered_file(file) else {
            return Effect::None;
        };
        let relative = source.relative_path();
        let absolute;
        let path = match kind {
            FilePathKind::Name => relative.file_name(),
            FilePathKind::Relative => Some(relative.as_os_str()),
            FilePathKind::Absolute => {
                absolute = root.path().join(relative);
                Some(absolute.as_os_str())
            }
        };
        let Some(path) = path.and_then(path_display::path_text) else {
            self.projects.notice = Some(Key::ProjectPathNotUnicode);
            return Effect::Changed;
        };
        Effect::Clipboard(path.to_owned())
    }

    pub(super) fn external_open_available(&self) -> bool {
        cfg!(any(
            target_os = "linux",
            target_os = "macos",
            target_os = "windows"
        )) && !self.project_is_modal()
            && self.projects.opening_external.is_none()
    }

    pub(super) fn request_external_open(
        &mut self,
        file: FileId,
        target: ExternalOpenTarget,
    ) -> Effect {
        if !self.external_open_available() {
            return Effect::None;
        }
        let Some((project, root, source)) = self.registered_file(file) else {
            return Effect::None;
        };
        let request = ExternalOpenRequest {
            project: project.id(),
            source: source.clone(),
            binding: root.binding(),
            target,
        };
        self.projects.opening_external = Some(request.project);
        self.projects.external_notice = None;
        Effect::OpenExternal(request)
    }

    pub fn complete_external_open(
        &mut self,
        result: Result<ExternalOpenOutcome, ExternalOpenError>,
    ) {
        let Some(project) = self.projects.opening_external.take() else {
            return;
        };
        if self.workspace.project_id() != Some(project) {
            return;
        }
        let notice = match result {
            Ok(ExternalOpenOutcome::RequestDispatched) => return,
            Ok(ExternalOpenOutcome::RevealRequested) => Key::ProjectExternalRevealRequested,
            Err(ExternalOpenError::FileUnavailable) => Key::ProjectExternalFileUnavailable,
            Err(ExternalOpenError::PathUnsupported) => Key::ProjectExternalPathUnsupported,
            Err(ExternalOpenError::HandlerUnavailable) => Key::ProjectExternalHandlerUnavailable,
            Err(ExternalOpenError::HandlerFailed) => Key::ProjectExternalHandlerFailed,
        };
        self.projects.external_notice = Some((project, notice));
        if result.is_err() {
            self.notify_error(NotificationSource::Files, notice);
        }
    }

    fn external_notice(&self) -> Option<Key> {
        let (project, key) = self.projects.external_notice?;
        (self.workspace.project_id() == Some(project)).then_some(key)
    }

    pub fn open_project_manager(&mut self) -> Effect {
        if self.project_is_modal() {
            return Effect::None;
        }
        self.close_search();
        self.switcher = None;
        self.show_menu = false;
        self.projects.visible = true;
        self.projects.add_root_only = false;
        self.projects.root_dialog = None;
        if self.projects.busy.is_some() {
            Effect::Changed
        } else {
            self.projects.request(ProjectOperation::List)
        }
    }

    pub(super) fn open_add_root(&mut self) -> Effect {
        if self.project_is_modal()
            || self.project_busy()
            || self.projects.active_project().is_none()
        {
            return Effect::None;
        }
        self.close_search();
        self.switcher = None;
        self.show_menu = false;
        self.projects.visible = true;
        self.projects.add_root_only = true;
        self.projects.root_dialog = None;
        self.projects.notice = None;
        self.projects.root_name.clear();
        self.projects.root_path.clear();
        self.projects.picked_path = None;
        Effect::Changed
    }

    pub(super) fn root_actions_available(&self) -> bool {
        !self.project_busy() && !self.project_is_modal() && self.projects.opening_external.is_none()
    }

    pub(super) fn open_root_dialog(&mut self, root: ServerRootId, remove: bool) -> Effect {
        if !self.root_actions_available() {
            return Effect::None;
        }
        let blocked = self.workspace.root_pending_data(root);
        let Some(server) = self
            .projects
            .active_project()
            .and_then(|project| project.roots().iter().find(|r| r.id() == root))
        else {
            return Effect::None;
        };
        let path = server.path().to_path_buf();
        self.close_search();
        self.switcher = None;
        self.show_menu = false;
        self.projects.visible = true;
        self.projects.add_root_only = false;
        self.projects.root_dialog = Some(RootDialog { root, remove });
        self.projects.notice = blocked.then_some(Key::ProjectRootHasDrafts);
        self.projects.root_path = path_display::path_text(path.as_os_str())
            .map(str::to_owned)
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        self.projects.picked_path = Some(path);
        Effect::Changed
    }

    pub(super) fn select_server_root(&mut self, root: ServerRootId) -> Effect {
        if self.workspace.active_root() != Some(root) {
            self.dismiss_configuration_context();
        }
        if self.project_busy() || self.project_is_modal() {
            return Effect::None;
        }
        let Some(binding) = self.workspace.root_binding(root).cloned() else {
            return Effect::None;
        };
        let changed = self.workspace.select_root(root);
        let shown = if self.panel_visible(PanelId::Plugins) {
            self.show_panel(PanelId::Plugins)
        } else {
            self.show_panel(PanelId::Project)
        };
        if changed || shown {
            self.session_changed();
        }
        if self.workspace.root_health(root) == Some(crate::workspace::RootHealth::Pending) {
            // Следующий конечный запрос ленивого дерева уже имеет приоритет.
            return Effect::Changed;
        }
        if self
            .workspace
            .root_health(root)
            .is_some_and(|health| health.unavailable())
        {
            if self.projects.opening_external.is_some() {
                return Effect::Changed;
            }
            return self.retry_root(root);
        }
        let Some(project) = self.workspace.project_id() else {
            return Effect::Changed;
        };
        self.projects
            .request(ProjectOperation::ProbeRoot { project, binding })
    }

    pub(super) fn retry_root(&mut self, root: ServerRootId) -> Effect {
        if !self.root_actions_available() {
            return Effect::None;
        }
        let Some(expected) = self
            .projects
            .active_project()
            .filter(|p| p.roots().iter().any(|r| r.id() == root))
            .cloned()
        else {
            return Effect::None;
        };
        self.projects.request(ProjectOperation::MaintainRoot {
            expected,
            root,
            change: RootChange::Retry,
        })
    }

    pub(super) fn dismiss_project_notice(&mut self) -> Effect {
        if self.move_notice().is_some() {
            self.projects.move_notice = None;
            Effect::Changed
        } else if self.delete_notice().is_some() {
            self.projects.delete_notice = None;
            Effect::Changed
        } else if self.projects.notice.take().is_some() {
            Effect::Changed
        } else if self.external_notice().is_some() {
            self.projects.external_notice = None;
            Effect::Changed
        } else {
            Effect::None
        }
    }

    pub(super) fn request_file(&mut self, id: FileId) -> Effect {
        if self.project_busy() {
            return Effect::None;
        }
        if !self.workspace.can_open_tab(id) {
            self.projects.notice = Some(Key::ProjectTabLimit);
            return Effect::Changed;
        }
        let Some(project) = self.workspace.project_id() else {
            return Effect::None;
        };
        let Some(source) = self.workspace.file(id).and_then(|meta| meta.source.clone()) else {
            return Effect::None;
        };
        let was_open = self.workspace.open_files().contains(&id);
        let Some(binding) = self.workspace.root_binding(source.root_id()).cloned() else {
            return Effect::None;
        };
        let effect = self.projects.request(ProjectOperation::ReadFile {
            reference: None,
            binding,
            project,
            id,
            source,
        });
        if matches!(&effect, Effect::Project(ProjectOperation::ReadFile { .. })) {
            self.projects.pending_read = Some((id, was_open));
            self.workspace.begin_deferred_load(id);
        }
        effect
    }

    /// Загружаем вытесненную вкладку только в ответ на её активацию.
    /// Pending меняется на Loading до отправки задания; ошибка ждёт повтора.
    pub fn request_active_deferred(&mut self) -> Effect {
        if self.project_busy() || self.project_is_modal() || self.virtual_editor_active() {
            return Effect::None;
        }
        let Some(id) = self.workspace.active_file() else {
            return Effect::None;
        };
        if self
            .workspace
            .deferred_tab(id)
            .is_some_and(|tab| tab.state == crate::workspace::DeferredState::Pending)
        {
            self.request_file(id)
        } else {
            Effect::None
        }
    }

    /// Восстановленная или вновь выбранная вкладка изображения получает
    /// пиксели только когда она активна. Никакого фонового предчтения.
    pub fn request_active_image(&mut self) -> Effect {
        if self.project_busy() || self.project_is_modal() || self.virtual_editor_active() {
            return Effect::None;
        }
        let Some(id) = self.workspace.active_file() else {
            return Effect::None;
        };
        let Some(project) = self.workspace.project_id() else {
            return Effect::None;
        };
        let Some(source) = self.workspace.file(id).and_then(|meta| meta.source.clone()) else {
            return Effect::None;
        };
        if !self.workspace.begin_image_load(id) {
            return Effect::None;
        }
        let Some(binding) = self.workspace.root_binding(source.root_id()).cloned() else {
            return Effect::None;
        };
        self.projects.request(ProjectOperation::LoadImage {
            binding,
            project,
            id,
            source,
        })
    }

    pub fn dispatch_project(&mut self, action: ProjectAction) -> Effect {
        if matches!(action, ProjectAction::Open(_) | ProjectAction::Create)
            && self.nbt_pending_exit(self.workspace.open_files())
        {
            return Effect::None;
        }
        if self.delete_active()
            || self.move_active()
            || self.undo_active()
            || self.projects.materials.is_some()
        {
            return Effect::None;
        }
        if self.projects.visible
            && !self.project_busy()
            && matches!(action, ProjectAction::Open(_) | ProjectAction::Create)
        {
            self.remember_workspace_session();
        }
        let restore = match &action {
            ProjectAction::Open(id) => self.saved_project_session(*id).cloned().map(Box::new),
            _ => None,
        };
        let session = &mut self.projects;
        if !session.visible || session.busy.is_some() {
            return Effect::None;
        }
        match action {
            ProjectAction::EditProjectName(value) => session.project_name = value,
            ProjectAction::EditRootName(value) => session.root_name = value,
            ProjectAction::EditRootPath(value) => {
                session.root_path = value;
                session.picked_path = None;
            }
            ProjectAction::Create => {
                let name = session.project_name.trim();
                if name.is_empty() {
                    return Effect::None;
                }
                return session.request(ProjectOperation::Create(name.into()));
            }
            ProjectAction::Open(id) if session.list.iter().any(|entry| entry.id() == id) => {
                self.set_pending_panel_layout(restore.as_ref().map(|state| state.panels.clone()));
                return self
                    .projects
                    .request(ProjectOperation::Open { id, restore });
            }
            ProjectAction::Open(_) => return Effect::None,
            ProjectAction::AddRoot => {
                let Some(expected) = session.active.clone() else {
                    return Effect::None;
                };
                if session.root_name.trim().is_empty() || session.root_path.is_empty() {
                    return Effect::None;
                }
                let path = session
                    .picked_path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from(&session.root_path));
                if !path.is_absolute() {
                    session.notice = Some(Key::ProjectAbsolutePath);
                } else {
                    return session.request(ProjectOperation::AddRoot {
                        expected,
                        name: session.root_name.trim().into(),
                        path,
                    });
                }
            }
            ProjectAction::ManageRoot(root, remove) => {
                if session.root_dialog.is_some() || session.opening_external.is_some() {
                    return Effect::None;
                }
                session.visible = false;
                let effect = self.open_root_dialog(root, remove);
                if effect == Effect::None {
                    self.projects.visible = true;
                }
                return effect;
            }
            ProjectAction::Materials(root) => {
                if session.root_dialog.is_some() || session.opening_external.is_some() {
                    return Effect::None;
                }
                session.visible = false;
                let effect = self.open_materials(root);
                if effect == Effect::None {
                    self.projects.visible = true;
                }
                return effect;
            }
            ProjectAction::CheckRoot(root) => {
                if session.root_dialog.is_some() || session.opening_external.is_some() {
                    return Effect::None;
                }
                session.visible = false;
                self.workspace.select_root(root);
                self.session_changed();
                return self.retry_root(root);
            }
            ProjectAction::ConfirmRootChange => {
                let Some(dialog) = session.root_dialog else {
                    return Effect::None;
                };
                if self.workspace.root_pending_data(dialog.root) {
                    session.notice = Some(Key::ProjectRootHasDrafts);
                    return Effect::Changed;
                }
                let Some(expected) = session.active.clone() else {
                    return Effect::None;
                };
                let change = if dialog.remove {
                    RootChange::Remove
                } else {
                    let path = session
                        .picked_path
                        .clone()
                        .unwrap_or_else(|| PathBuf::from(&session.root_path));
                    if !path.is_absolute() {
                        session.notice = Some(Key::ProjectAbsolutePath);
                        return Effect::Changed;
                    }
                    RootChange::Relink(path)
                };
                return session.request(ProjectOperation::MaintainRoot {
                    expected,
                    root: dialog.root,
                    change,
                });
            }
            ProjectAction::Browse => {
                return session.request(ProjectOperation::BrowseDirectory(
                    self.localization.text(Key::ProjectChooserTitle),
                ));
            }
            ProjectAction::Close => {
                session.visible = false;
                session.add_root_only = false;
                session.root_dialog = None;
                session.notice = None;
                return Effect::Changed;
            }
        }
        Effect::Changed
    }

    pub fn complete_project(&mut self, completion: ProjectCompletion) -> Effect {
        let Some(busy) = self.projects.busy.take() else {
            return Effect::None; // Результат вне активной операции не меняет рабочую область.
        };
        if matches!(completion, ProjectCompletion::Failed) {
            self.notify_error(NotificationSource::Worker, Key::ProjectIoError);
        }
        self.invalidate_batch_clipboard_for_completion(&completion);
        if matches!(completion, ProjectCompletion::Failed)
            && matches!(
                busy,
                Key::ProjectMoveMoving
                    | Key::ProjectDeleteMoving
                    | Key::ProjectNameRunning
                    | Key::ProjectUndoRunning
                    | Key::ProjectCopyPasting
                    | Key::ProjectImporting
            )
        {
            self.clear_batch_clipboard();
        }

        let completion = match completion {
            ProjectCompletion::ConfigurationRead(result) => {
                return self.complete_configuration_read(result);
            }
            ProjectCompletion::Failed
                if busy == Key::ConfigurationUpdating && self.configuration_worker_failed() =>
            {
                return Effect::Changed;
            }
            ProjectCompletion::NamePrepared { task, result } => {
                return self.complete_name_prepare(*task, result);
            }
            ProjectCompletion::Named(update) => return self.complete_name(update),
            ProjectCompletion::Failed if self.name_worker_failed() => return Effect::Changed,
            ProjectCompletion::RunSettingsLoaded {
                task,
                result,
                configured_java,
            } => {
                return self.complete_run_settings_load(task, result, configured_java);
            }
            ProjectCompletion::RunJavaDiscovered { task, candidates } => {
                return self.complete_run_java(task, candidates);
            }
            ProjectCompletion::JavaInstallLocationPicked { task, result } => {
                return self.complete_java_location(task, result);
            }
            ProjectCompletion::JavaInstalled { task, result } => {
                return self.complete_java_install(task, result);
            }
            ProjectCompletion::Failed
                if matches!(
                    busy,
                    Key::JavaDownloadChoosingLocation | Key::JavaDownloadInstalling
                ) =>
            {
                return self.java_download_worker_failed();
            }
            ProjectCompletion::RunJavaPicked { task, result } => {
                return self.complete_run_java_pick(task, result);
            }
            ProjectCompletion::RunSettingsSaved { task, result } => {
                return self.complete_run_settings_save(task, result);
            }
            ProjectCompletion::Failed
                if matches!(
                    busy,
                    Key::RunSettingsLoading
                        | Key::RunSettingsDiscovering
                        | Key::RunSettingsCheckingJava
                        | Key::RunSettingsChoosingJava
                        | Key::RunSettingsSaving
                ) =>
            {
                return self.run_settings_worker_failed();
            }
            ProjectCompletion::MaterialsLoaded { task, result } => {
                return self.complete_materials(task, result);
            }
            ProjectCompletion::Failed if matches!(busy, Key::MaterialsLoading) => {
                return self.materials_worker_failed();
            }
            other => other,
        };
        let barrier = match &completion {
            ProjectCompletion::Opened(Ok(_))
            | ProjectCompletion::Created(Ok(_))
            | ProjectCompletion::Added(Ok(_)) => true,
            ProjectCompletion::RootMaintained(Ok(RootUpdate::Removed { .. })) => true,
            ProjectCompletion::RootMaintained(Ok(RootUpdate::Scanned { project, .. })) => self
                .projects
                .active_project()
                .is_none_or(|old| old.check_catalog_snapshot(project).is_err()),
            ProjectCompletion::Imported {
                result: Ok(_) | Err(ProjectError::ImportRollbackFailed),
                ..
            } => true,
            ProjectCompletion::Failed
                if matches!(
                    busy,
                    Key::ProjectImporting | Key::ProjectRootChecking | Key::ProjectAddingRoot
                ) =>
            {
                true
            }
            _ => false,
        };
        if barrier {
            self.undo_barrier();
            if !matches!(
                &completion,
                ProjectCompletion::Imported { result: Ok(_), .. }
            ) {
                self.clear_batch_clipboard();
            }
        }
        let completion = match completion {
            ProjectCompletion::Undone(update) => return self.complete_undo(update),
            ProjectCompletion::Batch(completion) => return self.complete_batch(completion),
            ProjectCompletion::Failed if self.batch_worker_failed() => return Effect::Changed,
            ProjectCompletion::Failed if self.undo_worker_failed() => return Effect::Changed,
            ProjectCompletion::CopyPrepared { task, result } => {
                return self.complete_copy_prepare(task, result);
            }
            ProjectCompletion::Pasted(update) => return self.complete_paste(update),
            ProjectCompletion::Failed if self.copy_worker_failed() => return Effect::Changed,
            ProjectCompletion::MovePrepared { task, result } => {
                return self.complete_move_prepare(task, result);
            }
            ProjectCompletion::Moved(update) => return self.complete_move(update),
            ProjectCompletion::Failed if self.move_worker_failed() => return Effect::Changed,
            ProjectCompletion::DeletePrepared { task, result } => {
                return self.complete_delete_prepare(task, result);
            }
            ProjectCompletion::Deleted(update) => return self.complete_delete(update),
            ProjectCompletion::Failed if self.delete_worker_failed() => return Effect::Changed,
            other => other,
        };
        let pending_read = self.projects.pending_read.take();
        self.sync_hocon_graph();
        // Даже при прежнем FileId не открываем вкладку по устаревшей карте:
        // декларация, корень или открытый буфер могли измениться за время чтения.
        if let ProjectCompletion::ReadFile {
            id,
            reference: Some(reference),
            result,
            ..
        } = &completion
            && (!self.reference_read_is_current(*id, reference)
                || (result.is_ok() && !reference.verified()))
        {
            self.workspace.cancel_deferred_load(*id);
            self.invalidate_hocon_reference(reference.origin());
            return Effect::Changed;
        }
        let opening = matches!(
            completion,
            ProjectCompletion::Opened(_) | ProjectCompletion::Failed
        );
        let automatic = opening && self.finish_startup_restore();
        let pending_layout = if opening {
            self.take_pending_panel_layout()
        } else {
            None
        };
        let mut changed = matches!(
            &completion,
            ProjectCompletion::Opened(Ok(_))
                | ProjectCompletion::Created(Ok(_))
                | ProjectCompletion::Added(Ok(_))
                | ProjectCompletion::RootMaintained(Ok(_))
                | ProjectCompletion::ReadFile { result: Ok(_), .. }
                | ProjectCompletion::Imported { result: Ok(_), .. }
        );
        let session = &mut self.projects;
        let pending_caret = self.pending_caret.take();
        match completion {
            ProjectCompletion::ConfigurationRead(_) => unreachable!("configuration handled above"),
            ProjectCompletion::NamePrepared { .. } | ProjectCompletion::Named(_) => {
                unreachable!("name completion handled above")
            }
            ProjectCompletion::RunSettingsLoaded { .. }
            | ProjectCompletion::RunJavaDiscovered { .. }
            | ProjectCompletion::RunJavaPicked { .. }
            | ProjectCompletion::RunSettingsSaved { .. }
            | ProjectCompletion::JavaInstallLocationPicked { .. }
            | ProjectCompletion::JavaInstalled { .. } => {
                unreachable!("run settings completion handled above")
            }
            ProjectCompletion::MaterialsLoaded { .. } => {
                unreachable!("material completion handled above")
            }
            ProjectCompletion::Undone(_)
            | ProjectCompletion::Batch(_)
            | ProjectCompletion::CopyPrepared { .. }
            | ProjectCompletion::Pasted(_)
            | ProjectCompletion::MovePrepared { .. }
            | ProjectCompletion::Moved(_)
            | ProjectCompletion::DeletePrepared { .. }
            | ProjectCompletion::Deleted(_) => {
                unreachable!("handled above")
            }
            ProjectCompletion::Listed(Ok(list)) => {
                session.list = list
                    .into_iter()
                    .map(|project| ProjectListEntry::from_project(&project))
                    .collect();
            }
            ProjectCompletion::Opened(Ok((project, workspace))) => {
                session.file_clipboard = None;
                session.batch_clipboard = None;
                session.delete_notice = None;
                session.move_notice = None;
                session.remember(project);
                session.visible = false;
                session.notice = if workspace.recovery_incomplete {
                    Some(Key::EditorRecoveryMissing)
                } else if workspace.restore_incomplete {
                    Some(Key::SessionFilesSkipped)
                } else {
                    (workspace.partial_roots() != 0).then_some(Key::ProjectPartialScan)
                };
                self.workspace = workspace;
                self.switcher = None;
                self.search = None;
                self.search_worker.cancel();
                self.reveal_caret = None;
                if let Some(layout) = pending_layout {
                    self.apply_panel_session(&layout);
                } else if !automatic {
                    self.visible[PanelId::Plugins.index()] = false;
                    self.visible[PanelId::Project.index()] = true;
                    self.restore_panels = None;
                    self.maximized_panel = None;
                    self.focus = FocusTarget::Panel(PanelId::Project);
                }
            }
            ProjectCompletion::Created(Ok((project, workspace))) => {
                session.file_clipboard = None;
                session.batch_clipboard = None;
                session.delete_notice = None;
                session.move_notice = None;
                session.remember(project);
                session.project_name.clear();
                session.root_name.clear();
                session.root_path.clear();
                session.picked_path = None;
                session.notice = Some(Key::ProjectCreated);
                self.workspace = workspace;
                self.switcher = None;
                self.search = None;
                self.search_worker.cancel();
                self.reveal_caret = None;
                self.visible[PanelId::Plugins.index()] = false;
                self.visible[PanelId::Project.index()] = true;
                self.restore_panels = None;
                self.maximized_panel = None;
                self.focus = FocusTarget::Panel(PanelId::Project);
            }
            ProjectCompletion::Added(Ok((mut project, root, tree))) => {
                if self.workspace.project_id() != Some(project.id()) {
                    return Effect::None;
                }
                if let Some(previous) = &session.active {
                    project.retain_artifact_snapshots(previous);
                }
                let previous_partial = self.workspace.partial_roots();
                self.workspace.append_root(
                    &root,
                    tree.as_ref().map(Some).map_err(|error| *error),
                    true,
                );
                session.remember(project);
                session.root_name.clear();
                session.root_path.clear();
                session.picked_path = None;
                session.visible = false;
                session.add_root_only = false;
                session.notice = if self.workspace.partial_roots() > previous_partial {
                    Some(Key::ProjectPartialScan)
                } else {
                    Some(Key::ProjectRootAdded)
                };
                self.search = None;
                self.search_worker.cancel();
                self.reveal_caret = None;
                self.switcher = None;
                self.visible[PanelId::Plugins.index()] = false;
                self.visible[PanelId::Project.index()] = true;
                self.focus = FocusTarget::Panel(PanelId::Project);
            }
            ProjectCompletion::RootProbed { root, result } => {
                if let Err(error) = result {
                    changed |= self.workspace.apply_root_failure(root, error);
                    session.notice = Some(error_key(error));
                    if self.workspace.root_binding(root).is_some() {
                        self.notify_project_failure(NotificationSource::Projects, error);
                    }
                }
            }
            ProjectCompletion::RootMaintained(Ok(update)) => {
                let (mut project, notice) = match update {
                    RootUpdate::Removed { project, root } => {
                        if self.workspace.remove_root(root).is_none() {
                            session.notice = Some(Key::ProjectRootBindingChanged);
                            return Effect::Changed;
                        }
                        (project, Key::ProjectRootRemoved)
                    }
                    RootUpdate::Scanned {
                        project,
                        root,
                        tree,
                    } => {
                        let Some(root) = project.roots().iter().find(|r| r.id() == root) else {
                            session.notice = Some(Key::ProjectRootBindingChanged);
                            return Effect::Changed;
                        };
                        let scan = tree.as_ref().map(Some).map_err(|error| *error);
                        if self.workspace.root_binding(root.id()) != Some(&root.binding()) {
                            if !self.workspace.relink_root(root, scan) {
                                session.notice = Some(Key::ProjectRootBindingChanged);
                                return Effect::Changed;
                            }
                        } else {
                            self.workspace.refresh_import_root(root.id());
                            self.workspace.replace_root_snapshot(root.id(), scan);
                        }
                        let notice = match self.workspace.root_health(root.id()) {
                            Some(crate::workspace::RootHealth::Missing) => Key::ProjectRootMissing,
                            Some(crate::workspace::RootHealth::Inaccessible) => {
                                Key::ProjectRootInaccessible
                            }
                            Some(crate::workspace::RootHealth::Partial) => Key::ProjectPartialScan,
                            _ => Key::ProjectRootUpdated,
                        };
                        (project, notice)
                    }
                };
                if let Some(previous) = &session.active {
                    project.retain_artifact_snapshots(previous);
                }
                session.remember(project);
                session.visible = false;
                session.root_dialog = None;
                session.picked_path = None;
                session.notice = Some(notice);
                self.search = None;
                self.search_worker.cancel();
                self.switcher = None;
                self.reveal_caret = None;
                if self.panel_visible(PanelId::Plugins) {
                    self.focus = FocusTarget::Panel(PanelId::Plugins);
                } else {
                    self.focus = FocusTarget::Panel(PanelId::Project);
                    self.visible[PanelId::Project.index()] = true;
                }
            }
            ProjectCompletion::RootMaintained(Err(error)) => {
                session.notice = Some(error_key(error));
                self.notify_project_failure(NotificationSource::Projects, error);
            }
            ProjectCompletion::ReadFile {
                reference,
                project,
                id,
                result: Ok(preview),
            } => {
                if self.workspace.project_id() != Some(project) {
                    return Effect::None;
                }
                if pending_read == Some((id, true)) && !self.workspace.open_files().contains(&id) {
                    // Пользователь закрыл отложенную вкладку во время чтения.
                    // Не воскрешаем её результатом фоновой операции.
                } else if self.workspace.accept_loaded_file(id, preview) {
                    self.focus = FocusTarget::Editor;
                    if pending_read == Some((id, false))
                        && let Some(tab) = self.workspace.large_text(id)
                        && tab.handle.needs_confirmation()
                        && tab.page.is_none()
                    {
                        session.large_serial = session.large_serial.wrapping_add(1);
                        session.large_confirmation = Some(large_text::LargeConfirmation {
                            id,
                            epoch: self.workspace.epoch(),
                            serial: session.large_serial,
                            full_limit: None,
                            handle: tab.handle.clone(),
                        });
                    }
                    if let Some(reference) = reference {
                        self.jump_to_verified_reference(id, &reference);
                    } else if let Some((file, line, column)) = pending_caret
                        && file == id
                        && self.workspace.has_preview(id)
                    {
                        self.jump_to_disk_match(file, line, column);
                    }
                } else {
                    self.workspace
                        .fail_deferred_load(id, crate::workspace::DeferredError::CacheFull);
                    session.notice = Some(Key::ProjectPreviewLimit);
                }
            }
            ProjectCompletion::FullFileRead { id, handle, result } => {
                if self.workspace.active_file() == Some(id)
                    && self.workspace.project_id() == Some(handle.project())
                    && let Some(tab) = self.workspace.large_text_mut(id)
                    && tab.loading
                    && tab.handle == handle
                {
                    tab.loading = false;
                    match result {
                        Ok(document) => {
                            if !self.workspace.insert_loaded(id, *document) {
                                if let Some(tab) = self.workspace.large_text_mut(id) {
                                    tab.full_error = Some(ProjectError::FileTooLarge);
                                }
                            } else {
                                changed = true;
                                self.focus = FocusTarget::Editor;
                            }
                        }
                        Err(error) => {
                            tab.full_error = Some(error);
                            if error == ProjectError::SaveConflict {
                                tab.error = Some(error);
                            }
                            changed |= self.workspace.apply_file_root_failure(id, error.into());
                            self.notify_project_failure(NotificationSource::Files, error);
                        }
                    }
                }
            }
            ProjectCompletion::ImageLoaded {
                project,
                id,
                result,
            } => {
                // Вкладку можно закрыть во время декодирования.
                // Поздний результат не воскрешает закрытую вкладку.
                if self.workspace.project_id() != Some(project) || !self.workspace.image_loading(id)
                {
                    return Effect::Changed;
                }
                match result {
                    Ok(file) => {
                        if !self.workspace.accept_loaded_file(id, file) {
                            self.workspace.fail_image_load(
                                id,
                                ImagePreviewError::Project(ProjectError::FileTooLarge),
                            );
                            session.notice = Some(Key::ProjectPreviewLimit);
                        }
                    }
                    Err(error) => {
                        if self.workspace.apply_file_root_failure(id, error) {
                            changed = true;
                            self.workspace.fail_deferred_load(
                                id,
                                crate::workspace::DeferredError::Read(error),
                            );
                            session.notice = Some(image_error_key(&error));
                        } else {
                            self.workspace.fail_image_load(id, error);
                        }
                        self.notify_file_preview_failure(error);
                    }
                }
            }
            ProjectCompletion::Picked(Ok(Some(path))) => {
                session.root_path = path_display::path_text(path.as_os_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                session.picked_path = Some(path);
            }
            ProjectCompletion::Picked(Ok(None)) => {}
            ProjectCompletion::Picked(Err(())) => {
                session.notice = Some(Key::ProjectPickerUnavailable);
                self.notify_error(NotificationSource::Projects, Key::ProjectPickerUnavailable);
            }
            ProjectCompletion::ImportChecked {
                panel,
                binding,
                project,
                root,
                target,
                sources,
                result: Ok(conflicts),
            } => {
                // Назначение было выбрано при drop. Смена видимой сборки
                // пока шла проверка не переносит файлы в другой корень.
                if self.workspace.project_id() != Some(project) {
                    return Effect::None;
                }
                if conflicts.count() == 0 {
                    return session.request(ProjectOperation::Import {
                        panel,
                        binding,
                        project,
                        root,
                        target,
                        sources,
                        mode: crate::domain::projects::ImportMode::NoReplace,
                    });
                }
                self.pending_import = Some(super::PendingImport {
                    panel,
                    binding,
                    project,
                    root,
                    target,
                    sources,
                    conflicts,
                });
            }
            ProjectCompletion::ImportChecked {
                project,
                root,
                result: Err(error),
                ..
            } => {
                changed |= self.workspace.apply_root_failure(root, error);
                session.notice = Some(error_key(error));
                if self.workspace.project_id() == Some(project) {
                    self.notify_project_failure(NotificationSource::Files, error);
                }
            }
            ProjectCompletion::Imported {
                panel,
                project,
                root,
                tree,
                result: Ok(files),
            } => {
                if self.workspace.project_id() != Some(project) {
                    return Effect::None;
                }
                self.workspace.refresh_imported_files(&files);
                session.notice = match tree {
                    Ok(tree) if self.workspace.replace_root(root, &tree) => {
                        if self.workspace.active_root() == Some(root)
                            && let Some(file) = files.iter().find(|file| file.root_id() == root)
                        {
                            self.workspace.reveal_named_entry(file, panel);
                        }
                        (self.workspace.partial_roots() != 0).then_some(Key::ProjectPartialScan)
                    }
                    _ => Some(Key::ProjectImportScanFailed),
                };
            }
            ProjectCompletion::Imported {
                project,
                root,
                tree,
                result: Err(ProjectError::ImportRollbackFailed),
                ..
            } => {
                if self.workspace.project_id() != Some(project) {
                    return Effect::None;
                }
                self.workspace.refresh_import_root(root);
                if let Ok(tree) = tree {
                    self.workspace.replace_root(root, &tree);
                }
                session.notice = Some(Key::ProjectImportRollbackFailed);
                self.notify_error(NotificationSource::Files, Key::ProjectImportRollbackFailed);
            }
            ProjectCompletion::Imported {
                project,
                root,
                result: Err(error),
                ..
            } => {
                changed |= self.workspace.apply_root_failure(root, error);
                session.notice = Some(error_key(error));
                if self.workspace.project_id() == Some(project) {
                    self.notify_project_failure(NotificationSource::Files, error);
                }
            }
            ProjectCompletion::Opened(Err(_)) if automatic => {
                self.notify_error(NotificationSource::Session, Key::SessionProjectUnavailable);
                self.clear_startup_project();
                let effect = self.open_project_manager();
                self.projects.notice = Some(Key::SessionProjectUnavailable);
                self.session_changed();
                return effect;
            }
            ProjectCompletion::Failed if automatic => {
                self.clear_startup_project();
                let effect = self.open_project_manager();
                self.projects.notice = Some(Key::SessionProjectUnavailable);
                self.session_changed();
                return effect;
            }
            ProjectCompletion::Listed(Err(error))
            | ProjectCompletion::Opened(Err(error))
            | ProjectCompletion::Created(Err(error))
            | ProjectCompletion::Added(Err(error)) => {
                session.notice = Some(error_key(error));
                self.notify_project_failure(NotificationSource::Projects, error);
            }
            ProjectCompletion::ReadFile {
                reference,
                project,
                id,
                result: Err(error),
            } => {
                if self.workspace.project_id() == Some(project)
                    && (pending_read != Some((id, true))
                        || self.workspace.open_files().contains(&id))
                {
                    changed |= self.workspace.apply_file_root_failure(id, error);
                    self.workspace
                        .fail_deferred_load(id, crate::workspace::DeferredError::Read(error));
                    session.notice = Some(image_error_key(&error));
                    self.notify_file_preview_failure(error);
                    if let Some(reference) = reference {
                        self.invalidate_hocon_reference(reference.origin());
                    }
                }
            }
            ProjectCompletion::Failed => {
                if let Some((id, _)) = pending_read {
                    self.workspace.fail_deferred_load(
                        id,
                        crate::workspace::DeferredError::Read(ImagePreviewError::Project(
                            ProjectError::Io(ErrorKind::Other),
                        )),
                    );
                }
                if let Some(id) = self.workspace.active_file() {
                    if let Some(tab) = self
                        .workspace
                        .large_text_mut(id)
                        .filter(|tab| tab.loading && tab.serial.is_none())
                    {
                        tab.loading = false;
                        tab.error = Some(ProjectError::Io(ErrorKind::Other));
                        tab.approved = false;
                    }
                    self.workspace.fail_image_load(
                        id,
                        ImagePreviewError::Project(ProjectError::Io(ErrorKind::Other)),
                    );
                }
                session.notice = Some(Key::ProjectIoError);
            }
        }
        if changed {
            self.session_changed();
        }
        match self.request_active_deferred() {
            Effect::None => Effect::Changed,
            effect => effect,
        }
    }
}

pub(super) fn image_error_key(error: &ImagePreviewError) -> Key {
    match error {
        ImagePreviewError::Project(error) => error_key(*error),
        ImagePreviewError::UnsupportedFormat => Key::ImageUnsupported,
        ImagePreviewError::InputTooLarge => Key::ImageInputLimit,
        ImagePreviewError::DimensionsTooLarge => Key::ImageDimensionsLimit,
        ImagePreviewError::DecodeFailed => Key::ImageDecodeFailed,
    }
}

fn root_health_key(error: ProjectError) -> Key {
    if error == ProjectError::Io(ErrorKind::NotFound) {
        Key::ProjectRootMissing
    } else {
        Key::ProjectRootInaccessible
    }
}

pub(super) fn error_key(error: ProjectError) -> Key {
    match error {
        ProjectError::Io(ErrorKind::NotFound)
        | ProjectError::ProjectNotFound
        | ProjectError::RootNotFound => Key::ProjectNotFound,
        ProjectError::Io(ErrorKind::PermissionDenied) => Key::ProjectPermissionError,
        ProjectError::StorageUnavailable
        | ProjectError::InvalidMetadata
        | ProjectError::MetadataTooLarge
        | ProjectError::IdExhausted => Key::ProjectStorageError,
        ProjectError::InvalidName => Key::ProjectInvalidName,
        ProjectError::DuplicateProjectName => Key::ProjectDuplicateName,
        ProjectError::DuplicateRootName => Key::ProjectDuplicateRootName,
        ProjectError::DuplicateRootPath => Key::ProjectDuplicateRootPath,
        ProjectError::RootBindingChanged => Key::ProjectRootBindingChanged,
        ProjectError::RunSettingsChanged => Key::RunSettingsChanged,
        ProjectError::InvalidRunSettings => Key::RunSettingsInvalidJava,
        ProjectError::RootUnavailable(kind) => root_health_key(ProjectError::Io(kind)),
        ProjectError::RootHasDrafts => Key::ProjectRootHasDrafts,
        ProjectError::RootLimit => Key::ProjectRootLimit,
        ProjectError::RootOverlapsStorage => Key::ProjectRootOverlapsStorage,
        ProjectError::InvalidRoot => Key::ProjectInvalidRoot,
        ProjectError::InvalidFilePath => Key::ProjectInvalidFilePath,
        ProjectError::FileTooLarge => Key::ProjectFileTooLarge,
        ProjectError::InvalidText => Key::ProjectInvalidText,
        ProjectError::Io(_) => Key::ProjectIoError,
        ProjectError::SaveConflict => Key::EditorSaveConflict,
        ProjectError::SaveUnsupported => Key::EditorReadOnly,
        ProjectError::RecoveryConflict | ProjectError::RecoveryLimit => Key::EditorRecoveryError,
        ProjectError::ImportSourceInvalid
        | ProjectError::ImportTargetInvalid
        | ProjectError::ImportDestinationInvalid => Key::ProjectImportInvalid,
        ProjectError::ImportDestinationChanged => Key::ProjectImportChanged,
        ProjectError::ImportRollbackFailed => Key::ProjectImportRollbackFailed,
        ProjectError::ImportUnsupported => Key::ProjectImportUnsupported,
        ProjectError::DeleteInvalidFile => Key::ProjectDeleteInvalid,
        ProjectError::DeleteChanged => Key::ProjectDeleteChanged,
        ProjectError::DeleteHasDraft => Key::ProjectDeleteHasDraft,
        ProjectError::DeleteDraftUnverifiable => Key::ProjectDeleteDraftUnverifiable,
        ProjectError::BatchLimit => Key::ProjectBatchLimit,
        ProjectError::DeleteAliasLimit => Key::ProjectDeleteAliasLimit,
        ProjectError::DeleteTrashUnavailable => Key::ProjectDeleteTrashUnavailable,
        ProjectError::DeleteUnsupported => Key::ProjectDeleteUnsupported,
        ProjectError::MoveInvalid => Key::ProjectMoveInvalid,
        ProjectError::MoveChanged => Key::ProjectMoveChanged,
        ProjectError::MoveDestinationExists => Key::ProjectMoveExists,
        ProjectError::MoveCrossMount => Key::ProjectMoveCrossMount,
        ProjectError::MoveHasDraft => Key::ProjectMoveHasDraft,
        ProjectError::MoveDraftUnverifiable => Key::ProjectMoveDraftUnverifiable,
        ProjectError::MoveUnavailable => Key::ProjectMoveUnavailable,
        ProjectError::NameInvalid => Key::ProjectEntryNameInvalid,
        ProjectError::NameChanged => Key::ProjectNameChanged,
        ProjectError::NameExists => Key::ProjectNameExists,
        ProjectError::NameRegisteredRoot => Key::ProjectNameRegisteredRoot,
        ProjectError::NamePrivateStorage => Key::ProjectNamePrivateStorage,
        ProjectError::NameHasDraft => Key::ProjectNameHasDraft,
        ProjectError::NameUnverifiable => Key::ProjectNameUnverifiable,
        ProjectError::NameUnavailable => Key::ProjectNameUnavailable,
        ProjectError::CopyInvalid => Key::ProjectCopyInvalid,
        ProjectError::CopySourceUnsupported => Key::ProjectCopySourceUnsupported,
        ProjectError::CopyChanged => Key::ProjectCopyChanged,
        ProjectError::CopyExists => Key::ProjectCopyExists,
        ProjectError::CopyHasDraft => Key::ProjectCopyHasDraft,
        ProjectError::CopyDraftUnverifiable => Key::ProjectCopyDraftUnverifiable,
        ProjectError::CopyUnavailable => Key::ProjectCopyUnavailable,
        ProjectError::UndoChanged => Key::ProjectUndoChanged,
        ProjectError::UndoDestinationExists => Key::ProjectUndoExists,
        ProjectError::UndoUnavailable => Key::ProjectUndoUnavailable,
        ProjectError::UndoHasDraft => Key::ProjectUndoHasDraft,
        ProjectError::UndoDraftUnverifiable => Key::ProjectUndoDraftUnverifiable,
    }
}
