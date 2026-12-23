//! Описания содержимого панелей: локализационные ключи, статические данные,
//! семантические значки и типизированные действия. Без размеров, цветов и UI API.

use super::{Action, FocusTarget, PanelId, PanelSizes, Presentation, SwitchTarget, WindowAction};
use crate::{
    localization::Key,
    workspace::{
        Document, FileId, FolderId, Node, PROJECT_NAME, PROJECT_TREE, TabGroup, TreeId, Workspace,
        document,
    },
};

#[derive(Clone, Copy)]
pub(crate) enum Icon {
    Cube,
    Menu,
    ChevronDown,
    ChevronRight,
    Folder,
    File,
    Package,
    Terminal,
    Panel,
    X,
    HideToolWindow,
    Minimize,
    Maximize,
    Branch,
    Run,
    Debug,
    Stop,
    More,
    Search,
    Settings,
    Restore,
    Lock,
    Bell,
}

#[derive(Clone, Copy)]
pub(crate) enum FileKind {
    KotlinClass,
    Yaml,
    Properties,
    BuildScript,
    Text,
}

impl From<FileId> for FileKind {
    fn from(file: FileId) -> Self {
        match file {
            FileId::Plugin | FileId::Commands => Self::KotlinClass,
            FileId::PluginDescriptor => Self::Yaml,
            FileId::ServerProperties => Self::Properties,
            FileId::BuildScript => Self::BuildScript,
            FileId::Readme => Self::Text,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Control {
    pub label: Key,
    pub icon: Icon,
    pub action: Action,
    pub enabled: bool,
    pub selected: bool,
    pub active: bool,
}

impl Control {
    fn new(label: Key, icon: Icon, action: Action) -> Self {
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

pub(crate) struct ToolbarModel {
    pub menu: Control,
    pub project: &'static str,
    pub project_button: Control,
    pub branch: &'static str,
    pub branch_button: Control,
    pub run_configuration: Key,
    pub run: Control,
    pub debug: Control,
    pub stop: Control,
    pub more: Control,
    pub search: Control,
    pub settings: Control,
    pub window_controls: [Control; 3],
}

pub(crate) struct RailsModel {
    pub project: Control,
    pub terminal: Control,
    pub details: Control,
}

pub(crate) struct MenuItem {
    pub control: Control,
    pub shortcut: &'static str,
}

pub(crate) struct MenuModel {
    pub items: [MenuItem; 4],
}

#[derive(Clone, Copy)]
pub(crate) struct ContextCommand {
    pub label: Key,
    pub action: Action,
    pub enabled: bool,
}

impl ContextCommand {
    fn new(label: Key, action: Action) -> Self {
        Self {
            label,
            action,
            enabled: true,
        }
    }
    fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum FolderKind {
    Module,
    Directory,
    SourceSet,
    SourceRoot,
    Package,
    ResourcesRoot,
}

impl From<FolderId> for FolderKind {
    fn from(folder: FolderId) -> Self {
        match folder {
            FolderId::Project => Self::Module,
            FolderId::Source => Self::Directory,
            FolderId::Main => Self::SourceSet,
            FolderId::Kotlin => Self::SourceRoot,
            FolderId::Package => Self::Package,
            FolderId::Resources => Self::ResourcesRoot,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum TreeItem {
    Folder { expanded: bool, kind: FolderKind },
    File(FileKind),
}

pub(crate) struct ProjectRow {
    pub id: TreeId,
    pub label: &'static str,
    pub depth: usize,
    pub item: TreeItem,
    pub selected: bool,
    pub select_action: Action,
    pub activate_action: Action,
    pub disclosure_action: Option<Action>,
    pub context: ContextCommand,
}

pub(crate) struct ProjectModel {
    pub title: Key,
    pub hide: Control,
    pub rows: Vec<ProjectRow>,
    pub active: bool,
    pub focus_action: Action,
    pub maximize_action: Action,
}

pub(crate) struct EditorTab {
    pub id: FileId,
    pub name: &'static str,
    pub kind: FileKind,
    pub selected: bool,
    pub select_action: Action,
    pub close_label: Key,
    pub close_action: Action,
    pub context: [ContextCommand; 6],
    pub maximize_action: Action,
}

pub(crate) struct EditorDocument {
    pub id: FileId,
    pub document: Document,
    pub caret: (usize, usize),
}

pub(crate) struct EditorModel {
    pub tabs: Vec<EditorTab>,
    pub document: Option<EditorDocument>,
    pub empty_prompt: Key,
    pub empty_shortcut: Key,
    pub active: bool,
    pub focus_action: Action,
}

pub(crate) struct TerminalModel {
    pub title: Key,
    pub active: bool,
    pub focus_action: Action,
    pub maximize_action: Action,
    pub tab: Key,
    pub heading: Key,
    pub body: Key,
    pub project: &'static str,
    pub hide: Control,
}

pub(crate) struct DetailsModel {
    pub title: Key,
    pub active: bool,
    pub focus_action: Action,
    pub maximize_action: Action,
    pub hide: Control,
    pub empty: Key,
    pub notice: Key,
    pub file_name: Option<&'static str>,
    pub language: Option<&'static str>,
}

pub(crate) struct StatusModel {
    pub project: &'static str,
    pub directory: &'static [&'static str],
    pub file_name: Option<&'static str>,
    pub file_action: Option<Action>,
    pub language: Option<&'static str>,
    pub caret: Option<(usize, usize)>,
    pub line_ending: Key,
    pub notice: Key,
    pub encoding: Key,
    pub notifications: Key,
}

#[derive(Clone, Copy)]
pub(crate) enum SwitcherLabel {
    Text(Key),
    File(&'static str, FileKind),
}

pub(crate) struct SwitcherEntry {
    pub target: SwitchTarget,
    pub label: SwitcherLabel,
    pub selected: bool,
    pub action: Action,
}

pub(crate) struct SwitcherModel {
    pub title: Key,
    pub tool_windows_title: Key,
    pub recent_files_title: Key,
    pub tools: Vec<SwitcherEntry>,
    pub files: Vec<SwitcherEntry>,
}

pub(crate) struct WorkbenchModel {
    pub toolbar: ToolbarModel,
    pub rails: RailsModel,
    pub menu: Option<MenuModel>,
    pub project: Option<ProjectModel>,
    pub editor: EditorModel,
    pub details: Option<DetailsModel>,
    pub terminal: Option<TerminalModel>,
    pub status: StatusModel,
    pub focus: FocusTarget,
    pub sizes: PanelSizes,
    pub maximized_panel: Option<PanelId>,
    pub switcher: Option<SwitcherModel>,
}

impl WorkbenchModel {
    pub(super) fn from_state(state: &Presentation) -> Self {
        let active = state.workspace.active_file().map(document);
        let open_files = state.workspace.open_files();
        let show_project = state.panel_visible(PanelId::Project);
        let show_terminal = state.panel_visible(PanelId::Terminal);
        let show_details = state.panel_visible(PanelId::Details);
        let any_visible = show_project || show_terminal || show_details;
        Self {
            toolbar: ToolbarModel {
                menu: Control::new(Key::MainMenu, Icon::Menu, Action::ToggleMenu),
                project: PROJECT_NAME,
                project_button: Control::unavailable(Key::ToolbarProject, Icon::ChevronDown),
                branch: "main",
                branch_button: Control::unavailable(Key::ToolbarBranch, Icon::ChevronDown),
                run_configuration: Key::ToolbarRunConfiguration,
                run: Control::unavailable(Key::ToolbarRun, Icon::Run),
                debug: Control::unavailable(Key::ToolbarDebug, Icon::Debug),
                stop: Control::unavailable(Key::ToolbarStop, Icon::Stop),
                more: Control::unavailable(Key::ToolbarMore, Icon::More),
                search: Control::unavailable(Key::ToolbarSearch, Icon::Search),
                settings: Control::unavailable(Key::ToolbarSettings, Icon::Settings),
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
                project: Control::panel(Key::ProjectToggle, Icon::Folder, PanelId::Project, state),
                terminal: Control::panel(
                    Key::TerminalToggle,
                    Icon::Terminal,
                    PanelId::Terminal,
                    state,
                ),
                details: Control::panel(
                    Key::FileDetailsToggle,
                    Icon::Panel,
                    PanelId::Details,
                    state,
                ),
            },
            menu: state.show_menu.then(|| MenuModel {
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
                        shortcut: "Alt+1",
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
                        shortcut: "Alt+F12",
                    },
                    MenuItem {
                        control: Control::new(
                            if show_details {
                                Key::HideDetails
                            } else {
                                Key::ShowDetails
                            },
                            Icon::Panel,
                            Action::TogglePanel(PanelId::Details),
                        ),
                        shortcut: "",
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
                        shortcut: "Ctrl+Shift+F12",
                    },
                ],
            }),
            project: show_project.then(|| {
                let mut rows = Vec::new();
                collect_rows(&state.workspace, PROJECT_TREE, 0, &mut rows);
                ProjectModel {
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
                tabs: open_files
                    .iter()
                    .enumerate()
                    .map(|(index, &id)| EditorTab {
                        id,
                        name: document(id).name,
                        kind: id.into(),
                        selected: state.workspace.active_file() == Some(id),
                        select_action: Action::OpenFile(id),
                        close_label: Key::CloseEditorTab,
                        close_action: Action::CloseFile(id),
                        context: [
                            ContextCommand::new(Key::TabMenuClose, Action::CloseFile(id)),
                            ContextCommand::new(
                                Key::TabMenuCloseOthers,
                                Action::CloseFileGroup(id, TabGroup::Others),
                            )
                            .enabled(open_files.len() > 1),
                            ContextCommand::new(
                                Key::TabMenuCloseLeft,
                                Action::CloseFileGroup(id, TabGroup::Left),
                            )
                            .enabled(index > 0),
                            ContextCommand::new(
                                Key::TabMenuCloseRight,
                                Action::CloseFileGroup(id, TabGroup::Right),
                            )
                            .enabled(index + 1 < open_files.len()),
                            ContextCommand::new(
                                Key::TabMenuCloseAll,
                                Action::CloseFileGroup(id, TabGroup::All),
                            ),
                            ContextCommand::new(Key::TabMenuReveal, Action::RevealFile(id)),
                        ],
                        maximize_action: Action::ToggleAllPanels,
                    })
                    .collect(),
                document: state.workspace.active_file().map(|id| EditorDocument {
                    id,
                    document: document(id),
                    caret: state.workspace.caret(id),
                }),
                empty_prompt: Key::EditorEmpty,
                empty_shortcut: Key::EditorEmptyShortcut,
                active: state.focus == FocusTarget::Editor,
                focus_action: Action::FocusEditor,
            },
            terminal: show_terminal.then_some(TerminalModel {
                title: Key::TerminalTitle,
                active: state.focus == FocusTarget::Panel(PanelId::Terminal),
                focus_action: Action::FocusPanel(PanelId::Terminal),
                maximize_action: Action::TogglePanelMaximized(PanelId::Terminal),
                tab: Key::TerminalTab,
                heading: Key::TerminalHeading,
                body: Key::TerminalBody,
                project: PROJECT_NAME,
                hide: Control::new(
                    Key::TerminalHide,
                    Icon::X,
                    Action::HidePanel(PanelId::Terminal),
                ),
            }),
            details: show_details.then_some(DetailsModel {
                title: Key::FileDetailsTitle,
                active: state.focus == FocusTarget::Panel(PanelId::Details),
                focus_action: Action::FocusPanel(PanelId::Details),
                maximize_action: Action::TogglePanelMaximized(PanelId::Details),
                hide: Control::new(
                    Key::FileDetailsHide,
                    Icon::X,
                    Action::HidePanel(PanelId::Details),
                ),
                empty: Key::FileDetailsEmpty,
                notice: Key::FileDetailsPreview,
                file_name: active.as_ref().map(|doc| doc.name),
                language: active.as_ref().map(|doc| doc.language),
            }),
            status: StatusModel {
                project: PROJECT_NAME,
                directory: active.as_ref().map_or(&[], |doc| doc.directory),
                file_name: active.as_ref().map(|doc| doc.name),
                file_action: state.workspace.active_file().map(Action::RevealFile),
                language: active.as_ref().map(|doc| doc.language),
                caret: state
                    .workspace
                    .active_file()
                    .map(|id| state.workspace.caret(id)),
                line_ending: Key::StatusLineEnding,
                notice: Key::StatusPreview,
                encoding: Key::StatusEncoding,
                notifications: Key::StatusNotifications,
            },
            focus: state.focus,
            sizes: state.sizes,
            maximized_panel: state.maximized_panel,
            switcher: state
                .switcher
                .map(|selected| switcher_model(state, selected)),
        }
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
            .map(|&id| {
                entry(
                    SwitchTarget::File(id),
                    SwitcherLabel::File(document(id).name, id.into()),
                )
            })
            .collect(),
        tools: [
            (PanelId::Project, Key::ProjectTitle),
            (PanelId::Terminal, Key::TerminalTitle),
            (PanelId::Details, Key::FileDetailsTitle),
        ]
        .into_iter()
        .map(|(id, key)| entry(SwitchTarget::Panel(id), SwitcherLabel::Text(key)))
        .collect(),
    }
}

fn collect_rows(workspace: &Workspace, nodes: &[Node], depth: usize, rows: &mut Vec<ProjectRow>) {
    for node in nodes {
        match node {
            Node::Folder { id, name, children } => {
                let expanded = workspace.is_expanded(*id);
                let node_id = TreeId::Folder(*id);
                rows.push(ProjectRow {
                    id: node_id,
                    label: name,
                    depth,
                    item: TreeItem::Folder {
                        expanded,
                        kind: (*id).into(),
                    },
                    selected: workspace.selected_node() == Some(node_id),
                    select_action: Action::SelectTreeNode(node_id),
                    activate_action: Action::ActivateTreeNode(node_id),
                    disclosure_action: Some(Action::ToggleFolder(*id)),
                    context: ContextCommand::new(
                        if expanded {
                            Key::TreeCollapse
                        } else {
                            Key::TreeExpand
                        },
                        Action::ActivateTreeNode(node_id),
                    ),
                });
                if expanded {
                    collect_rows(workspace, children, depth + 1, rows);
                }
            }
            Node::File(id) => {
                let node_id = TreeId::File(*id);
                rows.push(ProjectRow {
                    id: node_id,
                    label: document(*id).name,
                    depth,
                    item: TreeItem::File((*id).into()),
                    selected: workspace.selected_node() == Some(node_id),
                    select_action: Action::SelectTreeNode(node_id),
                    activate_action: Action::ActivateTreeNode(node_id),
                    disclosure_action: None,
                    context: ContextCommand::new(Key::TreeOpen, Action::ActivateTreeNode(node_id)),
                });
            }
        }
    }
}
