//! Тонкое нативное представление VT-сетки и владение вводом одной панели.
use super::{
    modal_action::{self, Fields},
    widgets::color,
};
use crate::{
    localization::{Key, Localization},
    presentation::TerminalModel,
    theme::{Palette, metrics},
};
use eframe::egui::{
    self, Color32, Context, Event, FontId, Key as KeyboardKey, Modifiers, PointerButton, Pos2,
    Rect, Sense, Stroke, Ui, pos2, vec2,
};
use msstudio::{
    projects::{ProjectError, ProjectRepository, RootBinding, ServerLaunch},
    terminal::{
        CellPosition, Directory, Failure, Flags, Input, Mode, Program, RGB, Screen, ServerMetrics,
        Session, SessionGroup, Sessions, Shape, Size, Status, Tab, TabId,
    },
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
mod input;
mod links;
mod nerd_font;
mod scrollbar;
mod selection_scroll;
mod servers;
mod tabs;
pub(super) use servers::RunSlot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Request {
    NewTab,
    Select(TabId),
    Close(TabId),
    Copy(TabId),
    Paste(TabId),
    OpenLink(TabId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Close {
    Session(TabId),
    ForceServer(TabId),
    Window,
}

pub(super) enum Poll {
    None,
    Hide { shell: bool, server: bool },
    CloseWindow,
}

struct TerminalTab {
    session: Session,
    server: Option<ServerLaunch>,
    notice: Cell<Option<Key>>,
    failure_reported: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Grid {
    rect: Rect,
    cell: egui::Vec2,
    cols: usize,
    rows: usize,
}
impl Grid {
    fn point(self, pos: Pos2) -> CellPosition {
        let x = ((pos.x - self.rect.left()) / self.cell.x).clamp(0., self.cols as f32 - 0.001);
        let y = ((pos.y - self.rect.top()) / self.cell.y).clamp(0., self.rows as f32 - 0.001);
        CellPosition {
            row: y as usize,
            column: x as usize,
            right_half: x.fract() >= 0.5,
        }
    }
}
#[derive(Default)]
struct KeyState {
    modifiers: Modifiers,
    v_sent: bool,
    blocked: bool,
    chord: bool,
    focus_reported: bool,
    ime_started: bool,
    preedit: String,
}
#[derive(Clone, Copy)]
struct MouseDrag {
    button: PointerButton,
    report: bool,
    mode: Mode,
    last: CellPosition,
    selection: Option<selection_scroll::Gesture>,
}
#[derive(Default)]
pub(super) struct Pane {
    #[cfg(test)]
    pub(super) lab_metrics: Option<ServerMetrics>,
    sessions: Sessions<TerminalTab>,
    group: SessionGroup,
    restart: msstudio_app::server_lifecycle::ServerLifecycle,
    panel_visible: Cell<bool>,
    screen: RefCell<Option<Screen>>,
    nerd_font: nerd_font::NerdFont,
    grid: Cell<Option<Grid>>,
    size: Cell<Size>,
    request: Cell<Option<Request>>,
    shell_notice: Cell<Option<Key>>,
    server_notice: Cell<Option<Key>>,
    keys: RefCell<KeyState>,
    drag: Cell<Option<MouseDrag>>,
    links: RefCell<links::Gesture>,
    scrollbar: RefCell<scrollbar::State>,
    pub confirm: Option<Close>,
    pub closing_window: bool,
    clipboard: Rc<super::clipboard::Reader>,
}
impl Pane {
    pub fn with_clipboard(clipboard: Rc<super::clipboard::Reader>) -> Self {
        Self {
            clipboard,
            ..Self::default()
        }
    }

    pub fn group(&self) -> SessionGroup {
        self.group
    }

    pub fn has_session(&self, group: SessionGroup) -> bool {
        !self.sessions.is_empty_group(group)
    }

    fn session(&self) -> Option<&Session> {
        self.sessions
            .active(self.group)
            .map(|tab| &tab.value.session)
    }

    pub fn metrics(&self) -> Option<ServerMetrics> {
        if self.group != SessionGroup::Server || !self.panel_visible.get() {
            return None;
        }
        #[cfg(test)]
        if self.lab_metrics.is_some() {
            return self.lab_metrics;
        }
        let tab = self.sessions.active(SessionGroup::Server)?;
        (!tab.retiring && tab.value.session.status().live())
            .then(|| tab.value.session.metrics())
            .flatten()
    }

    fn active_running(&self) -> bool {
        self.session()
            .is_some_and(|session| session.status().accepts_input())
    }

    fn active_live(&self) -> bool {
        self.session()
            .is_some_and(|session| session.status().live())
    }

    pub fn requires_window_close(&self) -> bool {
        self.closing_window
            || self.confirm.is_some()
            || self.sessions.tabs().iter().any(|tab| {
                tab.retiring
                    || tab.value.session.status().live()
                    || !tab.value.session.worker_done()
            })
    }

    /// Переключение видимой панели не меняет выбранные вкладки групп.
    /// Старый владелец освобождает Focus/IME/мышь до любой смены группы.
    pub fn show_group(&mut self, context: &Context, group: Option<SessionGroup>) {
        let visible = group.is_some();
        let group = group.unwrap_or(self.group);
        if self.group != group || self.panel_visible.get() != visible {
            self.release_input(context);
            self.group = group;
            self.panel_visible.set(visible);
            context.request_repaint();
        }
        self.sync_visibility();
    }

    fn sync_visibility(&self) {
        let active = self
            .panel_visible
            .get()
            .then(|| self.sessions.active_id(self.group))
            .flatten();
        // Сперва выключаем всех старых владельцев, затем включаем только
        // выбранную видимую вкладку. Метрики shell и скрытых серверов не нужны.
        for tab in self.sessions.tabs() {
            if Some(tab.id) != active || tab.retiring {
                tab.value.session.set_metrics_enabled(false);
                tab.value.session.visible(false);
            }
        }
        if let Some(tab) = active
            .and_then(|id| self.sessions.get(id))
            .filter(|tab| !tab.retiring)
        {
            let session = &tab.value.session;
            session.visible(true);
            session
                .set_metrics_enabled(tab.group == SessionGroup::Server && session.status().live());
        }
    }

    fn cancel_local_drag(&self) {
        if let Some(drag) = self.drag.get().filter(|drag| !drag.report) {
            if let Some(gesture) = drag.selection.filter(|gesture| gesture.outside())
                && let Some(tab) = self.sessions.get(gesture.tab())
            {
                tab.value.session.cancel_selection_advance();
            }
            self.drag.set(None);
        }
    }

    fn release_input(&mut self, ctx: &Context) {
        // Release old TUI focus/captured mouse before the active id changes.
        self.keyboard(ctx, false, true);
        let mods = ctx.input(|i| i.modifiers);
        self.keys.get_mut().reset(mods);
        self.drag.set(None);
        self.links.get_mut().clear();
        self.scrollbar.get_mut().cancel();
        self.screen.get_mut().take();
        self.grid.set(None);
        self.request.set(None);
        ctx.output_mut(|out| {
            if let Some(ime) = &mut out.ime {
                ime.should_interrupt_composition = true;
            }
        });
    }

    fn group_notice(&self, group: SessionGroup) -> &Cell<Option<Key>> {
        match group {
            SessionGroup::Shell => &self.shell_notice,
            SessionGroup::Server => &self.server_notice,
        }
    }

    fn set_group_notice(&self, group: SessionGroup, notice: Key) {
        if let Some(tab) = self.sessions.active(group) {
            tab.value.notice.set(Some(notice));
        } else {
            self.group_notice(group).set(Some(notice));
        }
    }

    fn set_notice(&self, notice: Key) {
        self.set_group_notice(self.group, notice);
    }

    pub fn start(
        &mut self,
        context: &Context,
        directory: Directory,
        repository: Result<ProjectRepository, ProjectError>,
        palette: &Palette,
    ) -> bool {
        self.start_program(
            context,
            Program::Shell(directory),
            repository,
            palette,
            None,
        )
    }

    fn start_program(
        &mut self,
        context: &Context,
        program: Program,
        repository: Result<ProjectRepository, ProjectError>,
        palette: &Palette,
        replace: Option<TabId>,
    ) -> bool {
        if self.closing_window || self.confirm.is_some() {
            return false;
        }
        let group = match &program {
            Program::Shell(_) => SessionGroup::Shell,
            Program::Server(_) => SessionGroup::Server,
        };
        if replace.is_none() && !self.sessions.can_open() {
            self.set_group_notice(group, Key::TerminalSessionLimit);
            context.request_repaint();
            return false;
        }
        if replace.is_some_and(|id| {
            self.sessions
                .get(id)
                .is_none_or(|tab| tab.retiring || tab.group != group)
        }) {
            return false;
        }
        if group == self.group {
            self.release_input(context);
        }
        let wake = context.clone();
        let size = self.size.get();
        let colors = palette.terminal;
        let create = || TerminalTab {
            server: match &program {
                Program::Server(target) => Some(target.clone()),
                Program::Shell(_) => None,
            },
            session: Session::start(program, repository, size, colors, move || {
                wake.request_repaint()
            }),
            notice: Cell::new(None),
            failure_reported: false,
        };
        let created = match replace {
            Some(id) => self.sessions.replace(id, create),
            None => self.sessions.open(group, create),
        };
        if created.is_some() {
            self.group_notice(group).set(None);
            self.sync_visibility();
            context.request_repaint();
        }
        created.is_some()
    }

    pub fn select_tab(&mut self, context: &Context, id: TabId) -> bool {
        if self.closing_window || self.confirm.is_some() {
            return false;
        }
        let Some(group) = self
            .sessions
            .get(id)
            .filter(|tab| !tab.retiring)
            .map(|tab| tab.group)
        else {
            return false;
        };
        if self.sessions.active_id(group) != Some(id) {
            if group == self.group {
                self.release_input(context);
            }
            self.sessions.select(id);
            self.sync_visibility();
            context.request_repaint();
        }
        true
    }

    pub fn changes_owner(&self) -> bool {
        matches!(
            self.request.get(),
            Some(Request::NewTab | Request::Select(_) | Request::Close(_))
        )
    }

    pub fn blocks_editor_input(&self) -> bool {
        match self.request.get() {
            Some(Request::NewTab | Request::Select(_)) => true,
            Some(Request::Close(id)) => self
                .sessions
                .get(id)
                .is_some_and(|tab| tab.value.session.status().live()),
            _ => false,
        }
    }

    pub fn take_request(&self) -> Option<Request> {
        self.request.take()
    }

    pub fn poll(&mut self, ctx: &Context, mut report_failure: impl FnMut(Key)) -> Poll {
        let had_shell = !self.sessions.is_empty_group(SessionGroup::Shell);
        let had_server = !self.sessions.is_empty_group(SessionGroup::Server);
        let removed = self.sessions.poll(|tab| {
            if tab.session.take_overflow() {
                tab.notice.set(Some(Key::TerminalInputLimit));
            }
            if tab.session.take_output_unavailable() {
                tab.notice.set(Some(Key::TerminalServerConsoleLost));
            }
            let done = tab.session.finished();
            if !tab.failure_reported
                && let Status::Failed(failure) = tab.session.status()
            {
                tab.failure_reported = true;
                // Отделяем ошибку IDE от кода завершения процесса и его вывода.
                if !matches!(failure, Failure::Platform | Failure::OutputLimit) {
                    report_failure(Self::failure_label(failure));
                }
            }
            if done && matches!(tab.notice.get(), Some(Key::TerminalServerConsoleLost)) {
                tab.notice.set(None);
            }
            done
        });
        self.sync_visibility();
        if self.closing_window && self.sessions.is_empty() {
            self.closing_window = false;
            return Poll::CloseWindow;
        }
        if removed {
            ctx.request_repaint();
            let shell = had_shell && self.sessions.is_empty_group(SessionGroup::Shell);
            let server = had_server && self.sessions.is_empty_group(SessionGroup::Server);
            if shell || server {
                return Poll::Hide { shell, server };
            }
        }
        // A worker can signal final status just before returning, so only
        // explicit retirement needs a short repaint until JoinHandle is ready.
        if self.sessions.retiring()
            || self.sessions.tabs().iter().any(|tab| {
                tab.value.server.is_some()
                    && !tab.value.session.status().live()
                    && !tab.value.session.worker_done()
            })
        {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        Poll::None
    }

    pub fn request_close(&mut self, id: TabId, ctx: &Context) {
        if self.cancel_restart_of(id) {
            ctx.request_repaint();
        }
        if self.confirm.is_some() || self.closing_window {
            return;
        }
        let Some(tab) = self.sessions.get(id).filter(|tab| !tab.retiring) else {
            return;
        };
        let status = tab.value.session.status();
        if tab.value.server.is_some() && matches!(status, Status::Starting | Status::Stopping) {
            self.select_tab(ctx, id);
        } else if status.live() {
            self.confirm_close(Close::Session(id), ctx);
        } else {
            self.stop(Close::Session(id), ctx);
        }
    }

    pub fn confirm_close(&mut self, close: Close, ctx: &Context) {
        if close == Close::Window {
            self.cancel_restart();
        }
        if self.confirm.is_some() || self.closing_window {
            return;
        }
        // A naturally exited worker may still be returning. Wait without a
        // needless confirmation in that case, but confirm any live process.
        if close == Close::Window
            && !self
                .sessions
                .tabs()
                .iter()
                .any(|tab| tab.value.session.status().live())
        {
            self.stop(close, ctx);
        } else {
            self.keyboard(ctx, false, true);
            self.confirm = Some(close);
            ctx.request_repaint();
        }
    }

    fn stop(&mut self, close: Close, ctx: &Context) {
        match close {
            Close::Session(id) => {
                if self.sessions.get(id).is_none_or(|tab| tab.retiring) {
                    return;
                }
                if self.sessions.get(id).is_some_and(|tab| {
                    tab.value.server.is_some() && tab.value.session.status().live()
                }) {
                    // Закрытие живой вкладки сервера предлагает Stop, но
                    // оставляет консоль и вывод до фактического завершения.
                    self.select_tab(ctx, id);
                    self.stop_server(ctx, id);
                    return;
                }
                if self.sessions.active_id(self.group) == Some(id) {
                    self.release_input(ctx);
                }
                self.sessions.get(id).unwrap().value.session.stop();
                self.sessions.retire(id);
            }
            Close::ForceServer(id) => {
                // Повторно подтверждённое завершение точной собственной JVM;
                // предыдущий вывод и вкладка остаются после reap.
                if let Some(tab) = self
                    .sessions
                    .get(id)
                    .filter(|tab| !tab.retiring && tab.group == SessionGroup::Server)
                {
                    tab.value.session.force_stop();
                }
            }
            Close::Window => {
                self.release_input(ctx);
                for tab in self.sessions.tabs() {
                    tab.value.session.stop();
                }
                self.sessions.retire_all();
                self.closing_window = true;
            }
        }
        self.sync_visibility();
        ctx.request_repaint();
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    pub fn shutdown(&mut self) {
        self.cancel_restart();
        // All owned children are signaled before dropping any. Normal close
        // already waited asynchronously; teardown is only the existing fallback.
        for tab in self.sessions.tabs() {
            tab.value.session.set_metrics_enabled(false);
            tab.value.session.visible(false);
            tab.value.session.stop();
        }
        self.sessions = Sessions::default();
    }

    pub fn modal(&mut self, ui: &mut Ui, localization: Localization) {
        if self.closing_window {
            egui::Modal::new(egui::Id::unique("terminal-closing"))
                .frame(egui::Frame::popup(ui.style()).inner_margin(16))
                .show(ui.ctx(), |ui| {
                    modal_action::dialog_style(ui);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(localization.text(Key::TerminalClosing));
                    });
                });
            return;
        }
        let Some(close) = self.confirm else {
            return;
        };
        let id = egui::Id::unique("terminal-close");
        let stage = match close {
            Close::Window => id.with("window"),
            Close::Session(tab) => id.with(("session", tab)),
            Close::ForceServer(tab) => id.with(("force-server", tab)),
        };
        let mut cancel = false;
        let mut accepted = false;
        let response = modal_action::show(
            egui::Modal::new(id).frame(egui::Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            Some(stage),
            Fields::Preserve,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(240., 400.));
                modal_action::dialog_style(ui);
                let server_tab = match close {
                    Close::Session(id) | Close::ForceServer(id) => self
                        .sessions
                        .get(id)
                        .filter(|tab| tab.value.server.is_some()),
                    Close::Window => None,
                };
                let prompt = match (close, server_tab) {
                    (Close::Window, _) => localization.text(Key::TerminalConfirmWindow).to_owned(),
                    (Close::ForceServer(_), tab) => {
                        localization.text(Key::TerminalConfirmForceServer).replace(
                            "{tab}",
                            &tab.map_or_else(String::new, |tab| Self::tab_name(localization, tab)),
                        )
                    }
                    (_, Some(tab)) => localization
                        .text(Key::TerminalConfirmStopServer)
                        .replace("{tab}", &Self::tab_name(localization, tab)),
                    (Close::Session(id), None) => {
                        self.sessions.get(id).map_or_else(String::new, |tab| {
                            localization
                                .text(Key::TerminalConfirm)
                                .replace("{tab}", &Self::tab_name(localization, tab))
                        })
                    }
                };
                let (title, close_label) = match (close, server_tab.is_some()) {
                    (Close::Window, _) => {
                        (Key::TerminalConfirmWindowTitle, Key::TerminalCloseWindow)
                    }
                    (Close::ForceServer(_), _) => {
                        (Key::TerminalForceStopServer, Key::TerminalForceStopServer)
                    }
                    (_, true) => (Key::TerminalConfirmServerTitle, Key::ToolbarStop),
                    _ => (Key::TerminalConfirmTitle, Key::TerminalClose),
                };
                modal_action::title(ui, localization.text(title));
                // Warning, not an ordinary successful operation: show the
                // consequence separately from the heading and use a danger action.
                ui.label(prompt);
                modal_action::footer(ui, |ui| {
                    cancel =
                        primary.secondary_button(ui, localization.text(Key::TerminalCancel), true);
                    accepted = primary.destructive_button(
                        ui,
                        localization.text(close_label),
                        match close {
                            Close::Window => true,
                            Close::Session(tab) => self.sessions.get(tab).is_some(),
                            Close::ForceServer(tab) => self.sessions.get(tab).is_some_and(|tab| {
                                !tab.retiring
                                    && tab.group == SessionGroup::Server
                                    && matches!(tab.value.session.status(), Status::Stopping)
                            }),
                        },
                    );
                });
            },
        );
        if response.should_close() || cancel {
            self.confirm = None;
        } else if accepted {
            self.confirm = None;
            self.stop(close, ui.ctx());
        }
    }

    fn tab_name(l: Localization, tab: &Tab<TerminalTab>) -> String {
        tab.value.server.as_ref().map_or_else(
            || {
                l.text(Key::TerminalTab)
                    .replace("{id}", &tab.id.number().to_string())
            },
            |server| server.name().to_string(),
        )
    }

    fn tab_status(tab: &Tab<TerminalTab>, l: Localization) -> String {
        if tab.retiring {
            return l.text(Key::TerminalClosing).into();
        }
        Self::tab_status_with(tab, tab.value.session.status(), l)
    }

    fn tab_status_with(tab: &Tab<TerminalTab>, status: Status, l: Localization) -> String {
        let retry =
            tab.value.server.is_some() && matches!(status, Status::Exited(Some(code)) if code != 0);
        let mut label = Self::status_label(status, l);
        if retry {
            label.push_str(" · ");
            label.push_str(l.text(Key::ServerPreflightRunAgainHint));
        }
        label
    }

    fn status_label(status: Status, l: Localization) -> String {
        match status {
            Status::Starting => l.text(Key::TerminalStarting).into(),
            Status::Closing => l.text(Key::TerminalClosing).into(),
            Status::Stopping => l.text(Key::TerminalServerStopping).into(),
            Status::Running { shell, directory } => format!(
                "{} · {}",
                std::path::Path::new(shell.as_ref())
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy(),
                crate::presentation::display_native_path(&directory)
            ),
            Status::Exited(code) => l.text(Key::TerminalExited).replace(
                "{code}",
                &code.map_or_else(|| "—".into(), |c| c.to_string()),
            ),
            Status::Failed(failure) => l.text(Self::failure_label(failure)).into(),
        }
    }

    fn failure_label(failure: Failure) -> Key {
        match failure {
            Failure::Directory => Key::TerminalDirectoryError,
            Failure::Shell => Key::TerminalShellError,
            Failure::Java => Key::TerminalJavaError,
            Failure::ServerJar => Key::TerminalServerJarError,
            Failure::ServerSettings => Key::RunSettingsChanged,
            Failure::Pty => Key::TerminalPtyError,
            Failure::Platform => Key::TerminalUnsupported,
            Failure::Worker => Key::TerminalWorkerError,
            Failure::OutputLimit => Key::TerminalOutputLimit,
        }
    }

    fn header_status(&self, l: Localization) -> Option<String> {
        // Без активной вкладки и обычная подсказка, и уведомление уже
        // отображаются целиком в теле: в заголовке их не дублируем.
        let tab = self.sessions.active(self.group)?;
        if let Some(notice) = tab.value.notice.get() {
            return Some(l.text(notice).to_owned());
        }
        // Один снимок: при Starting → Running не возвращаем путь оболочки.
        let status = tab.value.session.status();
        if matches!(status, Status::Running { .. }) {
            None
        } else {
            Some(Self::tab_status_with(tab, status, l))
        }
    }

    pub(super) fn header_caption_width(&self, width: f32) -> f32 {
        tabs::caption_width(width, self.group)
    }

    fn status_text(&self, l: Localization) -> String {
        if let Some(tab) = self.sessions.active(self.group) {
            tab.value
                .notice
                .get()
                .map(|key| l.text(key).to_owned())
                .unwrap_or_else(|| Self::tab_status(tab, l))
        } else if self.sessions.retiring_group(self.group) {
            l.text(Key::TerminalClosing).into()
        } else {
            self.group_notice(self.group)
                .get()
                .map(|key| l.text(key).to_owned())
                .unwrap_or_else(|| {
                    l.text(match self.group {
                        SessionGroup::Shell => Key::TerminalIdle,
                        SessionGroup::Server => Key::ServerConsoleIdle,
                    })
                    .into()
                })
        }
    }

    pub fn header(
        &self,
        ui: &mut Ui,
        rect: Rect,
        active: bool,
        localization: Localization,
        palette: &Palette,
    ) {
        tabs::draw(self, ui, rect, active, localization, palette);
    }

    pub fn draw(
        &self,
        ui: &mut Ui,
        body: Rect,
        model: &TerminalModel,
        localization: Localization,
        palette: &Palette,
        actions: &mut Vec<crate::presentation::Action>,
    ) {
        let owner = model.input_owner && !self.changes_owner();
        let track = scrollbar::track(body);
        // Стабильный gutter: появление истории не меняет размеры PTY и не
        // запускает reflow. Ни текстовые ячейки, ни их hit-test не лежат под ним.
        let body = body.shrink(5.).with_max_x(track.left());
        if !body.is_positive() {
            self.cancel_local_drag();
            self.grid.set(None);
            self.scrollbar.borrow_mut().cancel();
            return;
        }
        let font = FontId::monospace(metrics::BODY_SIZE);
        let width = ui
            .painter()
            .layout_no_wrap("M".into(), font.clone(), Color32::WHITE)
            .size()
            .x
            .max(1.);
        let cell = vec2(width, metrics::TERMINAL_LINE_HEIGHT);
        let size = Size::new(
            (body.width() / cell.x).floor() as u16,
            (body.height() / cell.y).floor() as u16,
            (cell.x * ui.pixels_per_point()).round() as u16,
            (cell.y * ui.pixels_per_point()).round() as u16,
        );
        let grid = Grid {
            rect: Rect::from_min_size(
                body.min,
                vec2(
                    f32::from(size.columns) * cell.x,
                    f32::from(size.rows) * cell.y,
                ),
            )
            .intersect(body),
            cell,
            cols: size.columns as usize,
            rows: size.rows as usize,
        };
        self.size.set(size);
        self.grid.set(Some(grid));
        let response = ui.interact(
            body,
            ui.make_persistent_id(("terminal-screen", self.sessions.active_id(self.group))),
            Sense::click_and_drag(),
        );
        if ui.is_enabled()
            && !model.active
            && (response.clicked() || response.is_pointer_button_down_on())
        {
            actions.push(model.focus_action);
        }
        let Some(session) = self.session() else {
            self.cancel_local_drag();
            self.scrollbar.borrow_mut().cancel();
            let painter = ui.painter().with_clip_rect(body);
            let foreground = color(palette.muted);
            let galley = painter.layout(
                self.status_text(localization),
                font,
                foreground,
                body.width(),
            );
            painter.galley(body.left_top(), galley, foreground);
            return;
        };
        if ui.is_enabled() && self.active_live() {
            session.resize(size);
        }
        let mut cache = self.screen.borrow_mut();
        if ui.is_enabled() || cache.is_none() {
            if let Some(screen) = session.screen(cache.is_none()) {
                self.nerd_font.request_if_needed(ui.ctx(), &screen);
                *cache = Some(screen);
            }
            if session.dirty() && ui.is_enabled() && self.active_live() {
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
        }
        let Some(screen) = cache.as_ref() else {
            self.cancel_local_drag();
            self.scrollbar.borrow_mut().cancel();
            return;
        };
        // An inactive tab may have exited at its previous dimensions. Keep
        // its exact screen/history navigable in the clipped view; no UI reflow
        // and no resize RPC to an already stopped worker.
        let grid = if !self.active_live() {
            Grid {
                rect: Rect::from_min_size(
                    body.min,
                    vec2(screen.columns as f32 * cell.x, screen.rows as f32 * cell.y),
                )
                .intersect(body),
                cols: screen.columns,
                rows: screen.rows,
                cell,
            }
        } else {
            grid
        };
        self.grid.set(Some(grid));
        let painter = ui.painter().with_clip_rect(body);
        painter.rect_filled(body, 0., rgb(screen.background));
        // Fixed terminal cells: background runs and same-style ASCII glyph runs.
        let links_enabled = !screen.mode.contains(Mode::ALT_SCREEN)
            && (!self.active_running() || !screen.mode.intersects(Mode::MOUSE_MODE));
        let hovered_link = (links_enabled
            && ui.is_enabled()
            && ui.ctx().input(|i| i.focused)
            && !egui::Popup::is_any_open(ui.ctx())
            && response.contains_pointer()
            && screen.columns == grid.cols
            && screen.rows == grid.rows)
            .then(|| ui.input(|i| i.pointer.hover_pos()))
            .flatten()
            .and_then(|pos| links::hit(screen, grid, pos));
        let nerd = self.nerd_font.font(ui.ctx(), metrics::BODY_SIZE);
        paint_screen(
            &painter,
            grid,
            screen,
            nerd.as_ref(),
            CaretPaint::for_status(&session.status(), model.active),
            (links_enabled, hovered_link),
            color(palette.editor.link),
        );
        if let Some(link) = hovered_link {
            if ui.input(|i| pure_ctrl(i.modifiers)) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if link.osc {
                response.clone().on_hover_text(&link.address);
            }
        }
        // Failure before any terminal output is visible even in a narrow
        // header filled with four tabs. Existing output stays intact.
        if matches!(session.status(), Status::Failed(_))
            && screen
                .cells
                .iter()
                .all(|cell| cell.character == ' ' && cell.combining.is_empty())
        {
            let galley = painter.layout(
                self.status_text(localization),
                FontId::proportional(metrics::BODY_SIZE),
                color(palette.warning),
                (body.width() - 12.).max(1.),
            );
            painter.galley(body.min + vec2(6., 6.), galley, color(palette.warning));
        }
        if ui.is_enabled()
            && owner
            && self.active_running()
            && ui.ctx().input(|i| i.focused)
            && !egui::Popup::is_any_open(ui.ctx())
            && let Some(cursor) = screen.cursor
        {
            let cursor_rect = Rect::from_min_size(
                grid.rect.min
                    + vec2(
                        cursor.column as f32 * grid.cell.x,
                        cursor.row as f32 * grid.cell.y,
                    ),
                grid.cell,
            )
            .intersect(body);
            let global = ui
                .ctx()
                .layer_transform_to_global(ui.layer_id())
                .unwrap_or_default();
            ui.output_mut(|out| {
                out.ime = Some(egui::output::IMEOutput {
                    purpose: egui::IMEPurpose::Terminal,
                    rect: global * body,
                    cursor_rect: global * cursor_rect,
                    should_interrupt_composition: false,
                })
            });
            let keys = self.keys.borrow();
            if !keys.preedit.is_empty() {
                let galley = painter.layout_no_wrap(
                    keys.preedit.clone(),
                    FontId::monospace(metrics::BODY_SIZE),
                    rgb(palette.terminal.foreground),
                );
                let rect = Rect::from_min_size(cursor_rect.min, galley.size());
                painter.rect_filled(rect, 0., color(palette.alternate));
                painter.galley(rect.min, galley, rgb(palette.terminal.foreground));
                painter.hline(
                    rect.x_range(),
                    rect.bottom() - 1.,
                    Stroke::new(1., rgb(palette.terminal.foreground)),
                );
            }
        }
        // Область scrollbar не принадлежит response сетки. Старый захват
        // выделения/SGR сохраняет право на release, новый захват полосы не
        // передаёт события в терминальную мышь даже при выходе за её границы.
        ui.painter().rect_filled(track, 0., rgb(screen.background));
        let scrollbar_view = scrollbar::View {
            track,
            tab: self.sessions.active_id(self.group).expect("active session"),
            screen,
            palette,
            interactive: ui.is_enabled()
                && !self.changes_owner()
                && ui.ctx().input(|i| i.focused)
                && !egui::Popup::is_any_open(ui.ctx())
                && self.drag.get().is_none(),
            active: model.input_owner,
            cell_height: grid.cell.y,
        };
        let scrollbar_claimed = self
            .scrollbar
            .borrow_mut()
            .draw(ui, scrollbar_view, |action| session.scrollback(action));
        if screen.columns != grid.cols || screen.rows != grid.rows {
            self.cancel_local_drag();
        }
        if !scrollbar_claimed
            && ui.is_enabled()
            && owner
            && ui.ctx().input(|i| i.focused)
            && !egui::Popup::is_any_open(ui.ctx())
            && screen.columns == grid.cols
            && screen.rows == grid.rows
        {
            self.pointer(ui, &response, grid, screen);
        } else if (screen.columns != grid.cols || screen.rows != grid.rows)
            && let Some(drag) = self.drag.take().filter(|d| d.report)
            && let Some(button) = input::mouse(drag.button)
            && let Some(data) = input::report(
                drag.mode,
                button,
                drag.last.column,
                drag.last.row,
                Modifiers::NONE,
                true,
                false,
            )
        {
            self.send(data);
        }
        if scrollbar_claimed
            || !ui.is_enabled()
            || !owner
            || screen.columns != grid.cols
            || screen.rows != grid.rows
            || !ui.ctx().input(|i| i.focused)
            || egui::Popup::is_any_open(ui.ctx())
        {
            self.cancel_local_drag();
        }
        if scrollbar_claimed
            || !ui.is_enabled()
            || !owner
            || !links_enabled
            || screen.columns != grid.cols
            || screen.rows != grid.rows
            || !ui.ctx().input(|i| i.focused)
            || egui::Popup::is_any_open(ui.ctx())
        {
            self.links.borrow_mut().clear();
        }
        if !scrollbar_claimed
            && ui.is_enabled()
            && owner
            && (!self.active_running() || !screen.mode.intersects(Mode::MOUSE_MODE))
        {
            response.context_menu(|ui| {
                if ui.button(localization.text(Key::TerminalCopy)).clicked() {
                    self.request
                        .set(self.sessions.active_id(self.group).map(Request::Copy));
                    ui.close();
                }
                if ui
                    .add_enabled(
                        self.active_running(),
                        egui::Button::new(localization.text(Key::TerminalPaste)),
                    )
                    .clicked()
                {
                    self.request
                        .set(self.sessions.active_id(self.group).map(Request::Paste));
                    ui.close();
                }
            });
        }
    }
    fn mode(&self) -> Mode {
        self.screen.borrow().as_ref().map_or(Mode::NONE, |s| s.mode)
    }
    fn send(&self, bytes: Vec<u8>) {
        if let Some(s) = self.session()
            && !s.input(Input::Bytes(bytes))
        {
            self.set_notice(Key::TerminalInputLimit);
        }
    }
    pub fn owns(&self, id: TabId) -> bool {
        self.panel_visible.get() && self.sessions.active_id(self.group) == Some(id)
    }
    pub fn open_link(&self, ctx: &Context, id: TabId) {
        if let Some(address) = self.links.borrow_mut().take(id)
            && self.owns(id)
            && msstudio::links::is_http_link(&address)
        {
            ctx.open_url(egui::OpenUrl::new_tab(address));
        }
    }

    pub fn copy(&self, ctx: &Context) {
        if let Some(session) = self.session() {
            match session.selection() {
                msstudio::terminal::SelectionText::Text(text) => ctx.copy_text(text),
                msstudio::terminal::SelectionText::Busy => {
                    self.set_notice(Key::TerminalSelectionBusy)
                }
                msstudio::terminal::SelectionText::TooLarge => {
                    self.set_notice(Key::TerminalInputLimit)
                }
                _ => {}
            }
        }
    }
    fn paste_text(&self, text: String) {
        if let Some(s) = self.session()
            && !s.input(Input::Paste(text))
        {
            self.set_notice(Key::TerminalInputLimit);
        }
    }
    pub fn paste(&self) {
        if self.active_running() {
            if let Some(text) = self.clipboard.text() {
                self.paste_text(text);
            } else {
                self.set_notice(Key::TerminalNoPaste);
            }
        }
    }
    /// Меню владеет вводом на весь кадр, даже если его уже закрыл Escape.
    /// Открытое при отрисовке меню также учитывается в `keyboard`.
    pub(super) fn keyboard_after_draw(
        &self,
        ctx: &Context,
        owner: bool,
        ambiguous: bool,
        popup_was_open: bool,
    ) {
        self.keyboard(ctx, owner && !popup_was_open, ambiguous);
    }

    /// Call after normal panel actions/hit test were collected, before dispatch.
    /// No terminal data from a same-frame focus change goes to the old owner.
    pub fn keyboard(&self, ctx: &Context, owner: bool, ambiguous: bool) {
        let mode = self.mode();
        let mut state = self.keys.borrow_mut();
        let focused = ctx.input(|i| i.focused) && !egui::Popup::is_any_open(ctx);
        let owned = owner && focused && self.panel_visible.get();
        if !owned || self.changes_owner() {
            self.cancel_local_drag();
        }
        if !owned {
            self.links.borrow_mut().clear();
        }
        if !focused {
            self.scrollbar.borrow_mut().cancel();
        } else if !owner {
            self.scrollbar.borrow_mut().lose_owner();
        }
        let running = self.active_running();
        let report_focus = owned && running && mode.contains(Mode::FOCUS_IN_OUT);
        if report_focus != state.focus_reported {
            if running && mode.contains(Mode::FOCUS_IN_OUT) {
                self.send(if report_focus {
                    b"\x1b[I".to_vec()
                } else {
                    b"\x1b[O".to_vec()
                });
            }
            state.focus_reported = report_focus;
        }
        let release_drag = !owned || self.drag.get().is_some_and(|drag| drag.report && !running);
        if release_drag
            && let Some(drag) = self.drag.take().filter(|d| d.report && running)
            && let Some(button) = input::mouse(drag.button)
            && let Some(bytes) = input::report(
                drag.mode,
                button,
                drag.last.column,
                drag.last.row,
                Modifiers::NONE,
                true,
                false,
            )
        {
            self.send(bytes);
        }
        if !owned || ambiguous {
            if owned && !self.changes_owner() {
                self.tick_selection(ctx, false);
            }
            // Смена владельца блокирует потерянное нажатие V, но неоднозначный
            // клавиатурный пакет не отменяет фактический захват мыши в терминале.
            state.reset(ctx.input(|i| i.modifiers));
            return;
        }
        let intents = ctx.input_mut(|i| reduce_input(&mut state, &mut i.events, i.modifiers, mode));
        if self.group == SessionGroup::Shell && intents.contains(&Intent::NewTab) {
            self.cancel_local_drag();
            state.reset(ctx.input(|i| i.modifiers));
            self.request.set(Some(Request::NewTab));
            return;
        }
        for intent in intents {
            match intent {
                Intent::Bytes(bytes) if running => {
                    if let Some(session) = self.session() {
                        session.bottom();
                    }
                    self.send(bytes);
                }
                Intent::Text(text) if running => self.paste_text(text),
                Intent::Copy => self.copy(ctx),
                Intent::Paste if running => self.paste(),
                _ => {}
            }
        }
        self.tick_selection(ctx, true);
    }

    fn tick_selection(&self, ctx: &Context, allow_step: bool) {
        let Some(mut drag) = self.drag.get() else {
            return;
        };
        let Some(gesture) = &mut drag.selection else {
            return;
        };
        if !self.panel_visible.get() || !ctx.input(|i| i.pointer.primary_down()) {
            self.cancel_local_drag();
            return;
        }
        let cache = self.screen.borrow();
        let Some(screen) = cache.as_ref() else { return };
        let Some(tab) = self
            .sessions
            .active_id(self.group)
            .filter(|id| *id == gesture.tab())
        else {
            self.cancel_local_drag();
            return;
        };
        let tick = gesture.tick(screen, ctx.input(|i| i.time), allow_step);
        if let Some(lines) = tick.lines
            && let Some(tab) = self.sessions.get(tab)
        {
            tab.value.session.advance_selection(lines);
        }
        if let Some(delay) = tick.repaint {
            ctx.request_repaint_after(delay);
        }
        self.drag.set(Some(drag));
    }

    fn pointer(&self, ui: &mut Ui, response: &egui::Response, grid: Grid, screen: &Screen) {
        let Some(session) = self.session() else {
            return;
        };
        let mode = if self.active_running() {
            screen.mode
        } else {
            Mode::NONE
        };
        let events = ui.input(|i| {
            i.events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        Event::PointerButton { .. }
                            | Event::PointerMoved(_)
                            | Event::PointerGone
                            | Event::MouseWheel { .. }
                    )
                })
                .cloned()
                .collect::<Vec<_>>()
        });
        let hovered = response.contains_pointer();
        let id = self
            .sessions
            .active_id(self.group)
            .expect("active terminal");
        if self
            .drag
            .get()
            .and_then(|drag| drag.selection)
            .is_some_and(|gesture| !gesture.belongs(id, grid, response.rect, screen))
        {
            self.cancel_local_drag();
        }
        let now = ui.input(|i| i.time);
        let link_allowed = !mode.intersects(Mode::ALT_SCREEN | Mode::MOUSE_MODE)
            && !screen.mode.contains(Mode::ALT_SCREEN);
        let mut links = self.links.borrow_mut();
        let ambiguous = ui.input(|i| links::ambiguous(&i.raw.events)) || session.dirty();
        links.reconcile(screen, grid, id);
        if ambiguous {
            // Key/IME/focus events can arrive without any pointer event.
            links.cancel_press();
        }
        if !link_allowed {
            links.clear();
        }
        for event in events {
            if link_allowed {
                let can_press = hovered
                    && !ambiguous
                    && self.drag.get().is_none()
                    && (response.is_pointer_button_down_on()
                        || response.clicked_by(PointerButton::Primary));
                if links.route(&event, response, screen, grid, id, can_press) {
                    continue;
                }
            }
            match event {
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } => {
                    if pressed
                        && hovered
                        && grid.rect.contains(pos)
                        && (response.is_pointer_button_down_on() || response.clicked_by(button))
                    {
                        self.cancel_local_drag();
                        let point = grid.point(pos);
                        let report = mode.intersects(Mode::MOUSE_MODE)
                            && !modifiers.shift
                            && screen.scroll_offset == 0;
                        if report {
                            if let Some(b) = input::mouse(button)
                                && let Some(bytes) = input::report(
                                    mode,
                                    b,
                                    point.column,
                                    point.row,
                                    modifiers,
                                    false,
                                    false,
                                )
                            {
                                self.send(bytes);
                            }
                        } else if button == PointerButton::Primary {
                            session.select(point, true);
                        }
                        self.drag.set(Some(MouseDrag {
                            button,
                            report,
                            mode,
                            last: point,
                            selection: (!report && button == PointerButton::Primary).then(|| {
                                selection_scroll::Gesture::new(id, grid, response.rect, screen)
                            }),
                        }));
                    } else if !pressed
                        && let Some(drag) = self.drag.get().filter(|d| d.button == button)
                    {
                        let p = grid.point(pos);
                        if drag.selection.is_some_and(|gesture| gesture.outside()) {
                            session.cancel_selection_advance();
                        }
                        if drag.report
                            && let Some(b) = input::mouse(button)
                            && let Some(bytes) =
                                input::report(drag.mode, b, p.column, p.row, modifiers, true, false)
                        {
                            self.send(bytes);
                        } else if !drag.report
                            && button == PointerButton::Primary
                            && !drag
                                .selection
                                .is_some_and(|gesture| gesture.preserve_on_release(pos))
                        {
                            session.select(p, false);
                        }
                        self.drag.set(None);
                    }
                }
                Event::PointerMoved(pos) => {
                    if let Some(mut drag) = self.drag.get() {
                        let p = grid.point(pos);
                        let mut returned = false;
                        if let Some(gesture) = &mut drag.selection {
                            returned = gesture.outside();
                            if gesture.moved(pos, screen, now) {
                                self.drag.set(Some(drag));
                                continue;
                            }
                            if returned {
                                session.cancel_selection_advance();
                            }
                        }
                        if returned
                            || p.column != drag.last.column
                            || p.row != drag.last.row
                            || p.right_half != drag.last.right_half
                        {
                            if drag.report && mode.intersects(Mode::MOUSE_DRAG | Mode::MOUSE_MOTION)
                            {
                                if let Some(b) = input::mouse(drag.button)
                                    && let Some(bytes) = input::report(
                                        mode,
                                        b,
                                        p.column,
                                        p.row,
                                        ui.input(|i| i.modifiers),
                                        false,
                                        true,
                                    )
                                {
                                    self.send(bytes);
                                }
                            } else if !drag.report && drag.button == PointerButton::Primary {
                                session.select(p, false);
                            }
                            drag.last = p;
                        }
                        self.drag.set(Some(drag));
                    } else if hovered
                        && grid.rect.contains(pos)
                        && mode.contains(Mode::MOUSE_MOTION)
                    {
                        let p = grid.point(pos);
                        if let Some(bytes) = input::report(
                            mode,
                            3,
                            p.column,
                            p.row,
                            ui.input(|i| i.modifiers),
                            false,
                            true,
                        ) {
                            self.send(bytes);
                        }
                    }
                }
                Event::PointerGone => {
                    // Уход за границу окна не равен потере native grab.
                    // Продолжаем только с известным last distance и живым
                    // LMB-захватом egui; иначе прекращаем локальный жест.
                    if !response.dragged_by(PointerButton::Primary)
                        || !ui.input(|i| i.pointer.primary_down() && i.focused)
                    {
                        self.cancel_local_drag();
                    }
                }
                Event::MouseWheel {
                    delta, modifiers, ..
                } if hovered && delta.y != 0. => {
                    let n = (delta.y.abs() / grid.cell.y).ceil().clamp(1., 12.) as i32;
                    let up = delta.y > 0.;
                    if mode.intersects(Mode::MOUSE_MODE)
                        && !modifiers.shift
                        && screen.scroll_offset == 0
                    {
                        if let Some(pos) = ui.input(|i| i.pointer.hover_pos()) {
                            let p = grid.point(pos);
                            for _ in 0..n {
                                if let Some(bytes) = input::report(
                                    mode,
                                    if up { 64 } else { 65 },
                                    p.column,
                                    p.row,
                                    modifiers,
                                    false,
                                    false,
                                ) {
                                    self.send(bytes);
                                }
                            }
                        }
                    } else if mode.contains(Mode::ALT_SCREEN | Mode::ALTERNATE_SCROLL)
                        && !modifiers.shift
                    {
                        for _ in 0..n {
                            self.send(
                                input::key(
                                    if up {
                                        KeyboardKey::ArrowUp
                                    } else {
                                        KeyboardKey::ArrowDown
                                    },
                                    Modifiers::NONE,
                                    mode,
                                )
                                .unwrap(),
                            );
                        }
                    } else {
                        session.scroll(if up { n } else { -n });
                    }
                }
                _ => {}
            }
        }
        if ui.input(|i| !i.pointer.primary_down() || i.pointer.latest_pos().is_none())
            && !response.dragged_by(PointerButton::Primary)
        {
            self.cancel_local_drag();
        }
        links.finish_frame(ui.ctx());
        if links.request_ready() {
            self.request.set(Some(Request::OpenLink(id)));
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
enum Intent {
    Bytes(Vec<u8>),
    Text(String),
    Copy,
    Paste,
    NewTab,
}
impl KeyState {
    fn reset(&mut self, mods: Modifiers) {
        self.modifiers = mods;
        self.v_sent = false;
        self.blocked = mods.ctrl;
        self.chord = false;
        self.ime_started = false;
        self.preedit.clear();
    }
    fn observe(&mut self, mods: Modifiers, arm: bool) {
        if pure_ctrl(mods) && !self.modifiers.ctrl && arm {
            self.blocked = false;
            self.chord = true;
        }
        if mods.ctrl && !pure_ctrl(mods) {
            self.blocked = true;
            self.chord = false;
        }
        self.modifiers = mods;
    }
}
fn pure_ctrl(m: Modifiers) -> bool {
    m.ctrl && !m.shift && !m.alt && !m.mac_cmd
}
fn reduce_input(
    state: &mut KeyState,
    events: &mut Vec<Event>,
    final_mods: Modifiers,
    mode: Mode,
) -> Vec<Intent> {
    let mut intents = Vec::new();
    fn bytes(intents: &mut Vec<Intent>, value: Vec<u8>) {
        if let Some(Intent::Bytes(last)) = intents.last_mut() {
            last.extend(value);
        } else {
            intents.push(Intent::Bytes(value));
        }
    }
    events.retain(|event| match event {
        Event::ModifiersChanged(mods) => {
            state.observe(*mods, true);
            true
        }
        Event::Key {
            key,
            pressed,
            modifiers,
            repeat,
            ..
        } => {
            state.observe(*modifiers, *pressed);
            if *key == KeyboardKey::T
                && ((modifiers.ctrl && modifiers.shift && !modifiers.alt && !modifiers.mac_cmd)
                    || (modifiers.mac_cmd && !modifiers.alt && !modifiers.ctrl))
            {
                if *pressed && !*repeat {
                    intents.push(Intent::NewTab);
                }
                return false;
            }
            if modifiers.ctrl
                && modifiers.shift
                && !modifiers.alt
                && !modifiers.mac_cmd
                && matches!(key, KeyboardKey::C | KeyboardKey::V)
            {
                if *key == KeyboardKey::V {
                    state.v_sent = *pressed;
                }
                if *pressed && !*repeat {
                    intents.push(if *key == KeyboardKey::C {
                        Intent::Copy
                    } else {
                        Intent::Paste
                    });
                }
                return false;
            }
            if *pressed {
                if let Some(encoded) = input::key(*key, *modifiers, mode) {
                    bytes(&mut intents, encoded);
                }
                if *key == KeyboardKey::V {
                    state.v_sent = true;
                }
            } else if *key == KeyboardKey::V {
                // egui-winit may omit Ctrl+V press if clipboard empty.
                if !state.v_sent
                    && !state.blocked
                    && state.chord
                    && !modifiers.shift
                    && !modifiers.alt
                    && !modifiers.mac_cmd
                {
                    bytes(&mut intents, vec![22]);
                }
                state.v_sent = false;
                if !state.modifiers.ctrl {
                    state.blocked = false;
                    state.chord = false;
                }
            }
            false
        }
        Event::Copy => {
            if pure_ctrl(state.modifiers) {
                bytes(&mut intents, vec![3]);
            } else {
                intents.push(Intent::Copy);
            }
            false
        }
        Event::Cut => {
            if pure_ctrl(state.modifiers) {
                bytes(&mut intents, vec![24]);
            } else {
                intents.push(Intent::Copy);
            }
            false
        }
        Event::Paste(text) => {
            if pure_ctrl(state.modifiers) {
                bytes(&mut intents, vec![22]);
                state.v_sent = true;
            } else if state.modifiers.mac_cmd {
                intents.push(Intent::Text(text.clone()));
            }
            false
        }
        Event::PasteImage(_) => {
            if pure_ctrl(state.modifiers) {
                bytes(&mut intents, vec![22]);
                state.v_sent = true;
            }
            false
        }
        Event::Text(text) => {
            if !state.modifiers.ctrl && !state.modifiers.mac_cmd {
                let mut data = Vec::new();
                if state.modifiers.alt {
                    data.push(27);
                }
                data.extend_from_slice(text.as_bytes());
                bytes(&mut intents, data);
            }
            false
        }
        Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
            if !text.is_empty() {
                state.ime_started = true;
            }
            state.preedit = text.chars().take(128).collect();
            false
        }
        Event::Ime(egui::ImeEvent::Commit(text)) => {
            if state.ime_started {
                bytes(&mut intents, text.as_bytes().to_vec());
            }
            state.ime_started = false;
            state.preedit.clear();
            false
        }
        Event::Ime(_) => false,
        _ => true,
    });
    state.observe(final_mods, true);
    intents
}
fn rgb(c: RGB) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum CaretPaint {
    Hidden,
    Inactive,
    Active,
}

impl CaretPaint {
    fn for_status(status: &Status, active: bool) -> Self {
        if !status.accepts_input() {
            Self::Hidden
        } else if active {
            Self::Active
        } else {
            Self::Inactive
        }
    }
}

fn paint_screen(
    painter: &egui::Painter,
    grid: Grid,
    screen: &Screen,
    nerd: Option<&FontId>,
    caret: CaretPaint,
    links: (bool, Option<&msstudio::terminal::TerminalLink>),
    blue: Color32,
) {
    let (links_enabled, hovered) = links;
    let link_at = |i: usize| {
        let c = &screen.cells[i];
        (links_enabled && !screen.links.is_empty())
            .then(|| screen.link_at(c.row, c.column))
            .flatten()
    };
    let rect_for = |row: usize, col: usize, width: usize| {
        Rect::from_min_size(
            grid.rect.min + vec2(col as f32 * grid.cell.x, row as f32 * grid.cell.y),
            vec2(width as f32 * grid.cell.x, grid.cell.y),
        )
    };
    let mut index = 0;
    while index < screen.cells.len() {
        let cell = &screen.cells[index];
        let color = cell.background;
        let mut end = index + 1;
        while end < screen.cells.len()
            && screen.cells[end].row == cell.row
            && screen.cells[end].column == screen.cells[end - 1].column + 1
            && screen.cells[end].background == color
        {
            end += 1;
        }
        if color != screen.background {
            painter.rect_filled(rect_for(cell.row, cell.column, end - index), 0., rgb(color));
        }
        index = end;
    }
    // Снимок завершённого PTY хранит курсор последнего кадра. Не рисуем
    // его и не инвертируем цвет ячейки, если процесс уже не принимает ввод.
    let cursor = if caret == CaretPaint::Hidden {
        None
    } else {
        screen.cursor
    };
    let active = caret == CaretPaint::Active;
    if let Some(c) = cursor {
        let rect = rect_for(c.row, c.column, 1);
        let color = rgb(c.color);
        match c.shape {
            Shape::Block if active => {
                painter.rect_filled(rect, 0., color);
            }
            Shape::Block | Shape::HollowBlock => {
                painter.rect_stroke(rect, 0., Stroke::new(1., color), egui::StrokeKind::Inside);
            }
            Shape::Beam => {
                painter.rect_filled(rect.with_max_x(rect.left() + 1.5), 0., color);
            }
            Shape::Underline => {
                painter.rect_filled(rect.with_min_y(rect.bottom() - 1.5), 0., color);
            }
            Shape::Hidden => {}
        }
    }
    let mut i = 0;
    while i < screen.cells.len() {
        let c = &screen.cells[i];
        if c.character == ' '
            && c.combining.is_empty()
            && !c.flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
            || c.flags.intersects(
                Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER | Flags::HIDDEN,
            )
        {
            i += 1;
            continue;
        }
        let under_cursor = active
            && cursor.is_some_and(|cur| {
                cur.shape == Shape::Block && cur.row == c.row && cur.column == c.column
            });
        let linked = link_at(i).is_some();
        let fg = if under_cursor {
            rgb(c.background)
        } else if linked {
            blue
        } else {
            rgb(c.foreground)
        };
        let mut text = String::new();
        text.push(c.character);
        text.extend(c.combining.iter());
        let mut end = i + 1;
        if c.character.is_ascii()
            && c.combining.is_empty()
            && !under_cursor
            && !c
                .flags
                .intersects(Flags::WIDE_CHAR | Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
        {
            while end < screen.cells.len() {
                let next = &screen.cells[end];
                if next.row != c.row
                    || next.column != screen.cells[end - 1].column + 1
                    || link_at(end).is_some() != linked
                    || next.foreground != c.foreground
                    || next.flags != c.flags
                    || !next.character.is_ascii()
                    || !next.combining.is_empty()
                    || cursor.is_some_and(|cur| {
                        active
                            && cur.shape == Shape::Block
                            && cur.row == next.row
                            && cur.column == next.column
                    })
                {
                    break;
                }
                text.push(next.character);
                end += 1;
            }
        }
        let span = if c.flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            end - i
        };
        let rect = rect_for(c.row, c.column, span);
        let font = if c.flags.contains(Flags::BOLD) {
            FontId::new(
                metrics::BODY_SIZE,
                egui::FontFamily::Name(super::editor::BOLD_BRACE_FONT.into()),
            )
        } else {
            FontId::monospace(metrics::BODY_SIZE)
        };
        let font = if let Some(nerd) = nerd
            && nerd_font::private_use(c.character)
            && painter
                .ctx()
                .fonts_mut(|fonts| fonts.has_glyph(nerd, c.character))
        {
            nerd.clone()
        } else {
            font
        };
        let mut format = egui::TextFormat::simple(font, fg);
        format.italics = c.flags.contains(Flags::ITALIC);
        let mut job = egui::text::LayoutJob::default();
        job.append(&text, 0., format);
        let galley = painter.layout_job(job);
        let y = rect.top() + (rect.height() - galley.size().y) * 0.5;
        painter
            .with_clip_rect(rect.intersect(painter.clip_rect()))
            .galley(pos2(rect.left(), y), galley, fg);
        if c.flags.intersects(Flags::ALL_UNDERLINES) {
            painter.hline(rect.x_range(), rect.bottom() - 2., Stroke::new(1., fg));
        }
        if c.flags.contains(Flags::STRIKEOUT) {
            painter.hline(rect.x_range(), rect.center().y, Stroke::new(1., fg));
        }
        i = end;
    }
    if let Some(link) = hovered {
        let mut start = link.cells.start;
        while start < link.cells.end {
            let row = start / screen.columns;
            let col = start % screen.columns;
            let end = link.cells.end.min((row + 1) * screen.columns);
            let mut first = start;
            while first < end {
                while first < end && screen.link_at(row, first % screen.columns) != Some(link) {
                    first += 1;
                }
                let mut last = first;
                while last < end && screen.link_at(row, last % screen.columns) == Some(link) {
                    last += 1;
                }
                if first < last {
                    let rect = rect_for(row, col + first - start, last - first)
                        .intersect(painter.clip_rect());
                    if rect.is_positive() {
                        painter.hline(rect.x_range(), rect.bottom() - 2., Stroke::new(1., blue));
                    }
                }
                first = last;
            }
            start = end;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    fn release(key: KeyboardKey, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed: false,
            repeat: false,
            modifiers,
        }
    }
    #[test]
    fn caret_and_cell_inversion_follow_session_input_lifecycle() {
        use msstudio::terminal::{CellView, CursorView};
        use std::{path::PathBuf, sync::Arc};

        let background = RGB { r: 0, g: 0, b: 0 };
        let foreground = RGB { r: 0, g: 200, b: 0 };
        let grid = Grid {
            rect: Rect::from_min_size(pos2(20., 20.), vec2(10., 20.)),
            cell: vec2(10., 20.),
            cols: 1,
            rows: 1,
        };
        let screen = Screen {
            columns: 1,
            rows: 1,
            mode: Mode::NONE,
            scroll_offset: 0,
            history_size: 0,
            selection_line: None,
            background,
            cursor: Some(CursorView {
                row: 0,
                column: 0,
                shape: Shape::Block,
                color: RGB {
                    r: 255,
                    g: 255,
                    b: 255,
                },
            }),
            cells: vec![CellView {
                row: 0,
                column: 0,
                character: 'X',
                combining: vec![],
                foreground,
                background,
                flags: Flags::empty(),
            }],
            links: vec![],
        };
        for (status, visible) in [
            (Status::Starting, false),
            (
                Status::Running {
                    shell: Arc::from("java"),
                    directory: Arc::new(PathBuf::from(".")),
                },
                true,
            ),
            (Status::Stopping, true),
            (Status::Closing, false),
            (Status::Exited(Some(143)), false),
            (Status::Failed(Failure::Worker), false),
        ] {
            for active in [false, true] {
                let output = Context::default().run_headless_ui(egui::RawInput::default(), |ui| {
                    paint_screen(
                        ui.painter(),
                        grid,
                        &screen,
                        None,
                        CaretPaint::for_status(&status, active),
                        (false, None),
                        Color32::BLUE,
                    );
                });
                let rect = output.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Rect(rect) if rect.rect == grid.rect => Some(rect),
                    _ => None,
                });
                assert_eq!(rect.is_some(), visible, "{status:?}, focus={active}");
                if let Some(rect) = rect {
                    if active {
                        assert_eq!(rect.fill, Color32::WHITE);
                    } else {
                        assert_eq!(rect.stroke.color, Color32::WHITE);
                    }
                }
                let text = output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(text) if text.galley.text() == "X" => Some(text),
                        _ => None,
                    })
                    .expect("вывод PTY остаётся видимым");
                assert_eq!(
                    text.fallback_color,
                    if visible && active {
                        rgb(background)
                    } else {
                        rgb(foreground)
                    }
                );
                assert!(screen.cursor.is_some());
            }
        }
    }

    #[test]
    fn empty_or_ended_terminal_shortcut_and_local_selection_keep_owner() {
        let ctx = Context::default();
        let mut pane = Pane::default();
        ctx.run_headless_ui(egui::RawInput::default(), |ui| {
            pane.show_group(ui.ctx(), Some(SessionGroup::Shell));
        })
        .drop_without_applying_deltas();
        let shifted = Modifiers::CTRL | Modifiers::SHIFT;
        let shortcut = || Event::Key {
            key: KeyboardKey::T,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: shifted,
        };
        // No running PTY is required for the explicit New Tab chord.
        ctx.run_headless_ui(
            egui::RawInput {
                events: vec![shortcut()],
                ..Default::default()
            },
            |ui| {
                pane.keyboard(ui.ctx(), false, false);
            },
        )
        .drop_without_applying_deltas();
        assert!(pane.take_request().is_none());
        // A held key across a focus transfer is not a new shortcut.
        ctx.run_headless_ui(
            egui::RawInput {
                events: vec![release(KeyboardKey::T, Modifiers::NONE)],
                ..Default::default()
            },
            |ui| pane.keyboard(ui.ctx(), false, false),
        )
        .drop_without_applying_deltas();
        ctx.run_headless_ui(
            egui::RawInput {
                events: vec![shortcut(), Event::Text("old text".into())],
                ..Default::default()
            },
            |ui| {
                pane.keyboard(ui.ctx(), true, false);
            },
        )
        .drop_without_applying_deltas();
        assert!(pane.changes_owner());
        assert!(pane.blocks_editor_input());
        assert_eq!(pane.take_request(), Some(Request::NewTab));
        // A local selection on ended output survives idle keyboard passes
        // between native mouse press/move/release.
        pane.drag.set(Some(MouseDrag {
            button: PointerButton::Primary,
            report: false,
            mode: Mode::NONE,
            last: CellPosition {
                row: 0,
                column: 0,
                right_half: false,
            },
            selection: None,
        }));
        ctx.run_headless_ui(egui::RawInput::default(), |ui| {
            pane.keyboard(ui.ctx(), true, false);
        })
        .drop_without_applying_deltas();
        assert!(pane.drag.get().is_some());
        ctx.run_headless_ui(egui::RawInput::default(), |ui| {
            pane.keyboard(ui.ctx(), false, true);
        })
        .drop_without_applying_deltas();
        assert!(pane.drag.get().is_none());
    }

    #[test]
    fn closing_popup_owns_escape_until_end_of_frame() {
        let ctx = Context::default();
        let mut pane = Pane::default();
        let popup = eframe::egui::Id::unique("terminal-popup-test");
        ctx.run_headless_ui(egui::RawInput::default(), |ui| {
            pane.show_group(ui.ctx(), Some(SessionGroup::Server));
            egui::Popup::open_id(ui.ctx(), popup);
        })
        .drop_without_applying_deltas();
        let escape = || Event::Key {
            key: KeyboardKey::Escape,
            physical_key: Some(KeyboardKey::Escape),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let raw = || egui::RawInput {
            events: vec![escape(), release(KeyboardKey::Escape, Modifiers::NONE)],
            ..Default::default()
        };
        ctx.run_headless_ui(raw(), |ui| {
            let was_open = egui::Popup::is_any_open(ui.ctx());
            assert!(was_open);
            // Popup::show закрывает меню, не изымая событие из очереди.
            egui::Popup::close_id(ui.ctx(), popup);
            assert!(!egui::Popup::is_any_open(ui.ctx()));
            pane.keyboard_after_draw(ui.ctx(), true, false, was_open);
            assert!(ui.input(|input| input.events.contains(&escape())));
        })
        .drop_without_applying_deltas();
        ctx.run_headless_ui(raw(), |ui| {
            assert!(!egui::Popup::is_any_open(ui.ctx()));
            pane.keyboard_after_draw(ui.ctx(), true, false, false);
            assert!(!ui.input(|input| input.events.contains(&escape())));
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn new_tab_shortcut_is_shell_only_and_group_switch_discards_old_request() {
        let ctx = Context::default();
        let mut pane = Pane::default();
        let events = || {
            vec![Event::Key {
                key: KeyboardKey::T,
                physical_key: Some(KeyboardKey::T),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::CTRL | Modifiers::SHIFT,
            }]
        };
        let show = |pane: &mut Pane, group| {
            ctx.run_headless_ui(egui::RawInput::default(), |ui| {
                pane.show_group(ui.ctx(), group);
            })
            .drop_without_applying_deltas();
        };
        let frame = |pane: &Pane, events| {
            ctx.run_headless_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| pane.keyboard(ui.ctx(), true, false),
            )
            .drop_without_applying_deltas();
        };

        // Обе панели могут быть пустыми; ни одна смена вида сама не запускает PTY.
        assert!(!pane.has_session(SessionGroup::Shell));
        assert!(!pane.has_session(SessionGroup::Server));
        show(&mut pane, Some(SessionGroup::Server));
        frame(&pane, events());
        assert_eq!(pane.group(), SessionGroup::Server);
        assert!(pane.take_request().is_none());
        assert!(pane.metrics().is_none());
        frame(&pane, vec![release(KeyboardKey::T, Modifiers::NONE)]);

        show(&mut pane, Some(SessionGroup::Shell));
        frame(&pane, events());
        assert!(pane.changes_owner());
        show(&mut pane, Some(SessionGroup::Server));
        assert!(pane.take_request().is_none());
        assert!(!pane.changes_owner());
        frame(&pane, vec![release(KeyboardKey::T, Modifiers::NONE)]);
        show(&mut pane, None);
        frame(&pane, events());
        assert!(pane.take_request().is_none());
        assert!(pane.metrics().is_none());
    }

    #[test]
    fn literal_ctrl_v_never_injects_clipboard_and_event_order_is_preserved() {
        let mut state = KeyState::default();
        let mut events = vec![
            Event::Text("a".into()),
            Event::ModifiersChanged(Modifiers::CTRL),
            Event::Paste("rm not executed\n".into()),
            Event::ModifiersChanged(Modifiers::NONE),
            release(KeyboardKey::V, Modifiers::NONE),
            Event::Text("c".into()),
        ];
        assert_eq!(
            reduce_input(&mut state, &mut events, Modifiers::NONE, Mode::NONE),
            vec![Intent::Bytes(b"a\x16c".to_vec())]
        );
        let mut events = vec![
            Event::ModifiersChanged(Modifiers::CTRL),
            release(KeyboardKey::V, Modifiers::CTRL),
        ];
        assert_eq!(
            reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
            vec![Intent::Bytes(vec![22])]
        );
        state.reset(Modifiers::CTRL);
        let mut events = vec![release(KeyboardKey::V, Modifiers::CTRL)];
        assert!(reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE).is_empty());
        state.reset(Modifiers::NONE);
        let mut events = vec![Event::Paste("ambiguous\n".into())];
        assert!(reduce_input(&mut state, &mut events, Modifiers::NONE, Mode::NONE).is_empty());
    }
    #[test]
    fn held_v_does_not_repeat_on_shift_release_or_late_owner_release() {
        let mut state = KeyState::default();
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        let press = |key, modifiers| Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        };
        let mut events = vec![
            Event::ModifiersChanged(Modifiers::CTRL),
            Event::ModifiersChanged(ctrl_shift),
            press(KeyboardKey::V, ctrl_shift),
            Event::ModifiersChanged(Modifiers::CTRL),
            release(KeyboardKey::V, Modifiers::CTRL),
        ];
        assert_eq!(
            reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
            vec![Intent::Paste]
        );
        state.reset(Modifiers::NONE);
        let mut events = vec![
            press(KeyboardKey::V, Modifiers::NONE),
            Event::Text("v".into()),
            Event::ModifiersChanged(Modifiers::CTRL),
            release(KeyboardKey::V, Modifiers::CTRL),
        ];
        assert_eq!(
            reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
            vec![Intent::Bytes(b"v".to_vec())]
        );
        state.reset(Modifiers::NONE);
        let mut events = vec![release(KeyboardKey::V, Modifiers::CTRL)];
        assert!(reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE).is_empty());
        state.reset(Modifiers::NONE);
        let mut events = vec![
            Event::ModifiersChanged(Modifiers::CTRL),
            release(KeyboardKey::V, Modifiers::CTRL),
            release(KeyboardKey::V, Modifiers::CTRL),
        ];
        assert_eq!(
            reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
            vec![Intent::Bytes(vec![22, 22])]
        );
    }
    #[test]
    fn full_shifted_v_release_then_fresh_empty_literal_chord() {
        let mut state = KeyState::default();
        let shifted = Modifiers::CTRL | Modifiers::SHIFT;
        let mut events = vec![
            Event::ModifiersChanged(shifted),
            Event::Key {
                key: KeyboardKey::V,
                physical_key: Some(KeyboardKey::V),
                pressed: true,
                repeat: false,
                modifiers: shifted,
            },
            release(KeyboardKey::V, shifted),
            Event::ModifiersChanged(Modifiers::NONE),
            Event::ModifiersChanged(Modifiers::CTRL),
            release(KeyboardKey::V, Modifiers::CTRL),
        ];
        assert_eq!(
            reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
            vec![Intent::Paste, Intent::Bytes(vec![22])]
        );
    }
}
