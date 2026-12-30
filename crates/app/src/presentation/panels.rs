//! Описания содержимого панелей: локализационные ключи, данные,
//! семантические значки и типизированные действия. Без размеров, цветов и UI API.

use crate::domain::projects::{EntryKind, ServerRootId};
use msstudio_projects::keymap::ActionId;
use std::sync::Arc;

use super::{
    Action, ExternalOpenTarget, FocusTarget, NotificationSeverity, NotificationsModel, PanelId,
    PanelSizes, Presentation, SwitchTarget, WindowAction,
};
pub use crate::workspace::{FileKind, FolderKind};
use crate::{
    localization::Key,
    workspace::{
        FileId, Node, PreviewText, SyntaxAnalysis, SyntaxDiagnosticKind, SyntaxErrorPosition,
        SyntaxFormat, TabGroup, TreeId, TreeScrollRestore, Workspace,
    },
};

#[derive(Clone, Copy)]
pub enum Icon {
    Cube,
    Menu,
    ChevronDown,
    ChevronRight,
    Plus,
    Folder,
    Related,
    DependencyGraph,
    LogFolder,
    Configuration,
    Resources,
    Favorite,
    File,
    Image,
    Package,
    Plugin,
    Terminal,
    Server,
    Colors,
    Problems,
    Panel,
    X,
    HideToolWindow,
    Minimize,
    Maximize,
    Branch,
    Run,
    Rerun,
    Stop,
    More,
    Search,
    Settings,
    Restore,
    Lock,
    Bell,
    Check,
    Trash,
    Cut,
    Copy,
    Paste,
}

#[derive(Clone, Copy)]
pub struct Control {
    pub label: Key,
    pub icon: Icon,
    pub action: Action,
    pub enabled: bool,
    pub selected: bool,
    pub active: bool,
}

impl Control {
    pub(super) fn new(label: Key, icon: Icon, action: Action) -> Self {
        Self {
            label,
            icon,
            action,
            enabled: true,
            selected: false,
            active: false,
        }
    }

    fn panel(label: Key, icon: Icon, panel: PanelId, state: &Presentation) -> Self {
        Self {
            selected: state.panel_visible(panel),
            active: state.focus == FocusTarget::Panel(panel),
            ..Self::new(label, icon, Action::TogglePanel(panel))
        }
    }

    fn unavailable(label: Key, icon: Icon) -> Self {
        Self {
            enabled: false,
            ..Self::new(label, icon, Action::Unavailable)
        }
    }
}

#[derive(Clone, Copy)]
pub struct RootControls {
    pub health: Option<Key>,
    pub commands: [(Key, Action); 3],
    pub materials: Action,
    pub enabled: bool,
}

fn root_controls(state: &Presentation, id: ServerRootId) -> RootControls {
    let health = match state.workspace.root_health(id) {
        Some(crate::workspace::RootHealth::Missing) => Some(Key::ProjectRootMissing),
        Some(crate::workspace::RootHealth::Inaccessible) => Some(Key::ProjectRootInaccessible),
        _ => None,
    };
    RootControls {
        health,
        commands: [
            (Key::ProjectRootRelink, Action::ChangeRootPath(id)),
            (Key::ProjectRootRetry, Action::RetryRoot(id)),
            (Key::ProjectRootRemove, Action::RemoveServerRoot(id)),
        ],
        materials: Action::OpenMaterials(id),
        enabled: state.root_actions_available(),
    }
}

pub struct RootChip {
    pub id: ServerRootId,
    pub name: Arc<str>,
    pub selected: bool,
    pub action: Action,
    pub controls: RootControls,
}

pub struct ToolbarModel {
    pub roots: Vec<RootChip>,
    pub add_root: Option<Control>,
    pub roots_enabled: bool,
    pub menu: Control,
    pub project: Arc<str>,
    pub project_button: Control,
    pub branch: &'static str,
    pub branch_button: Control,
    pub server_run: Option<super::RunModel>,
    pub search: Control,
    pub settings: Control,
    pub window_controls: [Control; 3],
}

pub struct RailsModel {
    pub configuration: Control,
    pub resources: Control,
    pub logs: Control,
    pub notifications: Control,
    pub notification_unread: Option<NotificationSeverity>,
    pub project: Control,
    pub plugins: Control,
    pub terminal: Control,
    pub problems: Control,
    pub server: Control,
    pub colors: Control,
}

pub struct MenuItem {
    pub control: Control,
    pub shortcut: Option<ActionId>,
}

pub struct MenuModel {
    pub items: [MenuItem; 9],
}

#[derive(Clone, Copy)]
pub struct ContextCommand {
    pub label: Key,
    pub action: Action,
    pub enabled: bool,
    pub icon: Option<Icon>,
    pub shortcut: Option<ActionId>,
}

impl ContextCommand {
    pub(super) fn new(label: Key, action: Action) -> Self {
        Self {
            label,
            action,
            enabled: true,
            icon: None,
            shortcut: None,
        }
    }

    pub(super) fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    fn icon(self, icon: Icon) -> Self {
        Self {
            icon: Some(icon),
            ..self
        }
    }

    pub(super) fn shortcut(self, shortcut: ActionId) -> Self {
        Self {
            shortcut: Some(shortcut),
            ..self
        }
    }
}

pub enum ProjectMenuEntry {
    Command(ContextCommand),
    Preview {
        command: ContextCommand,
        text: String,
    },
    Separator,
    Submenu {
        label: Key,
        enabled: bool,
        children: Vec<Self>,
    },
}

/// Проекция IDEA ProjectViewPopupMenu на реальные операции MS Studio.
/// Соседние пустые группы не создают пустых разделителей. По запросу popup.
pub fn project_row_menu(state: &Presentation, row: &ProjectRow) -> Vec<ProjectMenuEntry> {
    use ProjectMenuEntry::{Command, Separator, Submenu};
    let mut entries = Vec::new();
    let panel = if matches!(row.select_action, Action::SelectPluginNode(_)) {
        crate::workspace::TreePanel::Plugins
    } else {
        crate::workspace::TreePanel::Files
    };
    let seed = state.tree_batch_seed(panel, row.id);
    let group = seed.is_some_and(|seed| seed.group);
    let cut = seed.map(|seed| {
        Command(
            ContextCommand::new(
                Key::TreeCutFile,
                Action::PrepareTreeBatch(seed, crate::presentation::BatchCommand::Cut),
            )
            .shortcut(ActionId::TreeCut),
        )
    });
    let delete = seed.map(|seed| {
        Command(
            ContextCommand::new(
                Key::TreeDelete,
                Action::PrepareTreeBatch(seed, crate::presentation::BatchCommand::Delete),
            )
            .shortcut(ActionId::TreeDelete),
        )
    });
    if group {
        if let Some(cut) = cut {
            entries.push(cut);
        }
        if let Some(seed) = seed {
            entries.push(Command(
                ContextCommand::new(
                    Key::TreeCopyFile,
                    Action::PrepareTreeBatch(seed, crate::presentation::BatchCommand::Copy),
                )
                .icon(Icon::Copy)
                .shortcut(ActionId::TreeCopy),
            ));
        }
        entries.push(Command(paste_command(state, Some(row.id))));
        if let Some(delete) = delete {
            entries.push(Separator);
            entries.push(delete);
        }
        return entries;
    }
    let path_menu = state.tree_path_menu(row.id);
    let has_path = path_menu.is_some();
    if state.file_tree_enabled() {
        entries.push(new_group(state, Some(row.id)));
        entries.push(Separator);
    }
    let TreeId::File(id) = row.id else {
        if let Some(cut) = cut {
            entries.push(cut);
        }
        entries.extend(path_menu);
        if state.file_tree_enabled() {
            entries.push(Command(paste_command(state, Some(row.id))));
        }
        if !has_path
            && !state.file_tree_enabled()
            && let Some(label) = row.disclosure_label()
        {
            entries.push(Command(ContextCommand::new(label, row.activate_action)));
        }
        if has_path && state.file_tree_enabled() {
            entries.push(Separator);
            entries.push(Command(rename_command(state, row.id)));
            if let Some(delete) = delete {
                entries.push(delete);
            }
        }
        return entries;
    };

    // Cut/Copy/PasteGroup, затем ProjectViewEditSource.
    if let Some(cut) = cut {
        entries.push(cut);
    }
    if has_path && state.file_tree_enabled() {
        entries.push(Command(
            ContextCommand::new(Key::TreeCopyFile, Action::CopyTreeFile(id))
                .enabled(state.file_copy_available(id))
                .icon(Icon::Copy)
                .shortcut(ActionId::TreeCopy),
        ));
    }
    entries.push(path_menu.unwrap_or_else(|| Submenu {
        label: Key::TreeCopyPathReference,
        enabled: false,
        children: Vec::new(),
    }));
    if has_path && state.file_tree_enabled() {
        entries.push(Command(paste_command(state, Some(row.id))));
    }
    entries.push(Command(
        ContextCommand::new(Key::TreeOpen, row.activate_action).enabled(!state.project_busy()),
    ));
    // RenameElement перед неподдерживаемым RefactoringMenu.
    if has_path && state.file_tree_enabled() {
        entries.push(Separator);
        entries.push(Command(rename_command(state, row.id)));
    }
    // ProjectViewPopupMenuModifyGroup, затем SplitRevealGroup.
    entries.push(Separator);
    entries.push(Command(
        ContextCommand::new(Key::TreeDelete, Action::PrepareDelete(id))
            .enabled(state.delete_available(id))
            .shortcut(ActionId::TreeDelete),
    ));
    entries.push(Separator);
    entries.push(Submenu {
        label: Key::TreeOpenIn,
        enabled: has_path && state.external_open_available(),
        children: vec![
            Command(
                ContextCommand::new(
                    Key::TreeRevealInFileManager,
                    Action::OpenFileExternally(id, ExternalOpenTarget::FileManager),
                )
                .icon(Icon::Folder),
            ),
            Command(ContextCommand::new(
                Key::TreeOpenAssociatedApplication,
                Action::OpenFileExternally(id, ExternalOpenTarget::AssociatedApplication),
            )),
        ],
    });
    entries
}

fn paste_command(state: &Presentation, target: Option<TreeId>) -> ContextCommand {
    ContextCommand::new(Key::TreePasteFile, Action::PasteTreeFile(target))
        .enabled(state.file_paste_available(target))
        .icon(Icon::Paste)
        .shortcut(ActionId::TreePaste)
}

fn new_group(state: &Presentation, target: Option<TreeId>) -> ProjectMenuEntry {
    ProjectMenuEntry::Submenu {
        label: Key::TreeNew,
        enabled: state.new_entry_available(target),
        children: vec![
            ProjectMenuEntry::Command(
                ContextCommand::new(Key::TreeNewFile, Action::NewEntry(EntryKind::File, target))
                    .icon(Icon::File),
            ),
            ProjectMenuEntry::Command(
                ContextCommand::new(
                    Key::TreeNewFolder,
                    Action::NewEntry(EntryKind::Directory, target),
                )
                .icon(Icon::Folder),
            ),
        ],
    }
}

fn rename_command(state: &Presentation, target: TreeId) -> ContextCommand {
    ContextCommand::new(Key::TreeRename, Action::RenameEntry(target))
        .enabled(state.rename_available(target))
        .shortcut(ActionId::TreeRename)
}

/// Контекст фона адресуется явному каталогу, не прежней строке.
pub fn project_background_menu(
    state: &Presentation,
    folder: Option<crate::workspace::FolderId>,
) -> Option<Vec<ProjectMenuEntry>> {
    let target = folder.map(TreeId::Folder);
    state.file_tree_enabled().then(|| {
        vec![
            new_group(state, target),
            ProjectMenuEntry::Separator,
            ProjectMenuEntry::Command(paste_command(state, target)),
        ]
    })
}

#[derive(Clone, Copy)]
pub enum TreeItem {
    Folder { expanded: bool, kind: FolderKind },
    File(FileKind),
}

pub struct ProjectRow {
    pub id: TreeId,
    pub label: Arc<str>,
    pub depth: usize,
    pub item: TreeItem,
    pub selected: bool,
    pub lead: bool,
    pub parent: Option<crate::workspace::FolderId>,
    pub select_action: Action,
    pub activate_action: Action,
    pub disclosure_action: Option<Action>,
}

impl ProjectRow {
    pub fn has_context_menu(&self) -> bool {
        matches!(self.id, TreeId::File(_)) || self.disclosure_action.is_some()
    }

    pub fn disclosure_label(&self) -> Option<Key> {
        self.disclosure_action?;
        match self.item {
            TreeItem::Folder { expanded: true, .. } => Some(Key::TreeCollapse),
            TreeItem::Folder {
                expanded: false, ..
            } => Some(Key::TreeExpand),
            TreeItem::File(_) => None,
        }
    }
}

pub struct ProjectModel {
    pub loading: bool,
    pub root: Option<ServerRootId>,
    pub root_revision: u64,
    pub repair: Option<(String, RootControls)>,
    pub notice: Option<Key>,
    pub epoch: u64,
    pub scroll: Option<[u32; 2]>,
    pub restore_scroll: Option<TreeScrollRestore>,
    pub title: Key,
    pub hide: Control,
    pub rows: Vec<ProjectRow>,
    pub active: bool,
    pub focus_action: Action,
    pub maximize_action: Action,
}

pub struct EditorTab {
    pub id: FileId,
    pub generation: u64,
    pub name: Arc<str>,
    pub kind: FileKind,
    pub selected: bool,
    pub dirty: bool,
    pub select_action: Action,
    pub close_label: Key,
    pub close_action: Action,
    pub context: [ContextCommand; 6],
    pub maximize_action: Action,
}

/// Обычная виртуальная вкладка. Не имеет FileId и не участвует в сохранении файлов.
pub struct EditorPluginBoardTab {
    pub root: ServerRootId,
    pub name: Arc<str>,
    pub selected: bool,
    pub context: [ContextCommand; 5],
    pub model: Option<super::PluginBoardModel>,
}

pub struct EditorDocument {
    pub epoch: u64,
    pub scroll: Option<[u32; 2]>,
    pub restore_scroll: bool,
    pub id: FileId,
    pub generation: u64,
    /// Возможность редактировать сам документ, независимо от занятости проекта.
    pub document_editable: bool,
    /// Разрешение изменять документ в текущем кадре.
    pub editable: bool,
    pub editor_buffer: Option<super::BufferView>,
    pub nbt_edit: Option<EditorNbtEdit>,
    pub folding: Option<crate::workspace::FoldView>,
    pub document: PreviewText,
    pub caret: (usize, usize),
    pub reveal_caret: bool,
}

pub struct EditorNbtEdit {
    pub can_save: bool,
    pub saving: bool,
    pub notice: Option<Key>,
}

pub struct EditorImage {
    pub epoch: u64,
    pub id: FileId,
    pub data: Option<Arc<crate::domain::image_preview::ImagePreview>>,
    pub notice: Key,
}

pub struct EditorNbt {
    pub epoch: u64,
    pub id: FileId,
    pub data: Option<Arc<crate::domain::nbt::NbtDocument>>,
    pub notice: Key,
}

pub struct EditorDeferred {
    pub id: FileId,
    pub notice: Key,
    pub retry: bool,
}

pub struct EditorLargeText {
    pub id: FileId,
    pub stream_generation: u64,
    pub size: u64,
    pub page: Option<crate::domain::projects::LargeTextPage>,
    pub loading: bool,
    pub error: Option<Key>,
    pub full_error: Option<Key>,
}

pub struct EditorModel {
    pub plugin_board: Option<EditorPluginBoardTab>,
    pub log: Option<super::LogViewerModel>,
    pub epoch: u64,
    pub tabs: Vec<EditorTab>,
    pub document: Option<EditorDocument>,
    pub image: Option<EditorImage>,
    pub nbt: Option<EditorNbt>,
    pub deferred: Option<EditorDeferred>,
    pub large_text: Option<EditorLargeText>,
    pub full_mode: Option<(FileId, bool)>,
    pub empty_prompt: Key,
    pub empty_shortcut: Key,
    pub active: bool,
    pub focus_action: Action,
}

impl EditorModel {
    #[cfg(any(test, feature = "test-support"))]
    pub fn syntax(&self) -> Option<SyntaxStatus> {
        self.document
            .as_ref()
            .and_then(|active| SyntaxStatus::from_document(&active.document))
    }
}

pub struct TerminalModel {
    pub title: Key,
    pub active: bool,
    pub input_owner: bool,
    pub focus_action: Action,
    pub maximize_action: Action,
    pub hide: Control,
}

pub struct SyntaxStatus {
    pub format: SyntaxFormat,
    pub errors: usize,
    pub warnings: usize,
    pub pending: bool,
    pub limited: bool,
    pub unavailable: bool,
    pub uncertain: bool,
    pub first_error: Option<SyntaxErrorPosition>,
}

impl SyntaxStatus {
    fn from_analysis(analysis: &SyntaxAnalysis, first_error: Option<SyntaxErrorPosition>) -> Self {
        let mut status = Self {
            format: analysis.format(),
            errors: 0,
            warnings: 0,
            pending: false,
            limited: false,
            unavailable: false,
            uncertain: false,
            first_error,
        };
        for diagnostic in analysis.diagnostics() {
            match diagnostic.kind {
                SyntaxDiagnosticKind::Syntax
                | SyntaxDiagnosticKind::DuplicateKey
                | SyntaxDiagnosticKind::UnknownAlias
                | SyntaxDiagnosticKind::UnresolvedReference
                | SyntaxDiagnosticKind::InvalidUnicodeEscape
                | SyntaxDiagnosticKind::InvalidEscape
                | SyntaxDiagnosticKind::Extension => status.errors += 1,
                SyntaxDiagnosticKind::UnusedInclude | SyntaxDiagnosticKind::ExtensionWarning => {
                    status.warnings += 1
                }
                SyntaxDiagnosticKind::ResourceLimit => status.limited = true,
                SyntaxDiagnosticKind::Unavailable => status.unavailable = true,
                SyntaxDiagnosticKind::Uncertain | SyntaxDiagnosticKind::ExtensionPartial => {
                    status.uncertain = true
                }
            }
        }
        status
    }

    pub fn from_document(document: &PreviewText) -> Option<Self> {
        if let Some(analysis) = document.analysis() {
            let mut status = Self::from_analysis(analysis, document.first_error());
            status.pending = document.needs_hocon_forward_graph();
            return Some(status);
        }
        let format = document.syntax_format()?;
        let errors = document.highlight_analysis().map_or(0, |analysis| {
            analysis
                .display_diagnostics()
                .filter(|error| error.kind.is_error())
                .count()
        });
        Some(Self {
            format,
            errors,
            warnings: 0,
            pending: true,
            limited: false,
            unavailable: false,
            uncertain: false,
            first_error: None,
        })
    }
}

pub struct StatusModel {
    pub project: Arc<str>,
    pub directory: Arc<[Arc<str>]>,
    pub file_name: Option<Arc<str>>,
    pub file_action: Option<Action>,
    pub language: Option<&'static str>,
    pub caret: Option<(usize, usize)>,
    pub image_view: bool,
    pub nbt_view: bool,
    pub deferred_view: bool,
    pub image_dimensions: Option<(u32, u32)>,
    pub line_ending: Key,
    pub notice: Key,
    pub save_error: bool,
    pub retry_save: Option<Action>,
    pub encoding: Key,
}

#[derive(Clone)]
pub enum SwitcherLabel {
    Text(Key),
    File(Arc<str>, FileKind),
}

pub struct SwitcherEntry {
    pub target: SwitchTarget,
    pub label: SwitcherLabel,
    pub selected: bool,
    pub action: Action,
}

pub struct SwitcherModel {
    pub title: Key,
    pub tool_windows_title: Key,
    pub recent_files_title: Key,
    pub tools: Vec<SwitcherEntry>,
    pub files: Vec<SwitcherEntry>,
}

pub struct WorkbenchModel {
    pub toolbar: ToolbarModel,
    pub rails: RailsModel,
    pub menu: Option<MenuModel>,
    pub project: Option<ProjectModel>,
    pub plugins: Option<super::PluginsModel>,
    pub configuration: Option<super::ConfigurationModel>,
    pub resources: Option<super::ResourcesModel>,
    pub logs: Option<super::LogsModel>,
    pub notifications: Option<NotificationsModel>,
    pub editor: EditorModel,
    pub terminal: Option<TerminalModel>,
    pub server: Option<TerminalModel>,
    pub colors: Option<super::ColorsModel>,
    pub problems: Option<super::ProblemsModel>,
    pub status: StatusModel,
    pub focus: FocusTarget,
    pub sizes: PanelSizes,
    pub server_console_ratio: crate::domain::session::ServerConsoleRatio,
    pub maximized_panel: Option<PanelId>,
    pub switcher: Option<SwitcherModel>,
}

impl WorkbenchModel {
    pub(super) fn from_state(state: &Presentation) -> Self {
        let logs_active = state.logs.active();
        let board_active = state.plugin_board_active();
        let current_file = if logs_active || board_active {
            None
        } else {
            state.workspace.active_file()
        };
        let log = state.logs.viewer_model();
        let active = current_file.and_then(|id| state.workspace.file(id));
        let image = current_file.and_then(|id| {
            let tab = state.workspace.image_tab(id)?;
            let (data, notice) = match tab {
                crate::workspace::ImageState::Pending | crate::workspace::ImageState::Loading => {
                    (None, Key::ImageLoading)
                }
                crate::workspace::ImageState::Ready(image) => {
                    (Some(image.clone()), Key::ImageReadOnly)
                }
                crate::workspace::ImageState::Failed(error) => {
                    (None, super::projects::image_error_key(error))
                }
            };
            Some(EditorImage {
                epoch: state.workspace.epoch(),
                id,
                data,
                notice,
            })
        });
        let nbt = current_file.and_then(|id| {
            let (data, notice) = match state.workspace.nbt_tab(id)? {
                crate::workspace::NbtState::Ready(document, notice) => {
                    (Some(document.clone()), *notice)
                }
                crate::workspace::NbtState::Failed(error) => (None, nbt_error_key(*error)),
                crate::workspace::NbtState::Editable(_) => return None,
            };
            Some(EditorNbt {
                epoch: state.workspace.epoch(),
                id,
                data,
                notice,
            })
        });
        let large_text = current_file.and_then(|id| {
            let tab = state.workspace.large_text(id)?;
            Some(EditorLargeText {
                id,
                stream_generation: tab.generation,
                size: tab.handle.size(),
                page: tab.page.clone(),
                loading: tab.loading,
                full_error: tab.full_error.map(|error| match error {
                    crate::domain::projects::ProjectError::FileTooLarge => Key::LargeTextFullLimit,
                    crate::domain::projects::ProjectError::SaveUnsupported => {
                        Key::LargeTextFullUnavailable
                    }
                    _ => super::projects::image_error_key(&error.into()),
                }),
                error: tab.error.map(|error| {
                    if error == crate::domain::projects::ProjectError::SaveConflict {
                        Key::LargeTextChanged
                    } else {
                        super::projects::image_error_key(&error.into())
                    }
                }),
            })
        });
        let deferred = current_file.and_then(|id| {
            use crate::workspace::{DeferredError, DeferredState};
            let tab = state.workspace.deferred_tab(id)?;
            let notice = match tab.state {
                DeferredState::Pending | DeferredState::Loading => Key::ProjectReadingFile,
                DeferredState::Failed(DeferredError::Read(error)) => {
                    super::projects::image_error_key(&error)
                }
                DeferredState::Failed(DeferredError::CacheFull) => Key::ProjectPreviewLimit,
                DeferredState::Failed(DeferredError::RecoveryLarge) => Key::LargeRecoveryPending,
            };
            Some(EditorDeferred {
                id,
                notice,
                retry: matches!(tab.state, DeferredState::Failed(_)),
            })
        });
        let deferred_view = deferred.is_some();
        let deferred_notice = deferred.as_ref().map(|view| view.notice);
        let image_view = image.is_some();
        let nbt_view = nbt.is_some();
        let image_dimensions = image
            .as_ref()
            .and_then(|view| view.data.as_ref().map(|data| (data.width, data.height)));
        let image_notice = image
            .as_ref()
            .map(|view| view.notice)
            .or(deferred_notice)
            .or_else(|| nbt.as_ref().map(|view| view.notice));
        let project_name = state
            .workspace
            .project_name()
            .cloned()
            .unwrap_or_else(|| state.localization.text(Key::NoProject).into());
        let project_open = state.workspace.project_id().is_some();
        let demo = !project_open && state.workspace.project_name().is_some();
        let open_files = state.workspace.open_files();
        let show_project = state.panel_visible(PanelId::Project);
        let show_terminal = state.panel_visible(PanelId::Terminal);
        Self {
            toolbar: ToolbarModel {
                roots: state
                    .workspace
                    .server_roots()
                    .map(|(id, name)| RootChip {
                        id,
                        name: name.clone(),
                        selected: state.workspace.active_root() == Some(id),
                        action: Action::SelectRoot(id),
                        controls: root_controls(state, id),
                    })
                    .collect(),
                add_root: project_open.then_some(Control {
                    enabled: !state.project_busy(),
                    ..Control::new(Key::ToolbarAddRoot, Icon::Plus, Action::AddServerRoot)
                }),
                roots_enabled: !state.project_busy(),
                menu: Control::new(Key::MainMenu, Icon::Menu, Action::ToggleMenu),
                project: project_name.clone(),
                project_button: Control::new(
                    Key::ToolbarProject,
                    Icon::ChevronDown,
                    Action::ManageProjects,
                ),
                branch: if demo { "main" } else { "" },
                branch_button: Control::unavailable(Key::ToolbarBranch, Icon::ChevronDown),
                server_run: state.server_run_model(),
                search: Control::new(Key::ToolbarSearch, Icon::Search, Action::OpenSearch),
                settings: Control {
                    enabled: state.can_open_settings(),
                    ..Control::new(Key::ToolbarSettings, Icon::Settings, Action::OpenSettings)
                },
                window_controls: [
                    Control::new(
                        Key::CloseWindow,
                        Icon::X,
                        Action::Window(WindowAction::Close),
                    ),
                    Control::new(
                        Key::Maximize,
                        Icon::Maximize,
                        Action::Window(WindowAction::ToggleMaximize),
                    ),
                    Control::new(
                        Key::Minimize,
                        Icon::Minimize,
                        Action::Window(WindowAction::Minimize),
                    ),
                ],
            },
            rails: RailsModel {
                configuration: Control::panel(
                    Key::ConfigurationTitle,
                    Icon::Configuration,
                    PanelId::Configuration,
                    state,
                ),
                resources: Control::panel(
                    Key::ResourcesTitle,
                    Icon::Resources,
                    PanelId::Resources,
                    state,
                ),
                logs: Control::panel(Key::LogsTitle, Icon::LogFolder, PanelId::Logs, state),
                notifications: Control::panel(
                    Key::NotificationsTitle,
                    Icon::Bell,
                    PanelId::Notifications,
                    state,
                ),
                notification_unread: state.notifications.unread(),
                project: Control::panel(Key::ProjectToggle, Icon::Folder, PanelId::Project, state),
                plugins: Control::panel(Key::PluginsToggle, Icon::Plugin, PanelId::Plugins, state),
                terminal: Control::panel(
                    Key::TerminalToggle,
                    Icon::Terminal,
                    PanelId::Terminal,
                    state,
                ),
                server: Control::panel(Key::ServerTitle, Icon::Server, PanelId::Server, state),
                colors: Control::panel(Key::ColorWorkbench, Icon::Colors, PanelId::Colors, state),
                problems: Control::panel(
                    Key::ProblemsTitle,
                    Icon::Problems,
                    PanelId::Problems,
                    state,
                ),
            },
            menu: state.show_menu.then(|| workbench_menu(state)),
            plugins: state
                .panel_visible(PanelId::Plugins)
                .then(|| state.plugins_model()),
            configuration: state
                .panel_visible(PanelId::Configuration)
                .then(|| state.configuration_model()),
            resources: state.resources_model(),
            logs: state.panel_visible(PanelId::Logs).then(|| {
                state
                    .logs
                    .model(state.focus == FocusTarget::Panel(PanelId::Logs))
            }),
            notifications: state.panel_visible(PanelId::Notifications).then(|| {
                state
                    .notifications
                    .model(state.focus == FocusTarget::Panel(PanelId::Notifications))
            }),
            project: show_project.then(|| {
                let mut rows = Vec::new();
                collect_rows(
                    &state.workspace,
                    state.workspace.nodes(),
                    0,
                    None,
                    &mut rows,
                );
                ProjectModel {
                    loading: state.workspace.active_root().is_some_and(|root| {
                        state.workspace.root_health(root)
                            == Some(crate::workspace::RootHealth::Pending)
                    }),
                    root: state.workspace.active_root(),
                    root_revision: state
                        .workspace
                        .active_root()
                        .and_then(|id| state.workspace.root_binding(id))
                        .map_or(0, |binding| binding.revision()),
                    repair: state.workspace.active_root().and_then(|id| {
                        let mut controls = root_controls(state, id);
                        if controls.health.is_none()
                            && state.workspace.nodes().is_empty()
                            && state.workspace.root_health(id)
                                == Some(crate::workspace::RootHealth::Partial)
                        {
                            controls.health = Some(Key::ProjectPartialScan);
                        }
                        controls.health?;
                        let path = state
                            .projects
                            .active_project()?
                            .roots()
                            .iter()
                            .find(|r| r.id() == id)?
                            .path();
                        Some((super::display_native_path(path), controls))
                    }),
                    notice: state
                        .workspace
                        .active_root()
                        .and_then(|root| state.build_notice(root)),
                    epoch: state.workspace.epoch(),
                    scroll: state.workspace.tree_scroll(),
                    restore_scroll: state.workspace.restore_tree_scroll(),
                    title: Key::ProjectTitle,
                    hide: Control::new(
                        Key::ProjectHide,
                        Icon::HideToolWindow,
                        Action::HidePanel(PanelId::Project),
                    ),
                    rows,
                    active: state.focus == FocusTarget::Panel(PanelId::Project),
                    focus_action: Action::FocusPanel(PanelId::Project),
                    maximize_action: Action::TogglePanelMaximized(PanelId::Project),
                }
            }),
            editor: EditorModel {
                plugin_board: state.plugin_board_root().map(|root| {
                    use super::PluginBoardAction as Board;
                    let name: Arc<str> = state.localization.text(Key::PluginBoardTitle).into();
                    let group = |group| Action::PluginBoard(root, Board::CloseGroup(group));
                    EditorPluginBoardTab {
                        root,
                        name,
                        selected: board_active,
                        context: [
                            ContextCommand::new(
                                Key::TabMenuClose,
                                Action::PluginBoard(root, Board::Close),
                            ),
                            ContextCommand::new(Key::TabMenuCloseOthers, group(TabGroup::Others))
                                .enabled(!open_files.is_empty() || log.is_some()),
                            ContextCommand::new(Key::TabMenuCloseLeft, group(TabGroup::Left))
                                .enabled(!open_files.is_empty() || log.is_some()),
                            ContextCommand::new(Key::TabMenuCloseRight, group(TabGroup::Right))
                                .enabled(false),
                            ContextCommand::new(Key::TabMenuCloseAll, group(TabGroup::All)),
                        ],
                        model: state.plugin_board_model(),
                    }
                }),
                log: log.clone(),
                epoch: state.workspace.epoch(),
                tabs: open_files
                    .iter()
                    .enumerate()
                    .filter_map(|(index, &id)| {
                        let meta = state.workspace.file(id)?;
                        Some(EditorTab {
                            id,
                            generation: state.workspace.edit_generation(id),
                            name: meta.name.clone(),
                            kind: meta.kind,
                            selected: current_file == Some(id),
                            dirty: state.workspace.tab_has_pending_data(id),
                            select_action: Action::OpenFile(id),
                            close_label: Key::CloseEditorTab,
                            close_action: Action::CloseFile(id),
                            context: [
                                ContextCommand::new(Key::TabMenuClose, Action::CloseFile(id)),
                                ContextCommand::new(
                                    Key::TabMenuCloseOthers,
                                    Action::CloseFileGroup(id, TabGroup::Others),
                                )
                                .enabled(open_files.len() > 1 || state.plugin_board_open()),
                                ContextCommand::new(
                                    Key::TabMenuCloseLeft,
                                    Action::CloseFileGroup(id, TabGroup::Left),
                                )
                                .enabled(index > 0),
                                ContextCommand::new(
                                    Key::TabMenuCloseRight,
                                    Action::CloseFileGroup(id, TabGroup::Right),
                                )
                                .enabled(index + 1 < open_files.len() || state.plugin_board_open()),
                                ContextCommand::new(
                                    Key::TabMenuCloseAll,
                                    Action::CloseFileGroup(id, TabGroup::All),
                                ),
                                ContextCommand::new(Key::TabMenuReveal, Action::RevealFile(id)),
                            ],
                            maximize_action: Action::ToggleAllPanels,
                        })
                    })
                    .collect(),
                document: current_file.and_then(|id| {
                    let document_editable = state.workspace.can_edit(id);
                    Some(EditorDocument {
                        epoch: state.workspace.epoch(),
                        scroll: state.workspace.editor_scroll(id),
                        restore_scroll: state.workspace.restore_editor_scroll(id),
                        id,
                        generation: state.workspace.edit_generation(id),
                        document_editable,
                        editable: document_editable && !state.project_busy(),
                        editor_buffer: state.workspace.editor_buffer_view(id),
                        nbt_edit: state.workspace.nbt_edit(id).map(|edit| EditorNbtEdit {
                            can_save: edit.can_save(),
                            saving: edit.saving,
                            notice: edit.notice,
                        }),
                        folding: state.workspace.editor_folding(id),
                        document: state.workspace.document(id)?,
                        caret: state.workspace.caret(id),
                        reveal_caret: state.reveal_caret == Some(id),
                    })
                }),
                image,
                nbt,
                deferred,
                large_text,
                full_mode: current_file
                    .filter(|&id| state.workspace.editor_full_mode(id))
                    .map(|id| {
                        (
                            id,
                            !state.project_busy() && state.workspace.can_refresh_from_disk(id),
                        )
                    }),
                empty_prompt: if project_open || demo {
                    Key::EditorEmpty
                } else {
                    Key::EditorNoProject
                },
                empty_shortcut: if project_open || demo {
                    Key::EditorEmptyShortcut
                } else {
                    Key::EditorNoProjectHint
                },
                active: state.focus == FocusTarget::Editor,
                focus_action: Action::FocusEditor,
            },
            terminal: show_terminal.then_some(TerminalModel {
                title: Key::TerminalTitle,
                active: state.focus == FocusTarget::Panel(PanelId::Terminal),
                input_owner: state.terminal_focus(),
                focus_action: Action::FocusPanel(PanelId::Terminal),
                maximize_action: Action::TogglePanelMaximized(PanelId::Terminal),
                hide: Control::new(
                    Key::TerminalHide,
                    Icon::HideToolWindow,
                    Action::HidePanel(PanelId::Terminal),
                ),
            }),
            colors: state.colors_model(),
            server: state
                .panel_visible(PanelId::Server)
                .then_some(TerminalModel {
                    title: Key::ServerTitle,
                    active: state.focus == FocusTarget::Panel(PanelId::Server),
                    input_owner: state.console_focus()
                        && state.focus == FocusTarget::Panel(PanelId::Server),
                    focus_action: Action::FocusPanel(PanelId::Server),
                    maximize_action: Action::TogglePanelMaximized(PanelId::Server),
                    hide: Control::new(
                        Key::ServerHide,
                        Icon::HideToolWindow,
                        Action::HidePanel(PanelId::Server),
                    ),
                }),
            problems: state
                .panel_visible(PanelId::Problems)
                .then(|| state.problems_model(current_file)),
            status: StatusModel {
                project: project_name.clone(),
                directory: active.map_or_else(|| Arc::from([]), |doc| doc.directory.clone()),
                file_name: if logs_active {
                    log.as_ref().map(|viewer| viewer.name.clone())
                } else if board_active {
                    Some(state.localization.text(Key::PluginBoardTitle).into())
                } else {
                    active.map(|doc| doc.name.clone())
                },
                file_action: current_file.map(Action::RevealFile),
                language: active.map(|doc| doc.language),
                caret: current_file
                    .filter(|&id| state.workspace.has_preview(id))
                    .map(|id| state.workspace.caret(id)),
                image_view,
                nbt_view,
                deferred_view,
                image_dimensions,
                line_ending: match current_file.and_then(|id| state.workspace.edit_encoding(id)) {
                    Some(crate::workspace::TextEncoding::Crlf { .. }) => Key::EditorCrlf,
                    Some(crate::workspace::TextEncoding::Mixed) => Key::EditorMixedEndingsShort,
                    _ => Key::StatusLineEnding,
                },
                notice: if logs_active {
                    Key::LogsReadOnly
                } else if board_active {
                    Key::PluginBoardTitle
                } else {
                    current_file.map_or(Key::StatusPreview, |id| {
                        if let Some(edit) = state.workspace.nbt_edit(id) {
                            if edit.saving {
                                Key::NbtSaving
                            } else {
                                edit.notice.unwrap_or(Key::NbtEditExplicit)
                            }
                        } else {
                            image_notice.unwrap_or_else(|| {
                                super::editing::status_label(state.workspace.edit_status(id))
                            })
                        }
                    })
                },
                save_error: current_file.is_some_and(|id| {
                    matches!(
                        state.workspace.edit_status(id),
                        crate::workspace::EditStatus::Failure { .. }
                    )
                }),
                retry_save: current_file
                    .filter(|&id| {
                        state.workspace.edit_dirty(id)
                            && matches!(
                                state.workspace.edit_status(id),
                                crate::workspace::EditStatus::Failure { .. }
                            )
                    })
                    .map(Action::RetrySave),
                encoding: match current_file.and_then(|id| state.workspace.edit_encoding(id)) {
                    Some(
                        crate::workspace::TextEncoding::Crlf { bom: true }
                        | crate::workspace::TextEncoding::Lf { bom: true },
                    ) => Key::EditorUtf8Bom,
                    _ => Key::StatusEncoding,
                },
            },
            focus: state.focus,
            sizes: state.sizes,
            server_console_ratio: state.server_console_ratio,
            maximized_panel: state.maximized_panel,
            switcher: state
                .switcher
                .map(|selected| switcher_model(state, selected)),
        }
    }
}

pub(super) fn workbench_menu(state: &Presentation) -> MenuModel {
    let show_project = state.panel_visible(PanelId::Project);
    let show_terminal = state.panel_visible(PanelId::Terminal);
    let show_plugins = state.panel_visible(PanelId::Plugins);
    let any_visible = PanelId::ALL.into_iter().any(|id| state.panel_visible(id));
    MenuModel {
        items: [
            MenuItem {
                control: Control::new(
                    if show_project {
                        if state.focus == FocusTarget::Panel(PanelId::Project) {
                            Key::HideProject
                        } else {
                            Key::FocusProject
                        }
                    } else {
                        Key::ShowProject
                    },
                    Icon::Folder,
                    Action::ActivatePanel(PanelId::Project),
                ),
                shortcut: Some(ActionId::ToggleProject),
            },
            MenuItem {
                control: Control::new(
                    if show_terminal {
                        if state.focus == FocusTarget::Panel(PanelId::Terminal) {
                            Key::HideTerminal
                        } else {
                            Key::FocusTerminal
                        }
                    } else {
                        Key::ShowTerminal
                    },
                    Icon::Terminal,
                    Action::ActivatePanel(PanelId::Terminal),
                ),
                shortcut: Some(ActionId::ToggleTerminal),
            },
            MenuItem {
                control: Control::new(
                    if show_plugins {
                        if state.focus == FocusTarget::Panel(PanelId::Plugins) {
                            Key::PluginsHide
                        } else {
                            Key::PluginsFocus
                        }
                    } else {
                        Key::PluginsShow
                    },
                    Icon::Plugin,
                    Action::ActivatePanel(PanelId::Plugins),
                ),
                shortcut: None,
            },
            MenuItem {
                control: Control::new(
                    Key::ColorWorkbench,
                    Icon::Colors,
                    Action::ActivatePanel(PanelId::Colors),
                ),
                shortcut: None,
            },
            MenuItem {
                control: Control::new(
                    Key::ServerTitle,
                    Icon::Server,
                    Action::ActivatePanel(PanelId::Server),
                ),
                shortcut: None,
            },
            MenuItem {
                control: Control::new(
                    Key::ProblemsTitle,
                    Icon::Problems,
                    Action::ActivatePanel(PanelId::Problems),
                ),
                shortcut: None,
            },
            MenuItem {
                control: Control::new(
                    Key::NotificationsTitle,
                    Icon::Bell,
                    Action::ActivatePanel(PanelId::Notifications),
                ),
                shortcut: None,
            },
            MenuItem {
                control: Control {
                    enabled: any_visible || state.restore_panels.is_some(),
                    ..Control::new(
                        if any_visible {
                            Key::HideAllPanels
                        } else {
                            Key::RestorePanels
                        },
                        Icon::Panel,
                        Action::ToggleAllPanels,
                    )
                },
                shortcut: Some(ActionId::ToggleAllPanels),
            },
            MenuItem {
                control: Control {
                    enabled: state.can_open_settings(),
                    ..Control::new(Key::ToolbarSettings, Icon::Settings, Action::OpenSettings)
                },
                shortcut: Some(ActionId::OpenSettings),
            },
        ],
    }
}

fn switcher_model(state: &Presentation, selected: SwitchTarget) -> SwitcherModel {
    let entry = |target, label| SwitcherEntry {
        target,
        label,
        selected: target == selected,
        action: Action::ChooseSwitcher(target),
    };
    SwitcherModel {
        title: Key::SwitcherTitle,
        recent_files_title: Key::SwitcherRecentFiles,
        tool_windows_title: Key::SwitcherToolWindows,
        files: state
            .workspace
            .recent_files()
            .iter()
            .filter_map(|&id| {
                let meta = state.workspace.file(id)?;
                Some(entry(
                    SwitchTarget::File(id),
                    SwitcherLabel::File(meta.name.clone(), meta.kind),
                ))
            })
            .collect(),
        tools: [
            (PanelId::Project, Key::ProjectTitle),
            (PanelId::Terminal, Key::TerminalTitle),
            (PanelId::Logs, Key::LogsTitle),
            (PanelId::Plugins, Key::PluginsTitle),
            (PanelId::Notifications, Key::NotificationsTitle),
            (PanelId::Problems, Key::ProblemsTitle),
            (PanelId::Server, Key::ServerTitle),
            (PanelId::Configuration, Key::ConfigurationTitle),
            (PanelId::Resources, Key::ResourcesTitle),
            (PanelId::Colors, Key::ColorWorkbench),
        ]
        .into_iter()
        .map(|(id, key)| entry(SwitchTarget::Panel(id), SwitcherLabel::Text(key)))
        .collect(),
    }
}

fn collect_rows(
    workspace: &Workspace,
    nodes: &[Node],
    depth: usize,
    parent: Option<crate::workspace::FolderId>,
    rows: &mut Vec<ProjectRow>,
) {
    for node in nodes {
        match node {
            Node::Folder {
                id,
                name,
                kind,
                children,
            } => {
                let expanded = workspace.is_expanded(*id);
                let node_id = TreeId::Folder(*id);
                rows.push(ProjectRow {
                    id: node_id,
                    label: name.clone(),
                    depth,
                    item: TreeItem::Folder {
                        expanded,
                        kind: *kind,
                    },
                    selected: workspace.tree_selected(crate::workspace::TreePanel::Files, node_id),
                    lead: workspace.selected_node() == Some(node_id),
                    parent,
                    select_action: Action::SelectTreeNode(node_id),
                    activate_action: Action::ActivateTreeNode(node_id),
                    disclosure_action: (!children.is_empty()).then_some(Action::ToggleFolder(*id)),
                });
                if expanded {
                    collect_rows(workspace, children, depth + 1, Some(*id), rows);
                }
            }
            Node::File(id) => {
                let Some(meta) = workspace.file(*id) else {
                    continue;
                };
                let node_id = TreeId::File(*id);
                rows.push(ProjectRow {
                    id: node_id,
                    label: meta.name.clone(),
                    depth,
                    item: TreeItem::File(meta.kind),
                    selected: workspace.tree_selected(crate::workspace::TreePanel::Files, node_id),
                    lead: workspace.selected_node() == Some(node_id),
                    parent,
                    select_action: Action::SelectTreeNode(node_id),
                    activate_action: Action::ActivateTreeNode(node_id),
                    disclosure_action: None,
                });
            }
        }
    }
}

fn nbt_error_key(error: crate::domain::nbt::NbtError) -> Key {
    use crate::domain::nbt::NbtError;
    match error {
        NbtError::Unsupported => Key::NbtUnsupported,
        NbtError::Invalid => Key::NbtInvalid,
        NbtError::InputLimit => Key::NbtInputLimit,
        NbtError::DecodedLimit => Key::NbtDecodedLimit,
        NbtError::StructureLimit => Key::NbtStructureLimit,
        NbtError::Encoding => Key::NbtEncoding,
        NbtError::Compression => Key::NbtCompressionError,
        NbtError::Changed => Key::NbtChanged,
    }
}

#[cfg(test)]
mod syntax_status_projection_tests {
    use super::*;

    #[test]
    fn ambiguous_batch_is_partial_but_not_an_error_or_navigation_target() {
        let document = PreviewText::for_path(
            "if exist \"%ROOT%server.jar\" (\n echo ready".into(),
            std::path::Path::new("start.bat"),
        );
        let status = SyntaxStatus::from_document(&document).unwrap();
        assert_eq!(status.errors, 0);
        assert!(status.uncertain && !status.pending && status.first_error.is_none());
        assert_eq!(
            crate::presentation::diagnostic::target_byte(
                &document,
                0,
                crate::presentation::DiagnosticDirection::Next,
            ),
            None
        );
    }

    #[test]
    fn status_keeps_proven_error_as_pending_not_an_authoritative_result() {
        let source = "name = \"hello\"\nbad = 1\nbad = 2\n";
        let document = PreviewText::for_path(source.to_owned(), std::path::Path::new("test.toml"));
        let original = SyntaxStatus::from_document(&document).unwrap();
        assert_eq!(original.errors, 1);
        assert!(!original.pending && original.first_error.is_some());
        let next = document.projected_for_test(Arc::from(source.replace("hello", "helloz")));
        let projected = SyntaxStatus::from_document(&next).unwrap();
        assert!(projected.pending && projected.first_error.is_none());
        assert_eq!(projected.errors, 1);
        let unsafe_revision =
            next.projected_for_test(Arc::from(source.replace("bad = 2", "other = 2")));
        let pending = SyntaxStatus::from_document(&unsafe_revision).unwrap();
        assert!(pending.pending && pending.first_error.is_none());
        assert_eq!(pending.errors, 0);
    }
}
