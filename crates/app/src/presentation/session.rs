//! Сохранение состояния презентации. Форматы данных принадлежат библиотеке
//! session; здесь только перевод между моделями и сохраняемыми предпочтениями.

use crate::domain::{
    projects::ProjectId,
    session::{
        DialogWindowKind, DialogWindowState, DialogWindows, MAX_PROJECTS, PanelState,
        ProjectSessionState, SessionPanel, SessionState, WindowState,
    },
};

use crate::{
    localization::Key,
    workspace::{
        ROOT_SCROLL_METADATA_COST, session_path_cost, tree_group_cost, tree_selection_cost,
    },
};

const HISTORY_BUDGET: usize = 1024 * 1024;

use super::{
    Action, Effect, FocusTarget, NotificationSource, PanelId, PanelSizes, Presentation,
    ProjectOperation,
};

#[derive(Default)]
pub(super) struct Session {
    projects: Vec<ProjectSessionState>,
    last_project: Option<ProjectId>,
    startup_restore: bool,
    pending_layout: Option<PanelState>,
    dialog_windows: DialogWindows,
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
                | Self::ResizeServerConsole(_)
                | Self::FocusEditor
                | Self::SetCaret(_, _, _)
                | Self::NavigateStickyScope(..)
                | Self::NavigateDiagnostic(_, _)
                | Self::NavigateDiagnosticAt(_, _, _, _)
                | Self::SetTreeScroll(_, _, _)
                | Self::SetPluginsScroll(_, _, _)
                | Self::ClearTreeSelection(..)
                | Self::SelectTreeMember(..)
                | Self::SelectAllTree(..)
                | Self::MoveTreeRange(..)
                | Self::SelectRoot(_)
                | Self::SetEditorScroll(_, _, _)
                | Self::Escape
                | Self::SelectTreeNode(_)
                | Self::ActivateTreeNode(_)
                | Self::ActivateSelectedTreeNode
                | Self::MoveTreeSelection(_)
                | Self::ToggleFolder(_)
                | Self::ExpandTreeDropFolder(_)
                | Self::ExpandBatchDropFolder(_)
                | Self::SelectPluginNode(_)
                | Self::ActivatePluginNode(_)
                | Self::TogglePluginFolder(_)
                | Self::MovePluginSelection(_)
                | Self::ActivateSelectedPluginNode
                | Self::OpenFile(_)
                | Self::OpenFileAt(_, _, _)
                | Self::RevealFile(_)
                | Self::CloseFile(_)
                | Self::CloseFocusedContent
                | Self::CloseFileGroup(_, _)
                | Self::PluginBoard(
                    _,
                    super::PluginBoardAction::Close | super::PluginBoardAction::CloseGroup(_)
                )
                | Self::NextFile
                | Self::PreviousFile
                | Self::ConfirmSwitcher
                | Self::ChooseSwitcher(_)
        )
    }
}

impl Presentation {
    pub fn dialog_window_geometry(&self, kind: DialogWindowKind) -> DialogWindowState {
        if kind == DialogWindowKind::Settings {
            return DialogWindowState {
                size: self.settings.window_size,
                position: self.settings.window_position,
            };
        }
        self.session.dialog_windows.get(kind)
    }

    /// Пока пользователь не перемещал и не растягивал окно, UI выбирает
    /// геометрию по текущим процессам и положению строки состояния.
    pub fn saved_process_window_geometry(&self) -> Option<DialogWindowState> {
        self.session
            .dialog_windows
            .saved(DialogWindowKind::Processes)
    }

    pub fn saved_resource_window_geometry(&self) -> Option<DialogWindowState> {
        self.session
            .dialog_windows
            .saved(DialogWindowKind::ResourceReadiness)
    }

    /// Геометрия не является черновиком запуска или результатом операции
    /// с проектом: сохраняем её даже при загрузке, независимо от ОК/Отмена.
    pub fn set_dialog_window_geometry(
        &mut self,
        kind: DialogWindowKind,
        geometry: DialogWindowState,
    ) -> Effect {
        if !self.session.dialog_windows.set(kind, geometry) {
            return Effect::None;
        }
        self.session_changed();
        Effect::Changed
    }

    pub fn visible_dialog_window_kind(&self) -> Option<DialogWindowKind> {
        if self.settings_open() {
            (!self.settings.storage.confirming()).then_some(DialogWindowKind::Settings)
        } else if let Some(dialog) = &self.projects.run_settings {
            Some(if dialog.download_open() {
                DialogWindowKind::JavaDownload
            } else {
                DialogWindowKind::RunSettings
            })
        } else if self.projects.materials.is_some() {
            Some(DialogWindowKind::Materials)
        } else if self
            .project_manager_model()
            .is_some_and(|model| !model.add_root_only && model.root_dialog.is_none())
        {
            Some(DialogWindowKind::Projects)
        } else {
            None
        }
    }

    pub fn session_revision(&self) -> u64 {
        self.session.revision
    }
    pub(super) fn session_changed(&mut self) {
        self.session.revision = self.session.revision.wrapping_add(1);
    }
    pub fn restoring_session(&self) -> bool {
        self.session.startup_restore
    }

    fn panel_session(&self) -> PanelState {
        PanelState {
            visible: [self.visible[0], self.visible[1], false],
            project_size: self.sizes.project_width,
            terminal_size: self.sizes.terminal_ratio,
            details_size: crate::domain::session::DEFAULT_SIDE_WIDTH,
            logs: crate::domain::session::SidePanelState {
                visible: self.visible[2],
                width: self.sizes.logs_width,
                restore_visible: self.restore_panels.is_some_and(|(visible, _)| visible[2]),
            },
            configuration: crate::domain::session::SidePanelState {
                visible: self.panel_visible(PanelId::Configuration),
                width: self.sizes.configuration_width,
                restore_visible: self
                    .restore_panels
                    .is_some_and(|(visible, _)| visible[PanelId::Configuration.index()]),
            },
            resources: crate::domain::session::SidePanelState {
                visible: self.panel_visible(PanelId::Resources),
                width: self.sizes.resources_width,
                restore_visible: self
                    .restore_panels
                    .is_some_and(|(visible, _)| visible[PanelId::Resources.index()]),
            },
            resource_tab: self.resource_tab(),
            plugins: crate::domain::session::SidePanelState {
                visible: self.visible[3],
                width: self.sizes.plugins_width,
                restore_visible: self.restore_panels.is_some_and(|(visible, _)| visible[3]),
            },
            problems: crate::domain::session::BottomPanelState {
                visible: self.panel_visible(PanelId::Problems),
                ratio: self.sizes.problems_ratio,
                restore_visible: self
                    .restore_panels
                    .is_some_and(|(visible, _)| visible[PanelId::Problems.index()]),
            },
            server: crate::domain::session::BottomPanelState {
                visible: self.panel_visible(PanelId::Server),
                ratio: self.sizes.server_ratio,
                restore_visible: self
                    .restore_panels
                    .is_some_and(|(visible, _)| visible[PanelId::Server.index()]),
            },
            colors: crate::domain::session::BottomPanelState {
                visible: self.panel_visible(PanelId::Colors),
                ratio: self.sizes.colors_ratio,
                restore_visible: self
                    .restore_panels
                    .is_some_and(|(visible, _)| visible[PanelId::Colors.index()]),
            },
            side_sizes_are_widths: true,
            maximized: self.maximized_panel.and_then(to_saved_panel),
            focus: match self.focus {
                FocusTarget::Editor => None,
                FocusTarget::Panel(panel) => to_saved_panel(panel),
            },
            restore: self.restore_panels.map(|(visible, maximized)| {
                (
                    [visible[0], visible[1], false],
                    maximized.and_then(to_saved_panel),
                )
            }),
        }
    }

    pub(super) fn apply_panel_session(&mut self, state: &PanelState) {
        debug_assert!(state.side_sizes_are_widths);
        // Восстановление видимости не разрешает предзагрузку звука.
        self.resources.reset_browser();
        if self.panel_visible(PanelId::Notifications) {
            self.notifications.mark_all_read();
        }
        self.visible = [
            state.visible[0] && !state.plugins.visible,
            state.visible[1]
                && !state.problems.visible
                && !state.server.visible
                && !state.colors.visible,
            state.logs.visible && !state.configuration.visible && !state.resources.visible,
            state.plugins.visible,
            false,
            state.problems.visible && !state.server.visible && !state.colors.visible,
            state.server.visible && !state.colors.visible,
            state.configuration.visible && !state.resources.visible,
            state.colors.visible,
            state.resources.visible,
        ];
        self.sizes = PanelSizes {
            notifications_width: self.sizes.notifications_width,
            ..PanelSizes::default()
        };
        self.sizes.resize(PanelId::Project, state.project_size);
        self.sizes.resize(PanelId::Plugins, state.plugins.width);
        self.sizes.resize(PanelId::Terminal, state.terminal_size);
        self.sizes.resize(PanelId::Problems, state.problems.ratio);
        self.sizes.resize(PanelId::Server, state.server.ratio);
        self.sizes.resize(PanelId::Colors, state.colors.ratio);
        self.refresh_colors();
        self.sizes.resize(PanelId::Logs, state.logs.width);
        self.sizes
            .resize(PanelId::Configuration, state.configuration.width);
        self.sizes.resize(PanelId::Resources, state.resources.width);
        self.restore_resource_tab(state.resource_tab);
        self.maximized_panel = state
            .maximized
            .and_then(from_saved_panel)
            .filter(|&panel| self.panel_visible(panel));
        self.focus = state
            .focus
            .and_then(from_saved_panel)
            .filter(|&panel| self.panel_visible(panel))
            .map_or(FocusTarget::Editor, FocusTarget::Panel);
        self.panel_history.clear();
        if let FocusTarget::Panel(panel) = self.focus {
            self.panel_history.push(panel);
        }
        self.restore_panels = state.restore.and_then(|(visible, maximized)| {
            let visible = [
                visible[0] && !state.plugins.restore_visible,
                visible[1]
                    && !state.problems.restore_visible
                    && !state.server.restore_visible
                    && !state.colors.restore_visible,
                state.logs.restore_visible
                    && !state.configuration.restore_visible
                    && !state.resources.restore_visible,
                state.plugins.restore_visible,
                false,
                state.problems.restore_visible
                    && !state.server.restore_visible
                    && !state.colors.restore_visible,
                state.server.restore_visible && !state.colors.restore_visible,
                state.configuration.restore_visible && !state.resources.restore_visible,
                state.colors.restore_visible,
                state.resources.restore_visible,
            ];
            visible.iter().any(|&v| v).then_some((
                visible,
                maximized
                    .and_then(from_saved_panel)
                    .filter(|panel| visible[panel.index()]),
            ))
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
        while cost + self.color_presets.stored_cost() + self.settings.keymap.stored_cost()
            > HISTORY_BUDGET
            && self.session.projects.len() > 1
        {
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
    pub fn load_session(&mut self, mut state: SessionState) -> Effect {
        // Старые доли переводятся один раз до восстановления любого проекта.
        let resolved = state.resolve_side_widths();
        if state.retire_file_details() || resolved {
            self.session_changed();
        }
        self.settings.current = state.appearance;
        self.settings.color_preview = state.color_preview;
        self.settings.keymap = state.keymap;
        self.settings.window_size = state.settings_window_size;
        self.settings.window_position = state.settings_window_position;
        self.settings.sidebar_width = state.settings_sidebar_width;
        self.session.dialog_windows = state.dialog_windows;
        self.settings.disabled_extensions = state.disabled_extensions;
        self.settings.extensions = crate::extensions::catalog();
        self.server_console_ratio = state.server_console_ratio;
        self.color_presets = state.color_presets;
        self.restore_resource_favorites(state.resource_favorites);
        self.colors = None;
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

    pub fn session_notice(&mut self, key: Key) {
        self.projects.notice = Some(key);
        if matches!(key, Key::SessionLoadError | Key::SessionSaveError) {
            self.notify_error(NotificationSource::Session, key);
        }
    }

    pub fn session_snapshot(&mut self, window: WindowState) -> SessionState {
        self.remember_workspace_session();
        SessionState {
            appearance: self.settings.current,
            color_preview: self.settings.color_preview.clone(),
            keymap: self.settings.keymap.clone(),
            settings_window_size: self.settings.window_size,
            settings_window_position: self.settings.window_position,
            settings_sidebar_width: self.settings.sidebar_width,
            dialog_windows: self.session.dialog_windows.clone(),
            disabled_extensions: self.settings.disabled_extensions.clone(),
            server_console_ratio: self.server_console_ratio,
            color_presets: self.color_presets.clone(),
            resource_favorites: self.resource_favorites().to_vec(),
            last_project: self.session.last_project,
            projects: self.session.projects.clone(),
            panels: self.panel_session(),
            window,
        }
    }
}

fn project_snapshot_cost(state: &ProjectSessionState) -> usize {
    1024 + state.tree_scroll_by_root.len() * ROOT_SCROLL_METADATA_COST
        + state
            .tree_selection_by_root
            .values()
            .map(|saved| ROOT_SCROLL_METADATA_COST + tree_selection_cost(saved))
            .sum::<usize>()
        + state
            .tree_groups_by_root
            .values()
            .map(tree_group_cost)
            .sum::<usize>()
        + state
            .plugins_by_root
            .values()
            .map(|saved| {
                ROOT_SCROLL_METADATA_COST
                    + saved.selected.as_ref().map_or(0, tree_selection_cost)
                    + saved.group.as_ref().map_or(0, tree_group_cost)
            })
            .sum::<usize>()
        + state.expanded.iter().map(session_path_cost).sum::<usize>()
        + state
            .tabs
            .iter()
            .map(|tab| 128 + session_path_cost(&tab.file))
            .sum::<usize>()
        + state.active.as_ref().map_or(0, session_path_cost)
        + state.selected.as_ref().map_or(0, tree_selection_cost)
}

fn to_saved_panel(panel: PanelId) -> Option<SessionPanel> {
    Some(match panel {
        PanelId::Project => SessionPanel::Project,
        PanelId::Terminal => SessionPanel::Terminal,
        PanelId::Logs => SessionPanel::Logs,
        PanelId::Configuration => SessionPanel::Configuration,
        PanelId::Resources => SessionPanel::Resources,
        PanelId::Plugins => SessionPanel::Plugins,
        PanelId::Problems => SessionPanel::Problems,
        PanelId::Server => SessionPanel::Server,
        PanelId::Colors => SessionPanel::Colors,
        PanelId::Notifications => return None,
    })
}
fn from_saved_panel(panel: SessionPanel) -> Option<PanelId> {
    match panel {
        SessionPanel::Project => Some(PanelId::Project),
        SessionPanel::Terminal => Some(PanelId::Terminal),
        SessionPanel::Logs => Some(PanelId::Logs),
        SessionPanel::Configuration => Some(PanelId::Configuration),
        SessionPanel::Resources => Some(PanelId::Resources),
        SessionPanel::Plugins => Some(PanelId::Plugins),
        SessionPanel::Problems => Some(PanelId::Problems),
        SessionPanel::Server => Some(PanelId::Server),
        SessionPanel::Colors => Some(PanelId::Colors),
        SessionPanel::Details => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_window_only_persists_explicit_geometry() {
        use crate::domain::session::DialogWindowPosition;

        let mut state = Presentation::default();
        let kind = DialogWindowKind::Processes;
        assert!(state.saved_process_window_geometry().is_none());
        let mut without_geometry = Presentation::default();
        without_geometry.load_session(state.session_snapshot(Default::default()));
        assert!(without_geometry.saved_process_window_geometry().is_none());
        let geometry = DialogWindowState {
            size: kind.size_from_points([300, 165]).unwrap(),
            position: DialogWindowPosition::from_basis_points([Some(8300), Some(7350)]).unwrap(),
        };
        assert_eq!(
            state.set_dialog_window_geometry(kind, geometry),
            Effect::Changed
        );
        let revision = state.session_revision();
        assert_eq!(
            state.set_dialog_window_geometry(kind, geometry),
            Effect::None
        );
        assert_eq!(state.session_revision(), revision);
        let mut restored = Presentation::default();
        restored.load_session(state.session_snapshot(Default::default()));
        assert_eq!(restored.saved_process_window_geometry(), Some(geometry));
        // Одинаковая пустая сессия может открыть выбор проекта. Наличие
        // сохранённых размеров не должно менять маршрут восстановления.
        assert_eq!(
            restored.visible_dialog_window_kind(),
            without_geometry.visible_dialog_window_kind()
        );
    }

    #[test]
    fn dialog_windows_revise_global_session_only_on_committed_change() {
        use crate::domain::session::{DialogWindowPosition, DialogWindowSize};
        let mut state = Presentation::default();
        let kind = DialogWindowKind::RunSettings;
        let size = DialogWindowSize::from_points([820, 520]).unwrap();
        let position = DialogWindowPosition::from_basis_points([Some(7000), None]).unwrap();
        let geometry = DialogWindowState { size, position };
        let revision = state.session_revision();
        assert_eq!(
            state.set_dialog_window_geometry(kind, geometry),
            Effect::Changed
        );
        assert_ne!(state.session_revision(), revision);
        let revision = state.session_revision();
        assert_eq!(
            state.set_dialog_window_geometry(kind, geometry),
            Effect::None
        );
        assert_eq!(state.session_revision(), revision);
        assert_eq!(
            state.dialog_window_geometry(DialogWindowKind::Settings),
            DialogWindowKind::Settings.default_geometry()
        );
        assert_eq!(
            state.dialog_window_geometry(DialogWindowKind::Projects),
            DialogWindowKind::Projects.default_geometry()
        );
        let snapshot = state.session_snapshot(Default::default());
        let mut restored = Presentation::default();
        restored.load_session(snapshot);
        assert_eq!(restored.dialog_window_geometry(kind), geometry);
        assert_eq!(
            restored.dialog_window_geometry(DialogWindowKind::Materials),
            DialogWindowKind::Materials.default_geometry()
        );
    }

    #[test]
    fn server_bottom_panel_has_independent_height_focus_and_restore() {
        let mut state = Presentation::default();
        state.dispatch(Action::ResizePanel(PanelId::Terminal, 2700));
        state.dispatch(Action::ResizePanel(PanelId::Problems, 3900));
        state.dispatch(Action::ResizePanel(PanelId::Server, 5100));
        state.dispatch(Action::ActivatePanel(PanelId::Server));
        let model = state.model();
        assert!(model.server.is_some() && model.terminal.is_none() && model.problems.is_none());
        assert_eq!(state.console_panel(), Some(PanelId::Server));
        assert!(state.console_focus() && !state.terminal_focus());
        state.dispatch(Action::ActivatePanel(PanelId::Problems));
        assert!(state.model().problems.is_some() && state.model().server.is_none());
        state.dispatch(Action::ActivatePanel(PanelId::Terminal));
        assert!(state.terminal_focus());
        state.dispatch(Action::ActivatePanel(PanelId::Server));
        state.dispatch(Action::TogglePanelMaximized(PanelId::Server));
        state.dispatch(Action::ToggleAllPanels);
        let saved = state.panel_session();
        assert!(saved.server.restore_visible && !saved.server.visible);
        assert_eq!(saved.server.ratio, 5100);
        let mut restored = Presentation::default();
        restored.apply_panel_session(&saved);
        restored.dispatch(Action::ToggleAllPanels);
        let model = restored.model();
        assert!(model.server.is_some() && model.terminal.is_none() && model.problems.is_none());
        assert_eq!(model.maximized_panel, Some(PanelId::Server));
        assert_eq!(
            (
                model.sizes.terminal_ratio,
                model.sizes.problems_ratio,
                model.sizes.server_ratio
            ),
            (2700, 3900, 5100)
        );
    }

    #[test]
    fn resource_panel_keeps_width_tab_and_favorites_across_hide_and_restore() {
        let mut state = Presentation::default();
        state.dispatch(Action::ResizePanel(PanelId::Configuration, 377));
        state.dispatch(Action::ResizePanel(PanelId::Logs, 285));
        state.dispatch(Action::ActivatePanel(PanelId::Resources));
        state.dispatch(Action::ResizePanel(PanelId::Resources, 428));
        state.restore_resource_tab(crate::domain::session::ResourceTab::Favorites);
        state.restore_resource_favorites(vec!["minecraft:entity.generic.eat".into()]);
        let model = state.model();
        assert!(model.resources.is_some());
        assert!(
            model.configuration.is_none() && model.logs.is_none() && model.notifications.is_none()
        );
        assert_eq!(model.focus, FocusTarget::Panel(PanelId::Resources));
        state.dispatch(Action::TogglePanelMaximized(PanelId::Resources));
        state.dispatch(Action::ToggleAllPanels);
        let saved = state.panel_session();
        assert!(saved.resources.restore_visible && !saved.resources.visible);
        assert_eq!(
            saved.resource_tab,
            crate::domain::session::ResourceTab::Favorites
        );
        assert_eq!(
            state
                .session_snapshot(WindowState::default())
                .resource_favorites,
            vec![String::from("minecraft:entity.generic.eat")]
        );
        let mut restored = Presentation::default();
        restored.apply_panel_session(&saved);
        restored.dispatch(Action::ToggleAllPanels);
        let model = restored.model();
        assert!(model.resources.is_some());
        assert_eq!(model.maximized_panel, Some(PanelId::Resources));
        assert_eq!(model.sizes.resources_width, 428);
        assert_eq!(
            restored.resource_tab(),
            crate::domain::session::ResourceTab::Favorites
        );
        restored.dispatch(Action::ActivatePanel(PanelId::Configuration));
        assert!(restored.model().resources.is_none());
        assert_eq!(restored.model().sizes.configuration_width, 377);
        restored.dispatch(Action::ActivatePanel(PanelId::Resources));
        assert_eq!(restored.model().sizes.resources_width, 428);
        assert_eq!(restored.model().sizes.logs_width, 285);
    }

    #[test]
    fn configuration_right_panel_has_independent_width_and_restores_focus_and_visibility() {
        let mut state = Presentation::default();
        state.dispatch(Action::ResizePanel(PanelId::Logs, 311));
        state.dispatch(Action::ResizePanel(PanelId::Notifications, 376));
        state.dispatch(Action::ActivatePanel(PanelId::Logs));
        state.dispatch(Action::ActivatePanel(PanelId::Configuration));
        state.dispatch(Action::ResizePanel(PanelId::Configuration, 422));
        let model = state.model();
        assert!(model.configuration.is_some());
        assert!(model.logs.is_none() && model.notifications.is_none());
        assert_eq!(model.focus, FocusTarget::Panel(PanelId::Configuration));
        state.dispatch(Action::ActivatePanel(PanelId::Notifications));
        assert!(state.model().configuration.is_none());
        state.dispatch(Action::ActivatePanel(PanelId::Configuration));
        state.dispatch(Action::TogglePanelMaximized(PanelId::Configuration));
        let mut restored = Presentation::default();
        restored.apply_panel_session(&state.panel_session());
        let model = restored.model();
        assert!(model.configuration.is_some());
        assert_eq!(model.focus, FocusTarget::Panel(PanelId::Configuration));
        assert_eq!(model.maximized_panel, Some(PanelId::Configuration));
        assert_eq!(model.sizes.configuration_width, 422);
        assert_eq!(model.sizes.logs_width, 311);
        assert_eq!(state.model().sizes.notifications_width, 376);
        state.dispatch(Action::ToggleAllPanels);
        let saved = state.panel_session();
        assert!(saved.configuration.restore_visible && !saved.configuration.visible);
        restored.apply_panel_session(&saved);
        restored.dispatch(Action::ToggleAllPanels);
        assert!(restored.model().configuration.is_some());
        assert_eq!(
            restored.model().maximized_panel,
            Some(PanelId::Configuration)
        );
        restored.dispatch(Action::ActivatePanel(PanelId::Logs));
        assert!(restored.model().configuration.is_none());
        assert_eq!(restored.model().sizes.logs_width, 311);
        restored.dispatch(Action::ActivatePanel(PanelId::Configuration));
        assert_eq!(restored.model().sizes.configuration_width, 422);
    }

    #[test]
    fn plugin_panel_has_independent_saved_width_and_restores_after_hide_all() {
        let mut state = Presentation::default();
        state.dispatch(Action::ResizePanel(PanelId::Project, 310));
        state.dispatch(Action::ActivatePanel(PanelId::Plugins));
        state.dispatch(Action::ResizePanel(PanelId::Plugins, 420));
        assert!(state.model().project.is_none());
        assert!(state.model().plugins.is_some());
        state.dispatch(Action::ToggleAllPanels);
        let snapshot = state.session_snapshot(WindowState::default());
        let serialized = serde_json::to_vec(&snapshot).unwrap();
        let mut restored = Presentation::default();
        let _ = restored.load_session(serde_json::from_slice(&serialized).unwrap());
        restored.dispatch(Action::ToggleAllPanels);
        assert!(restored.model().plugins.is_some());
        assert!(restored.model().project.is_none());
        restored.dispatch(Action::ActivatePanel(PanelId::Project));
        assert_eq!(restored.model().sizes.project_width, 310);
        assert_eq!(restored.model().sizes.plugins_width, 420);
        assert!(restored.model().plugins.is_none());
    }

    #[test]
    fn removed_details_is_ignored_in_active_and_dormant_profiles() {
        let id: ProjectId = serde_json::from_value(serde_json::json!(42)).unwrap();
        let mut dormant = ProjectSessionState::new(id);
        dormant.panels.visible = [false, true, true];
        dormant.panels.focus = Some(SessionPanel::Details);
        dormant.panels.maximized = Some(SessionPanel::Details);
        dormant.panels.restore = Some(([false, false, true], Some(SessionPanel::Details)));
        dormant.panels.project_size = 321;
        let mut saved = SessionState {
            projects: vec![dormant],
            ..Default::default()
        };
        saved.panels.visible = [true, false, true];
        saved.panels.focus = Some(SessionPanel::Details);
        saved.panels.maximized = Some(SessionPanel::Details);
        saved.panels.restore = Some(([true, true, true], Some(SessionPanel::Details)));
        saved.panels.project_size = 355;
        saved.panels.terminal_size = 5700;
        saved.panels.details_size = 640;
        // Actual old JSON values remain decodable by the unchanged v1 DTO.
        let saved = serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        let mut state = Presentation::default();
        let _ = state.load_session(saved);
        let model = state.model();
        assert_eq!(model.focus, FocusTarget::Editor);
        assert!(model.project.is_some() && model.terminal.is_none());
        assert_eq!(model.maximized_panel, None);
        assert_eq!(model.sizes.project_width, 355);
        assert_eq!(model.sizes.terminal_ratio, 5700);
        let snapshot = state.session_snapshot(WindowState::default());
        assert_eq!(snapshot.panels.visible, [true, false, false]);
        assert_eq!(snapshot.panels.restore, Some(([true, true, false], None)));
        assert_eq!(snapshot.panels.focus, None);
        assert_eq!(snapshot.panels.maximized, None);
        let other = &snapshot.projects[0].panels;
        assert_eq!(other.visible, [false, true, false]);
        assert_eq!(other.restore, None);
        assert_eq!(other.focus, None);
        assert_eq!(other.maximized, None);
        assert_eq!(other.project_size, 321);
    }

    #[test]
    fn load_legacy_weights_records_preferred_side_widths_without_recomputing_after_resize() {
        let mut presentation = Presentation::default();
        let mut saved = SessionState::default();
        saved.window.inner_size = [1440., 960.];
        saved.panels.side_sizes_are_widths = false;
        saved.panels.project_size = 2500;
        saved.panels.details_size = 4000;
        saved.panels.terminal_size = 5700;
        let revision = presentation.session_revision();
        let _ = presentation.load_session(saved);
        assert!(presentation.session_revision() != revision);
        let sizes = presentation.model().sizes;
        assert_eq!((sizes.project_width, sizes.terminal_ratio), (340, 5700));
        let narrowed = presentation.session_snapshot(WindowState {
            inner_size: [680., 420.],
            ..Default::default()
        });
        assert!(narrowed.panels.side_sizes_are_widths);
        assert_eq!(
            (narrowed.panels.project_size, narrowed.panels.details_size),
            (340, crate::domain::session::DEFAULT_SIDE_WIDTH)
        );
        let mut restarted = Presentation::default();
        let _ = restarted.load_session(narrowed);
        assert_eq!(restarted.model().sizes, sizes);
    }
}
