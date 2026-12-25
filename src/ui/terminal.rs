//! Тонкое нативное представление VT-сетки и владение вводом одной панели.
use super::widgets::color;
use crate::{
    localization::{Key, Localization},
    presentation::TerminalModel,
    theme::{Palette, metrics},
};
use eframe::egui::{
    self, Align2, Color32, Context, Event, FontId, Key as KeyboardKey, Modifiers, PointerButton,
    Pos2, Rect, Sense, Stroke, Ui, pos2, vec2,
};
use msstudio::{
    projects::{ProjectError, ProjectRepository},
    terminal::{
        CellPosition, Directory, Failure, Flags, Input, Mode, RGB, Screen, Session, Shape, Size,
        Status, TerminalPalette,
    },
};
use raw_window_handle::RawDisplayHandle;
use std::{
    cell::{Cell, RefCell},
    time::Duration,
};
mod input;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Request {
    Start,
    Stop,
    Copy,
    Paste,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Close {
    Session,
    Window,
}
#[derive(Clone, Copy)]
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
}
#[derive(Default)]
pub(super) struct Pane {
    session: Option<Session>,
    screen: RefCell<Option<Screen>>,
    grid: Cell<Option<Grid>>,
    size: Cell<Size>,
    request: Cell<Option<Request>>,
    notice: Cell<Option<Key>>,
    keys: RefCell<KeyState>,
    drag: Cell<Option<MouseDrag>>,
    pub confirm: Option<Close>,
    pub closing_window: bool,
    clipboard: RefCell<Option<egui_winit::clipboard::Clipboard>>,
    display: Cell<Option<RawDisplayHandle>>,
}
impl Pane {
    pub fn display(&self, display: Option<RawDisplayHandle>) {
        self.display.set(display);
    }
    pub fn live(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.status().live())
    }
    pub fn has_session(&self) -> bool {
        self.session.is_some()
    }
    pub fn visible(&self, visible: bool) {
        if let Some(session) = &self.session {
            session.visible(visible);
        }
    }
    pub fn start(
        &mut self,
        context: &Context,
        directory: Directory,
        repository: Result<ProjectRepository, ProjectError>,
        palette: &Palette,
    ) {
        if self.live() {
            return;
        }
        if let Some(session) = &mut self.session
            && !session.finished()
        {
            return;
        }
        let colors = TerminalPalette::from_rgb(
            palette.primary,
            palette.island,
            palette.selection,
            palette.primary,
        );
        let wake = context.clone();
        self.session = Some(Session::start(
            directory,
            repository,
            self.size.get(),
            colors,
            move || wake.request_repaint(),
        ));
        *self.screen.get_mut() = None;
        self.notice.set(None);
        self.request.set(None);
        self.keys.get_mut().v_sent = false;
        context.request_repaint();
    }
    pub fn take_request(&self) -> Option<Request> {
        self.request.take()
    }
    pub fn poll(&mut self) -> bool {
        if let Some(session) = &mut self.session {
            if session.take_overflow() {
                self.notice.set(Some(Key::TerminalInputLimit));
            }
            if session.finished() && self.closing_window {
                self.closing_window = false;
                return true;
            }
        }
        false
    }
    pub fn confirm_close(&mut self, close: Close, ctx: &Context) {
        if self.confirm.is_none() && !self.closing_window {
            self.confirm = Some(close);
            ctx.request_repaint();
        }
    }
    pub fn stop(&mut self, close: Close) {
        if let Some(session) = &self.session {
            session.stop();
            self.closing_window = close == Close::Window;
        }
    }
    pub fn shutdown(&mut self) {
        self.session.take();
    }
    pub fn modal(&mut self, ui: &mut Ui, localization: Localization) {
        if self.closing_window {
            egui::Modal::new(egui::Id::unique("terminal-closing")).show(ui.ctx(), |ui| {
                ui.label(localization.text(Key::TerminalClosing));
            });
            return;
        }
        let Some(close) = self.confirm else {
            return;
        };
        let response = egui::Modal::new(egui::Id::unique("terminal-close")).show(ui.ctx(), |ui| {
            ui.set_max_width(360.);
            ui.label(localization.text(if close == Close::Window {
                Key::TerminalConfirmWindow
            } else {
                Key::TerminalConfirm
            }));
            ui.add_space(12.);
            ui.horizontal(|ui| {
                if ui.button(localization.text(Key::TerminalCancel)).clicked() {
                    self.confirm = None;
                }
                if ui.button(localization.text(Key::TerminalClose)).clicked() {
                    self.confirm = None;
                    self.stop(close);
                }
            });
        });
        if response.should_close() {
            self.confirm = None;
        }
    }
    fn status_text(&self, l: Localization) -> String {
        match self.session.as_ref().map(Session::status) {
            None => l.text(Key::TerminalIdle).into(),
            Some(Status::Starting) => l.text(Key::TerminalStarting).into(),
            Some(Status::Closing) => l.text(Key::TerminalClosing).into(),
            Some(Status::Running { shell, directory }) => format!(
                "{} · {}",
                std::path::Path::new(shell.as_ref())
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy(),
                directory.display()
            ),
            Some(Status::Exited(code)) => l.text(Key::TerminalExited).replace(
                "{code}",
                &code.map_or_else(|| "—".into(), |c| c.to_string()),
            ),
            Some(Status::Failed(failure)) => l
                .text(match failure {
                    Failure::Directory => Key::TerminalDirectoryError,
                    Failure::Shell => Key::TerminalShellError,
                    Failure::Pty => Key::TerminalPtyError,
                    Failure::Platform => Key::TerminalUnsupported,
                    Failure::Worker => Key::TerminalWorkerError,
                    Failure::OutputLimit => Key::TerminalOutputLimit,
                })
                .into(),
        }
    }
    pub fn header(&self, ui: &mut Ui, rect: Rect, localization: Localization, palette: &Palette) {
        let controls = Rect::from_min_max(
            pos2((rect.right() - 220.).max(rect.left()), rect.top() + 6.),
            pos2(rect.right() - 64., rect.bottom() - 6.),
        );
        let key = if self.live() {
            Key::TerminalClose
        } else {
            Key::TerminalStart
        };
        if controls.is_positive()
            && ui
                .put(controls, egui::Button::new(localization.text(key)))
                .clicked()
        {
            self.request.set(Some(if self.live() {
                Request::Stop
            } else {
                Request::Start
            }));
        }
        let status = self
            .notice
            .get()
            .map(|key| localization.text(key).to_owned())
            .unwrap_or_else(|| self.status_text(localization));
        let clip = rect
            .with_min_x(rect.left() + 100.)
            .with_max_x(controls.left() - 8.);
        if clip.is_positive() {
            let painter = ui.painter().with_clip_rect(clip);
            painter.text(
                clip.left_center(),
                Align2::LEFT_CENTER,
                status,
                FontId::proportional(metrics::SMALL_SIZE),
                color(palette.muted),
            );
        }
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
        let owner = model.input_owner;
        let body = body.shrink(5.);
        if !body.is_positive() {
            self.grid.set(None);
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
            ui.make_persistent_id("terminal-screen"),
            Sense::click_and_drag(),
        );
        if ui.is_enabled()
            && !model.active
            && (response.clicked() || response.is_pointer_button_down_on())
        {
            actions.push(model.focus_action);
        }
        let Some(session) = &self.session else {
            ui.painter().text(
                body.left_top(),
                Align2::LEFT_TOP,
                localization.text(Key::TerminalIdle),
                font,
                color(palette.muted),
            );
            return;
        };
        if ui.is_enabled() && self.live() {
            session.resize(size);
        }
        let mut cache = self.screen.borrow_mut();
        if ui.is_enabled() || cache.is_none() {
            if let Some(screen) = session.screen(cache.is_none()) {
                *cache = Some(screen);
            }
            if session.dirty() && ui.is_enabled() && self.live() {
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
        }
        let Some(screen) = cache.as_ref() else {
            return;
        };
        let painter = ui.painter().with_clip_rect(body);
        painter.rect_filled(body, 0., rgb(screen.background));
        // Fixed terminal cells: background runs and same-style ASCII glyph runs.
        paint_screen(&painter, grid, screen, model.active);
        if ui.is_enabled()
            && owner
            && self.live()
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
                    color(palette.primary),
                );
                let rect = Rect::from_min_size(cursor_rect.min, galley.size());
                painter.rect_filled(rect, 0., color(palette.alternate));
                painter.galley(rect.min, galley, color(palette.primary));
                painter.hline(
                    rect.x_range(),
                    rect.bottom() - 1.,
                    Stroke::new(1., color(palette.primary)),
                );
            }
        }
        if ui.is_enabled()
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
        if ui.is_enabled() && owner && !screen.mode.intersects(Mode::MOUSE_MODE) {
            response.context_menu(|ui| {
                if ui.button(localization.text(Key::TerminalCopy)).clicked() {
                    self.request.set(Some(Request::Copy));
                    ui.close();
                }
                if ui.button(localization.text(Key::TerminalPaste)).clicked() {
                    self.request.set(Some(Request::Paste));
                    ui.close();
                }
            });
        }
    }
    fn mode(&self) -> Mode {
        self.screen.borrow().as_ref().map_or(Mode::NONE, |s| s.mode)
    }
    fn send(&self, bytes: Vec<u8>) {
        if let Some(s) = &self.session
            && !s.input(Input::Bytes(bytes))
        {
            self.notice.set(Some(Key::TerminalInputLimit));
        }
    }
    pub fn copy(&self, ctx: &Context) {
        if let Some(session) = &self.session {
            match session.selection() {
                msstudio::terminal::SelectionText::Text(text) => ctx.copy_text(text),
                msstudio::terminal::SelectionText::Busy => {
                    self.notice.set(Some(Key::TerminalSelectionBusy))
                }
                msstudio::terminal::SelectionText::TooLarge => {
                    self.notice.set(Some(Key::TerminalInputLimit))
                }
                _ => {}
            }
        }
    }
    fn paste_text(&self, text: String) {
        if let Some(s) = &self.session
            && !s.input(Input::Paste(text))
        {
            self.notice.set(Some(Key::TerminalInputLimit));
        }
    }
    pub fn paste(&self) {
        let Some(display) = self.display.get() else {
            self.notice.set(Some(Key::TerminalNoPaste));
            return;
        };
        let mut clipboard = self.clipboard.borrow_mut();
        // SAFETY: the native display belongs to eframe throughout Studio's life;
        // this instance is only used on the GUI thread until Studio is dropped.
        let clipboard = clipboard
            .get_or_insert_with(|| unsafe { egui_winit::clipboard::Clipboard::new(Some(display)) });
        if let Some(text) = clipboard.get().filter(|s| !s.is_empty()) {
            self.paste_text(text);
        } else {
            self.notice.set(Some(Key::TerminalNoPaste));
        }
    }
    /// Call after normal panel actions/hit test were collected, before dispatch.
    /// No terminal data from a same-frame focus change goes to the old owner.
    pub fn keyboard(&self, ctx: &Context, owner: bool, ambiguous: bool) {
        let mode = self.mode();
        let mut state = self.keys.borrow_mut();
        let owned =
            owner && ctx.input(|i| i.focused) && self.live() && !egui::Popup::is_any_open(ctx);
        let report_focus = owned && mode.contains(Mode::FOCUS_IN_OUT);
        if report_focus != state.focus_reported {
            if mode.contains(Mode::FOCUS_IN_OUT) {
                self.send(if report_focus {
                    b"\x1b[I".to_vec()
                } else {
                    b"\x1b[O".to_vec()
                });
            }
            state.focus_reported = report_focus;
        }
        if !owned
            && let Some(drag) = self.drag.take().filter(|d| d.report)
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
            // Смена владельца блокирует потерянное нажатие V, но неоднозначный
            // клавиатурный пакет не отменяет фактический захват мыши в терминале.
            state.reset(ctx.input(|i| i.modifiers));
            return;
        }
        let intents = ctx.input_mut(|i| reduce_input(&mut state, &mut i.events, i.modifiers, mode));
        for intent in intents {
            match intent {
                Intent::Bytes(bytes) => {
                    if let Some(session) = &self.session {
                        session.bottom();
                    }
                    self.send(bytes);
                }
                Intent::Text(text) => self.paste_text(text),
                Intent::Copy => self.copy(ctx),
                Intent::Paste => self.paste(),
            }
        }
    }
    fn pointer(&self, ui: &mut Ui, response: &egui::Response, grid: Grid, screen: &Screen) {
        let Some(session) = &self.session else {
            return;
        };
        let mode = screen.mode;
        let events = ui.input(|i| {
            i.events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        Event::PointerButton { .. }
                            | Event::PointerMoved(_)
                            | Event::MouseWheel { .. }
                    )
                })
                .cloned()
                .collect::<Vec<_>>()
        });
        let hovered = response.contains_pointer();
        for event in events {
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
                        }));
                    } else if !pressed
                        && let Some(drag) = self.drag.get().filter(|d| d.button == button)
                    {
                        let p = grid.point(pos);
                        if drag.report
                            && let Some(b) = input::mouse(button)
                            && let Some(bytes) =
                                input::report(drag.mode, b, p.column, p.row, modifiers, true, false)
                        {
                            self.send(bytes);
                        } else if !drag.report && button == PointerButton::Primary {
                            session.select(p, false);
                        }
                        self.drag.set(None);
                    }
                }
                Event::PointerMoved(pos) => {
                    if let Some(mut drag) = self.drag.get() {
                        let p = grid.point(pos);
                        if p.column != drag.last.column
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
                            self.drag.set(Some(drag));
                        }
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
    }
}
#[derive(Debug, PartialEq, Eq)]
enum Intent {
    Bytes(Vec<u8>),
    Text(String),
    Copy,
    Paste,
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
fn paint_screen(painter: &egui::Painter, grid: Grid, screen: &Screen, active: bool) {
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
    let cursor = screen.cursor;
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
        let fg = if under_cursor {
            rgb(c.background)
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
}

#[cfg(test)]
mod tests {
    use super::*;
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
