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
    keymap::ActionId,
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
mod dialog_geometry;
mod double_shift;
mod download_progress;
mod editor;
mod file_drop;
mod font_file;
mod icons;
mod keymap;
mod large_text;
mod layout;
mod logs;
mod materials;
mod modal_action;
mod naming;
mod notifications;
mod obfuscation;
mod plugin_board;
mod problems;
mod project;
#[cfg(all(test, any(windows, target_os = "linux")))]
mod project_editor_tests;
mod projects;
mod reference_icons;
mod resource_audio;
mod resource_browser;
mod resource_readiness;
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
    extension_io: msstudio_app::extension_io::ExtensionIo,
    session_loaded: bool,
    session_load_failed: bool,
    last_saved_session: Option<std::sync::Arc<SessionState>>,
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
    resources_runtime: resource_audio::Runtime,
    download_status: download_progress::Status,
    resource_readiness: resource_readiness::Window,
    color_workbench_font: color_workbench::FontPreview,
    plugin_board_view: std::cell::RefCell<plugin_board::View>,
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
#[derive(Clone, Copy)]
enum SwitcherHold {
    Ctrl,
    Command,
    Alt,
    Shift,
    None,
}

impl SwitcherHold {
    fn from_modifiers(modifiers: Modifiers) -> Self {
        if modifiers.ctrl {
            Self::Ctrl
        } else if modifiers.mac_cmd {
            Self::Command
        } else if modifiers.alt {
            Self::Alt
        } else if modifiers.shift {
            Self::Shift
        } else {
            Self::None
        }
    }

    fn released(self, modifiers: Modifiers) -> bool {
        match self {
            Self::Ctrl => !modifiers.ctrl,
            Self::Command => !modifiers.mac_cmd,
            Self::Alt => !modifiers.alt,
            Self::Shift => !modifiers.shift,
            Self::None => false,
        }
    }
}

fn switcher_hold_id() -> eframe::egui::Id {
    eframe::egui::Id::unique("msstudio-switcher-hold")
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
    bindings: &keymap::Bindings,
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
        if bindings.matches(ActionId::TreeSelectAll, event) {
            if !repeat && let Some(root) = root {
                actions.push(Action::SelectAllTree(panel, root, epoch));
            }
            return false;
        }
        if modifiers.alt {
            return true;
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
            extension_io: Default::default(),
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
            resources_runtime: Default::default(),
            download_status: Default::default(),
            resource_readiness: Default::default(),
            color_workbench_font: Default::default(),
            plugin_board_view: Default::default(),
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
        // Контекстные и главное меню обрабатывают Escape и навигацию сами.
        if model.menu.is_some() || eframe::egui::Popup::is_any_open(context) {
            return;
        }
        let editor_escape = editor::find::takes_escape(context, &model.editor)
            || editor::surface::takes_escape(context, &model.editor);
        let bindings = keymap::active(context);
        let held = context.data(|data| {
            data.get_temp::<SwitcherHold>(switcher_hold_id())
                .unwrap_or(SwitcherHold::Ctrl)
        });
        let mut switcher_hold = None;
        context.input_mut(|input| {
            let mods = input.modifiers;
            if model.switcher.is_some() {
                if input.consume_key(mods, KeyboardKey::Escape) {
                    actions.push(Action::Escape);
                } else if held.released(mods) || input.consume_key(mods, KeyboardKey::Enter) {
                    actions.push(Action::ConfirmSwitcher);
                } else {
                    for (id, movement) in [
                        (ActionId::SwitcherPrevious, SwitchMovement::Previous),
                        (ActionId::SwitcherNext, SwitchMovement::Next),
                    ] {
                        if bindings.consume(id, input) {
                            actions.push(Action::MoveSwitcher(movement));
                        }
                    }
                    for (key, movement) in [
                        (KeyboardKey::ArrowUp, SwitchMovement::Up),
                        (KeyboardKey::ArrowDown, SwitchMovement::Down),
                        (KeyboardKey::ArrowLeft, SwitchMovement::Left),
                        (KeyboardKey::ArrowRight, SwitchMovement::Right),
                    ] {
                        if input.consume_key(mods, key) {
                            actions.push(Action::MoveSwitcher(movement));
                        }
                    }
                }
                return;
            }

            if bindings.consume(ActionId::ToggleProject, input) {
                actions.push(Action::ActivatePanel(PanelId::Project));
            }

            if self.presentation.console_focus() {
                if bindings.consume(ActionId::ToggleTerminal, input) {
                    actions.push(Action::ActivatePanel(PanelId::Terminal));
                }
                return;
            }

            if model.focus == FocusTarget::Editor
                && model.menu.is_none()
                && let Some(document) = &model.editor.document
                && document.nbt_edit.is_some()
                && bindings.consume_once(ActionId::SaveNbt, input)
            {
                actions.push(Action::SaveNbt(document.id));
            }

            for (id, action) in [
                (ActionId::ToggleAllPanels, Action::ToggleAllPanels),
                (ActionId::HideActivePanel, Action::HideActivePanel),
                (
                    ActionId::ToggleTerminal,
                    Action::ActivatePanel(PanelId::Terminal),
                ),
                (ActionId::CloseContent, Action::CloseFocusedContent),
                (ActionId::PreviousFile, Action::PreviousFile),
                (ActionId::NextFile, Action::NextFile),
            ] {
                if bindings.consume(id, input) {
                    actions.push(action);
                }
            }
            for (id, direction) in [
                (ActionId::SwitcherPrevious, false),
                (ActionId::SwitcherNext, true),
            ] {
                if let Some(modifiers) = bindings.consume_modifiers(id, input) {
                    switcher_hold = Some(SwitcherHold::from_modifiers(modifiers));
                    actions.push(Action::ShowSwitcher(direction));
                    break;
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
                    collect_tree_selection_keys(input, scope, actions, &bindings);
                }
            }
        });
        if let Some(hold) = switcher_hold {
            context.data_mut(|data| data.insert_temp(switcher_hold_id(), hold));
        }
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
                self.color_preview.download(context, version);
                if self.presentation.resource_readiness_open() {
                    self.color_preview.progress.hide();
                }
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
        // Отмена старого аудио выполняется сразу после переключения панели
        // или сборки, ещё до следующей публикации результатов worker.
        self.presentation.sync_resources_scope();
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
        // Обе независимые очереди могут завершиться до одного кадра.
        // Обрабатываем все готовые события, не теряя пробуждение worker.
        while let Some(event) = self.project_io.take_java_catalog_completed(&self.io_host) {
            let effect = self.presentation.complete_java_catalog_event(event);
            self.apply_effect(context, effect);
        }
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
        let now = Instant::now();
        self.presentation.sync_plugin_board(now);
        if let Some(result) = self.project_io.take_plugin_board_completed() {
            self.presentation.complete_plugin_board(result);
            context.request_repaint();
        }
        if !self.project_io.plugin_board_pending()
            && let Some(request) = self.presentation.take_plugin_board_request()
        {
            self.project_io.submit_plugin_board(&self.io_host, request);
            context.request_repaint();
        }
        if let Some(delay) = self.presentation.plugin_board_deadline(now) {
            context.request_repaint_after(delay);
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
            && !self
                .presentation
                .storage_clearing(crate::presentation::CacheKind::LogDurations)
            && let Some(request) = self.presentation.take_log_request()
        {
            self.project_io.submit_log(&self.io_host, request);
        }
        if let Some(delay) = self.presentation.logs_search_deadline() {
            context.request_repaint_after(delay);
        }
    }

    fn poll_storage(&mut self, context: &Context) {
        use crate::presentation::{CacheKind, StorageKinds, StorageOutcome, StorageWork};
        use msstudio_projects::cache_storage::CacheStorageError;
        self.presentation.sync_storage_page();
        let mut busy = StorageKinds::default();
        if self.resources_runtime.storage_busy() {
            busy.insert(CacheKind::MinecraftSounds);
            busy.insert(CacheKind::MinecraftMetadata);
        }
        if self.color_preview.storage_busy() {
            busy.insert(CacheKind::MinecraftFonts);
        }
        if self.project_io.java_catalog_pending() {
            busy.insert(CacheKind::JavaCatalog);
        }
        if self.project_io.logs_pending() {
            busy.insert(CacheKind::LogDurations);
        }
        self.presentation.set_storage_busy(busy);
        if let Some((operation, outcome)) = self.project_io.take_storage_completed() {
            let affected = self.presentation.complete_storage(operation, outcome);
            if affected.contains(CacheKind::MinecraftFonts) {
                self.color_preview.storage_cleared();
            }
            context.request_repaint();
        }
        if !self.project_io.storage_pending()
            && let Some(request) = self.presentation.take_storage_request()
        {
            if matches!(&request.work, StorageWork::Clear(_)) && request.kinds.intersects(busy) {
                self.presentation.complete_storage(
                    request.operation,
                    StorageOutcome::Rejected(CacheStorageError::Busy),
                );
                context.request_repaint();
            } else {
                self.project_io.submit_storage(&self.io_host, request);
            }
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
                    self.last_saved_session = Some(std::sync::Arc::new(state.clone()));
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

    fn poll_extension_packages(&mut self, context: &Context) {
        use msstudio_app::extension_io::ExtensionOutcome;
        if let Some(result) = self.extension_io.take() {
            self.presentation.complete_extension_package(result);
            context.request_repaint();
        }
        if let Some(request) = self.presentation.take_extension_package_request() {
            let submitted = !self.session_load_failed
                && self
                    .session_io
                    .as_ref()
                    .and_then(SessionIo::repository)
                    .is_some_and(|repository| {
                        self.extension_io.submit(
                            repository,
                            request,
                            crate::directory_picker::choose_language_package,
                            self.localization.text(Key::SettingsExtensionsPickerTitle),
                            self.localization.text(Key::SettingsExtensionsPickerFilter),
                            self.io_host.wake.clone(),
                        )
                    });
            if !submitted {
                self.presentation
                    .complete_extension_package(ExtensionOutcome::Failed(
                        Key::SettingsExtensionsPackageIo,
                    ));
                context.request_repaint();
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
        if self.last_saved_session.as_deref() != Some(&state) {
            let state = std::sync::Arc::new(state);
            if io.save_latest(std::sync::Arc::clone(&state)) {
                self.last_saved_session = Some(state);
            } else {
                self.presentation.session_notice(Key::SessionSaveError);
            }
        }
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
            self.resources_runtime.sync(context, &mut self.presentation);
            self.poll_storage(context);
            if self
                .project_io
                .poll_hocon_graph(&self.io_host, &mut self.presentation)
            {
                context.request_repaint();
            }
            if self
                .project_io
                .poll_language_provider(&self.io_host, &mut self.presentation)
            {
                context.request_repaint();
            }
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
            self.workbench_with_resources(ui);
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
mod tests;
mod workbench;
