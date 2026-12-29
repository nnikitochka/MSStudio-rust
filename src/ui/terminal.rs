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
mod interaction;
mod links;
mod nerd_font;
mod scrollbar;
mod selection_scroll;
mod servers;
mod tabs;
#[cfg(test)]
mod tests;
mod viewport;
use interaction::pure_ctrl;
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
pub(super) enum FrameOwner {
    None,
    TakingFocus,
    Active,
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
}
