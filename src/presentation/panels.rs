//! Описания содержимого панелей: локализационные ключи, статические данные,
//! семантические значки и типизированные действия. Без размеров, цветов и UI API.

use super::{Action, PanelId, Presentation, WindowAction};
use crate::{
    localization::Key,
    workspace::{Document, FileId, Node, PROJECT_NAME, PROJECT_TREE, Workspace, document},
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
    Minimize,
    Maximize,
    Branch,
    Run,
}

#[derive(Clone, Copy)]
pub(crate) enum FileKind {
    Source,
    Configuration,
    BuildScript,
    Text,
}

impl From<FileId> for FileKind {
    fn from(file: FileId) -> Self {
        match file {
            FileId::Plugin | FileId::Commands => Self::Source,
            FileId::PluginDescriptor | FileId::ServerProperties => Self::Configuration,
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
}

impl Control {
    fn new(label: Key, icon: Icon, action: Action) -> Self {
        Self {
            label,
            icon,
            action,
            enabled: true,
            selected: false,
        }
    }

    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
}

pub(crate) struct ToolbarModel {
    pub menu: Control,
    pub project: &'static str,
    pub branch: &'static str,
    pub preview: Key,
    pub details: Control,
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
    pub items: [MenuItem; 2],
}

pub(crate) enum TreeItem {
    Folder { expanded: bool },
    File(FileKind),
}

pub(crate) struct ProjectRow {
    pub label: &'static str,
    pub depth: usize,
    pub item: TreeItem,
    pub selected: bool,
    pub action: Action,
}

pub(crate) struct ProjectModel {
    pub title: Key,
    pub hide: Control,
    pub rows: Vec<ProjectRow>,
}

pub(crate) struct EditorTab {
    pub id: FileId,
    pub name: &'static str,
    pub kind: FileKind,
    pub selected: bool,
    pub select_action: Action,
    pub close_label: Key,
    pub close_action: Action,
}

pub(crate) struct EditorDocument {
    pub id: FileId,
    pub document: Document,
}

pub(crate) struct EditorModel {
    pub tabs: Vec<EditorTab>,
    pub document: Option<EditorDocument>,
    pub empty_prompt: Key,
    pub empty_shortcut: Key,
}

pub(crate) struct TerminalModel {
    pub title: Key,
    pub tab: Key,
    pub heading: Key,
    pub body: Key,
    pub project: &'static str,
    pub hide: Control,
}

pub(crate) struct DetailsModel {
    pub title: Key,
    pub empty: Key,
    pub notice: Key,
    pub file_name: Option<&'static str>,
    pub language: Option<&'static str>,
}

pub(crate) struct StatusModel {
    pub project: &'static str,
    pub directory: &'static [&'static str],
    pub file_name: Option<&'static str>,
    pub language: Option<&'static str>,
    pub notice: Key,
    pub encoding: Key,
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
}

impl WorkbenchModel {
    pub(super) fn from_state(state: &Presentation) -> Self {
        let active = state.workspace.active_file().map(document);
        let toggle_project = Action::TogglePanel(PanelId::Project);
        let toggle_terminal = Action::TogglePanel(PanelId::Terminal);
        let toggle_details = Action::TogglePanel(PanelId::Details);

        Self {
            toolbar: ToolbarModel {
                menu: Control::new(Key::MainMenu, Icon::Menu, Action::ToggleMenu),
                project: PROJECT_NAME,
                branch: "main",
                preview: Key::ServerPreview,
                details: Control::new(Key::ToolbarFileDetails, Icon::Panel, toggle_details),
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
                project: Control::new(Key::ProjectToggle, Icon::Folder, toggle_project)
                    .selected(state.show_project),
                terminal: Control::new(Key::TerminalToggle, Icon::Terminal, toggle_terminal)
                    .selected(state.show_terminal),
                details: Control::new(Key::FileDetailsToggle, Icon::Panel, toggle_details)
                    .selected(state.show_details),
            },
            menu: state.show_menu.then(|| MenuModel {
                items: [
                    MenuItem {
                        control: Control::new(
                            if state.show_project {
                                Key::HideProject
                            } else {
                                Key::ShowProject
                            },
                            Icon::Folder,
                            toggle_project,
                        ),
                        shortcut: "Alt+1",
                    },
                    MenuItem {
                        control: Control::new(
                            if state.show_terminal {
                                Key::HideTerminal
                            } else {
                                Key::ShowTerminal
                            },
                            Icon::Terminal,
                            toggle_terminal,
                        ),
                        shortcut: "Alt+F12",
                    },
                ],
            }),
            project: state.show_project.then(|| {
                let mut rows = Vec::new();
                collect_rows(&state.workspace, PROJECT_TREE, 0, &mut rows);
                ProjectModel {
                    title: Key::ProjectTitle,
                    hide: Control::new(Key::ProjectHide, Icon::X, toggle_project),
                    rows,
                }
            }),
            editor: EditorModel {
                tabs: state
                    .workspace
                    .open_files()
                    .iter()
                    .map(|&id| EditorTab {
                        id,
                        name: document(id).name,
                        kind: id.into(),
                        selected: state.workspace.active_file() == Some(id),
                        select_action: Action::OpenFile(id),
                        close_label: Key::CloseEditorTab,
                        close_action: Action::CloseFile(id),
                    })
                    .collect(),
                document: state.workspace.active_file().map(|id| EditorDocument {
                    id,
                    document: document(id),
                }),
                empty_prompt: Key::EditorEmpty,
                empty_shortcut: Key::EditorEmptyShortcut,
            },
            terminal: state.show_terminal.then_some(TerminalModel {
                title: Key::TerminalTitle,
                tab: Key::TerminalTab,
                heading: Key::TerminalHeading,
                body: Key::TerminalBody,
                project: PROJECT_NAME,
                hide: Control::new(Key::TerminalHide, Icon::X, toggle_terminal),
            }),
            details: state.show_details.then_some(DetailsModel {
                title: Key::FileDetailsTitle,
                empty: Key::FileDetailsEmpty,
                notice: Key::FileDetailsPreview,
                file_name: active.as_ref().map(|doc| doc.name),
                language: active.as_ref().map(|doc| doc.language),
            }),
            status: StatusModel {
                project: PROJECT_NAME,
                directory: active.as_ref().map_or(&[], |doc| doc.directory),
                file_name: active.as_ref().map(|doc| doc.name),
                language: active.as_ref().map(|doc| doc.language),
                notice: Key::StatusPreview,
                encoding: Key::StatusEncoding,
            },
        }
    }
}

fn collect_rows(workspace: &Workspace, nodes: &[Node], depth: usize, rows: &mut Vec<ProjectRow>) {
    for node in nodes {
        match node {
            Node::Folder { id, name, children } => {
                let expanded = workspace.is_expanded(*id);
                rows.push(ProjectRow {
                    label: name,
                    depth,
                    item: TreeItem::Folder { expanded },
                    selected: false,
                    action: Action::ToggleFolder(*id),
                });
                if expanded {
                    collect_rows(workspace, children, depth + 1, rows);
                }
            }
            Node::File(id) => rows.push(ProjectRow {
                label: document(*id).name,
                depth,
                item: TreeItem::File((*id).into()),
                selected: workspace.active_file() == Some(*id),
                action: Action::OpenFile(*id),
            }),
        }
    }
}
