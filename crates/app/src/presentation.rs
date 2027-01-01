//! Состояние рабочей области и обработка намерений пользователя.
//! Ни графический API, ни раскладка окна не входят в этот слой.

mod build_live;
mod colors;
pub use colors::ColorsModel;
mod completion;
pub(crate) mod language;
pub use completion::{
    CatalogPin, CompletionCandidate, CompletionCase, CompletionItems, CompletionOutcome,
    CompletionRequest, CompletionTarget,
};
mod configuration;
pub(crate) use configuration::ConfigurationReadData;
pub use configuration::{
    ConfigurationChange, ConfigurationFieldRow, ConfigurationFieldSpec, ConfigurationFile,
    ConfigurationGroup, ConfigurationGroupRow, ConfigurationModel, ConfigurationRead,
    ConfigurationReadResult, ConfigurationSecretInput, ConfigurationSecretModel,
    ConfigurationTarget, ConfigurationValue, ConfigurationValueKind,
    MAX_CONFIGURATION_SECRET_BYTES,
};
pub mod diagnostic;
mod diagnostic_reason;
mod editing;
mod hocon_navigation;
pub use hocon_navigation::ReferenceRead;
mod editor_popup;
pub(crate) mod hocon_graph;
pub use editor_popup::{EditorFoldGroup, EditorMenuEntry, EditorMenuIntent, EditorPopupOwner};
#[cfg(test)]
mod folding_tests;
mod logs;
mod notifications;
mod panels;
pub(crate) mod plugin_board;
mod plugins;
mod problems;
mod projects;
mod resource_browser;
mod search;
mod server_run;
mod session;
mod settings;
pub use crate::extensions::{InstalledExtension, ManagedExtension, PackageChange};
pub use msstudio_extensions::DisabledExtensions;
pub use msstudio_projects::keymap::KeymapIssue;
pub use settings::{ColorPreviewResourceStatus, SettingsAction, SettingsModel, SettingsPage};
mod settings_extensions;
mod settings_storage;
pub use msstudio_projects::cache_storage::CacheKind;
pub use settings_extensions::{PackageReviewModel, PackageSettingsModel};
pub use settings_storage::{
    StorageConfirmation, StorageKinds, StorageOutcome, StoragePhase, StorageProgressModel,
    StorageRequest, StorageResult, StorageRow, StorageSettingsModel, StorageWork,
};

use crate::domain::{
    config_search::SearchWorker,
    projects::ServerRootId,
    session::{DEFAULT_SIDE_WIDTH, MAX_SIDE_WIDTH},
};
pub use crate::workspace::editor_commands::{
    Operation as EditorOperation, diagnostic::DiagnosticDirection,
};
pub use crate::workspace::{BufferView, EditorBatch, EditorFeedback, EditorInput, EditorMove};
pub(crate) use build_live::BuildRequest;
pub use editing::EditExit;
pub use logs::{
    DisplayLogPage, LogByteMap, LogOperation, LogQueryEdit, LogRequest, LogResult, LogViewerModel,
    LogsModel, severity_style,
};
pub use notifications::{
    Notification, NotificationAction, NotificationSeverity, NotificationSource, NotificationsModel,
};
pub use panels::*;
pub use plugin_board::{
    PluginBoardAction, PluginBoardCompleted, PluginBoardIssues, PluginBoardModel,
    PluginBoardRequest,
};
pub use plugins::{PluginRow, PluginsModel};
#[cfg(any(test, feature = "test-support"))]
pub use problems::fixture_with_problem;
pub use problems::{ProblemsModel, diagnostic_error_key, diagnostic_error_text};
#[cfg(test)]
pub use projects::JavaDownloadSignal;
#[cfg(any(test, feature = "test-support"))]
pub use projects::RunSettingsTask;
pub use projects::display_native_path;
pub use projects::{
    ArgumentTable, HeapKind, JavaCatalogEvent, JavaCatalogRequest, JavaDownloadAction,
    JavaDownloadModel, RunSettingsAction, RunSettingsModel, RunSettingsTab,
};
pub use projects::{
    BatchCommand, BatchCompletion, BatchDialogModel, BatchInput, BatchOwner, BatchWork,
    TreeBatchDragProof, TreeBatchIntent, TreeBatchSeed,
};
pub use projects::{
    CopyTask, DeleteDecision, DeleteDialogModel, DeleteTask, DeleteUncertainModel, DeleteUpdate,
    ExternalOpenError, ExternalOpenOutcome, ExternalOpenRequest, ImportConflictModel,
    ImportResolution, ImportTarget, LargeDialogModel, LargePageAction, LargeReadRequest,
    MaterialAction, MaterialDialogModel, MaterialDialogState, MoveDecision, MoveDialogModel,
    MoveTask, MoveUncertainModel, MoveUpdate, NameAction, NameModel, NameRun, NameTask, NameUpdate,
    PasteTask, PasteUpdate, ProjectAction, ProjectCompletion, ProjectManagerModel,
    ProjectOperation, RootChange, RootUpdate, TreeMoveIntent, TreeMoveSeed, TreePathOwner,
    UndoDecision, UndoDialogModel, UndoTask, UndoUncertainModel, UndoUpdate,
};
#[cfg(any(test, feature = "test-support"))]
pub use projects::{ProjectListEntry, RootDialog};
pub use resource_browser::{
    ResourceAction, ResourceCacheRequest, ResourceCatalogRequest, ResourceHandle, ResourceListRow,
    ResourcePart, ResourcePlayRequest, ResourcePreloadModel, ResourcePreloadPhase,
    ResourcePreloadRequest, ResourceProgressModel, ResourceReadiness, ResourceReadinessModel,
    ResourceRow, ResourceTab, ResourceVariantRow, ResourcesModel, resource_error_key,
};
pub use search::{
    ContentRow, ContentSummary, SearchAction, SearchEntry, SearchIcon, SearchModel, SearchTab,
};
pub use server_run::RunModel;
use std::path::PathBuf;

use crate::localization::Localization;
use search::SearchSession;

use crate::workspace::{
    FileId, FolderId, TabGroup, TreeId, TreeMovement, TreePanel, TreeSelectionMode, Workspace,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PanelId {
    Project,
    Terminal,
    Logs,
    Plugins,
    Notifications,
    Problems,
    Server,
    Configuration,
    Colors,
    Resources,
}

impl PanelId {
    pub const ALL: [Self; 10] = [
        Self::Project,
        Self::Terminal,
        Self::Logs,
        Self::Plugins,
        Self::Notifications,
        Self::Problems,
        Self::Server,
        Self::Configuration,
        Self::Colors,
        Self::Resources,
    ];

    pub const fn is_bottom(self) -> bool {
        matches!(
            self,
            Self::Terminal | Self::Problems | Self::Server | Self::Colors
        )
    }

    const fn index(self) -> usize {
        match self {
            Self::Project => 0,
            Self::Terminal => 1,
            Self::Logs => 2,
            Self::Plugins => 3,
            Self::Notifications => 4,
            Self::Problems => 5,
            Self::Server => 6,
            Self::Configuration => 7,
            Self::Colors => 8,
            Self::Resources => 9,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FocusTarget {
    Editor,
    Panel(PanelId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PanelSizes {
    /// Предпочтительные ширины в логических единицах, без временного сжатия.
    pub project_width: u16,
    pub logs_width: u16,
    pub plugins_width: u16,
    pub notifications_width: u16,
    pub configuration_width: u16,
    pub resources_width: u16,
    /// Высота нижней панели по-прежнему в базисных пунктах.
    pub terminal_ratio: u16,
    pub problems_ratio: u16,
    pub server_ratio: u16,
    pub colors_ratio: u16,
}

impl Default for PanelSizes {
    fn default() -> Self {
        Self {
            project_width: DEFAULT_SIDE_WIDTH,
            logs_width: DEFAULT_SIDE_WIDTH,
            plugins_width: DEFAULT_SIDE_WIDTH,
            notifications_width: DEFAULT_SIDE_WIDTH,
            configuration_width: DEFAULT_SIDE_WIDTH,
            resources_width: DEFAULT_SIDE_WIDTH,
            terminal_ratio: 3300,
            problems_ratio: 3300,
            server_ratio: 3300,
            colors_ratio: crate::domain::session::default_colors_panel().ratio,
        }
    }
}

impl PanelSizes {
    fn resize(&mut self, panel: PanelId, value: u16) -> bool {
        let (size, limit) = match panel {
            PanelId::Project => (&mut self.project_width, MAX_SIDE_WIDTH),
            PanelId::Logs => (&mut self.logs_width, MAX_SIDE_WIDTH),
            PanelId::Plugins => (&mut self.plugins_width, MAX_SIDE_WIDTH),
            PanelId::Notifications => (&mut self.notifications_width, MAX_SIDE_WIDTH),
            PanelId::Configuration => (&mut self.configuration_width, MAX_SIDE_WIDTH),
            PanelId::Resources => (&mut self.resources_width, MAX_SIDE_WIDTH),
            PanelId::Terminal => (&mut self.terminal_ratio, 10_000),
            PanelId::Problems => (&mut self.problems_ratio, 10_000),
            PanelId::Server => (&mut self.server_ratio, 10_000),
            PanelId::Colors => (&mut self.colors_ratio, 10_000),
        };
        let target = value.min(limit);
        if *size == target {
            return false;
        }
        *size = target;
        true
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SwitchTarget {
    File(FileId),
    Panel(PanelId),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SwitchMovement {
    Next,
    Previous,
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FilePathKind {
    Name,
    Relative,
    Absolute,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ExternalOpenTarget {
    FileManager,
    AssociatedApplication,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum WindowAction {
    Minimize,
    ToggleMaximize,
    Close,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Action {
    Unavailable,
    TogglePanel(PanelId),
    ActivatePanel(PanelId),
    FocusPanel(PanelId),
    HidePanel(PanelId),
    HideActivePanel,
    Notification(NotificationAction),
    Resource(ResourceAction),
    CancelStorageOperation(u64),
    ToggleAllPanels,
    TogglePanelMaximized(PanelId),
    /// Боковая ширина — логические единицы, нижняя высота — базисные пункты.
    ResizePanel(PanelId, u16),
    ResizeServerConsole(u16),
    FocusEditor,
    SetCaret(FileId, usize, usize),
    OpenHoconUsage {
        file: FileId,
        snapshot: u64,
        declaration: usize,
        usage: usize,
    },
    NavigateStickyScope(
        FileId,
        u64,
        u64,
        crate::domain::editor_engine::Revision,
        usize,
    ),
    ToggleFold(
        FileId,
        u64,
        u64,
        crate::domain::editor_engine::Revision,
        u64,
        u32,
    ),
    ExpandFold(
        FileId,
        u64,
        u64,
        crate::domain::editor_engine::Revision,
        u32,
        u32,
    ),
    SetFoldGroup(
        FileId,
        u64,
        u64,
        crate::domain::editor_engine::Revision,
        u64,
        EditorFoldGroup,
    ),
    CopyEditorReference(EditorPopupOwner),
    FindEditorSelection(EditorPopupOwner),
    NavigateDiagnostic(FileId, DiagnosticDirection),
    NavigateDiagnosticAt(
        FileId,
        u64,
        Option<crate::domain::editor_engine::Revision>,
        usize,
    ),
    SetTreeScroll(ServerRootId, u32, u32),
    SelectRoot(ServerRootId),
    AddServerRoot,
    ChangeRootPath(ServerRootId),
    RemoveServerRoot(ServerRootId),
    RetryRoot(ServerRootId),
    OpenMaterials(ServerRootId),
    OpenPluginDependencies(ServerRootId),
    PluginBoard(ServerRootId, PluginBoardAction),
    OpenRunSettings(ServerRootId),
    OpenSettings,
    HideHoconUsageLenses,
    HideAllCodeVision,
    SearchLogs,
    MeasureLogDurations(u64, [usize; crate::domain::projects::DURATION_BATCH], usize),
    SelectLog(u64, usize),
    OpenLog(u64, usize),
    ActivateLog(u64),
    CloseLog(u64),
    PageLog(u64, projects::LargePageAction),
    PageLargeFile(FileId, projects::LargePageAction),
    ResolveLargeFile(FileId, u64, bool),
    OpenEconomicFile(FileId),
    RunServer(ServerRootId),
    RerunServer(ServerRootId, crate::domain::terminal::TabId),
    StopServer(crate::domain::terminal::TabId),
    ShowServerConsole(crate::domain::terminal::TabId),
    SetEditorScroll(FileId, u32, u32),
    ToggleMenu,
    CloseMenu,
    Escape,
    SelectTreeNode(TreeId),
    SelectPluginNode(plugins::PluginTarget),
    ActivatePluginNode(plugins::PluginTarget),
    TogglePluginFolder(plugins::PluginTarget),
    MovePluginSelection(TreeMovement),
    ClearTreeSelection(TreePanel, ServerRootId, u64),
    SelectTreeMember(TreePanel, ServerRootId, u64, TreeId, TreeSelectionMode),
    MoveTreeRange(
        TreePanel,
        ServerRootId,
        u64,
        TreeMovement,
        TreeSelectionMode,
    ),
    SetPluginsScroll(ServerRootId, u32, u32),
    ActivateSelectedPluginNode,
    ActivateTreeNode(TreeId),
    ActivateSelectedTreeNode,
    MoveTreeSelection(TreeMovement),
    ToggleFolder(FolderId),
    ExpandTreeDropFolder(TreeMoveIntent),
    ResolveImport(ImportResolution),
    PrepareMove(TreeMoveIntent),
    PrepareTreeBatch(TreeBatchSeed, BatchCommand),
    MoveTreeBatch(TreeBatchIntent),
    ExpandBatchDropFolder(TreeBatchIntent),
    ResolveTreeBatch(bool),
    ForgetTreeBatchUndo,
    CancelTreeCut,
    TreePasteAmbiguous,
    SelectAllTree(TreePanel, ServerRootId, u64),
    ResolveMove(MoveDecision),
    DismissMoveUncertain,
    PrepareDelete(FileId),
    ResolveDelete(DeleteDecision),
    DismissDeleteUncertain,
    SelectConfigurationGroup(ConfigurationGroup),
    SetConfiguration(configuration::ConfigurationChange),
    ToggleConfigurationSecret(ConfigurationTarget, u8),
    BeginConfigurationSecretEdit(ConfigurationTarget, u8),
    CancelConfigurationSecret,
    OpenFile(FileId),
    OpenFileAt(FileId, usize, usize),
    CaretRevealHandled(FileId),
    RetrySave(FileId),
    SaveNbt(FileId),
    ManageProjects,
    DismissProjectNotice,
    OpenSearch,
    RevealFile(FileId),
    CopyFilePath(FileId, FilePathKind),
    CopyTreePath(TreeId, FilePathKind),
    CopyTreeMenuPath(TreePathOwner, FilePathKind),
    NewEntry(crate::domain::projects::EntryKind, Option<TreeId>),
    RenameEntry(TreeId),
    UndoTreeFile,
    ResolveUndo(UndoDecision),
    DismissUndoUncertain,
    CopyTreeFile(FileId),
    PasteTreeFile(Option<TreeId>),
    OpenFileExternally(FileId, ExternalOpenTarget),
    CloseFile(FileId),
    CloseFocusedContent,
    CloseFileGroup(FileId, TabGroup),
    NextFile,
    PreviousFile,
    ShowSwitcher(bool),
    MoveSwitcher(SwitchMovement),
    ConfirmSwitcher,
    ChooseSwitcher(SwitchTarget),
    Window(WindowAction),
}

#[derive(Debug, PartialEq)]
pub enum Effect {
    None,
    Changed,
    AppearanceChanged,
    DownloadMinecraftFonts(String),
    ChooseColorPreviewFont(u64),
    Window(WindowAction),
    Project(ProjectOperation),
    Clipboard(String),
    OpenExternal(ExternalOpenRequest),
    StartServer(Box<crate::domain::projects::ServerLaunch>),
    RerunServer(
        Box<crate::domain::projects::ServerLaunch>,
        crate::domain::terminal::TabId,
    ),
    StopServer(crate::domain::terminal::TabId),
    ShowServerConsole(crate::domain::terminal::TabId),
}

pub struct Presentation {
    workspace: Workspace,
    projects: projects::Projects,
    logs: logs::LogsState,
    notifications: notifications::Notifications,
    session: session::Session,
    settings: settings::SettingsState,
    configuration: configuration::ConfigurationState,
    resources: resource_browser::ResourcesState,
    visible: [bool; PanelId::ALL.len()],
    restore_panels: Option<([bool; PanelId::ALL.len()], Option<PanelId>)>,
    focus: FocusTarget,
    panel_history: Vec<PanelId>,
    build_live: build_live::BuildLive,
    hocon_active: Option<Box<hocon_graph::Active>>,
    hocon_staged: Option<Box<hocon_graph::Candidate>>,
    hocon_notices: Option<hocon_graph::PublishedNotices>,
    // Последнее подтверждённое предупреждение, не временная фаза повторной проверки.
    hocon_lookup_generation: u64,
    language_generation: Option<u64>,
    hocon_usage_hint: Option<(FileId, usize, usize)>,
    plugin_board: plugin_board::PluginBoard,
    sizes: PanelSizes,
    server_console_ratio: crate::domain::session::ServerConsoleRatio,
    maximized_panel: Option<PanelId>,
    show_menu: bool,
    switcher: Option<SwitchTarget>,
    search: Option<SearchSession>,
    search_worker: SearchWorker,
    // Координаты ожидают успешного чтения файла; раскрытие редактора — одноразовое UI-намерение.
    pending_caret: Option<(FileId, usize, usize)>,
    reveal_caret: Option<FileId>,
    localization: Localization,
    pending_import: Option<PendingImport>,
    colors: Option<Box<crate::color_workbench::Workbench>>,
    color_presets: crate::domain::session::ColorPresets,
}

struct PendingImport {
    panel: TreePanel,
    binding: crate::domain::projects::RootBinding,
    project: crate::domain::projects::ProjectId,
    root: ServerRootId,
    target: Option<PathBuf>,
    sources: Vec<PathBuf>,
    conflicts: crate::domain::projects::ImportConflicts,
}

#[cfg(any(test, feature = "test-support"))]
impl Default for Presentation {
    fn default() -> Self {
        Self::demo(Localization::russian())
    }
}

impl Presentation {
    /// Лёгкая проверка адресата графической публикации, а не фокуса клавиатуры.
    /// Рабочий поток не должен загружать результат прошлого файла после смены вкладки.
    pub fn color_preview_target(
        &self,
    ) -> Option<(u64, FileId, u64, crate::domain::editor_engine::Revision)> {
        let id = self.workspace.active_file()?;
        if self.virtual_editor_active() || !self.workspace.can_edit(id) {
            return None;
        }
        Some((
            self.workspace.epoch(),
            id,
            self.workspace.edit_generation(id),
            self.workspace.editor_buffer_view(id)?.revision,
        ))
    }

    /// У изменений видимого документа ещё ожидается снимок от автосохранения.
    pub fn color_preview_waits_for_analysis(&self, id: FileId) -> bool {
        self.workspace.waits_for_preview_analysis(id)
    }

    /// Предпросмотр всегда относится к сборке открытого файла,
    /// даже если в дереве выбрана другая сборка.
    pub fn editor_minecraft_version(&self) -> Option<&str> {
        self.minecraft_font_version(self.registered_file(self.workspace.active_file()?)?.1)
    }

    /// Загрузки из настроек относятся к выбранной сборке, а не к открытой вкладке.
    pub fn settings_minecraft_version(&self) -> Option<&str> {
        let id = self.workspace.active_root()?;
        let project = self.projects.active_project()?;
        let root = project.roots().iter().find(|r| r.id() == id)?;
        if !root.matches_binding(self.workspace.root_binding(id)?) {
            return None;
        }
        self.minecraft_font_version(root)
    }

    fn minecraft_font_version<'a>(
        &self,
        root: &'a crate::domain::projects::ServerRoot,
    ) -> Option<&'a str> {
        if self
            .workspace
            .root_health(root.id())
            .is_none_or(|health| health.unavailable())
        {
            return None;
        }
        match root.core()? {
            crate::domain::projects::CoreDetection::Detected { core } => {
                core.minecraft_version.as_deref()
            }
            _ => None,
        }
    }

    pub fn new(localization: Localization) -> Self {
        Self {
            workspace: Workspace::default(),
            projects: projects::Projects::default(),
            logs: logs::LogsState::default(),
            notifications: notifications::Notifications::default(),
            session: session::Session::default(),
            settings: settings::SettingsState::default(),
            configuration: configuration::ConfigurationState::default(),
            resources: Default::default(),
            visible: [
                true, true, false, false, false, false, false, false, false, false,
            ],
            colors: None,
            color_presets: Default::default(),
            restore_panels: None,
            focus: FocusTarget::Editor,
            panel_history: Vec::new(),
            build_live: build_live::BuildLive::default(),
            hocon_active: None,
            hocon_staged: None,
            hocon_notices: None,
            hocon_lookup_generation: 0,
            language_generation: None,
            hocon_usage_hint: None,
            plugin_board: Default::default(),
            sizes: PanelSizes::default(),
            server_console_ratio: crate::domain::session::ServerConsoleRatio::default(),
            maximized_panel: None,
            show_menu: false,
            switcher: None,
            search: None,
            search_worker: SearchWorker::new(
                Err(crate::domain::projects::ProjectError::StorageUnavailable),
                || {},
            ),
            pending_caret: None,
            reveal_caret: None,
            localization,
            pending_import: None,
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn demo(localization: Localization) -> Self {
        Self {
            workspace: Workspace::demo(),
            ..Self::new(localization)
        }
    }
    #[cfg(all(any(test, feature = "test-support"), any(target_os = "linux", windows)))]
    pub fn editable_demo(localization: Localization) -> Self {
        let mut workspace = Workspace::editor_fixture();
        let id = FileId::PluginDescriptor;
        assert!(
            workspace.insert_loaded(
                id,
                crate::workspace::LoadedDocument::new(
                    "first: value
second: value
third: value
"
                    .into(),
                    Ok(None),
                    std::path::Path::new("fixture.yml"),
                ),
            )
        );
        assert!(workspace.can_edit(id));
        Self {
            workspace,
            ..Self::new(localization)
        }
    }

    pub fn terminal_directory(&self) -> crate::domain::terminal::Directory {
        use crate::domain::terminal::Directory;
        let Some(root) = self.workspace.active_root() else {
            return Directory::Home;
        };
        if self
            .workspace
            .root_health(root)
            .is_none_or(|health| health.unavailable())
        {
            return Directory::Unavailable;
        }
        match (
            self.workspace.project_id(),
            self.workspace.root_binding(root),
        ) {
            (Some(project), Some(binding)) => Directory::Assembly {
                project,
                binding: binding.clone(),
            },
            _ => Directory::Unavailable,
        }
    }

    pub fn terminal_visible(&self) -> bool {
        self.panel_visible(PanelId::Terminal)
    }
    pub fn terminal_focus(&self) -> bool {
        self.terminal_visible() && self.console_focus()
    }

    pub fn console_panel(&self) -> Option<PanelId> {
        if self.panel_visible(PanelId::Server) {
            Some(PanelId::Server)
        } else if self.terminal_visible() {
            Some(PanelId::Terminal)
        } else {
            None
        }
    }

    pub fn console_focus(&self) -> bool {
        self.console_panel()
            .is_some_and(|panel| self.focus == FocusTarget::Panel(panel))
            && !self.project_is_modal()
            && self.search.is_none()
            && self.switcher.is_none()
            && !self.show_menu
    }

    pub fn model(&self) -> WorkbenchModel {
        WorkbenchModel::from_state(self)
    }

    pub fn can_open_search(&self) -> bool {
        self.search.is_none()
            && self.switcher.is_none()
            && !self.project_is_modal()
            && !self.project_busy()
    }

    pub fn search_model(&self) -> Option<SearchModel<'_>> {
        self.search.as_ref().map(SearchSession::model)
    }

    pub fn configure_search_wake(
        &mut self,
        repository: Result<
            crate::domain::projects::ProjectRepository,
            crate::domain::projects::ProjectError,
        >,
        wake: impl Fn() + Send + Sync + 'static,
    ) {
        self.search_worker = SearchWorker::new(repository, wake);
    }

    pub fn poll_search(&mut self) -> bool {
        let Some(search) = &mut self.search else {
            return false;
        };
        self.search_worker
            .take_completion()
            .is_some_and(|completion| search.complete_content(completion, &self.workspace))
    }

    fn close_search(&mut self) -> bool {
        let closed = self.search.take().is_some();
        if closed {
            self.search_worker.cancel();
        }
        closed
    }

    pub(super) fn complete_search_index(&mut self) {
        if let Some(search) = &mut self.search
            && search.index_ready(&self.workspace)
        {
            search.restart_content(
                &mut self.search_worker,
                self.projects.active_project(),
                &self.workspace,
            );
        }
    }

    pub(super) fn search_tree_changed(&mut self) {
        if let Some(search) = &mut self.search
            && search.tree_changed(&self.workspace)
        {
            search.restart_content(
                &mut self.search_worker,
                self.projects.active_project(),
                &self.workspace,
            );
        }
    }

    pub fn dispatch_search(&mut self, action: SearchAction) -> Effect {
        let Some(search) = &mut self.search else {
            return Effect::None;
        };
        let query_changed = matches!(
            &action,
            SearchAction::EditQuery(_) | SearchAction::SetTab(_) | SearchAction::MoveTab { .. }
        );
        let changed = match action {
            SearchAction::EditQuery(query) => search.set_query(query, &self.workspace),
            SearchAction::SetTab(tab) => search.set_tab(tab, &self.workspace),
            SearchAction::MoveTab { forward } => search.change_tab(forward, &self.workspace),
            SearchAction::MoveSelection { forward } => search.move_selection(forward),
            SearchAction::Confirm => {
                let Some(action) = search.selected() else {
                    return Effect::None;
                };
                return self.activate_search_result(action);
            }
            SearchAction::Choose(action) if search.contains(action) => {
                return self.activate_search_result(action);
            }
            SearchAction::Choose(_) => false,
            SearchAction::Dismiss => {
                return if self.close_search() {
                    Effect::Changed
                } else {
                    Effect::None
                };
            }
        };
        if changed && query_changed {
            search.restart_content(
                &mut self.search_worker,
                self.projects.active_project(),
                &self.workspace,
            );
        }
        if changed {
            Effect::Changed
        } else {
            Effect::None
        }
    }

    fn activate_search_result(&mut self, action: Action) -> Effect {
        self.close_search();
        if let Action::OpenFile(file) | Action::OpenFileAt(file, ..) = action
            && self.workspace.reveal_file(file)
        {
            // Результат поиска относится к конкретному root, даже если на
            // экране был выбран другой. Обычные редакторские вкладки независимы.
            self.session_changed();
        }
        match self.dispatch(action) {
            Effect::None => Effect::Changed,
            effect => effect,
        }
    }

    fn open_file_at(&mut self, file: FileId, line: usize, column: usize) -> Effect {
        if !self.project_busy() && self.workspace.file(file).is_some() {
            self.logs.blur();
            self.blur_plugin_board();
        }
        self.pending_caret = None;
        self.reveal_caret = None;
        if self.workspace.can_refresh_from_disk(file)
            && self
                .workspace
                .file(file)
                .is_some_and(|meta| meta.source.is_some())
        {
            // Результат поиска получен из актуального файла, а открытая ранее
            // вкладка могла содержать старый preview. Перечитываем перед переходом.
            let effect = self.request_file(file);
            if matches!(&effect, Effect::Project(ProjectOperation::ReadFile { .. })) {
                self.pending_caret = Some((file, line, column));
            }
            return effect;
        }
        if self.workspace.has_preview(file) {
            self.workspace.open(file);
            self.set_focus(FocusTarget::Editor);
            self.jump_to_disk_match(file, line, column);
            Effect::Changed
        } else {
            Effect::None
        }
    }

    /// Полнотекстовый поиск возвращает колонки исходного дискового текста.
    /// При загрузке обычного UTF-8 буфера BOM удаляется, в mixed/raw — остаётся.
    /// Координаты диагностики и sticky lines уже принадлежат редактору.
    fn jump_to_disk_match(&mut self, file: FileId, line: usize, column: usize) {
        use crate::workspace::TextEncoding;
        let removed_bom = line == 1
            && matches!(
                self.workspace.edit_encoding(file),
                Some(TextEncoding::Lf { bom: true } | TextEncoding::Crlf { bom: true })
            );
        let column = column.saturating_sub(usize::from(removed_bom)).max(1);
        self.jump_to_caret(file, line, column);
    }

    fn jump_to_caret(&mut self, file: FileId, line: usize, column: usize) {
        if self.workspace.active_file() == Some(file) {
            self.workspace.set_caret(file, line, column);
            self.reveal_caret = Some(file);
        }
    }

    pub fn tree_panel_visible(&self, panel: TreePanel) -> bool {
        self.panel_visible(match panel {
            TreePanel::Files => PanelId::Project,
            TreePanel::Plugins => PanelId::Plugins,
        })
    }

    fn tree_operation_panel(&self) -> TreePanel {
        match self.focus {
            FocusTarget::Panel(PanelId::Plugins) => TreePanel::Plugins,
            _ => TreePanel::Files,
        }
    }

    fn panel_visible(&self, panel: PanelId) -> bool {
        self.visible[panel.index()]
    }

    fn set_focus(&mut self, focus: FocusTarget) -> bool {
        if self.focus == focus {
            return false;
        }
        self.focus = focus;
        true
    }

    fn focus_panel(&mut self, panel: PanelId) -> bool {
        if !self.panel_visible(panel) {
            return false;
        }
        self.panel_history.retain(|&id| id != panel);
        self.panel_history.insert(0, panel);
        let mut changed = self.set_focus(FocusTarget::Panel(panel));
        if self.maximized_panel.is_some_and(|id| id != panel) {
            self.maximized_panel = None;
            changed = true;
        }
        changed
    }

    fn show_panel(&mut self, panel: PanelId) -> bool {
        let mut changed = !self.panel_visible(panel);
        // Панели на одной боковой полосе делят остров, но не ширину.
        match panel {
            PanelId::Project => changed |= self.hide_panel(PanelId::Plugins),
            PanelId::Plugins => changed |= self.hide_panel(PanelId::Project),
            PanelId::Logs
            | PanelId::Notifications
            | PanelId::Configuration
            | PanelId::Resources => {
                for other in [
                    PanelId::Configuration,
                    PanelId::Resources,
                    PanelId::Logs,
                    PanelId::Notifications,
                ] {
                    if panel != other {
                        changed |= self.hide_panel(other);
                    }
                }
            }
            PanelId::Terminal | PanelId::Problems | PanelId::Server | PanelId::Colors => {
                for other in [
                    PanelId::Terminal,
                    PanelId::Problems,
                    PanelId::Server,
                    PanelId::Colors,
                ] {
                    if panel != other {
                        changed |= self.hide_panel(other);
                    }
                }
            }
        }
        self.visible[panel.index()] = true;
        if panel == PanelId::Colors {
            self.refresh_colors();
        }
        self.focus_panel(panel) || changed
    }

    fn hide_panel(&mut self, panel: PanelId) -> bool {
        if !self.panel_visible(panel) {
            return false;
        }
        self.visible[panel.index()] = false;
        if panel == PanelId::Resources {
            self.resources.reset_browser();
        }
        if panel == PanelId::Configuration {
            self.dismiss_configuration_context();
        }
        if panel == PanelId::Colors {
            self.refresh_colors();
        }
        if panel == PanelId::Notifications {
            self.notifications.mark_all_read();
        }
        if self.focus == FocusTarget::Panel(panel) {
            self.set_focus(FocusTarget::Editor);
        }
        if self.maximized_panel == Some(panel) {
            self.maximized_panel = None;
        }
        true
    }

    fn toggle_all_panels(&mut self) -> bool {
        if self.visible.iter().any(|&visible| visible) {
            self.restore_panels = Some((self.visible, self.maximized_panel));
            if self.panel_visible(PanelId::Notifications) {
                self.notifications.mark_all_read();
            }
            self.visible = [false; PanelId::ALL.len()];
            self.resources.reset_browser();
            self.dismiss_configuration_context();
            self.refresh_colors();
            self.focus = FocusTarget::Editor;
            self.maximized_panel = None;
            true
        } else if let Some((restore, maximized)) = self.restore_panels.take() {
            self.visible = restore;
            self.refresh_colors();
            self.maximized_panel = maximized;
            true
        } else {
            false
        }
    }

    fn open_file(&mut self, file: FileId) -> Effect {
        if self.project_busy() || self.workspace.file(file).is_none() {
            return Effect::None;
        }
        let blurred = self.logs.blur() | self.blur_plugin_board();
        if self.workspace.has_preview(file)
            || self.workspace.image_tab(file).is_some()
            || self.workspace.open_files().contains(&file)
        {
            let changed = self.workspace.open(file);
            if self
                .workspace
                .large_text(file)
                .is_some_and(|tab| tab.page.is_none() && tab.error.is_none())
            {
                self.set_focus(FocusTarget::Editor);
                if changed || blurred {
                    self.session_changed();
                }
                return self.request_large_page(file, projects::LargePageAction::Resume);
            }
            return if self.set_focus(FocusTarget::Editor) || changed || blurred {
                Effect::Changed
            } else {
                Effect::None
            };
        }
        self.request_file(file)
    }

    /// Виртуальные вкладки участвуют в порядке той же видимой ленты.
    fn adjacent_editor_content(&mut self, forward: bool) -> Effect {
        #[derive(Clone, Copy, PartialEq)]
        enum Target {
            File(FileId),
            Log(u64),
            Board,
        }
        let mut tabs: Vec<_> = self
            .workspace
            .navigation_files()
            .map(Target::File)
            .collect();
        if let Some(id) = self.logs.viewer_id() {
            tabs.push(Target::Log(id));
        }
        tabs.push(Target::Board);
        let current = if self.plugin_board_active() {
            Some(Target::Board)
        } else if let Some(id) = self.logs.active_viewer_id() {
            Some(Target::Log(id))
        } else {
            self.workspace.active_file().map(Target::File)
        };
        let target = current
            .and_then(|current| tabs.iter().position(|&target| target == current))
            .map(|index| {
                if forward {
                    (index + 1) % tabs.len()
                } else {
                    (index + tabs.len() - 1) % tabs.len()
                }
            })
            .map_or_else(
                || {
                    if forward {
                        tabs[0]
                    } else {
                        *tabs.last().unwrap()
                    }
                },
                |index| tabs[index],
            );
        if Some(target) == current {
            return Effect::None;
        }
        match target {
            Target::File(file) => self.open_file(file),
            Target::Log(id) => {
                if self.activate_log(id) {
                    Effect::Changed
                } else {
                    Effect::None
                }
            }
            Target::Board => self.dispatch_plugin_board(PluginBoardAction::Activate),
        }
    }

    fn activate_tree_node(&mut self, node: TreeId) -> Effect {
        let selected = self.workspace.select_node(node);
        match node {
            TreeId::Folder(folder) => {
                self.focus_panel(PanelId::Project);
                self.workspace.toggle_folder(folder);
                Effect::Changed
            }
            TreeId::File(file) => match self.open_file(file) {
                Effect::None if selected => Effect::Changed,
                effect => effect,
            },
        }
    }

    fn switch_targets(&self) -> Vec<SwitchTarget> {
        self.workspace
            .recent_files()
            .iter()
            .copied()
            .map(SwitchTarget::File)
            .chain(PanelId::ALL.into_iter().map(SwitchTarget::Panel))
            .collect()
    }

    fn show_switcher(&mut self, forward: bool) -> bool {
        if self.switcher.is_some() {
            return self.move_switcher(if forward {
                SwitchMovement::Next
            } else {
                SwitchMovement::Previous
            });
        }
        let current = self.workspace.active_file();
        let files = self.workspace.recent_files();
        // Стартовое выделение — первый недавний файл, отличный от открытого в редакторе.
        self.switcher = files
            .iter()
            .copied()
            .find(|&id| Some(id) != current)
            .or_else(|| files.first().copied())
            .map(SwitchTarget::File)
            .or(Some(SwitchTarget::Panel(PanelId::Project)));
        self.show_menu = false;
        true
    }

    fn move_switcher(&mut self, movement: SwitchMovement) -> bool {
        let Some(selected) = self.switcher else {
            return false;
        };
        let list = self.switch_targets();
        let Some(i) = list.iter().position(|&item| item == selected) else {
            return false;
        };
        let files = self.workspace.recent_files();
        let in_files = matches!(selected, SwitchTarget::File(_));
        let target = match movement {
            SwitchMovement::Next => list[(i + 1) % list.len()],
            SwitchMovement::Previous => list[(i + list.len() - 1) % list.len()],
            SwitchMovement::Up if in_files => list[i.saturating_sub(1)],
            SwitchMovement::Down if in_files => list[(i + 1).min(files.len() - 1)],
            SwitchMovement::Up => list[i.saturating_sub(1).max(files.len())],
            SwitchMovement::Down => list[(i + 1).min(list.len() - 1)],
            SwitchMovement::Left if in_files => SwitchTarget::Panel(PanelId::Project),
            SwitchMovement::Right if !in_files => files
                .first()
                .copied()
                .map(SwitchTarget::File)
                .unwrap_or(selected),
            _ => selected,
        };
        self.switcher = Some(target);
        target != selected
    }

    fn choose_switcher(&mut self, target: SwitchTarget) -> Effect {
        if self.switcher.take().is_none() {
            return Effect::None;
        }
        match target {
            SwitchTarget::File(file) => match self.open_file(file) {
                Effect::None => Effect::Changed,
                effect => effect,
            },
            SwitchTarget::Panel(panel) => {
                self.show_panel(panel);
                Effect::Changed
            }
        }
    }

    pub fn dispatch(&mut self, action: Action) -> Effect {
        if (self.projects.run_settings.is_some()
            || self.settings_open()
            || self.projects.large_confirmation.is_some())
            && !matches!(action, Action::Window(_))
        {
            return self.dispatch_action(action);
        }
        match action {
            Action::RunServer(root) => return self.request_server_launch(root),
            Action::RerunServer(root, id) => {
                return match self.request_server_launch(root) {
                    Effect::StartServer(target) => Effect::RerunServer(target, id),
                    effect => effect,
                };
            }
            Action::StopServer(id) => return Effect::StopServer(id),
            Action::ShowServerConsole(id) => return Effect::ShowServerConsole(id),
            _ => {}
        }

        let effect = self.dispatch_action(action);
        if effect == Effect::Changed && action.affects_session() {
            self.session_changed();
            if let deferred @ Effect::Project(_) = self.request_active_deferred() {
                return deferred;
            }
        }
        effect
    }

    fn dispatch_action(&mut self, action: Action) -> Effect {
        if let Action::CancelStorageOperation(operation) = action {
            return self.cancel_storage_operation(operation);
        }
        if let Some(pending) = &self.projects.large_confirmation
            && !matches!(action, Action::Window(_))
        {
            return match action {
                Action::ResolveLargeFile(id, serial, confirm) => {
                    self.resolve_large_file(id, serial, confirm)
                }
                Action::Escape => self.resolve_large_file(pending.id, pending.serial, false),
                _ => Effect::None,
            };
        }
        if self.settings_open() && !matches!(action, Action::Window(_)) {
            if self.resource_readiness_open()
                && let Action::Resource(
                    command
                    @ (ResourceAction::CloseReadiness | ResourceAction::ManageReadiness(..)),
                ) = action
            {
                return self.dispatch_resource(command);
            }
            return if action == Action::Escape {
                self.dispatch_settings(SettingsAction::Cancel)
            } else {
                Effect::None
            };
        }
        if self.naming_active() && !matches!(action, Action::Window(_)) {
            return if action == Action::Escape {
                self.dispatch_name(NameAction::Cancel)
            } else {
                Effect::None
            };
        }
        if self.projects.run_settings.is_some() && !matches!(action, Action::Window(_)) {
            return if action == Action::Escape {
                self.dispatch_run_settings(RunSettingsAction::Cancel)
            } else {
                Effect::None
            };
        }
        if self.projects.materials.is_some() && !matches!(action, Action::Window(_)) {
            return if action == Action::Escape {
                self.dispatch_material(MaterialAction::Close)
            } else {
                Effect::None
            };
        }
        if self.batch_active()
            && !matches!(
                action,
                Action::ResolveTreeBatch(_) | Action::ForgetTreeBatchUndo | Action::Window(_)
            )
        {
            return if action == Action::Escape {
                self.resolve_batch(false)
            } else {
                Effect::None
            };
        }
        if self.undo_active()
            && !matches!(
                action,
                Action::ResolveUndo(_) | Action::DismissUndoUncertain | Action::Window(_)
            )
        {
            return Effect::None;
        }
        if self.move_active()
            && !matches!(
                action,
                Action::ResolveMove(_) | Action::DismissMoveUncertain | Action::Window(_)
            )
        {
            return Effect::None;
        }
        if self.delete_active()
            && !matches!(
                action,
                Action::ResolveDelete(_) | Action::DismissDeleteUncertain | Action::Window(_)
            )
        {
            return Effect::None;
        }
        if self.file_mutation_running() && action == Action::Window(WindowAction::Close) {
            return Effect::None;
        }
        let changed = match action {
            Action::Unavailable => false,
            Action::RunServer(_)
            | Action::RerunServer(..)
            | Action::StopServer(_)
            | Action::ShowServerConsole(_) => {
                unreachable!("handled as a process effect")
            }
            // Мышиный stripe переключает видимость. Клавиатурный Activate сначала фокусирует.
            Action::TogglePanel(panel) => {
                self.show_menu = false;
                if self.panel_visible(panel) {
                    self.hide_panel(panel)
                } else {
                    self.show_panel(panel)
                }
            }
            Action::ActivatePanel(panel) => {
                self.show_menu = false;
                if self.panel_visible(panel) && self.focus == FocusTarget::Panel(panel) {
                    self.hide_panel(panel)
                } else {
                    self.show_panel(panel)
                }
            }
            Action::Resource(action) => return self.dispatch_resource(action),
            Action::CancelStorageOperation(operation) => {
                return self.cancel_storage_operation(operation);
            }
            Action::Notification(action) => return self.notification_action(action),
            Action::FocusPanel(panel) => self.focus_panel(panel),
            Action::HidePanel(panel) => self.hide_panel(panel),
            Action::HideActivePanel => match self.focus {
                FocusTarget::Panel(panel) => self.hide_panel(panel),
                FocusTarget::Editor => self
                    .panel_history
                    .iter()
                    .copied()
                    .find(|&id| self.panel_visible(id))
                    .is_some_and(|id| self.hide_panel(id)),
            },
            Action::ToggleAllPanels => self.toggle_all_panels(),
            Action::TogglePanelMaximized(panel) => {
                if self.panel_visible(panel) {
                    let was_maximized = self.maximized_panel == Some(panel);
                    self.focus_panel(panel);
                    self.maximized_panel = (!was_maximized).then_some(panel);
                    true
                } else {
                    false
                }
            }
            Action::ResizePanel(panel, size) => {
                let changed = self.sizes.resize(panel, size);
                if self.maximized_panel == Some(panel) {
                    self.maximized_panel = None;
                    true
                } else {
                    changed
                }
            }
            Action::ResizeServerConsole(value) => {
                if self.panel_visible(PanelId::Server)
                    && let Some(ratio) =
                        crate::domain::session::ServerConsoleRatio::from_basis_points(value)
                    && ratio != self.server_console_ratio
                {
                    self.server_console_ratio = ratio;
                    true
                } else {
                    false
                }
            }
            Action::FocusEditor => self.set_focus(FocusTarget::Editor),
            Action::SetCaret(file, line, column) => {
                if self.virtual_editor_active() {
                    return Effect::None;
                }
                let changed = self.workspace.set_caret(file, line, column);
                self.set_focus(FocusTarget::Editor) || changed
            }
            Action::OpenHoconUsage {
                file,
                snapshot,
                declaration,
                usage,
            } => {
                return self.open_hocon_usage_by_stamp(file, snapshot, declaration, usage);
            }
            Action::NavigateStickyScope(file, epoch, generation, revision, anchor) => {
                if self.project_busy()
                    || self.project_is_modal()
                    || self.show_menu
                    || self.search.is_some()
                    || self.switcher.is_some()
                    || self.virtual_editor_active()
                    || self.workspace.epoch() != epoch
                    || self.workspace.active_file() != Some(file)
                    || self.workspace.edit_generation(file) != generation
                {
                    false
                } else if let Some(document) = self.workspace.document(file)
                    && matches!(&document.text, crate::workspace::TextSource::Buffer(snapshot) if snapshot.revision() == revision)
                    && document.highlight_analysis().is_some_and(|analysis| {
                        analysis
                            .sticky_scopes()
                            .overlapping(anchor..anchor.saturating_add(1))
                            .iter()
                            .any(|scope| scope.range().start == anchor)
                    })
                {
                    let (line, column) = document.line_column(anchor);
                    self.set_focus(FocusTarget::Editor);
                    self.jump_to_caret(file, line, column);
                    true
                } else {
                    false
                }
            }
            Action::ToggleFold(file, epoch, generation, revision, token, region) => {
                if self.project_busy()
                    || self.project_is_modal()
                    || self.show_menu
                    || self.search.is_some()
                    || self.switcher.is_some()
                    || self.virtual_editor_active()
                {
                    false
                } else {
                    let before = self.workspace.caret(file);
                    let changed = self.workspace.toggle_editor_fold(
                        file,
                        epoch,
                        generation,
                        revision,
                        token,
                        region as usize,
                    );
                    if changed {
                        self.set_focus(FocusTarget::Editor);
                        if self.workspace.caret(file) != before {
                            self.reveal_caret = Some(file);
                        }
                    }
                    changed
                }
            }
            Action::ExpandFold(file, epoch, generation, revision, start, end) => {
                if self.project_busy()
                    || self.project_is_modal()
                    || self.show_menu
                    || self.search.is_some()
                    || self.switcher.is_some()
                    || self.virtual_editor_active()
                {
                    false
                } else {
                    let changed = self.workspace.expand_editor_fold(
                        file,
                        epoch,
                        generation,
                        revision,
                        start as usize..end as usize,
                    );
                    if changed {
                        self.set_focus(FocusTarget::Editor);
                    }
                    changed
                }
            }
            Action::SetFoldGroup(id, epoch, generation, revision, token, command) => {
                let owner = EditorPopupOwner::new(id, epoch, generation, revision);
                let (group, collapse) = command.operation();
                if self.editor_popup_allowed(owner) {
                    let before = self.workspace.caret(owner.id);
                    let changed = self
                        .workspace
                        .set_editor_fold_group(owner, token, group, collapse);
                    if changed {
                        self.set_focus(FocusTarget::Editor);
                        if self.workspace.caret(owner.id) != before {
                            self.reveal_caret = Some(owner.id);
                        }
                    }
                    changed
                } else {
                    false
                }
            }
            Action::CopyEditorReference(owner) => return self.copy_editor_reference(owner),
            Action::FindEditorSelection(owner) => return self.find_editor_selection(owner),
            Action::NavigateDiagnostic(file, direction) => self.jump_diagnostic(file, direction),
            Action::NavigateDiagnosticAt(file, generation, revision, byte) => {
                self.jump_diagnostic_at(file, generation, revision, byte)
            }
            Action::SetTreeScroll(root, x, y) => self.workspace.set_tree_scroll(root, x, y),
            Action::SetPluginsScroll(root, x, y) => self.workspace.set_plugins_scroll(root, x, y),
            Action::SelectRoot(root) => return self.select_server_root(root),
            Action::AddServerRoot => return self.open_add_root(),
            Action::ChangeRootPath(root) => return self.open_root_dialog(root, false),
            Action::RemoveServerRoot(root) => return self.open_root_dialog(root, true),
            Action::RetryRoot(root) => return self.retry_root(root),
            Action::OpenMaterials(root) => return self.open_materials(root),
            Action::OpenPluginDependencies(root) => return self.open_plugin_board(root),
            Action::PluginBoard(root, action) => {
                if self.plugin_board_root() != Some(root) {
                    return Effect::None;
                }
                self.dispatch_plugin_board(action) == Effect::Changed
            }
            Action::OpenRunSettings(root) => return self.open_run_settings(root),
            Action::OpenSettings => return self.open_settings(),
            Action::HideAllCodeVision => {
                if self.settings.current.code_vision {
                    self.settings.current.code_vision = false;
                    self.session_changed();
                    return Effect::AppearanceChanged;
                }
                return Effect::None;
            }
            Action::HideHoconUsageLenses => {
                if self.settings.current.hocon_usage_lenses {
                    self.settings.current.hocon_usage_lenses = false;
                    self.session_changed();
                    return Effect::AppearanceChanged;
                }
                return Effect::None;
            }
            Action::SearchLogs => return self.refresh_logs_search(),
            Action::MeasureLogDurations(generation, rows, count) => {
                return self.measure_log_durations(generation, &rows[..count.min(rows.len())]);
            }
            Action::SelectLog(generation, row) => return self.select_log(generation, row, false),
            Action::OpenLog(generation, row) => return self.select_log(generation, row, true),
            Action::ActivateLog(id) => self.activate_log(id),
            Action::CloseLog(id) => self.close_log(id),
            Action::PageLog(id, action) => self.page_log(id, action),
            Action::SetEditorScroll(file, x, y) => {
                !self.virtual_editor_active() && self.workspace.set_editor_scroll(file, x, y)
            }
            Action::ToggleMenu => {
                self.switcher = None;
                self.show_menu = !self.show_menu;
                true
            }
            Action::CloseMenu => std::mem::take(&mut self.show_menu),
            Action::Escape => {
                if self.close_search() || self.switcher.take().is_some() {
                    true
                } else if self.show_menu {
                    self.show_menu = false;
                    true
                } else if self.cancel_configuration_secret() == Effect::Changed {
                    true
                } else if self.focus == FocusTarget::Editor
                    && self.plugin_board_active()
                    && self.clear_plugin_board_selection()
                {
                    true
                } else {
                    self.set_focus(FocusTarget::Editor)
                }
            }
            Action::ClearTreeSelection(panel, root, epoch) => {
                if self.workspace.active_root() != Some(root)
                    || self.workspace.epoch() != epoch
                    || !self.tree_panel_visible(panel)
                {
                    return Effect::None;
                }
                let (changed, panel) = match panel {
                    TreePanel::Files => (self.workspace.clear_tree_selection(), PanelId::Project),
                    TreePanel::Plugins => {
                        (self.workspace.clear_plugins_selection(), PanelId::Plugins)
                    }
                };
                self.focus_panel(panel) || changed
            }
            Action::SelectTreeMember(panel, root, epoch, node, mode) => {
                if self.workspace.active_root() != Some(root)
                    || self.workspace.epoch() != epoch
                    || !self.tree_panel_visible(panel)
                {
                    return Effect::None;
                }
                let visible = self.tree_selection_rows(panel);
                let changed = self
                    .workspace
                    .choose_tree_selection(panel, node, mode, &visible);
                let owner = match panel {
                    TreePanel::Files => PanelId::Project,
                    TreePanel::Plugins => PanelId::Plugins,
                };
                self.focus_panel(owner) || changed
            }
            Action::MoveTreeRange(panel, root, epoch, movement, mode) => {
                if self.workspace.active_root() != Some(root)
                    || self.workspace.epoch() != epoch
                    || !self.tree_panel_visible(panel)
                    || self.focus
                        != FocusTarget::Panel(match panel {
                            TreePanel::Files => PanelId::Project,
                            TreePanel::Plugins => PanelId::Plugins,
                        })
                {
                    return Effect::None;
                }
                match panel {
                    TreePanel::Files => self.workspace.move_tree_selection_mode(movement, mode),
                    TreePanel::Plugins => self.move_plugin_selection_mode(movement, mode),
                }
            }
            Action::SelectTreeNode(node) => {
                let changed = self.workspace.select_node(node);
                self.focus_panel(PanelId::Project) || changed
            }
            Action::SelectPluginNode(target) => self.select_plugin_node(target),
            Action::ActivatePluginNode(target) => return self.activate_plugin_node(target),
            Action::TogglePluginFolder(target) => self.toggle_plugin_folder(target),
            Action::MovePluginSelection(movement) => self.move_plugin_selection(movement),
            Action::ActivateSelectedPluginNode => {
                return self
                    .selected_plugin_target()
                    .map_or(Effect::None, |target| self.activate_plugin_node(target));
            }
            Action::ActivateTreeNode(node) => return self.activate_tree_node(node),
            Action::ActivateSelectedTreeNode => {
                return self
                    .workspace
                    .selected_node()
                    .map_or(Effect::None, |node| self.activate_tree_node(node));
            }
            Action::MoveTreeSelection(movement) => self.workspace.move_tree_selection(movement),
            Action::ToggleFolder(folder) => {
                self.focus_panel(PanelId::Project);
                self.workspace.toggle_folder(folder);
                true
            }
            Action::ExpandTreeDropFolder(intent) => {
                self.tree_panel_visible(intent.seed.panel)
                    && self.tree_move_target_valid(intent)
                    && intent
                        .folder
                        .is_some_and(|folder| self.workspace.expand_folder(folder))
            }
            Action::ResolveImport(resolution) => return self.resolve_import(resolution),
            Action::PrepareMove(intent) => return self.request_move(intent),
            Action::PrepareTreeBatch(seed, command) => {
                return self.request_tree_batch(seed, command);
            }
            Action::MoveTreeBatch(intent) => return self.request_batch_move(intent),
            Action::ExpandBatchDropFolder(intent) => {
                self.tree_batch_target_valid(intent)
                    && intent
                        .folder
                        .is_some_and(|folder| self.workspace.expand_folder(folder))
            }
            Action::ResolveTreeBatch(confirm) => return self.resolve_batch(confirm),
            Action::ForgetTreeBatchUndo => return self.forget_batch_undo(),
            Action::CancelTreeCut => return self.cancel_tree_cut(),
            Action::TreePasteAmbiguous => return self.ambiguous_batch_paste(),
            Action::SelectAllTree(panel, root, epoch) => {
                if self.workspace.active_root() != Some(root)
                    || self.workspace.epoch() != epoch
                    || !self.tree_panel_visible(panel)
                    || self.focus
                        != FocusTarget::Panel(match panel {
                            TreePanel::Files => PanelId::Project,
                            TreePanel::Plugins => PanelId::Plugins,
                        })
                {
                    return Effect::None;
                }
                let rows = self.tree_selection_rows(panel);
                match (rows.first(), rows.last()) {
                    (Some(&first), Some(&last)) => {
                        let changed = self.workspace.choose_tree_selection(
                            panel,
                            first,
                            TreeSelectionMode::Replace,
                            &rows,
                        );
                        self.workspace.choose_tree_selection(
                            panel,
                            last,
                            TreeSelectionMode::Range,
                            &rows,
                        ) || changed
                    }
                    _ => false,
                }
            }
            Action::ResolveMove(decision) => return self.resolve_move(decision),
            Action::DismissMoveUncertain => return self.dismiss_move_uncertain(),
            Action::PrepareDelete(file) => return self.request_delete(file),
            Action::ResolveDelete(decision) => return self.resolve_delete(decision),
            Action::DismissDeleteUncertain => return self.dismiss_delete_uncertain(),
            Action::PageLargeFile(file, page) => return self.request_large_page(file, page),
            Action::ResolveLargeFile(..) => return Effect::None,
            Action::OpenEconomicFile(id) => return self.open_economic_file(id),
            Action::SelectConfigurationGroup(group) => {
                return self.select_configuration_group(group);
            }
            Action::SetConfiguration(change) => return self.change_configuration(change),
            Action::ToggleConfigurationSecret(target, field) => {
                return self.toggle_configuration_secret(target, field);
            }
            Action::BeginConfigurationSecretEdit(target, field) => {
                return self.begin_configuration_secret_edit(target, field);
            }
            Action::CancelConfigurationSecret => return self.cancel_configuration_secret(),
            Action::OpenFile(file) => return self.open_file(file),
            Action::OpenFileAt(file, line, column) => return self.open_file_at(file, line, column),
            Action::CaretRevealHandled(file) => {
                if self.reveal_caret == Some(file) {
                    self.reveal_caret = None;
                    true
                } else {
                    false
                }
            }
            Action::SaveNbt(file) if self.nbt_editor_actions_allowed() => {
                if let Some(notice) = self.workspace.nbt_blocked_save_notice(file) {
                    // Результат невалидной ревизии повторно не записываем.
                    self.session_notice(notice);
                    true
                } else {
                    self.workspace.request_nbt_save(file)
                }
            }
            Action::SaveNbt(_) => false,
            Action::RetrySave(file) => {
                self.workspace.retry_save(file);
                true
            }
            Action::ManageProjects => return self.open_project_manager(),
            Action::DismissProjectNotice => return self.dismiss_project_notice(),
            Action::OpenSearch if self.can_open_search() => {
                self.show_menu = false;
                self.search = Some(SearchSession::new(self, self.localization));
                true
            }
            Action::OpenSearch => false,
            Action::RevealFile(file) => {
                let changed = self.workspace.reveal_file(file);
                self.show_panel(PanelId::Project) || changed
            }
            Action::UndoTreeFile => return self.request_undo(),
            Action::ResolveUndo(decision) => return self.resolve_undo(decision),
            Action::DismissUndoUncertain => return self.dismiss_undo_uncertain(),
            Action::CopyTreeFile(file) => return self.request_file_copy(file),
            Action::PasteTreeFile(target) => return self.request_paste(target),
            Action::CopyFilePath(file, kind) => return self.copy_project_file_path(file, kind),
            Action::CopyTreePath(target, kind) => return self.copy_tree_path(target, kind),
            Action::CopyTreeMenuPath(owner, kind) => return self.copy_tree_menu_path(owner, kind),
            Action::NewEntry(kind, target) => return self.request_new_entry(target, kind),
            Action::RenameEntry(target) => return self.request_rename(target),
            Action::OpenFileExternally(file, target) => {
                return self.request_external_open(file, target);
            }
            Action::CloseFile(file) => self.workspace.close(file),
            Action::CloseFocusedContent => match self.focus {
                FocusTarget::Panel(panel) => self.hide_panel(panel),
                FocusTarget::Editor if self.plugin_board_active() => self.close_plugin_board(),
                FocusTarget::Editor if self.logs.active() => self.logs.close(),
                FocusTarget::Editor => self
                    .workspace
                    .active_file()
                    .is_some_and(|file| self.workspace.close(file)),
            },
            Action::CloseFileGroup(file, group) => {
                let open = self.workspace.open_files();
                let Some(index) = open.iter().position(|&id| id == file) else {
                    return Effect::None;
                };
                let blocked = open.iter().enumerate().any(|(i, &id)| {
                    let affected = match group {
                        TabGroup::All => true,
                        TabGroup::Others => i != index,
                        TabGroup::Left => i < index,
                        TabGroup::Right => i > index,
                    };
                    affected && self.workspace.nbt_pending(id)
                });
                if blocked {
                    return Effect::None;
                }
                let changed = self.workspace.close_group(file, group);
                if self.plugin_board_open() && group != TabGroup::Left {
                    let closed = self.close_plugin_board() | self.logs.close();
                    changed || closed
                } else {
                    changed
                }
            }
            Action::NextFile => {
                if self.project_busy() {
                    return Effect::None;
                }
                if self.plugin_board_open() {
                    return self.adjacent_editor_content(true);
                }
                let changed = self.logs.blur() | self.workspace.adjacent_file(true);
                self.set_focus(FocusTarget::Editor) || changed
            }
            Action::PreviousFile => {
                if self.project_busy() {
                    return Effect::None;
                }
                if self.plugin_board_open() {
                    return self.adjacent_editor_content(false);
                }
                let changed = self.logs.blur() | self.workspace.adjacent_file(false);
                self.set_focus(FocusTarget::Editor) || changed
            }
            Action::ShowSwitcher(forward) => self.show_switcher(forward),
            Action::MoveSwitcher(movement) => self.move_switcher(movement),
            Action::ConfirmSwitcher => {
                return self
                    .switcher
                    .map_or(Effect::None, |target| self.choose_switcher(target));
            }
            Action::ChooseSwitcher(target) => return self.choose_switcher(target),
            Action::Window(window) => return Effect::Window(window),
        };

        if changed {
            Effect::Changed
        } else {
            Effect::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_single_click_selects_only_and_activation_opens() {
        let mut state = Presentation::default();
        let model = state.model();
        let row = model
            .project
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .find(|row| row.select_action == Action::SelectTreeNode(TreeId::File(FileId::Commands)))
            .unwrap();
        assert_eq!(row.label.as_ref(), "ServerCommands.kt");
        assert!(!row.selected);
        assert_eq!(state.dispatch(row.select_action), Effect::Changed);
        assert_eq!(state.focus, FocusTarget::Panel(PanelId::Project));
        assert_eq!(state.workspace.active_file(), Some(FileId::Plugin));
        state.dispatch(row.activate_action);
        assert_eq!(state.workspace.active_file(), Some(FileId::Commands));
        assert_eq!(state.focus, FocusTarget::Editor);
        state.dispatch(Action::CloseFile(FileId::Commands));
        assert_eq!(state.workspace.open_files().len(), 3);
    }

    #[test]
    fn file_context_menu_contains_open_and_path_actions_in_groups() {
        let state = Presentation::default();
        let row = state
            .model()
            .project
            .unwrap()
            .rows
            .into_iter()
            .find(|row| matches!(row.id, TreeId::File(FileId::Commands)))
            .unwrap();

        let menu = project_row_menu(&state, &row);
        let [
            ProjectMenuEntry::Submenu {
                label: crate::localization::Key::TreeCopyPathReference,
                enabled: false,
                children: paths,
            },
            ProjectMenuEntry::Command(open),
            ProjectMenuEntry::Separator,
            ProjectMenuEntry::Command(delete),
            ProjectMenuEntry::Separator,
            ProjectMenuEntry::Submenu {
                label,
                enabled,
                children,
            },
        ] = menu.as_slice()
        else {
            panic!("unexpected tree menu");
        };
        assert!(paths.is_empty()); // demo has no registered source.
        assert_eq!(open.action, Action::ActivateTreeNode(row.id));
        assert!(open.enabled);
        assert_eq!(delete.action, Action::PrepareDelete(FileId::Commands));
        assert!(!delete.enabled);
        assert!(matches!(label, crate::localization::Key::TreeOpenIn));
        assert!(!enabled);
        assert!(matches!(
            children.as_slice(),
            [
                ProjectMenuEntry::Command(reveal),
                ProjectMenuEntry::Command(open_associated),
            ] if reveal.action == Action::OpenFileExternally(FileId::Commands, ExternalOpenTarget::FileManager)
                && open_associated.action == Action::OpenFileExternally(FileId::Commands, ExternalOpenTarget::AssociatedApplication)
        ));
    }

    #[test]
    fn mouse_visibility_and_keyboard_activation_are_distinct() {
        let mut state = Presentation::default();
        state.dispatch(Action::ActivatePanel(PanelId::Project));
        assert!(state.panel_visible(PanelId::Project));
        assert_eq!(state.focus, FocusTarget::Panel(PanelId::Project));
        state.dispatch(Action::Escape);
        assert_eq!(state.focus, FocusTarget::Editor);
        state.dispatch(Action::TogglePanel(PanelId::Project));
        assert!(!state.panel_visible(PanelId::Project));
        state.dispatch(Action::ActivatePanel(PanelId::Project));
        state.dispatch(Action::ActivatePanel(PanelId::Project));
        assert!(!state.panel_visible(PanelId::Project));
        assert_eq!(state.focus, FocusTarget::Editor);
    }

    #[test]
    fn panel_hiding_restores_layout_and_keeps_sizes() {
        let mut state = Presentation::default();
        state.dispatch(Action::ResizePanel(PanelId::Project, 310));
        state.dispatch(Action::TogglePanelMaximized(PanelId::Project));
        assert_eq!(state.model().maximized_panel, Some(PanelId::Project));
        state.dispatch(Action::TogglePanelMaximized(PanelId::Project));
        assert_eq!(state.model().maximized_panel, None);
        state.dispatch(Action::ToggleAllPanels);
        let model = state.model();
        assert!(model.project.is_none() && model.terminal.is_none());
        state.dispatch(Action::ToggleAllPanels);
        let model = state.model();
        assert!(model.project.is_some() && model.terminal.is_some());
        assert_eq!(model.sizes.project_width, 310);
        state.dispatch(Action::FocusPanel(PanelId::Terminal));
        state.dispatch(Action::HideActivePanel);
        assert!(!state.panel_visible(PanelId::Terminal));
    }

    #[test]
    fn shift_escape_hides_last_focused_visible_panel_after_escape() {
        let mut state = Presentation::default();
        state.dispatch(Action::FocusPanel(PanelId::Project));
        state.dispatch(Action::FocusPanel(PanelId::Terminal));
        state.dispatch(Action::Escape);
        state.dispatch(Action::HideActivePanel);
        assert!(!state.panel_visible(PanelId::Terminal));
        assert!(state.panel_visible(PanelId::Project));
    }

    #[test]
    fn switcher_navigates_tools_and_files_without_activating_until_confirmed() {
        let mut state = Presentation::default();
        state.dispatch(Action::ShowSwitcher(true));
        state.dispatch(Action::MoveSwitcher(SwitchMovement::Left));
        state.dispatch(Action::MoveSwitcher(SwitchMovement::Down));
        assert_eq!(state.switcher, Some(SwitchTarget::Panel(PanelId::Terminal)));
        assert_eq!(state.focus, FocusTarget::Editor);
        state.dispatch(Action::ConfirmSwitcher);
        assert_eq!(state.focus, FocusTarget::Panel(PanelId::Terminal));
        assert!(state.switcher.is_none());
    }

    #[test]
    fn switcher_previews_mru_and_commits_only_on_confirmation() {
        let mut state = Presentation::default();
        state.dispatch(Action::OpenFile(FileId::BuildScript));
        state.dispatch(Action::OpenFile(FileId::Plugin));
        state.dispatch(Action::ShowSwitcher(true));
        assert_eq!(
            state.switcher,
            Some(SwitchTarget::File(FileId::BuildScript))
        );
        assert_eq!(state.workspace.active_file(), Some(FileId::Plugin));
        state.dispatch(Action::Escape);
        assert_eq!(state.workspace.active_file(), Some(FileId::Plugin));
        state.dispatch(Action::ShowSwitcher(true));
        state.dispatch(Action::ConfirmSwitcher);
        assert_eq!(state.workspace.active_file(), Some(FileId::BuildScript));
        assert!(state.switcher.is_none());
    }
}
