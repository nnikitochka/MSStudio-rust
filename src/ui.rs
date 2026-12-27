use crate::{
    localization::{Key, Localization},
    presentation::{
        Action, Effect, FocusTarget, NotificationSource, PanelId, Presentation, SwitchMovement,
        WorkbenchModel,
    },
    project_io::ProjectIo,
    session_io::{SessionEvent, SessionIo},
    theme::{ISLAND_DARK, Palette},
    workspace::TreeMovement,
};
use eframe::egui::{Context, Key as KeyboardKey, Modifiers, Ui, UiBuilder, ViewportCommand};
use msstudio::{
    session::{SessionRepository, SessionState, WindowState},
    terminal::SessionGroup,
};
use std::time::{Duration, Instant};

mod action_popup;
mod chrome;
mod clipboard;
mod color_workbench;
mod configuration;
mod continuous_text;
mod double_shift;
mod download_progress;
mod editor;
mod file_drop;
mod font_file;
mod icons;
mod large_text;
mod layout;
mod logs;
mod materials;
mod modal_action;
mod naming;
mod notifications;
mod problems;
mod project;
#[cfg(all(test, any(windows, target_os = "linux")))]
mod project_editor_tests;
mod projects;
mod run_settings;
mod save;
mod scroll;
mod search;
mod selection_scroll;
mod server_panel;
mod server_preflight;
mod server_run;
mod settings;
mod switcher;
mod terminal;
#[cfg(test)]
mod test_support;
mod tool_windows;
#[cfg(test)]
use test_support::HeadlessContextExt;
mod widgets;
mod window;

use layout::WorkbenchLayout;
use widgets::{color, configure_theme, island};

pub(crate) struct Studio {
    localization: Localization,
    presentation: Presentation,
    project_io: ProjectIo,
    io_host: crate::project_io::IoHost,
    session_io: Option<SessionIo>,
    session_loaded: bool,
    session_load_failed: bool,
    last_saved_session: Option<SessionState>,
    observed_revision: u64,
    window_state: WindowState,
    window_restore_until: Option<Instant>,
    window_observed: bool,
    palette: &'static Palette,
    smoke: bool,
    empty_window: bool,
    diagnostics: bool,
    double_shift: double_shift::DoubleShift,
    pending_edit_exit: Option<save::PendingExit>,
    terminal: terminal::Pane,
    clipboard: std::rc::Rc<clipboard::Reader>,
    server_preflight: server_preflight::Flow,
    close_permitted: bool,
    live_editor_widgets: Vec<eframe::egui::Id>,
    image_texture: editor::image::ImageTextureCache,
    color_preview: editor::color_preview::Runtime,
    color_workbench_font: color_workbench::FontPreview,
    completion: editor::completion::CompletionUi,
    file_drop_position: Option<eframe::egui::Pos2>,
    file_drops: file_drop::DropQueue,
    #[cfg(target_os = "linux")]
    wayland_file_drop: Option<crate::wayland_file_drop::WaylandDrop>,
    #[cfg(target_os = "linux")]
    wayland_drop_unavailable: bool,
}

/// Winit ставит текст печатной клавиши сразу после Key даже при чистом
/// Alt. Поглощаем только пару Alt+1 и её символ, а не произвольный ввод.
fn consume_project_shortcut(input: &mut eframe::egui::InputState) -> bool {
    use eframe::egui::Event;

    let mut consumed = false;
    let mut after_shortcut = false;
    input.events.retain(|event| {
        let shortcut = matches!(event, Event::Key {
            key: KeyboardKey::Num1,
            pressed: true,
            modifiers,
            ..
        } if *modifiers == Modifiers::ALT);
        let paired_text = after_shortcut && matches!(event, Event::Text(text) if text == "1");
        after_shortcut = shortcut;
        consumed |= shortcut;
        !shortcut && !paired_text
    });
    consumed
}

/// Модификаторы относятся к событию нажатия, а не к состоянию после
/// отпускания клавиш в том же кадре. Это важно и при быстром Ctrl+A,
/// и при Shift+стрелках с одновременным отпусканием Shift.
fn collect_tree_selection_keys(
    input: &mut eframe::egui::InputState,
    scope: (
        crate::workspace::TreePanel,
        Option<msstudio::projects::ServerRootId>,
        u64,
    ),
    actions: &mut Vec<Action>,
) {
    use crate::workspace::TreeSelectionMode;
    use eframe::egui::Event;
    let (panel, root, epoch) = scope;
    input.events.retain(|event| {
        let Event::Key {
            key,
            pressed: true,
            repeat,
            modifiers,
            ..
        } = event
        else {
            return true;
        };
        if modifiers.alt {
            return true;
        }
        if *key == KeyboardKey::A && modifiers.command && !modifiers.shift {
            if !repeat && let Some(root) = root {
                actions.push(Action::SelectAllTree(panel, root, epoch));
            }
            return false;
        }
        let mode = if *modifiers == Modifiers::NONE {
            if *key == KeyboardKey::Enter {
                actions.push(match panel {
                    crate::workspace::TreePanel::Files => Action::ActivateSelectedTreeNode,
                    crate::workspace::TreePanel::Plugins => Action::ActivateSelectedPluginNode,
                });
                return false;
            }
            TreeSelectionMode::Replace
        } else if modifiers.shift && (!modifiers.ctrl || modifiers.command) {
            if modifiers.command {
                TreeSelectionMode::Extend
            } else {
                TreeSelectionMode::Range
            }
        } else {
            return true;
        };
        let movement = match key {
            KeyboardKey::ArrowUp => TreeMovement::Previous,
            KeyboardKey::ArrowDown => TreeMovement::Next,
            KeyboardKey::Home => TreeMovement::First,
            KeyboardKey::End => TreeMovement::Last,
            KeyboardKey::ArrowLeft if mode == TreeSelectionMode::Replace => TreeMovement::Left,
            KeyboardKey::ArrowRight if mode == TreeSelectionMode::Replace => TreeMovement::Right,
            _ => return true,
        };
        if let Some(root) = root {
            actions.push(Action::MoveTreeRange(panel, root, epoch, movement, mode));
        } else if mode == TreeSelectionMode::Replace {
            // Дерево без физической сборки сохраняет обычную навигацию,
            // но не создаёт scoped групповые операции.
            actions.push(match panel {
                crate::workspace::TreePanel::Files => Action::MoveTreeSelection(movement),
                crate::workspace::TreePanel::Plugins => Action::MovePluginSelection(movement),
            });
        }
        false
    });
}

impl Studio {
    pub(crate) fn new(
        context: &Context,
        localization: Localization,
        smoke: bool,
        empty_window: bool,
        diagnostics: bool,
        #[cfg(target_os = "linux")] wayland_handles: Option<(
            std::ptr::NonNull<std::ffi::c_void>,
            std::ptr::NonNull<std::ffi::c_void>,
        )>,
    ) -> Self {
        let mut studio = Self::with_state(
            context,
            localization,
            smoke,
            empty_window,
            diagnostics,
            Presentation::new(localization),
            ProjectIo::new(msstudio::projects::ProjectRepository::default_local()),
        );
        #[cfg(target_os = "linux")]
        if !smoke
            && !empty_window
            && let Some((display, surface)) = wayland_handles
        {
            // SAFETY: eframe owns both handles throughout this app's life;
            // our adapter only owns its callback proxies on the UI thread.
            studio.wayland_file_drop = unsafe {
                crate::wayland_file_drop::WaylandDrop::new(display, surface, context.clone())
            };
            if studio.wayland_file_drop.is_none() {
                eprintln!(
                    "{}",
                    localization.text(Key::ProjectImportWaylandUnavailable)
                );
                studio.wayland_drop_unavailable = true;
            }
        }
        // Одноразовые smoke/empty-window не читают и не пишут пользовательскую
        // сессию. Обычный интерактивный --gpu-info лишь добавляет диагностику.
        if !smoke && !empty_window {
            studio.session_loaded = false;
            studio.session_io = Some(SessionIo::start(
                studio.io_host.wake.clone(),
                SessionRepository::default_local(),
            ));
        }
        studio
    }

    fn with_state(
        context: &Context,
        localization: Localization,
        smoke: bool,
        empty_window: bool,
        diagnostics: bool,
        mut presentation: Presentation,
        project_io: ProjectIo,
    ) -> Self {
        configure_theme(context, &ISLAND_DARK);
        let wake = context.clone();
        presentation.configure_search_wake(project_io.repository(), move || wake.request_repaint());
        let clipboard = std::rc::Rc::new(clipboard::Reader::default());
        Self {
            localization,
            presentation,
            project_io,
            io_host: crate::project_io::IoHost {
                wake: {
                    let ctx = context.clone();
                    std::sync::Arc::new(move || ctx.request_repaint())
                },
                choose_directory: crate::directory_picker::choose_directory,
                open_external: crate::platform_open::open,
            },
            session_io: None,
            session_loaded: true,
            session_load_failed: false,
            last_saved_session: None,
            observed_revision: 0,
            window_state: WindowState::default(),
            window_restore_until: None,
            window_observed: false,
            palette: &ISLAND_DARK,
            smoke,
            empty_window,
            diagnostics,
            double_shift: double_shift::DoubleShift::default(),
            pending_edit_exit: None,
            terminal: terminal::Pane::with_clipboard(clipboard.clone()),
            clipboard,
            close_permitted: false,
            server_preflight: Default::default(),
            live_editor_widgets: Vec::new(),
            image_texture: Default::default(),
            color_preview: Default::default(),
            color_workbench_font: Default::default(),
            completion: Default::default(),
            file_drop_position: None,
            file_drops: file_drop::DropQueue::default(),
            #[cfg(target_os = "linux")]
            wayland_file_drop: None,
            #[cfg(target_os = "linux")]
            wayland_drop_unavailable: false,
        }
    }

    #[cfg(test)]
    fn demo(
        context: &Context,
        localization: Localization,
        smoke: bool,
        empty_window: bool,
        diagnostics: bool,
    ) -> Self {
        Self::with_state(
            context,
            localization,
            smoke,
            empty_window,
            diagnostics,
            Presentation::demo(localization),
            ProjectIo::new(Err(msstudio::projects::ProjectError::StorageUnavailable)),
        )
    }

    fn shortcuts(&self, context: &Context, model: &WorkbenchModel, actions: &mut Vec<Action>) {
        // Контекстные popup egui обрабатывают свой Escape и навигацию самостоятельно.
        if eframe::egui::Popup::is_any_open(context) {
            return;
        }
        let editor_escape = editor::find::takes_escape(context, &model.editor)
            || editor::surface::takes_escape(context, &model.editor);
        let os = context.os();
        context.input_mut(|input| {
            let mods = input.modifiers;
            if model.switcher.is_some() {
                if input.consume_key(mods, KeyboardKey::Escape) {
                    actions.push(Action::Escape);
                } else if !mods.ctrl || input.consume_key(mods, KeyboardKey::Enter) {
                    // Switcher подтверждает выбранный пункт на отпускании Ctrl, не на Tab.
                    actions.push(Action::ConfirmSwitcher);
                } else {
                    for (modifier, key, action) in [
                        (
                            Modifiers::CTRL | Modifiers::SHIFT,
                            KeyboardKey::Tab,
                            Action::MoveSwitcher(SwitchMovement::Previous),
                        ),
                        (
                            Modifiers::CTRL,
                            KeyboardKey::Tab,
                            Action::MoveSwitcher(SwitchMovement::Next),
                        ),
                        (
                            mods,
                            KeyboardKey::ArrowUp,
                            Action::MoveSwitcher(SwitchMovement::Up),
                        ),
                        (
                            mods,
                            KeyboardKey::ArrowDown,
                            Action::MoveSwitcher(SwitchMovement::Down),
                        ),
                        (
                            mods,
                            KeyboardKey::ArrowLeft,
                            Action::MoveSwitcher(SwitchMovement::Left),
                        ),
                        (
                            mods,
                            KeyboardKey::ArrowRight,
                            Action::MoveSwitcher(SwitchMovement::Right),
                        ),
                    ] {
                        if input.consume_key(modifier, key) {
                            actions.push(action);
                        }
                    }
                }
                return;
            }

            if consume_project_shortcut(input) {
                actions.push(Action::ActivatePanel(PanelId::Project));
            }

            if self.presentation.console_focus() {
                if input.consume_key(Modifiers::ALT, KeyboardKey::F12) {
                    actions.push(Action::ActivatePanel(PanelId::Terminal));
                }
                return;
            }

            if model.focus == FocusTarget::Editor
                && model.menu.is_none()
                && let Some(document) = &model.editor.document
                && document.nbt_edit.is_some()
                && mods.ctrl
                && !mods.shift
                && !mods.alt
                && !mods.mac_cmd
                && input.consume_key(Modifiers::CTRL, KeyboardKey::S)
            {
                actions.push(Action::SaveNbt(document.id));
            }

            // Сначала специфичные комбинации: matches_logically игнорирует лишние Shift/Alt.
            for (modifier, key, action) in [
                (
                    Modifiers::CTRL | Modifiers::SHIFT,
                    KeyboardKey::F12,
                    Action::ToggleAllPanels,
                ),
                (
                    Modifiers::SHIFT,
                    KeyboardKey::Escape,
                    Action::HideActivePanel,
                ),
                (
                    Modifiers::CTRL | Modifiers::SHIFT,
                    KeyboardKey::Tab,
                    Action::ShowSwitcher(false),
                ),
                (
                    Modifiers::CTRL,
                    KeyboardKey::Tab,
                    Action::ShowSwitcher(true),
                ),
                (
                    Modifiers::ALT,
                    KeyboardKey::F12,
                    Action::ActivatePanel(PanelId::Terminal),
                ),
            ] {
                if input.consume_key(modifier, key) {
                    actions.push(action);
                }
            }
            if editor::keyboard_commands::consume_close_content(input, os) {
                actions.push(Action::CloseFocusedContent);
            }
            for (key, action) in [
                (KeyboardKey::ArrowLeft, Action::PreviousFile),
                (KeyboardKey::ArrowRight, Action::NextFile),
            ] {
                if editor::keyboard_commands::consume_tab_arrow(input, key, os) {
                    actions.push(action);
                }
            }
            if !editor_escape && input.consume_key(Modifiers::NONE, KeyboardKey::Escape) {
                actions.push(
                    if self.presentation.file_keyboard_focus() && self.presentation.has_tree_cut() {
                        Action::CancelTreeCut
                    } else {
                        Action::Escape
                    },
                );
            }
            if matches!(
                model.focus,
                FocusTarget::Panel(PanelId::Project | PanelId::Plugins)
            ) && model.menu.is_none()
            {
                use crate::workspace::TreePanel;
                let scope = if model.focus == FocusTarget::Panel(PanelId::Plugins) {
                    model
                        .plugins
                        .as_ref()
                        .map(|panel| (TreePanel::Plugins, panel.root, panel.epoch))
                } else {
                    model
                        .project
                        .as_ref()
                        .map(|panel| (TreePanel::Files, panel.root, panel.epoch))
                };
                if let Some(scope) = scope {
                    collect_tree_selection_keys(input, scope, actions);
                }
            }
        });
    }

    fn apply_effect(&mut self, context: &Context, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::Changed => context.request_repaint(),
            Effect::AppearanceChanged => {
                let appearance = self.presentation.appearance();
                let scale_changed =
                    context.zoom_factor() != f32::from(appearance.scale.percent()) / 100.;
                widgets::apply_appearance(context, appearance);
                if scale_changed {
                    self.window_restore_until = Some(Instant::now() + Duration::from_millis(450));
                    context.request_repaint_after(Duration::from_millis(450));
                }
            }
            Effect::DownloadMinecraftFonts(version) => {
                self.color_preview.download(context, version)
            }
            Effect::ChooseColorPreviewFont(request) => {
                if !self
                    .color_preview
                    .choose_font(context, request, self.localization)
                {
                    self.presentation
                        .complete_color_preview_font(request, Err(()));
                }
            }
            Effect::Window(action) => window::apply_window_action(context, action),
            Effect::Project(operation) => {
                self.project_io.submit(&self.io_host, operation);
                context.request_repaint();
            }
            Effect::Clipboard(text) => context.copy_text(text),
            Effect::OpenExternal(request) => {
                self.project_io.submit_external(&self.io_host, request);
                context.request_repaint();
            }
            Effect::StartServer(target) => {
                if self.presentation.nbt_saving_for(target.binding()) {
                    self.presentation.session_notice(Key::NbtSaving);
                    context.request_repaint();
                    return;
                }
                if !cfg!(test)
                    && !self.smoke
                    && !self.empty_window
                    && !self.submit_server_preflight(context, *target)
                {
                    self.presentation.session_notice(Key::ServerPreflightFailed);
                    context.request_repaint();
                }
            }
            Effect::RerunServer(target, id) => {
                if self.presentation.nbt_saving_for(target.binding()) {
                    self.presentation.session_notice(Key::NbtSaving);
                    context.request_repaint();
                    return;
                }
                if !cfg!(test) && !self.smoke && !self.empty_window {
                    if self.terminal.begin_restart(*target, id) {
                        if self.terminal.select_tab(context, id) {
                            self.activate_server_console(context);
                        }
                    } else {
                        self.presentation.session_notice(Key::ToolbarRerunCancelled);
                    }
                    context.request_repaint();
                }
            }
            Effect::StopServer(id) => {
                self.terminal.stop_server(context, id);
                context.request_repaint();
            }
            Effect::ShowServerConsole(id) => {
                if self.terminal.select_tab(context, id) {
                    self.activate_server_console(context);
                }
            }
        }
        self.reconcile_restart(context);
        self.reconcile_server_preflight(context);
    }

    fn reconcile_restart(&mut self, context: &Context) {
        if self
            .terminal
            .restart_target()
            .is_some_and(|target| !self.presentation.restart_binding_matches(target))
        {
            self.terminal.cancel_restart();
            self.presentation.session_notice(Key::ToolbarRerunCancelled);
            context.request_repaint();
        }
    }

    fn pump_restart(&mut self, context: &Context) {
        self.reconcile_restart(context);
        let target = match self.terminal.take_ready_restart(context) {
            Ok(Some(target)) => target,
            Ok(None) => return,
            Err(key) => {
                self.presentation.session_notice(key);
                context.request_repaint();
                return;
            }
        };
        if !self.submit_server_preflight(context, target) {
            self.presentation.session_notice(Key::ToolbarRerunCancelled);
            context.request_repaint();
        }
    }

    fn apply_actions(&mut self, context: &Context, actions: Vec<Action>) {
        for action in actions {
            if self.pending_edit_exit.is_some() || self.guard_action(context, action) {
                continue;
            }
            if let Action::SaveNbt(file) = action
                && let Some(binding) = self.presentation.nbt_source_binding(file)
                && self.terminal.nbt_server_busy(binding)
            {
                self.presentation
                    .session_notice(Key::NbtStopServerBeforeSave);
                context.request_repaint();
                continue;
            }
            let was_visible = self.presentation.terminal_visible();
            let was_focused = self.presentation.console_focus();
            let effect = self.presentation.dispatch(action);
            self.apply_effect(context, effect);
            if self.presentation.sync_logs() {
                context.request_repaint();
            }
            let visible = self.presentation.terminal_visible();
            let focused = self.presentation.console_focus();
            if was_focused && !focused {
                self.terminal.keyboard(context, false, true);
            }
            self.sync_console_group(context);
            // Только явное открытие обычного Terminal может создать оболочку.
            // Панель Server не запускает ни Java, ни shell при показе.
            if visible
                && !self.terminal.has_session(SessionGroup::Shell)
                && (!was_visible
                    || !was_focused && focused
                    || matches!(
                        action,
                        Action::ActivatePanel(PanelId::Terminal)
                            | Action::TogglePanel(PanelId::Terminal)
                    ))
            {
                self.start_terminal(context);
            }
        }
        self.sync_console_group(context);
    }

    fn sync_console_group(&mut self, context: &Context) {
        let group = if context.input(|i| i.viewport().minimized.unwrap_or(false)) {
            None
        } else {
            self.presentation.console_panel().map(|panel| {
                if panel == PanelId::Server {
                    SessionGroup::Server
                } else {
                    SessionGroup::Shell
                }
            })
        };
        self.terminal.show_group(context, group);
    }

    fn activate_server_console(&mut self, context: &Context) {
        let action = if self.presentation.console_panel() == Some(PanelId::Server) {
            Action::FocusPanel(PanelId::Server)
        } else {
            Action::ActivatePanel(PanelId::Server)
        };
        let effect = self.presentation.dispatch(action);
        self.apply_effect(context, effect);
        self.sync_console_group(context);
    }

    fn start_terminal(&mut self, context: &Context) -> bool {
        // Тесты render моделируют tool window, не запускают пользовательскую оболочку.
        if !cfg!(test) && !self.smoke && !self.empty_window {
            return self.terminal.start(
                context,
                self.presentation.terminal_directory(),
                self.project_io.repository(),
                self.palette,
            );
        }
        false
    }

    fn poll_project(&mut self, context: &Context) {
        if let Some(result) = self.project_io.take_external_opened() {
            self.presentation.complete_external_open(result);
        }
        if let Some(result) = self.project_io.take_completed() {
            if self.project_io.build_pending() && result.changes_tree() {
                self.presentation.invalidate_build_snapshot();
            }
            let effect = self.presentation.complete_project(result);
            self.apply_effect(context, effect);
        }
        if let Some((request, result)) = self.project_io.take_large_completed()
            && self.presentation.complete_large_read(request, result)
        {
            context.request_repaint();
        }
        if !self.project_io.large_pending()
            && let Some(request) = self.presentation.take_large_read_request()
        {
            self.project_io.submit_large_read(&self.io_host, request);
        }
        // Scope must reflect a new project/relink completion in this same
        // frame before accepting a log result or painting the workspace.
        if self.presentation.sync_logs() {
            context.request_repaint();
        }
        let build_scope = self.presentation.sync_build_watch();
        if let Some(event) = self.project_io.poll_build_watch(&self.io_host, build_scope) {
            if event.artifacts || !event.available {
                self.completion.close();
            }
            if self.presentation.build_watch_event(event) {
                context.request_repaint();
            }
        }
        self.poll_completion(context);
        self.project_io
            .cancel_stale_build(|request| self.presentation.build_request_should_continue(request));
        if self.presentation.build_refresh_allowed() {
            if let Some((request, result)) = self.project_io.take_build_completed() {
                let artifacts = request.artifacts;
                if self.presentation.complete_build(request, result) {
                    if artifacts {
                        self.completion.close();
                    }
                    context.request_repaint();
                }
            }
            if !self.project_io.build_pending()
                && let Some(request) = self.presentation.take_build_request()
            {
                self.project_io.submit_build(&self.io_host, request);
            }
        }
        let watch_scope = self.presentation.logs_watch_scope();
        if let Some(event) = self.project_io.poll_log_watch(&self.io_host, watch_scope)
            && self.presentation.logs_watch_event(event)
        {
            context.request_repaint();
        }
        if let Some((serial, result)) = self.project_io.take_log_completed()
            && self.presentation.complete_log(serial, result)
        {
            context.request_repaint();
        }
        if !self.project_io.logs_pending()
            && let Some(request) = self.presentation.take_log_request()
        {
            self.project_io.submit_log(&self.io_host, request);
        }
        if let Some(delay) = self.presentation.logs_search_deadline() {
            context.request_repaint_after(delay);
        }
    }

    fn poll_session(&mut self, context: &Context) {
        while let Some(event) = self.session_io.as_ref().and_then(SessionIo::take_event) {
            match event {
                SessionEvent::Loaded(result) => {
                    let failed = result.is_err();
                    let state = result.unwrap_or_default();
                    self.session_loaded = true;
                    self.session_load_failed = failed;
                    self.window_state = state.window.clone();
                    self.last_saved_session = Some(state.clone());
                    self.observed_revision = self.presentation.session_revision();
                    window::restore_session_window(context, &self.window_state);
                    self.window_restore_until = Some(Instant::now() + Duration::from_millis(450));
                    // Единственный отложенный кадр после запроса оконному менеджеру.
                    context.request_repaint_after(Duration::from_millis(450));
                    let appearance = state.appearance;
                    let effect = self.presentation.load_session(state);
                    widgets::apply_appearance(context, appearance);
                    if failed {
                        self.presentation.session_notice(Key::SessionLoadError);
                    }
                    self.apply_effect(context, effect);
                }
                SessionEvent::SaveFailed => {
                    self.last_saved_session = None;
                    self.presentation.session_notice(Key::SessionSaveError);
                }
                SessionEvent::Limited => self.presentation.session_notice(Key::SessionLimited),
                SessionEvent::ExtensionsFailed => self
                    .presentation
                    .notify_error(NotificationSource::Extensions, Key::ExtensionLoadFailed),
            }
        }
    }

    fn observe_session(&mut self, ui: &Ui) {
        if self.session_io.is_none() || !self.session_loaded {
            return;
        }
        let mut geometry_changed = false;
        if self
            .window_restore_until
            .is_none_or(|deadline| Instant::now() >= deadline)
            || ui.ctx().input(|input| input.viewport().close_requested())
        {
            self.window_restore_until = None;
            let actual =
                window::capture_session_window(ui.ctx(), ui.max_rect(), &self.window_state);
            self.window_observed = true;
            geometry_changed = self.window_state != actual;
            self.window_state = actual;
        }
        if self.presentation.restoring_session() {
            return;
        }
        let revision = self.presentation.session_revision();
        let workspace_changed = revision != self.observed_revision;
        if !geometry_changed && !workspace_changed {
            return;
        }
        self.observed_revision = revision;
        // Повреждённый файл не затирается пустой формой при одном запуске.
        if workspace_changed {
            self.session_load_failed = false;
        }
        if self.session_load_failed {
            return;
        }
        self.queue_session_snapshot();
    }

    fn queue_session_snapshot(&mut self) {
        let Some(io) = &self.session_io else {
            return;
        };
        if !self.session_loaded || self.session_load_failed || self.presentation.restoring_session()
        {
            return;
        }
        let state = self
            .presentation
            .session_snapshot(self.window_state.clone());
        if self.last_saved_session.as_ref() != Some(&state) {
            if io.save_latest(state.clone()) {
                self.last_saved_session = Some(state);
            } else {
                self.presentation.session_notice(Key::SessionSaveError);
            }
        }
    }

    fn workbench(&mut self, ui: &mut Ui) {
        if !self.presentation.colors_visible() {
            self.color_workbench_font.sync(ui.ctx(), None, None);
        }
        // logic уже привязал входящие drop к последнему показанному дереву.
        // Следующий снимок записывает только доступная для ввода панель.
        file_drop::DropView::clear(ui.ctx());
        self.poll_session(ui.ctx());
        if !self.session_loaded
            || self.pending_edit_exit.is_some()
            || self.terminal.confirm.is_some()
            || self.terminal.closing_window
            || self.color_preview.progress.opened()
        {
            self.presentation.dismiss_configuration_context();
        }
        if !self.session_loaded {
            let model = self.presentation.model();
            let layout = WorkbenchLayout::new(ui.max_rect(), &model);
            self.draw_frozen_workbench(ui, &layout, &model);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            self.project_status(ui, (Key::SessionLoading, false), &mut Vec::new());
            return;
        }
        self.reconcile_server_preflight(ui.ctx());
        if self.server_preflight.has_conflict() {
            self.presentation.dismiss_configuration_context();
            self.terminal.keyboard(ui.ctx(), false, true);
            self.presentation.end_editor_typing();
            let model = self.presentation.model();
            let layout = WorkbenchLayout::new(ui.max_rect(), &model);
            self.draw_frozen_workbench(ui, &layout, &model);
            self.server_preflight_modal(ui);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        // Подробности загрузки владеют вводом, пока открыты. Настройки
        // сохраняют черновик, редактор и терминал не получают клавиши модали.
        if self.color_preview.progress.opened()
            && self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
        {
            self.terminal.keyboard(ui.ctx(), false, true);
            self.presentation.end_editor_typing();
            let model = self.presentation.model();
            let layout = WorkbenchLayout::new(ui.max_rect(), &model);
            self.draw_frozen_workbench(ui, &layout, &model);
            self.font_progress_dialog(ui);
            return;
        }
        if self.color_preview.progress.docked()
            && ui
                .ctx()
                .input_mut(|input| input.consume_key(Modifiers::NONE, KeyboardKey::Escape))
        {
            self.color_preview.progress.hide();
        }
        // Zoom is a global appearance action, including while Settings is
        // open. Don't steal shell shortcuts or a captured drag/popup.
        if !self.presentation.console_focus()
            && !project::drag::captured(ui.ctx())
            && !eframe::egui::Popup::is_any_open(ui.ctx())
            && let Some(scale) =
                settings::take_interface_scale(ui.ctx(), self.presentation.appearance().scale)
        {
            let effect = self.presentation.change_interface_scale(scale);
            self.apply_effect(ui.ctx(), effect);
        }
        // egui commits zoom at the next pass. Reconcile only an actual
        // mismatch while painting, never poll or persist a second zoom value.
        let appearance = self.presentation.appearance();
        if ui.ctx().zoom_factor() != f32::from(appearance.scale.percent()) / 100. {
            widgets::apply_appearance(ui.ctx(), appearance);
        }
        if self.presentation.poll_search() {
            ui.ctx().request_repaint();
        }
        self.poll_project(ui.ctx());
        if !project::drag::captured(ui.ctx()) {
            let effect = self.presentation.request_active_deferred();
            self.apply_effect(ui.ctx(), effect);
            let effect = self.presentation.request_active_image();
            self.apply_effect(ui.ctx(), effect);
            let effect = self.presentation.request_active_large_text();
            self.apply_effect(ui.ctx(), effect);
            if self.pending_edit_exit.is_none()
                && self.terminal.confirm.is_none()
                && !self.terminal.closing_window
            {
                let effect = self.presentation.request_configuration();
                self.apply_effect(ui.ctx(), effect);
            }
        }
        // IDEA Settings: Ctrl+Alt+S обрабатывается до владельца ввода редактора/PTY.
        if self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && !project::drag::captured(ui.ctx())
            && !eframe::egui::Popup::is_any_open(ui.ctx())
            && self.presentation.can_open_settings()
            && ui.ctx().input_mut(|input| {
                input.consume_key(Modifiers::CTRL | Modifiers::ALT, KeyboardKey::S)
            })
        {
            self.apply_actions(ui.ctx(), vec![Action::OpenSettings]);
        }
        self.sync_console_group(ui.ctx());
        let terminal_owner = self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && self.presentation.console_focus()
            && !ui.ctx().input(|i| i.viewport().minimized.unwrap_or(false))
            && !project::drag::captured(ui.ctx());
        if !terminal_owner {
            self.terminal.keyboard(ui.ctx(), false, true);
        }
        let can_open_search = !terminal_owner
            && self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && !project::drag::captured(ui.ctx())
            && self.presentation.can_open_search()
            && !eframe::egui::Popup::is_any_open(ui.ctx())
            // Незавершённой композицией управляет сам текущий редактор.
            // Не ждём отдельного native Commit после отмены Esc/щелчком.
            && !self.presentation.editor_input_target().is_some_and(|(target, editable)| {
                editable && editor::surface::composition_active(
                    ui.ctx(),
                    editor::surface::widget_id(target.epoch, target.id, target.generation),
                )
            });
        if self.double_shift.detect(ui.ctx(), can_open_search) {
            self.apply_actions(ui.ctx(), vec![Action::OpenSearch]);
        }
        let file_shortcuts = self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && !project::drag::captured(ui.ctx())
            && !eframe::egui::Popup::is_any_open(ui.ctx())
            && self.presentation.file_keyboard_focus();
        let cut = project::clipboard::take_cut(ui.ctx(), file_shortcuts);
        if cut && let Some(action) = self.presentation.tree_cut_action() {
            self.apply_actions(ui.ctx(), vec![action]);
        }
        let rename = project::clipboard::take_rename_key(ui.ctx(), file_shortcuts);
        let (absolute, delete) = project::clipboard::take_context_keys(ui.ctx(), file_shortcuts);
        let (copy, paste, undo) = project::clipboard::take(ui.ctx(), file_shortcuts);
        if copy || paste || undo {
            let mut actions = self.presentation.tree_clipboard_actions(copy, paste);
            if undo {
                actions.push(Action::UndoTreeFile);
            }
            self.apply_actions(ui.ctx(), actions);
        }
        if absolute || delete {
            self.apply_actions(
                ui.ctx(),
                self.presentation.tree_context_shortcuts(absolute, delete),
            );
        }
        if rename && let Some(action) = self.presentation.rename_shortcut() {
            self.apply_actions(ui.ctx(), vec![action]);
        }
        self.completion_input(ui.ctx());
        let target = (!project::drag::captured(ui.ctx())
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window)
            .then(|| self.presentation.editor_input_target())
            .flatten();
        if self.pending_edit_exit.is_some()
            || !target
                .as_ref()
                .is_some_and(|(target, _)| editor::surface::typing_has_owner(ui.ctx(), target))
        {
            // Потеря владельца (включая окно/поиск/диалог) завершает
            // серию автопар без изменения текста и истории.
            self.presentation.end_editor_typing();
        }
        if self.pending_edit_exit.is_none()
            && let Some((target, true)) = target
            && let Some(input) = editor::surface::take_prepaint_input(ui.ctx(), target)
            && self.apply_editor_batch(ui.ctx(), input)
        {
            // Текст уже попадёт в этот кадр. Следующий вызов logic
            // нужен для штатного планирования автосохранения.
            ui.ctx().request_repaint();
        }

        let model = self.presentation.model();
        let secret_owner = model.configuration.as_ref().and_then(|panel| {
            panel.fields.iter().find_map(|field| {
                field.secret.as_ref()?.draft.as_ref()?;
                Some((field.target?, field.index))
            })
        });
        configuration::cleanup_configuration_secret(ui.ctx(), secret_owner);

        let layout = WorkbenchLayout::new(ui.max_rect(), &model);
        self.release_editor_widgets(ui.ctx(), &model);
        project::release_tree_width(ui.ctx(), model.editor.epoch);
        project::release_plugins_width(ui.ctx(), model.editor.epoch, model.plugins.is_some());
        self.image_texture.sync(
            ui.ctx(),
            model.editor.epoch,
            model.editor.image.as_ref(),
            |file| model.editor.tabs.iter().any(|tab| tab.id == file),
        );
        let mut actions = Vec::new();
        if self.pending_edit_exit.is_some() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.edit_exit_modal(ui);
            return;
        }
        if self.terminal.confirm.is_some() || self.terminal.closing_window {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.terminal.modal(ui, self.localization);
            return;
        }
        if let Some(naming) = self.presentation.name_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            for action in self.name_modal(ui, naming) {
                let effect = self.presentation.dispatch_name(action);
                self.apply_effect(ui.ctx(), effect);
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        naming::clear_name_focus(ui.ctx());
        if let Some(picker) = self.presentation.tree_path_picker_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            let actions = self.tree_path_popup(ui, picker);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            self.apply_actions(ui.ctx(), actions);
            return;
        }
        project::menu::clear_picker_anchor(ui.ctx());
        if let Some(settings) = self.presentation.settings_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            for action in self.settings_modal(ui, settings) {
                let effect = self.presentation.dispatch_settings(action);
                self.apply_effect(ui.ctx(), effect);
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(settings) = self.presentation.run_settings_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            for action in self.run_settings_modal(ui, settings) {
                let effect = self.presentation.dispatch_run_settings(action);
                self.apply_effect(ui.ctx(), effect);
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(materials) = self.presentation.material_dialog_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            for action in self.material_modal(ui, materials) {
                let effect = self.presentation.dispatch_material(action);
                self.apply_effect(ui.ctx(), effect);
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(projects) = self.presentation.project_manager_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            for action in self.project_manager(ui, projects) {
                self.apply_project_action(ui.ctx(), action);
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(progress) = self
            .presentation
            .undo_progress()
            .or_else(|| self.presentation.batch_progress())
            .or_else(|| self.presentation.move_progress())
            .or_else(|| self.presentation.delete_progress())
        {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.project_status(ui, (progress, false), &mut Vec::new());
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(batch) = self.presentation.batch_dialog_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.batch_modal(ui, batch);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(undo_dialog) = self.presentation.undo_dialog_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.undo_modal(ui, undo_dialog);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(uncertain) = self.presentation.undo_uncertain_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.undo_uncertain_modal(ui, uncertain);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(move_dialog) = self.presentation.move_dialog_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.move_modal(ui, move_dialog);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(uncertain) = self.presentation.move_uncertain_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.move_uncertain_modal(ui, uncertain);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(large) = self.presentation.large_dialog_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.large_text_modal(ui, large);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(model_delete) = self.presentation.delete_dialog_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.delete_modal(ui, model_delete);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(uncertain) = self.presentation.delete_uncertain_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.delete_uncertain_modal(ui, uncertain);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(import) = self.presentation.import_conflict_model() {
            self.draw_frozen_workbench(ui, &layout, &model);
            self.import_conflict_modal(ui, import);
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }
        if let Some(search) = self.presentation.search_model() {
            // Рисуем прежний фон как есть, но без hit-test, drag и контекстных меню.
            self.draw_frozen_workbench(ui, &layout, &model);
            let actions = self.search_popup(ui, layout.window, search);
            for action in actions {
                let effect = self.presentation.dispatch_search(action);
                self.apply_effect(ui.ctx(), effect);
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            return;
        }

        if !project::drag::captured(ui.ctx()) {
            self.shortcuts(ui.ctx(), &model, &mut actions);
        }
        // В первом кадре Ctrl+Tab уже блокируем фон, даже пока команда
        // открытия Switcher ещё не дошла до модели. Нельзя лишь отбросить
        // Action после отрисовки: интерактивные поля и прокрутка уже меняют своё состояние.
        if model.switcher.is_some()
            || actions
                .iter()
                .any(|action| matches!(action, Action::ShowSwitcher(_)))
        {
            self.draw_frozen_workbench(ui, &layout, &model);
            if let Some(switcher) = &model.switcher {
                self.switcher_popup(ui, layout.window, switcher, &mut actions);
            } else {
                // В пакет создания Switcher не должны попасть другие команды фона.
                actions.retain(|action| matches!(action, Action::ShowSwitcher(_)));
            }
            self.project_modal_window_input(ui, layout.window, &model.toolbar.window_controls);
            self.apply_actions(ui.ctx(), actions);
            return;
        }
        self.color_workbench_font.sync(
            ui.ctx(),
            model.colors.as_ref().map(|panel| &panel.content),
            self.color_preview.loaded_bundle(),
        );
        let mut log_queries = Vec::new();
        let mut configuration_secrets = Vec::new();
        let mut color_actions = Vec::new();
        let update = self.draw_workbench(
            ui,
            &layout,
            &model,
            &mut actions,
            &mut log_queries,
            &mut configuration_secrets,
            &mut color_actions,
        );
        let has_other_tabs = model.editor.tabs.len() > 1;
        let main_menu_open = model.menu.is_some();
        // Новый документ может применить правку в исходном буфере, когда
        // временный снимок отрисованного кадра уже освобождён.
        drop(model);
        if let Some(edit) = update {
            let repaint = match edit {
                Ok(input)
                    if main_menu_open
                        || self.terminal.blocks_editor_input()
                        || editor::surface::loses_input_owner(
                            &actions,
                            input.id,
                            has_other_tabs,
                        ) =>
                {
                    self.presentation.end_editor_typing();
                    if input.commands.iter().any(|command| {
                        matches!(
                            command,
                            crate::presentation::EditorInput::DeleteSurrounding { .. }
                        )
                    }) {
                        let owner =
                            editor::surface::widget_id(input.epoch, input.id, input.generation);
                        editor::surface::invalidate_composition(ui.ctx(), owner);
                    }
                    if editor::surface::has_document_input(&input) {
                        self.presentation
                            .session_notice(Key::EditorInputInterrupted);
                        true
                    } else {
                        false
                    }
                }
                Ok(input) => self.apply_editor_batch(ui.ctx(), input),
                Err(reason) => {
                    self.presentation.session_notice(reason);
                    true
                }
            };
            if repaint {
                ui.ctx().request_repaint();
            }
        }
        self.panel_dividers(ui, &layout, &mut actions);
        self.resize_window(ui, layout.window);
        if let Some(status) = self.presentation.project_status() {
            self.project_status(ui, status, &mut actions);
        }
        if project::drag::captured(ui.ctx()) {
            actions.retain(|action| {
                matches!(
                    action,
                    Action::PrepareMove(_)
                        | Action::MoveTreeBatch(_)
                        | Action::ExpandTreeDropFolder(_)
                        | Action::ExpandBatchDropFolder(_)
                        | Action::SetTreeScroll(..)
                        | Action::SetPluginsScroll(..)
                )
            });
        }
        let passive_action = |action: &Action| {
            matches!(
                action,
                Action::SetEditorScroll(..)
                    | Action::SetTreeScroll(..)
                    | Action::SetPluginsScroll(..)
            )
        };
        let terminal_ambiguity = ui.ctx().input(|i| {
            i.raw.events.iter().any(|e| {
                matches!(
                    e,
                    eframe::egui::Event::PointerButton { .. }
                        | eframe::egui::Event::WindowFocused(false)
                )
            })
        }) || actions.iter().any(|a| {
            !matches!(a, Action::FocusPanel(panel) if Some(*panel) == self.presentation.console_panel())
                && !passive_action(a)
        });
        self.terminal.keyboard(
            ui.ctx(),
            terminal_owner,
            terminal_ambiguity || self.terminal.changes_owner(),
        );
        // A tab click can coexist with the pointer batch, but not a competing
        // panel/window action. Keep the owner switch and the following input
        // tied to an explicit, stable tab id.
        let console = self.presentation.console_panel();
        let terminal_action_safe = actions.iter().all(|a| {
            matches!(a, Action::FocusPanel(panel) if Some(*panel) == console) || passive_action(a)
        });
        if let Some(request) = self.terminal.take_request()
            && terminal_action_safe
            && let Some(panel) = console
        {
            match request {
                terminal::Request::NewTab if panel == PanelId::Terminal => {
                    if self.start_terminal(ui.ctx()) {
                        actions.push(Action::FocusPanel(PanelId::Terminal));
                    }
                }
                terminal::Request::Select(id) => {
                    if self.terminal.select_tab(ui.ctx(), id) {
                        actions.push(Action::FocusPanel(panel));
                    }
                }
                terminal::Request::Close(id) => self.terminal.request_close(id, ui.ctx()),
                terminal::Request::Copy(id) if self.terminal.owns(id) => {
                    self.terminal.copy(ui.ctx())
                }
                terminal::Request::Paste(id) if self.terminal.owns(id) => {
                    self.terminal.paste();
                }
                terminal::Request::OpenLink(id) if terminal_owner => {
                    self.terminal.open_link(ui.ctx(), id)
                }
                _ => {}
            }
        }
        if !project::drag::captured(ui.ctx()) {
            for edit in log_queries {
                if self.presentation.edit_log_query(edit) {
                    ui.ctx().request_repaint();
                }
            }
        }
        self.apply_actions(ui.ctx(), actions);
        if !project::drag::captured(ui.ctx())
            && self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && !self.server_preflight.has_conflict()
            && !self.color_preview.progress.opened()
        {
            for edit in configuration_secrets {
                let effect = self.presentation.dispatch_configuration_secret(edit);
                self.apply_effect(ui.ctx(), effect);
            }
        } else {
            self.presentation.dismiss_configuration_context();
        }
        for action in color_actions {
            let effect = self.presentation.dispatch_colors(action);
            self.apply_effect(ui.ctx(), effect);
        }
        self.draw_completion(ui.ctx());
    }

    fn apply_editor_batch(
        &mut self,
        context: &Context,
        input: crate::presentation::EditorBatch,
    ) -> bool {
        // Find продвигается только после принятой правки, не после
        // отклонённого или устаревшего намерения UI.
        let owner = editor::surface::widget_id(input.epoch, input.id, input.generation);
        let surrounding = input.commands.iter().any(|command| {
            matches!(
                command,
                crate::presentation::EditorInput::DeleteSurrounding { .. }
            )
        });
        let completion_guard = self.completion_before_edit(&input);
        let feedback = self.presentation.apply_editor_batch(input, Instant::now());
        if let Some(guard) = completion_guard {
            if feedback.error.is_none() {
                self.completion_after_edit(guard);
            } else {
                self.completion.close();
            }
        }
        if surrounding {
            if !feedback.surrounding_applied || feedback.error.is_some() {
                editor::surface::invalidate_composition(context, owner);
            } else if let Some((target, true)) = self.presentation.editor_input_target()
                && editor::surface::widget_id(target.epoch, target.id, target.generation) == owner
            {
                editor::surface::advance_composition(context, owner, target.revision);
            }
        }
        if feedback.error.is_none()
            && let Some(byte) = feedback.find_resume
        {
            editor::find::resume(context, owner, byte);
        }
        if let Some(text) = feedback.clipboard {
            context.copy_text(text);
        }
        if let Some(text) = feedback.primary {
            context.send_cmd(eframe::egui::OutputCommand::TextSelectionSettled(text));
        }
        if let Some(address) = feedback.link {
            context.open_url(eframe::egui::OpenUrl::new_tab(address));
        }
        if let Some(revision) = feedback.scroll_revision {
            editor::surface::vertical::remember_page(
                context,
                owner,
                feedback.scroll_rows,
                revision,
            );
        }
        feedback.changed || feedback.error.is_some()
    }

    fn draw_frozen_workbench(&self, ui: &mut Ui, layout: &WorkbenchLayout, model: &WorkbenchModel) {
        ui.scope_builder(UiBuilder::new().disabled(), |ui| {
            ui.set_opacity(1.);
            configuration::cleanup_configuration_secret(ui.ctx(), None);
            let _ = self.draw_workbench(
                ui,
                layout,
                model,
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
                &mut Vec::new(),
            );
        });
    }

    fn draw_workbench(
        &self,
        ui: &mut Ui,
        layout: &WorkbenchLayout,
        model: &WorkbenchModel,
        actions: &mut Vec<Action>,
        log_queries: &mut Vec<crate::presentation::LogQueryEdit>,
        configuration_secrets: &mut Vec<crate::presentation::ConfigurationSecretInput>,
        color_actions: &mut Vec<msstudio_app::color_workbench::Action>,
    ) -> Option<editor::DocumentUpdate> {
        #[cfg(test)]
        {
            for (id, rect) in [
                ("workbench.toolbar", Some(layout.toolbar)),
                ("workbench.left-rail", Some(layout.left_rail)),
                ("workbench.right-rail", Some(layout.right_rail)),
                ("workbench.project", layout.project),
                ("workbench.configuration", layout.configuration),
                ("workbench.logs", layout.logs),
                ("workbench.editor", Some(layout.editor)),
                ("workbench.terminal", layout.terminal),
                ("workbench.colors", layout.colors),
                ("workbench.status", Some(layout.status)),
            ] {
                if let Some(rect) = rect
                    && rect.is_positive()
                {
                    test_support::ui_lab::observe::region(ui, id, rect);
                }
            }
        }
        self.toolbar(ui, layout.toolbar, &model.toolbar, actions);
        self.rails(
            ui,
            layout.left_rail,
            layout.right_rail,
            &model.rails,
            actions,
        );
        for rect in layout.island_surfaces() {
            island(ui, rect, self.palette);
        }
        if let (Some(rect), Some(panel)) = (layout.project, &model.project) {
            self.project_panel(ui, rect, panel, actions);
        } else if let (Some(rect), Some(panel)) = (layout.project, &model.plugins) {
            self.plugins_panel(ui, rect, panel, actions);
        } else {
            project::drag::cancel(ui.ctx());
        }
        if let (Some(rect), Some(panel)) = (layout.configuration, &model.configuration) {
            self.configuration_panel(ui, rect, panel, actions, configuration_secrets);
        }
        if let (Some(rect), Some(panel)) = (layout.logs, &model.logs) {
            self.logs_panel(ui, rect, panel, actions, log_queries);
        }
        if let (Some(rect), Some(panel)) = (layout.notifications, &model.notifications) {
            self.notifications_panel(ui, rect, panel, actions);
        }
        let update = if project::drag::captured(ui.ctx()) {
            ui.scope_builder(UiBuilder::new().disabled(), |ui| {
                ui.set_opacity(1.);
                let _ = self.editor(ui, layout.editor, &model.editor, &mut Vec::new());
            });
            None
        } else {
            self.editor(ui, layout.editor, &model.editor, actions)
        };
        if let (Some(rect), Some(panel)) = (layout.colors, &model.colors) {
            self.colors_panel(ui, rect, panel, actions, color_actions);
        }
        if let (Some(rect), Some(panel)) = (layout.terminal, &model.terminal) {
            self.console(ui, rect, panel, actions);
        }
        if let (Some(rect), Some(panel)) = (layout.server, &model.server) {
            self.server_panel(ui, rect, panel, model.server_console_ratio, actions);
        }
        // Если ещё предстоит применить текстовую правку, модель содержит
        // прежнюю версию. Простое движение каретки/выделение не делает
        // анализ устаревшим; незавершённый IME-ввод не валидирован.
        let syntax_current = update.as_ref().is_none_or(|update| {
            update.as_ref().map_or(true, |batch| {
                batch
                    .commands
                    .iter()
                    .all(crate::presentation::EditorInput::permitted_read_only)
            })
        }) && model.editor.document.as_ref().is_none_or(|document| {
            let owner =
                editor::surface::widget_id(document.epoch, document.id, document.generation);
            !editor::surface::composition_active(ui.ctx(), owner)
        });
        if let (Some(rect), Some(panel)) = (layout.problems, &model.problems) {
            self.problems_panel(ui, rect, panel, syntax_current, actions);
        }
        self.status_bar(ui, layout.status, &model.status, actions);
        if let Some(menu) = &model.menu {
            self.main_menu(ui, layout.toolbar.left_bottom(), menu, actions);
        }
        update
    }

    fn release_editor_widgets(&mut self, context: &Context, model: &WorkbenchModel) {
        let current: Vec<_> = model
            .editor
            .tabs
            .iter()
            .filter(|tab| tab.generation != 0)
            .map(|tab| editor::surface::widget_id(model.editor.epoch, tab.id, tab.generation))
            .collect();
        let active = model
            .editor
            .document
            .as_ref()
            .map(|doc| editor::surface::widget_id(doc.epoch, doc.id, doc.generation));
        editor::links::retain_press(context, active);
        context.data_mut(|data| {
            editor::surface::release_inactive(data, active);
            for id in self
                .live_editor_widgets
                .iter()
                .filter(|id| !current.contains(id))
            {
                editor::surface::release_widget(data, *id);
            }
        });
        self.live_editor_widgets = current;
    }
}

fn scroll_offset(offset: eframe::egui::Vec2) -> [u32; 2] {
    [offset.x, offset.y].map(|coordinate| coordinate.round().clamp(0., 100_000_000.) as u32)
}

impl eframe::App for Studio {
    fn logic(&mut self, context: &Context, _frame: &mut eframe::Frame) {
        let state = &mut self.presentation;
        match self.terminal.poll(context, |key| {
            state.notify_error(NotificationSource::Terminal, key)
        }) {
            terminal::Poll::None => {}
            terminal::Poll::Hide { shell, server } => {
                for (hide, panel) in [(shell, PanelId::Terminal), (server, PanelId::Server)] {
                    if hide {
                        let effect = self.presentation.dispatch(Action::HidePanel(panel));
                        self.apply_effect(context, effect);
                    }
                }
            }
            terminal::Poll::CloseWindow => {
                let action = Action::Window(crate::presentation::WindowAction::Close);
                if !self.guard_action(context, action) {
                    let effect = self.presentation.dispatch(action);
                    self.apply_effect(context, effect);
                }
            }
        }
        self.sync_console_group(context);
        let native_drop = context.input(|input| {
            (!input.raw.hovered_files.is_empty() || !input.raw.dropped_files.is_empty())
                .then(|| input.pointer.latest_pos())
                .flatten()
        });
        #[cfg(target_os = "linux")]
        let native_drop = if context.input(|input| {
            !input.raw.hovered_files.is_empty() || !input.raw.dropped_files.is_empty()
        }) {
            crate::linux_file_drop::position(context, _frame).or(native_drop)
        } else {
            native_drop
        };
        self.file_drop_position = native_drop;
        self.file_drops.retain_current(&self.presentation);
        #[cfg(target_os = "linux")]
        {
            use crate::wayland_file_drop::DropEvent;
            if let Some(drop) = &mut self.wayland_file_drop {
                self.file_drop_position = drop
                    .position()
                    .map(|pos| {
                        let zoom = context.zoom_factor();
                        eframe::egui::pos2(pos.x / zoom, pos.y / zoom)
                    })
                    .or(native_drop);
                for event in drop.take_events() {
                    let notice = match event {
                        DropEvent::Started { id, position } => {
                            let zoom = context.zoom_factor();
                            let position = eframe::egui::pos2(position.x / zoom, position.y / zoom);
                            (self.pending_edit_exit.is_none()
                                && file_drop::DropView::target(
                                    context,
                                    &self.presentation,
                                    position,
                                )
                                .is_some_and(|target| !self.file_drops.started(target, id)))
                            .then_some(Key::ProjectImportDropBusy)
                        }
                        DropEvent::Finished { id, paths } => {
                            let (accepted, notice) = self.file_drops.finished(id, paths);
                            // Wayland COPY завершён только после передачи
                            // валидного списка в очередь UI. Сам импорт
                            // и диалог конфликтов — отдельная операция.
                            drop.finish_delivery(id, accepted);
                            notice
                        }
                        DropEvent::QueueFull => Some(Key::ProjectImportDropBusy),
                    };
                    if let Some(notice) = notice {
                        self.presentation.session_notice(notice);
                    }
                }
            }
        }

        if context.input(|input| !input.raw.dropped_files.is_empty()) {
            let paths = context.input_mut(|input| {
                std::mem::take(&mut input.raw.dropped_files)
                    .iter()
                    .map(|file| file.path().to_owned())
                    .collect()
            });
            if self.pending_edit_exit.is_none()
                && let Some(position) = native_drop
                && let Some(target) =
                    file_drop::DropView::target(context, &self.presentation, position)
                && !self.file_drops.native(target, paths)
            {
                self.presentation.session_notice(Key::ProjectImportDropBusy);
            }
        }
        if !self.empty_window && self.session_loaded {
            self.poll_project(context);
            self.color_preview.sync(context, &mut self.presentation);
            self.pump_nbt(context);
            self.pump_autosave(context);
            self.file_drops.retain_current(&self.presentation);
            #[cfg(target_os = "linux")]
            if self.wayland_drop_unavailable && !self.presentation.restoring_session() {
                self.wayland_drop_unavailable = false;
                self.presentation
                    .session_notice(Key::ProjectImportWaylandUnavailable);
            }
            if self.pending_edit_exit.is_none()
                && !project::drag::captured(context)
                && self.presentation.can_start_import()
                && let Some((target, paths)) = self.file_drops.pop_ready()
            {
                let effect = self.presentation.import_dropped(target, paths);
                self.apply_effect(context, effect);
            }
            // При свёрнутом окне нет UI-прохода и пользовательских действий
            // с селектором/Stop; закрытие уже обработано pump_autosave.
            if context.input(|input| input.viewport().minimized.unwrap_or(false)) {
                self.pump_restart(context);
                self.pump_server_preflight(context);
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        use raw_window_handle::HasDisplayHandle;
        self.clipboard
            .set_display(_frame.display_handle().ok().map(|h| h.as_raw()));
        ui.painter()
            .rect_filled(ui.max_rect(), 0, color(self.palette.window));
        if !self.empty_window {
            self.workbench(ui);
            self.font_progress_docked(ui);
            self.color_preview.after_frame(ui.ctx());
            #[cfg(target_os = "linux")]
            if let Some(drop) = &mut self.wayland_file_drop {
                let areas = if self.pending_edit_exit.is_none() {
                    file_drop::DropView::surface_areas(ui.ctx())
                } else {
                    Vec::new()
                };
                drop.set_areas(areas);
            }
            // eframe принимает нативный запрос закрытия после UI. В том же
            // наборе событий мог прийти последний ввод в редактор.
            if ui.ctx().input(|input| input.viewport().close_requested())
                && !self.close_permitted
                && self.guard_action(
                    ui.ctx(),
                    Action::Window(crate::presentation::WindowAction::Close),
                )
            {
                ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
            }
            if ui.ctx().current_pass_index() == 0 {
                self.pump_restart(ui.ctx());
                self.pump_server_preflight(ui.ctx());
                self.observe_session(ui);
            }
        }

        // Только диагностические режимы запрашивают дополнительные кадры.
        if ui.ctx().current_pass_index() == 0 {
            let frame = ui.ctx().cumulative_frame_nr() + 1;
            if self.diagnostics && frame <= 8 {
                let rect = ui.max_rect();
                eprintln!(
                    "FRAME {} {}x{} scale={}",
                    frame,
                    rect.width(),
                    rect.height(),
                    ui.ctx().pixels_per_point()
                );
            }
            if self.smoke {
                if frame >= 2 {
                    println!("{}", self.localization.text(Key::FrameRendered));
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                } else {
                    ui.ctx().request_repaint();
                }
            }
        }
    }
    fn on_exit(&mut self) {
        self.terminal.shutdown();
        // При закрытии в момент начального восстановления старый корректный
        // снимок остаётся нетронутым. Для обычного завершения дописываем
        // только фактически изменённые данные.
        if self.presentation.session_revision() != self.observed_revision {
            self.observed_revision = self.presentation.session_revision();
            self.session_load_failed = false;
        }
        if self.window_observed || self.presentation.session_revision() != 0 {
            self.queue_session_snapshot();
        }
        if let Some(io) = &mut self.session_io
            && !io.finish()
        {
            eprintln!("{}", self.localization.text(Key::SessionSaveError));
        }
    }
}

#[cfg(test)]
pub(crate) fn workbench_frames_for_test(
    state: Presentation,
    frames: impl IntoIterator<Item = Vec<eframe::egui::Event>>,
) -> (Presentation, eframe::egui::FullOutput) {
    workbench_resolved_frames_for_test(state, frames, |_, _, events| events)
}

/// Разрешает координаты событий по реально отрисованным виджетам предыдущего кадра.
#[cfg(test)]
pub(crate) fn workbench_resolved_frames_for_test<T>(
    state: Presentation,
    frames: impl IntoIterator<Item = T>,
    mut resolve: impl FnMut(&Context, Option<eframe::egui::Id>, T) -> Vec<eframe::egui::Event>,
) -> (Presentation, eframe::egui::FullOutput) {
    let context = Context::default();
    let mut studio = Studio::with_state(
        &context,
        Localization::russian(),
        false,
        false,
        false,
        state,
        ProjectIo::new(Err(msstudio::projects::ProjectError::StorageUnavailable)),
    );
    let mut output = eframe::egui::FullOutput::default();
    for frame in frames {
        let owner = studio
            .presentation
            .model()
            .editor
            .document
            .as_ref()
            .map(|doc| editor::surface::widget_id(doc.epoch, doc.id, doc.generation));
        let events = resolve(&context, owner, frame);
        output.drop_without_applying_deltas();
        output = context.run_headless_ui(
            eframe::egui::RawInput {
                screen_rect: Some(eframe::egui::Rect::from_min_size(
                    eframe::egui::Pos2::ZERO,
                    eframe::egui::vec2(1180., 760.),
                )),
                events,
                ..Default::default()
            },
            |ui| studio.workbench(ui),
        );
    }
    (studio.presentation, output)
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, FullOutput, PointerButton, RawInput, Rect, pos2};

    use crate::{
        presentation::{SwitchTarget, TreeItem},
        theme::metrics,
        workspace::{FileId, TreeId},
    };

    use super::*;

    const SCREEN: eframe::egui::Vec2 = eframe::egui::vec2(1180., 760.);

    fn frame(
        context: &Context,
        studio: &mut Studio,
        mut events: Vec<Event>,
        modifiers: Modifiers,
    ) -> FullOutput {
        events.insert(0, Event::ModifiersChanged(modifiers));
        context.run_headless_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), SCREEN)),
                events,
                ..Default::default()
            },
            |ui| studio.workbench(ui),
        )
    }

    fn flush(context: &Context, studio: &mut Studio) {
        frame(context, studio, Vec::new(), Modifiers::NONE).drop_without_applying_deltas();
    }

    fn pointer(
        context: &Context,
        studio: &mut Studio,
        position: eframe::egui::Pos2,
        button: PointerButton,
        modifiers: Modifiers,
    ) {
        frame(
            context,
            studio,
            vec![Event::PointerMoved(position)],
            modifiers,
        )
        .drop_without_applying_deltas();
        for pressed in [true, false] {
            frame(
                context,
                studio,
                vec![Event::PointerButton {
                    pos: position,
                    button,
                    pressed,
                    modifiers,
                }],
                modifiers,
            )
            .drop_without_applying_deltas();
        }
        frame(context, studio, Vec::new(), modifiers).drop_without_applying_deltas();
    }

    fn click(context: &Context, studio: &mut Studio, position: eframe::egui::Pos2) {
        pointer(
            context,
            studio,
            position,
            PointerButton::Primary,
            Modifiers::NONE,
        );
    }

    fn key(context: &Context, studio: &mut Studio, key: KeyboardKey, modifiers: Modifiers) {
        for pressed in [true, false] {
            frame(
                context,
                studio,
                vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                }],
                modifiers,
            )
            .drop_without_applying_deltas();
        }
    }

    fn press(context: &Context, studio: &mut Studio, key_value: KeyboardKey, modifiers: Modifiers) {
        key(context, studio, key_value, modifiers);
        flush(context, studio);
    }

    #[test]
    fn interface_zoom_respects_both_console_input_owners() {
        use eframe::egui::os::OperatingSystem;
        use msstudio::appearance::AppearanceScale;
        let context = Context::default();
        context.set_os(OperatingSystem::Nix);
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        let primary = Modifiers::CTRL | Modifiers::COMMAND;
        for panel in [PanelId::Terminal, PanelId::Server] {
            let effect = studio.presentation.dispatch(Action::ActivatePanel(panel));
            studio.apply_effect(&context, effect);
            flush(&context, &mut studio);
            assert!(studio.presentation.console_focus());
            assert_eq!(studio.presentation.console_panel(), Some(panel));
            press(&context, &mut studio, KeyboardKey::Equals, primary);
            assert_eq!(
                studio.presentation.appearance().scale,
                AppearanceScale::Percent100
            );
        }
        let effect = studio.presentation.dispatch(Action::FocusEditor);
        studio.apply_effect(&context, effect);
        flush(&context, &mut studio);
        press(&context, &mut studio, KeyboardKey::Equals, primary);
        assert_eq!(
            studio.presentation.appearance().scale,
            AppearanceScale::Percent110
        );
    }

    #[test]
    fn interface_zoom_keys_update_settings_session_and_egui_together() {
        use crate::presentation::SettingsAction;
        use eframe::egui::os::OperatingSystem;
        use msstudio::appearance::{AppearanceScale, MonoFont};
        for os in [
            OperatingSystem::Windows,
            OperatingSystem::Nix,
            OperatingSystem::Mac,
        ] {
            let context = Context::default();
            context.set_os(os);
            let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
            let primary = if os == OperatingSystem::Mac {
                Modifiers::MAC_CMD | Modifiers::COMMAND
            } else {
                Modifiers::CTRL | Modifiers::COMMAND
            };
            let check = |studio: &Studio, scale: AppearanceScale| {
                assert_eq!(studio.presentation.appearance().scale, scale);
                assert!((context.zoom_factor() - f32::from(scale.percent()) / 100.).abs() < 0.001);
                if let Some(model) = studio.presentation.settings_model() {
                    assert_eq!(model.draft.scale, scale);
                }
            };
            flush(&context, &mut studio);
            assert!(!context.options(|options| options.zoom_with_keyboard));
            press(&context, &mut studio, KeyboardKey::Equals, primary);
            check(&studio, AppearanceScale::Percent110);
            let effect = studio.presentation.dispatch(Action::OpenSettings);
            studio.apply_effect(&context, effect);
            flush(&context, &mut studio);
            check(&studio, AppearanceScale::Percent110);
            let effect = studio
                .presentation
                .dispatch_settings(SettingsAction::MonoFont(MonoFont::Hack));
            studio.apply_effect(&context, effect);
            press(
                &context,
                &mut studio,
                KeyboardKey::Plus,
                primary | Modifiers::SHIFT,
            );
            check(&studio, AppearanceScale::Percent125);
            assert!(studio.presentation.settings_model().unwrap().dirty);
            assert_eq!(
                studio
                    .presentation
                    .settings_model()
                    .unwrap()
                    .draft
                    .mono_font,
                MonoFont::Hack
            );
            assert_ne!(studio.presentation.appearance().mono_font, MonoFont::Hack);
            // AltGr/Option or a non-primary key must not change GUI zoom.
            press(
                &context,
                &mut studio,
                KeyboardKey::Equals,
                primary | Modifiers::ALT,
            );
            check(&studio, AppearanceScale::Percent125);
            press(&context, &mut studio, KeyboardKey::Minus, primary);
            check(&studio, AppearanceScale::Percent110);
            let effect = studio
                .presentation
                .dispatch_settings(SettingsAction::Cancel);
            studio.apply_effect(&context, effect);
            flush(&context, &mut studio);
            assert!(studio.presentation.settings_model().is_none());
            check(&studio, AppearanceScale::Percent110);
            studio.presentation.dispatch(Action::OpenSettings);
            flush(&context, &mut studio);
            check(&studio, AppearanceScale::Percent110);
            assert!(!studio.presentation.settings_model().unwrap().dirty);
            let snapshot = studio.presentation.session_snapshot(Default::default());
            let json = serde_json::to_string(&snapshot).unwrap();
            let mut restored = Presentation::new(Localization::russian());
            restored.load_session(serde_json::from_str::<SessionState>(&json).unwrap());
            assert_eq!(restored.appearance().scale, AppearanceScale::Percent110);
            press(&context, &mut studio, KeyboardKey::Num0, primary);
            check(&studio, AppearanceScale::Percent100);
            press(&context, &mut studio, KeyboardKey::Minus, primary);
            check(&studio, AppearanceScale::Percent90);
            let revision = studio.presentation.session_revision();
            press(&context, &mut studio, KeyboardKey::Minus, primary);
            check(&studio, AppearanceScale::Percent90);
            assert_eq!(studio.presentation.session_revision(), revision);
            for _ in 0..5 {
                press(&context, &mut studio, KeyboardKey::Equals, primary);
            }
            check(&studio, AppearanceScale::Percent150);
        }
    }

    fn shift_key(key: KeyboardKey, pressed: bool) -> [Event; 2] {
        let modifiers = if pressed {
            Modifiers::SHIFT
        } else {
            Modifiers::NONE
        };
        [
            Event::ModifiersChanged(modifiers),
            Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers,
            },
        ]
    }

    #[test]
    fn egui_double_shift_is_modal_and_preserves_input_in_the_same_batch() {
        let context = Context::default();
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        let gesture = || {
            [
                (KeyboardKey::ShiftLeft, true),
                (KeyboardKey::ShiftLeft, false),
                (KeyboardKey::ShiftRight, true),
                (KeyboardKey::ShiftRight, false),
            ]
            .into_iter()
            .flat_map(|(key, pressed)| shift_key(key, pressed))
        };
        frame(
            &context,
            &mut studio,
            gesture()
                .chain([
                    Event::Key {
                        key: KeyboardKey::S,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    },
                    Event::Text("server.properties".into()),
                ])
                .collect(),
            Modifiers::NONE,
        )
        .drop_without_applying_deltas();
        let search = studio
            .presentation
            .search_model()
            .expect("search opened on release");
        assert_eq!(search.query, "server.properties");
        assert_eq!(search.rows.len(), 1);
        assert_eq!(document(&studio), Some(FileId::Plugin));
        press(&context, &mut studio, KeyboardKey::Enter, Modifiers::NONE);
        assert!(studio.presentation.search_model().is_none());
        assert_eq!(document(&studio), Some(FileId::ServerProperties));

        frame(
            &context,
            &mut studio,
            [Event::Key {
                key: KeyboardKey::S,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]
            .into_iter()
            .chain(gesture())
            .collect(),
            Modifiers::NONE,
        )
        .drop_without_applying_deltas();
        // Не открываем во время набора Shift+буква.
        assert!(studio.presentation.search_model().is_none());
    }

    #[test]
    fn egui_double_shift_restarts_after_expired_tap_in_editor_and_tree_not_terminal() {
        let context = Context::default();
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        let mut time_ms = 1_000u64;
        for (focus, enabled) in [
            (Action::FocusEditor, true),
            (Action::ActivatePanel(PanelId::Project), true),
            (Action::ActivatePanel(PanelId::Terminal), false),
            (Action::FocusEditor, true),
        ] {
            // Меняем владельца ввода без запуска PTY внутри модельного теста.
            let _ = studio.presentation.dispatch(focus);
            time_ms += 1_000;
            for (at, key, down) in [
                (0, KeyboardKey::ShiftLeft, true),
                (30, KeyboardKey::ShiftLeft, false),
                (430, KeyboardKey::ShiftRight, true),
                (460, KeyboardKey::ShiftRight, false),
                (530, KeyboardKey::ShiftLeft, true),
                (560, KeyboardKey::ShiftLeft, false),
            ] {
                context
                    .run_headless_ui(
                        RawInput {
                            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), SCREEN)),
                            time: Some((time_ms + at) as f64 / 1000.),
                            events: shift_key(key, down).into(),
                            ..Default::default()
                        },
                        |ui| studio.workbench(ui),
                    )
                    .drop_without_applying_deltas();
                assert_eq!(
                    studio.presentation.search_model().is_some(),
                    enabled && at == 560,
                );
            }
            if enabled {
                let _ = studio.presentation.dispatch(Action::Escape);
            }
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn egui_double_shift_recovers_after_editor_cancels_ime_without_native_commit() {
        fn timed_frame(context: &Context, studio: &mut Studio, ms: u64, events: Vec<Event>) {
            context
                .run_headless_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), SCREEN)),
                        time: Some(ms as f64 / 1000.),
                        events,
                        ..Default::default()
                    },
                    |ui| studio.workbench(ui),
                )
                .drop_without_applying_deltas();
        }

        for via_click in [false, true] {
            let context = Context::default();
            let mut studio = Studio::with_state(
                &context,
                Localization::russian(),
                false,
                false,
                false,
                Presentation::editable_demo(Localization::russian()),
                ProjectIo::new(Err(msstudio::projects::ProjectError::StorageUnavailable)),
            );
            flush(&context, &mut studio);
            let area = layout(&studio).editor;
            let position = pos2(
                area.left() + 120.,
                area.top() + metrics::PANE_HEADER_HEIGHT + 45.,
            );
            click(&context, &mut studio, position);
            let doc = studio.presentation.model().editor.document.unwrap();
            assert!(doc.editable && doc.editor_buffer.is_some());
            let owner = editor::surface::widget_id(doc.epoch, doc.id, doc.generation);
            timed_frame(
                &context,
                &mut studio,
                1_000,
                vec![Event::Ime(eframe::egui::ImeEvent::Preedit {
                    text: "かな".into(),
                    active_range_chars: None,
                })],
            );
            assert!(editor::surface::composition_active(&context, owner));
            // Активная реальная композиция блокирует поиск и после 100 мс.
            for (ms, down) in [(1_200, true), (1_230, false), (1_260, true), (1_290, false)] {
                timed_frame(
                    &context,
                    &mut studio,
                    ms,
                    shift_key(KeyboardKey::ShiftLeft, down).into(),
                );
                assert!(studio.presentation.search_model().is_none());
            }
            // Backend не присылает Preedit("") / Commit(""), когда сам UI
            // уже отменил композицию (например, Ime::Disabled в egui-winit).
            for (ms, pressed) in [(1_350, true), (1_370, false)] {
                let event = if via_click {
                    Event::PointerButton {
                        pos: position,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    }
                } else {
                    Event::Key {
                        key: KeyboardKey::Escape,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    }
                };
                timed_frame(&context, &mut studio, ms, vec![event]);
            }
            assert!(!editor::surface::composition_active(&context, owner));
            for (ms, down) in [(1_600, true), (1_630, false), (1_660, true), (1_690, false)] {
                timed_frame(
                    &context,
                    &mut studio,
                    ms,
                    shift_key(KeyboardKey::ShiftRight, down).into(),
                );
                assert_eq!(studio.presentation.search_model().is_some(), ms == 1_690);
            }
        }
    }

    #[test]
    fn egui_search_tabs_escape_outside_click_and_result_click() {
        use crate::presentation::SearchTab;

        let context = Context::default();
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        let search_button = pos2(SCREEN.x - 175., 20.);
        click(&context, &mut studio, search_button);
        assert!(studio.presentation.search_model().is_some());
        press(&context, &mut studio, KeyboardKey::Tab, Modifiers::NONE);
        assert_eq!(
            studio.presentation.search_model().unwrap().tab,
            SearchTab::Files
        );
        press(&context, &mut studio, KeyboardKey::Tab, Modifiers::SHIFT);
        assert_eq!(
            studio.presentation.search_model().unwrap().tab,
            SearchTab::All
        );

        // Закрытие по клику на полосу окна не закрывает само приложение.
        click(&context, &mut studio, pos2(SCREEN.x - 20., 20.));
        assert!(studio.presentation.search_model().is_none());
        assert_eq!(document(&studio), Some(FileId::Plugin));

        click(&context, &mut studio, search_button);
        press(&context, &mut studio, KeyboardKey::Escape, Modifiers::NONE);
        assert!(studio.presentation.search_model().is_none());

        click(&context, &mut studio, search_button);
        frame(
            &context,
            &mut studio,
            vec![Event::Text("build.gradle".into())],
            Modifiers::NONE,
        )
        .drop_without_applying_deltas();
        flush(&context, &mut studio);
        let rows = studio.presentation.search_model().unwrap().rows;
        assert_eq!(rows.len(), 1);
        // Верхняя четверть окна, сразу под заголовком и полем ввода.
        click(&context, &mut studio, pos2(SCREEN.x * 0.5, 245.));
        assert_eq!(document(&studio), Some(FileId::BuildScript));
        assert!(studio.presentation.search_model().is_none());
    }

    fn document(studio: &Studio) -> Option<FileId> {
        studio
            .presentation
            .model()
            .editor
            .document
            .map(|doc| doc.id)
    }

    fn layout(studio: &Studio) -> WorkbenchLayout {
        WorkbenchLayout::new(
            Rect::from_min_size(pos2(0., 0.), SCREEN),
            &studio.presentation.model(),
        )
    }

    #[test]
    fn egui_tree_click_selects_double_click_opens_and_disclosure_only_folds() {
        let context = Context::default();
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        let project = layout(&studio).project.unwrap();
        let selected = pos2(
            project.left() + 130.,
            project.top() + metrics::PANE_HEADER_HEIGHT + 4. + metrics::TREE_ROW_HEIGHT * 6.5,
        );
        // В начальном дереве командный файл — седьмая видимая строка.
        click(&context, &mut studio, selected);
        assert_eq!(document(&studio), Some(FileId::Plugin));
        assert!(
            studio
                .presentation
                .model()
                .project
                .unwrap()
                .rows
                .iter()
                .any(|row| row.id == TreeId::File(FileId::Commands) && row.selected)
        );
        click(&context, &mut studio, selected);
        assert_eq!(document(&studio), Some(FileId::Commands));
        let root_disclosure = pos2(
            project.left() + 16.,
            project.top() + metrics::PANE_HEADER_HEIGHT + 4. + metrics::TREE_ROW_HEIGHT * 0.5,
        );
        click(&context, &mut studio, root_disclosure);
        assert!(matches!(
            studio.presentation.model().project.unwrap().rows[0].item,
            TreeItem::Folder {
                expanded: false,
                ..
            }
        ));
        assert_eq!(document(&studio), Some(FileId::Commands));
    }

    #[test]
    fn tree_selection_keyboard_uses_press_modifiers_after_same_frame_release() {
        use crate::workspace::{TreePanel, TreeSelectionMode};
        let root = serde_json::from_str("1").unwrap();
        let context = Context::default();
        let event = |key, pressed, modifiers| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        };
        let output = context.run_headless_ui(
            RawInput {
                events: vec![
                    event(KeyboardKey::A, true, Modifiers::COMMAND),
                    event(KeyboardKey::A, false, Modifiers::NONE),
                    event(KeyboardKey::ArrowDown, true, Modifiers::NONE),
                    event(KeyboardKey::End, true, Modifiers::SHIFT),
                    event(KeyboardKey::End, false, Modifiers::NONE),
                    event(
                        KeyboardKey::ArrowUp,
                        true,
                        Modifiers::COMMAND | Modifiers::SHIFT,
                    ),
                    event(KeyboardKey::A, true, Modifiers::ALT),
                ],
                ..Default::default()
            },
            |ui| {
                ui.input_mut(|input| {
                    let mut actions = Vec::new();
                    collect_tree_selection_keys(
                        input,
                        (TreePanel::Plugins, Some(root), 3),
                        &mut actions,
                    );
                    assert_eq!(
                        actions,
                        [
                            Action::SelectAllTree(TreePanel::Plugins, root, 3),
                            Action::MoveTreeRange(
                                TreePanel::Plugins,
                                root,
                                3,
                                TreeMovement::Next,
                                TreeSelectionMode::Replace
                            ),
                            Action::MoveTreeRange(
                                TreePanel::Plugins,
                                root,
                                3,
                                TreeMovement::Last,
                                TreeSelectionMode::Range
                            ),
                            Action::MoveTreeRange(
                                TreePanel::Plugins,
                                root,
                                3,
                                TreeMovement::Previous,
                                TreeSelectionMode::Extend
                            ),
                        ]
                    );
                });
            },
        );
        output.drop_without_applying_deltas();
    }

    #[test]
    fn alt_one_consumes_only_adjacent_text_for_focus_shortcut() {
        let press = |modifiers| Event::Key {
            key: KeyboardKey::Num1,
            physical_key: Some(KeyboardKey::Num1),
            pressed: true,
            repeat: false,
            modifiers,
        };
        let text = || Event::Text("1".into());
        let paste = Event::Paste("1".into());
        let ime = Event::Ime(eframe::egui::ImeEvent::Commit("1".into()));
        let context = Context::default();
        let studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let alt_gr = press(Modifiers::CTRL | Modifiers::ALT);
        let alt_shift = press(Modifiers::SHIFT | Modifiers::ALT);
        let output = context.run_headless_ui(
            RawInput {
                events: vec![
                    text(),
                    press(Modifiers::ALT),
                    text(),
                    text(),
                    alt_gr.clone(),
                    text(),
                    alt_shift.clone(),
                    text(),
                    press(Modifiers::ALT),
                    paste.clone(),
                    text(),
                    ime.clone(),
                ],
                ..Default::default()
            },
            |ui| {
                let mut actions = Vec::new();
                studio.shortcuts(ui.ctx(), &studio.presentation.model(), &mut actions);
                assert!(matches!(
                    actions.as_slice(),
                    [Action::ActivatePanel(PanelId::Project)]
                ));
                let mut events = ui.input(|input| input.events.clone());
                // egui вычисляет repeat из предыдущих прижатий того же Key.
                for event in &mut events {
                    if let Event::Key { repeat, .. } = event {
                        *repeat = false;
                    }
                }
                assert_eq!(
                    events,
                    vec![
                        text(),
                        text(),
                        alt_gr.clone(),
                        text(),
                        alt_shift.clone(),
                        text(),
                        paste.clone(),
                        text(),
                        ime.clone(),
                    ]
                );
            },
        );
        output.drop_without_applying_deltas();
    }

    #[test]
    fn tab_arrows_do_not_steal_mac_word_navigation() {
        use eframe::egui::os::OperatingSystem;

        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        for os in [
            OperatingSystem::Nix,
            OperatingSystem::Windows,
            OperatingSystem::Mac,
        ] {
            let context = Context::default();
            context.set_os(os);
            let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
            flush(&context, &mut studio);
            let model = studio.presentation.model();
            let mac = os == OperatingSystem::Mac;
            for (key, modifiers, switch) in [
                (KeyboardKey::ArrowLeft, Modifiers::ALT, !mac),
                (
                    KeyboardKey::ArrowRight,
                    Modifiers::ALT | Modifiers::SHIFT,
                    !mac,
                ),
                (KeyboardKey::ArrowRight, ctrl_shift, mac),
                (KeyboardKey::ArrowLeft, ctrl_shift | Modifiers::ALT, false),
                (
                    KeyboardKey::ArrowRight,
                    ctrl_shift | Modifiers::MAC_CMD,
                    false,
                ),
            ] {
                let event = Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers,
                };
                context
                    .run_headless_ui(
                        RawInput {
                            events: vec![event],
                            ..Default::default()
                        },
                        |ui| {
                            let mut actions = Vec::new();
                            studio.shortcuts(ui.ctx(), &model, &mut actions);
                            if switch {
                                assert!(matches!(
                                    actions.as_slice(),
                                    [Action::PreviousFile | Action::NextFile]
                                ));
                                assert!(ui.input(|i| i.events.is_empty()));
                            } else {
                                assert!(actions.is_empty());
                                assert_eq!(ui.input(|i| i.events.len()), 1);
                            }
                        },
                    )
                    .drop_without_applying_deltas();
            }
        }
    }

    #[test]
    fn egui_shortcuts_focus_hide_restore_and_confirm_switcher() {
        let context = Context::default();
        context.set_os(eframe::egui::os::OperatingSystem::Nix);
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        // Видимая панель без фокуса сначала активируется клавиатурой.
        press(&context, &mut studio, KeyboardKey::Num1, Modifiers::ALT);
        assert_eq!(
            studio.presentation.model().focus,
            FocusTarget::Panel(PanelId::Project)
        );
        press(
            &context,
            &mut studio,
            KeyboardKey::ArrowDown,
            Modifiers::NONE,
        );
        assert_eq!(document(&studio), Some(FileId::Plugin));
        press(&context, &mut studio, KeyboardKey::Enter, Modifiers::NONE);
        assert_eq!(document(&studio), Some(FileId::Commands));
        assert_eq!(studio.presentation.model().focus, FocusTarget::Editor);

        key(&context, &mut studio, KeyboardKey::Tab, Modifiers::CTRL);
        let model = studio.presentation.model();
        assert_eq!(model.editor.document.unwrap().id, FileId::Commands);
        assert!(
            model
                .switcher
                .unwrap()
                .files
                .iter()
                .any(|entry| entry.selected && entry.target == SwitchTarget::File(FileId::Plugin))
        );
        key(&context, &mut studio, KeyboardKey::Escape, Modifiers::CTRL);
        flush(&context, &mut studio);
        assert_eq!(document(&studio), Some(FileId::Commands));
        key(&context, &mut studio, KeyboardKey::Tab, Modifiers::CTRL);
        flush(&context, &mut studio);
        assert_eq!(document(&studio), Some(FileId::Plugin));
        // Ctrl+W is not a close-tab shortcut; Ctrl+F4 is.
        let tabs = studio.presentation.model().editor.tabs.len();
        press(&context, &mut studio, KeyboardKey::W, Modifiers::CTRL);
        assert_eq!(studio.presentation.model().editor.tabs.len(), tabs);
        press(&context, &mut studio, KeyboardKey::F4, Modifiers::CTRL);
        assert_eq!(studio.presentation.model().editor.tabs.len(), tabs - 1);

        press(
            &context,
            &mut studio,
            KeyboardKey::F12,
            Modifiers::CTRL | Modifiers::SHIFT,
        );
        assert!(studio.presentation.model().project.is_none());
        assert!(studio.presentation.model().terminal.is_none());
        press(
            &context,
            &mut studio,
            KeyboardKey::F12,
            Modifiers::CTRL | Modifiers::SHIFT,
        );
        assert!(studio.presentation.model().project.is_some());
        assert!(studio.presentation.model().terminal.is_some());
    }

    #[test]
    fn opening_server_console_twice_keeps_the_server_panel_without_starting_shell() {
        let context = Context::default();
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        for _ in 0..2 {
            studio.activate_server_console(&context);
            assert_eq!(studio.presentation.console_panel(), Some(PanelId::Server));
            assert!(studio.presentation.console_focus());
            assert!(!studio.presentation.terminal_visible());
            assert!(
                !studio.terminal.has_session(SessionGroup::Shell)
                    && !studio.terminal.has_session(SessionGroup::Server),
                "focus alone must not start a child"
            );
        }
    }

    #[test]
    fn close_content_respects_focus_and_does_not_consume_structural_selection() {
        use eframe::egui::os::OperatingSystem;

        for os in [
            OperatingSystem::Nix,
            OperatingSystem::Windows,
            OperatingSystem::Mac,
        ] {
            let context = Context::default();
            context.set_os(os);
            let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
            flush(&context, &mut studio);
            let count = studio.presentation.model().editor.tabs.len();
            press(&context, &mut studio, KeyboardKey::W, Modifiers::CTRL);
            assert_eq!(studio.presentation.model().editor.tabs.len(), count);
            let (key, mods) = if os == OperatingSystem::Mac {
                let cmd = Modifiers::MAC_CMD | Modifiers::COMMAND;
                press(
                    &context,
                    &mut studio,
                    KeyboardKey::W,
                    cmd | Modifiers::SHIFT,
                );
                press(&context, &mut studio, KeyboardKey::W, cmd | Modifiers::ALT);
                press(&context, &mut studio, KeyboardKey::F4, Modifiers::CTRL);
                assert_eq!(studio.presentation.model().editor.tabs.len(), count);
                (KeyboardKey::W, cmd)
            } else {
                (KeyboardKey::F4, Modifiers::CTRL)
            };
            press(&context, &mut studio, key, mods);
            assert_eq!(studio.presentation.model().editor.tabs.len(), count - 1);

            press(&context, &mut studio, KeyboardKey::Num1, Modifiers::ALT);
            assert_eq!(
                studio.presentation.model().focus,
                FocusTarget::Panel(PanelId::Project)
            );
            press(&context, &mut studio, key, mods);
            assert!(studio.presentation.model().project.is_none());
            assert_eq!(studio.presentation.model().editor.tabs.len(), count - 1);
        }
    }

    #[test]
    fn egui_middle_click_closes_inactive_tab_without_selecting_it() {
        let context = Context::default();
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        press(
            &context,
            &mut studio,
            KeyboardKey::ArrowRight,
            Modifiers::ALT,
        );
        assert_eq!(document(&studio), Some(FileId::PluginDescriptor));
        let editor = layout(&studio).editor;
        let pos = pos2(
            editor.left() + 30.,
            editor.top() + metrics::PANE_HEADER_HEIGHT * 0.5,
        );
        pointer(
            &context,
            &mut studio,
            pos,
            PointerButton::Middle,
            Modifiers::NONE,
        );
        assert_eq!(document(&studio), Some(FileId::PluginDescriptor));
        assert!(
            !studio
                .presentation
                .model()
                .editor
                .tabs
                .iter()
                .any(|tab| tab.id == FileId::Plugin)
        );
    }

    #[test]
    fn egui_mouse_rail_toggles_unfocused_panel_and_header_actions_use_dispatcher() {
        let context = Context::default();
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        let stripe = layout(&studio).left_rail;
        let pos = pos2(stripe.center().x, stripe.top() + 20.);
        click(&context, &mut studio, pos);
        assert!(studio.presentation.model().project.is_none());
        click(&context, &mut studio, pos);
        assert!(studio.presentation.model().project.is_some());
        assert_eq!(
            studio.presentation.model().focus,
            FocusTarget::Panel(PanelId::Project)
        );
        press(&context, &mut studio, KeyboardKey::Escape, Modifiers::NONE);
        assert_eq!(studio.presentation.model().focus, FocusTarget::Editor);
        press(&context, &mut studio, KeyboardKey::Escape, Modifiers::SHIFT);
        assert!(studio.presentation.model().project.is_none());
    }

    #[test]
    fn egui_notifications_rail_opens_history_and_clears_unread_on_hide() {
        let context = Context::default();
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        studio.presentation.session_notice(Key::SessionLoadError);
        flush(&context, &mut studio);
        let stripe = layout(&studio).right_rail;
        let configuration = pos2(
            stripe.center().x,
            stripe.top() + metrics::RAIL_BUTTON_HEIGHT * 0.5,
        );
        let logs = configuration + eframe::egui::vec2(0., metrics::RAIL_BUTTON_HEIGHT);
        let bell = logs + eframe::egui::vec2(0., metrics::RAIL_BUTTON_HEIGHT);
        click(&context, &mut studio, configuration);
        assert!(studio.presentation.model().configuration.is_some());
        assert!(layout(&studio).configuration.is_some());
        click(&context, &mut studio, logs);
        assert!(studio.presentation.model().configuration.is_none());
        assert!(studio.presentation.model().logs.is_some());
        click(&context, &mut studio, bell);
        let state = studio.presentation.model();
        assert!(state.logs.is_none());
        assert_eq!(state.notifications.unwrap().entries().count(), 1);
        assert!(layout(&studio).notifications.is_some());
        assert!(
            studio
                .presentation
                .model()
                .rails
                .notification_unread
                .is_some()
        );
        press(&context, &mut studio, KeyboardKey::F4, Modifiers::CTRL);
        assert!(studio.presentation.model().notifications.is_none());
        assert!(
            studio
                .presentation
                .model()
                .rails
                .notification_unread
                .is_none()
        );
        click(&context, &mut studio, bell);
        let panel = layout(&studio).notifications.unwrap();
        click(
            &context,
            &mut studio,
            pos2(
                panel.right() - 49.,
                panel.top() + metrics::PANE_HEADER_HEIGHT * 0.5,
            ),
        );
        assert!(
            studio
                .presentation
                .model()
                .notifications
                .unwrap()
                .is_empty()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn egui_stale_buffer_exit_requires_explicit_second_confirmation() {
        use crate::{
            presentation::{ProjectAction, ProjectCompletion},
            workspace::{LoadedDocument, LoadedFile, SaveResult, Workspace},
        };
        use msstudio::projects::{ProjectError, ProjectRepository};
        use std::{
            fs,
            path::PathBuf,
            time::{Instant, SystemTime, UNIX_EPOCH},
        };
        struct Area(PathBuf);
        impl Drop for Area {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let area = Area(std::env::temp_dir().join(format!(
                "msstudio-stale-ui-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )));
        fs::create_dir(&area.0).unwrap();
        let root_path = area.0.join("root");
        fs::create_dir(&root_path).unwrap();
        fs::write(root_path.join("a.txt"), "old").unwrap();
        fs::write(root_path.join("b.txt"), "other").unwrap();
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let project = repo.create("Test").unwrap();
        let project = repo.add_root(&project.id(), "Build", &root_path).unwrap();
        let root = &project.roots()[0];
        let mut workspace = Workspace::for_project(&project);
        workspace.append_root(
            root,
            Ok(Some(&project.scan_root(&root.id()).unwrap())),
            true,
        );
        let file = workspace.file_ids()[0];
        let other = workspace.file_ids()[1];
        assert!(workspace.accept_loaded_file(
            other,
            LoadedFile::Text(Box::new(LoadedDocument::new(
                "other".into(),
                Ok(None),
                std::path::Path::new("b.txt")
            )))
        ));
        assert!(workspace.accept_loaded_file(
            file,
            LoadedFile::Text(Box::new(LoadedDocument::new(
                "old".into(),
                Ok(None),
                std::path::Path::new("a.txt")
            )))
        ));
        let context = Context::default();
        let mut state = Presentation::new(Localization::russian());
        state.open_project_manager();
        state.complete_project(ProjectCompletion::Listed(Ok(vec![project.clone()])));
        state.dispatch_project(ProjectAction::Open(project.id()));
        state.complete_project(ProjectCompletion::Opened(Ok((project, workspace))));
        assert!(state.update_text(file, "unsaved text".into(), Instant::now()));
        let job = state.next_save(Instant::now(), true).0.unwrap();
        let encoded = job.encoded();
        state.finish_save(SaveResult {
            job,
            result: Err(ProjectError::RootBindingChanged),
            analysis: None,
            encoded,
        });
        assert_eq!(
            state.copy_stale_draft(file),
            Effect::Clipboard("unsaved text".into())
        );
        // Нельзя отказаться от обычной несохранённой вкладки в группе.
        state.dispatch(Action::OpenFile(other));
        assert!(state.update_text(other, "different".into(), Instant::now()));
        assert!(state.stale_exit_files(&[file, other]).is_none());
        let mut studio = Studio::with_state(
            &context,
            Localization::russian(),
            false,
            false,
            false,
            state,
            ProjectIo::new(Ok(repo)),
        );
        assert!(studio.guard_action(&context, Action::CloseFile(file)));
        fn text_pos(output: &FullOutput, text: &str) -> Option<eframe::egui::Pos2> {
            fn find(shape: &eframe::egui::Shape, text: &str) -> Option<eframe::egui::Pos2> {
                match shape {
                    eframe::egui::Shape::Text(t) if t.galley.text() == text => {
                        Some(t.pos + t.galley.size() / 2.)
                    }
                    eframe::egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, text)),
                    _ => None,
                }
            }
            output.shapes.iter().find_map(|s| find(&s.shape, text))
        }
        flush(&context, &mut studio);
        let out = frame(&context, &mut studio, Vec::new(), Modifiers::NONE);
        let leave = text_pos(&out, Localization::russian().text(Key::EditorStaleExit))
            .expect("explicit stale exit button");
        click(&context, &mut studio, leave);
        assert_eq!(studio.presentation.model().editor.tabs.len(), 2);
        let out = frame(&context, &mut studio, Vec::new(), Modifiers::NONE);
        let confirm = text_pos(
            &out,
            Localization::russian().text(Key::EditorStaleConfirmExit),
        )
        .expect("independent confirmation button");
        click(&context, &mut studio, confirm);
        assert!(studio.pending_edit_exit.is_none());
        let tabs = studio.presentation.model().editor.tabs;
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].id, other);
        assert!(tabs[0].dirty);
        assert_eq!(fs::read_to_string(root_path.join("a.txt")).unwrap(), "old");
        assert_eq!(
            fs::read_to_string(root_path.join("b.txt")).unwrap(),
            "other"
        );
    }
}
