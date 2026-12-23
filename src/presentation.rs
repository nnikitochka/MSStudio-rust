//! Состояние рабочей области и обработка намерений пользователя.
//! Ни графический API, ни раскладка окна не входят в этот слой.

mod panels;

pub(crate) use panels::*;

use crate::workspace::{FileId, FolderId, Workspace};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum PanelId {
    Project,
    Terminal,
    Details,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum WindowAction {
    Minimize,
    ToggleMaximize,
    Close,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Action {
    TogglePanel(PanelId),
    ToggleMenu,
    CloseMenu,
    ToggleFolder(FolderId),
    OpenFile(FileId),
    CloseFile(FileId),
    CloseActiveFile,
    NextFile,
    Window(WindowAction),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Effect {
    None,
    Changed,
    Window(WindowAction),
}

pub(crate) struct Presentation {
    workspace: Workspace,
    show_project: bool,
    show_terminal: bool,
    show_details: bool,
    show_menu: bool,
}

impl Default for Presentation {
    fn default() -> Self {
        Self {
            workspace: Workspace::default(),
            show_project: true,
            show_terminal: true,
            show_details: false,
            show_menu: false,
        }
    }
}

impl Presentation {
    pub(crate) fn model(&self) -> WorkbenchModel {
        WorkbenchModel::from_state(self)
    }

    pub(crate) fn dispatch(&mut self, action: Action) -> Effect {
        let changed = match action {
            Action::TogglePanel(panel) => {
                let visible = match panel {
                    PanelId::Project => &mut self.show_project,
                    PanelId::Terminal => &mut self.show_terminal,
                    PanelId::Details => &mut self.show_details,
                };
                *visible = !*visible;
                self.show_menu = false;
                true
            }
            Action::ToggleMenu => {
                self.show_menu = !self.show_menu;
                true
            }
            Action::CloseMenu => std::mem::take(&mut self.show_menu),
            Action::ToggleFolder(folder) => {
                self.workspace.toggle_folder(folder);
                true
            }
            Action::OpenFile(file) => {
                let changed = self.workspace.active_file() != Some(file);
                self.workspace.open(file);
                changed
            }
            Action::CloseFile(file) => {
                let changed = self.workspace.open_files().contains(&file);
                self.workspace.close(file);
                changed
            }
            Action::CloseActiveFile => {
                if let Some(file) = self.workspace.active_file() {
                    self.workspace.close(file);
                    true
                } else {
                    false
                }
            }
            Action::NextFile => {
                let changed = self.workspace.open_files().len() > 1;
                self.workspace.next_file();
                changed
            }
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
    use crate::localization::Key;

    #[test]
    fn descriptors_emit_typed_actions_and_state_is_the_only_mutable_source() {
        let mut state = Presentation::default();
        let initial = state.model();
        let project = initial.project.as_ref().unwrap();
        let commands = project
            .rows
            .iter()
            .find(|row| row.action == Action::OpenFile(FileId::Commands))
            .unwrap();
        assert_eq!(commands.label, "ServerCommands.kt");
        assert!(!commands.selected);
        assert_eq!(state.dispatch(commands.action), Effect::Changed);

        let updated = state.model();
        assert_eq!(
            updated.editor.document.as_ref().unwrap().id,
            FileId::Commands
        );
        let tab = updated
            .editor
            .tabs
            .iter()
            .find(|tab| tab.id == FileId::Commands)
            .unwrap();
        assert!(tab.selected);
        assert_eq!(state.dispatch(tab.close_action), Effect::Changed);
        assert_eq!(state.model().editor.tabs.len(), 3);

        assert_eq!(
            state.dispatch(Action::TogglePanel(PanelId::Project)),
            Effect::Changed
        );
        assert!(state.model().project.is_none());
        assert_eq!(
            state.dispatch(Action::Window(WindowAction::Minimize)),
            Effect::Window(WindowAction::Minimize)
        );
        assert!(state.model().project.is_none());
    }

    #[test]
    fn folding_project_updates_rows_without_losing_open_tabs() {
        let mut state = Presentation::default();
        let count = state.model().editor.tabs.len();
        state.dispatch(Action::ToggleFolder(FolderId::Project));
        let model = state.model();
        assert_eq!(model.project.as_ref().unwrap().rows.len(), 1);
        assert_eq!(model.editor.tabs.len(), count);
        assert!(matches!(model.toolbar.menu.label, Key::MainMenu));
    }
}
