//! Сохранение состояния презентации. Форматы данных принадлежат библиотеке
//! session; здесь только перевод между моделями и сохраняемыми предпочтениями.

use msstudio::{
    projects::ProjectId,
    session::{
        MAX_PROJECTS, PanelState, ProjectSessionState, SessionPanel, SessionState, TreeSelection,
        WindowState,
    },
};

use crate::{
    localization::Key,
    workspace::{ROOT_SCROLL_METADATA_COST, session_path_cost},
};

const HISTORY_BUDGET: usize = 1024 * 1024;

use super::{Action, Effect, FocusTarget, PanelId, PanelSizes, Presentation, ProjectOperation};

#[derive(Default)]
pub(super) struct Session {
    projects: Vec<ProjectSessionState>,
    last_project: Option<ProjectId>,
    startup_restore: bool,
    pending_layout: Option<PanelState>,
    revision: u64,
}

impl Action {
    pub(super) fn affects_session(self) -> bool {
        matches!(
            self,
            Self::TogglePanel(_)
                | Self::ActivatePanel(_)
                | Self::FocusPanel(_)
                | Self::HidePanel(_)
                | Self::HideActivePanel
                | Self::ToggleAllPanels
                | Self::TogglePanelMaximized(_)
                | Self::ResizePanel(_, _)
                | Self::FocusEditor
                | Self::SetCaret(_, _, _)
                | Self::NavigateDiagnostic(_, _)
                | Self::SetTreeScroll(_, _, _)
                | Self::SelectRoot(_)
                | Self::SetEditorScroll(_, _, _)
                | Self::Escape
                | Self::SelectTreeRoot
                | Self::SelectTreeNode(_)
                | Self::ActivateTreeNode(_)
                | Self::ActivateSelectedTreeNode
                | Self::MoveTreeSelection(_)
                | Self::ToggleFolder(_)
                | Self::OpenFile(_)
                | Self::OpenFileAt(_, _, _)
                | Self::RevealFile(_)
                | Self::CloseFile(_)
                | Self::CloseFocusedContent
                | Self::CloseFileGroup(_, _)
                | Self::NextFile
                | Self::PreviousFile
                | Self::ConfirmSwitcher
                | Self::ChooseSwitcher(_)
        )
    }
}

impl Presentation {
    pub(crate) fn session_revision(&self) -> u64 {
        self.session.revision
    }
    pub(super) fn session_changed(&mut self) {
        self.session.revision = self.session.revision.wrapping_add(1);
    }
    pub(crate) fn restoring_session(&self) -> bool {
        self.session.startup_restore
    }

    fn panel_session(&self) -> PanelState {
        PanelState {
            visible: self.visible,
            project_size: self.sizes.project,
            terminal_size: self.sizes.terminal,
            details_size: self.sizes.details,
            maximized: self.maximized_panel.map(to_saved_panel),
            focus: match self.focus {
                FocusTarget::Editor => None,
                FocusTarget::Panel(panel) => Some(to_saved_panel(panel)),
            },
            restore: self
                .restore_panels
                .map(|(visible, maximized)| (visible, maximized.map(to_saved_panel))),
        }
    }

    pub(super) fn apply_panel_session(&mut self, state: &PanelState) {
        self.visible = state.visible;
        self.sizes = PanelSizes::default();
        self.sizes.resize(PanelId::Project, state.project_size);
        self.sizes.resize(PanelId::Terminal, state.terminal_size);
        self.sizes.resize(PanelId::Details, state.details_size);
        self.maximized_panel = state
            .maximized
            .map(from_saved_panel)
            .filter(|&panel| self.panel_visible(panel));
        self.focus = state
            .focus
            .map(from_saved_panel)
            .filter(|&panel| self.panel_visible(panel))
            .map_or(FocusTarget::Editor, FocusTarget::Panel);
        self.panel_history.clear();
        if let FocusTarget::Panel(panel) = self.focus {
            self.panel_history.push(panel);
        }
        self.restore_panels = state.restore.map(|(visible, maximized)| {
            (
                visible,
                maximized
                    .map(from_saved_panel)
                    .filter(|panel| visible[panel.index()]),
            )
        });
    }

    pub(super) fn remember_workspace_session(&mut self) {
        let Some(mut project) = self.workspace.session_state() else {
            return;
        };
        project.panels = self.panel_session();
        self.session.last_project = Some(project.project_id);
        // Порядок — от старых к недавно использованным. При лимите сохраняем
        // прежде всего текущий проект.
        self.session
            .projects
            .retain(|entry| entry.project_id != project.project_id);
        self.session.projects.push(project);
        let excess = self.session.projects.len().saturating_sub(MAX_PROJECTS);
        self.session.projects.drain(..excess);
        let mut cost: usize = self
            .session
            .projects
            .iter()
            .map(project_snapshot_cost)
            .sum();
        while cost > HISTORY_BUDGET && self.session.projects.len() > 1 {
            cost = cost.saturating_sub(project_snapshot_cost(&self.session.projects.remove(0)));
        }
    }

    pub(super) fn saved_project_session(&self, id: ProjectId) -> Option<&ProjectSessionState> {
        self.session
            .projects
            .iter()
            .find(|state| state.project_id == id)
    }

    pub(super) fn set_pending_panel_layout(&mut self, layout: Option<PanelState>) {
        self.session.pending_layout = layout;
    }

    pub(super) fn take_pending_panel_layout(&mut self) -> Option<PanelState> {
        self.session.pending_layout.take()
    }

    pub(super) fn finish_startup_restore(&mut self) -> bool {
        std::mem::take(&mut self.session.startup_restore)
    }

    pub(super) fn clear_startup_project(&mut self) {
        self.session.last_project = None;
    }

    /// Автоматически откроет последний доступный проект; без сохранённого
    /// проекта остаётся обычный диалог выбора.
    pub(crate) fn load_session(&mut self, state: SessionState) -> Effect {
        self.session.projects = state.projects;
        self.session.last_project = state.last_project;
        self.apply_panel_session(&state.panels);
        let Some(id) = state.last_project else {
            return self.open_project_manager();
        };
        let restore = self.saved_project_session(id).cloned().map(Box::new);
        self.set_pending_panel_layout(
            restore
                .as_ref()
                .map(|state| state.panels.clone())
                .or(Some(state.panels)),
        );
        self.session.startup_restore = true;
        self.projects.visible = false;
        self.projects
            .request(ProjectOperation::Open { id, restore })
    }

    pub(crate) fn session_notice(&mut self, key: Key) {
        self.projects.notice = Some(key);
    }

    pub(crate) fn session_snapshot(&mut self, window: WindowState) -> SessionState {
        self.remember_workspace_session();
        SessionState {
            last_project: self.session.last_project,
            projects: self.session.projects.clone(),
            panels: self.panel_session(),
            window,
        }
    }
}

fn project_snapshot_cost(state: &ProjectSessionState) -> usize {
    1024 + state.tree_scroll_by_root.len() * ROOT_SCROLL_METADATA_COST
        + state.expanded.iter().map(session_path_cost).sum::<usize>()
        + state
            .tabs
            .iter()
            .map(|tab| 128 + session_path_cost(&tab.file))
            .sum::<usize>()
        + state.active.as_ref().map_or(0, session_path_cost)
        + state
            .selected
            .as_ref()
            .map_or(0, |selected| match selected {
                TreeSelection::ProjectRoot => 0,
                TreeSelection::Directory(path) | TreeSelection::File(path) => {
                    session_path_cost(path)
                }
            })
}

fn to_saved_panel(panel: PanelId) -> SessionPanel {
    match panel {
        PanelId::Project => SessionPanel::Project,
        PanelId::Terminal => SessionPanel::Terminal,
        PanelId::Details => SessionPanel::Details,
    }
}
fn from_saved_panel(panel: SessionPanel) -> PanelId {
    match panel {
        SessionPanel::Project => PanelId::Project,
        SessionPanel::Terminal => PanelId::Terminal,
        SessionPanel::Details => PanelId::Details,
    }
}
