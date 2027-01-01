//! Владелец ввода, захват мыши, IME и преобразование клавиатуры в байты PTY.
use crate::ui::keymap::{self, Bindings};
use msstudio::keymap::ActionId;

use super::{
    Context, Event, FrameOwner, Grid, Input, Key, KeyState, KeyboardKey, Mode, Modifiers,
    MouseDrag, Pane, PointerButton, Request, Screen, SessionGroup, TabId, Ui, egui, input, links,
    selection_scroll,
};

impl Pane {
    pub(super) fn send(&self, bytes: Vec<u8>) {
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

    pub fn select_all(&self) {
        self.cancel_local_drag();
        if let Some(session) = self.session() {
            session.select_all();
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
    pub(in crate::ui) fn keyboard_after_draw(
        &self,
        ctx: &Context,
        owner: FrameOwner,
        ambiguous: bool,
        popup_was_open: bool,
    ) {
        let owner = if popup_was_open {
            FrameOwner::None
        } else {
            owner
        };
        self.keyboard_frame(ctx, owner, ambiguous);
    }

    pub fn keyboard(&self, ctx: &Context, owner: bool, ambiguous: bool) {
        let owner = if owner {
            FrameOwner::Active
        } else {
            FrameOwner::None
        };
        self.keyboard_frame(ctx, owner, ambiguous);
    }

    /// При передаче фокуса сохраняется только локальное выделение.
    /// Ввод в PTY разрешён со следующего кадра, когда фокус уже применён.
    fn keyboard_frame(&self, ctx: &Context, owner: FrameOwner, ambiguous: bool) {
        let (mode, scroll_offset) = self
            .screen
            .borrow()
            .as_ref()
            .map_or((Mode::NONE, 0), |screen| {
                (screen.mode, screen.scroll_offset)
            });
        let mut state = self.keys.borrow_mut();
        let focused = ctx.input(|i| i.focused) && !egui::Popup::is_any_open(ctx);
        let visible = focused && self.panel_visible.get();
        let owned = owner == FrameOwner::Active && visible;
        let taking_focus = owner == FrameOwner::TakingFocus && visible;
        if !(owned || taking_focus) || self.changes_owner() {
            self.cancel_local_drag();
        }
        if !owned {
            self.links.borrow_mut().clear();
        }
        if !focused {
            self.scrollbar.borrow_mut().cancel();
        } else if owner != FrameOwner::Active {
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
        if let Some(drag) = self
            .drag
            .get()
            .filter(|drag| drag.report && (!owned || !running))
        {
            self.drag.set(None);
            if running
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
        let bindings = keymap::active(ctx);
        let ctrl_a_selects = ctrl_a_selects_output(self.group, running, mode, scroll_offset);
        let intents = ctx.input_mut(|i| {
            reduce_input(
                &mut state,
                &mut i.events,
                i.modifiers,
                mode,
                &bindings,
                ctrl_a_selects,
            )
        });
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
                Intent::SelectAll => self.select_all(),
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

    pub(super) fn pointer(
        &self,
        ui: &mut Ui,
        response: &egui::Response,
        grid: Grid,
        screen: &Screen,
        owner: FrameOwner,
    ) {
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
        let owns_pty = owner == FrameOwner::Active;
        let link_allowed = owns_pty
            && !mode.intersects(Mode::ALT_SCREEN | Mode::MOUSE_MODE)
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
                        let report = mode.intersects(Mode::MOUSE_MODE)
                            && !modifiers.shift
                            && screen.scroll_offset == 0;
                        // Нажатие, которое только переводит фокус, может
                        // начать локальное выделение, но не жест приложения в PTY.
                        if !owns_pty && (report || button != PointerButton::Primary) {
                            continue;
                        }
                        self.cancel_local_drag();
                        let point = grid.point(pos);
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
                    } else if owns_pty
                        && hovered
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
                } if owns_pty && hovered && delta.y != 0. => {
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
pub(super) enum Intent {
    Bytes(Vec<u8>),
    Text(String),
    SelectAll,
    Copy,
    Paste,
    NewTab,
}
impl KeyState {
    pub(super) fn reset(&mut self, mods: Modifiers) {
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
pub(super) fn pure_ctrl(m: Modifiers) -> bool {
    m.ctrl && !m.shift && !m.alt && !m.mac_cmd
}
/// Ctrl+A в обычной активной оболочке остаётся байтом readline. Серверный
/// вывод, история оболочки и завершённые сеансы владеют локальным выделением.
/// Активные TUI сохраняют свою управляющую клавишу и альтернативный экран.
pub(super) fn ctrl_a_selects_output(
    group: SessionGroup,
    running: bool,
    mode: Mode,
    scroll_offset: usize,
) -> bool {
    !running
        || (!mode.intersects(Mode::ALT_SCREEN | Mode::MOUSE_MODE)
            && (group == SessionGroup::Server || scroll_offset != 0))
}

pub(super) fn reduce_input(
    state: &mut KeyState,
    events: &mut Vec<Event>,
    final_mods: Modifiers,
    mode: Mode,
    bindings: &Bindings,
    ctrl_a_selects: bool,
) -> Vec<Intent> {
    let mut intents = Vec::new();
    fn bytes(intents: &mut Vec<Intent>, value: Vec<u8>) {
        if let Some(Intent::Bytes(last)) = intents.last_mut() {
            last.extend(value);
        } else {
            intents.push(Intent::Bytes(value));
        }
    }
    let mut paired_text = None;
    events.retain(|event| {
        if paired_text
            .take()
            .is_some_and(|key| keymap::paired_text(key, event))
        {
            return false;
        }
        match event {
            Event::ModifiersChanged(mods) => {
                state.observe(*mods, true);
                true
            }
            Event::Key {
                key,
                pressed,
                modifiers,
                repeat,
                physical_key,
            } => {
                state.observe(*modifiers, *pressed);
                let commands = [
                    (ActionId::TerminalNewTab, Intent::NewTab),
                    (ActionId::TerminalSelectAll, Intent::SelectAll),
                    (ActionId::TerminalCopy, Intent::Copy),
                    (ActionId::TerminalPaste, Intent::Paste),
                ];
                for (action, intent) in commands {
                    if action == ActionId::TerminalSelectAll
                        && *key == KeyboardKey::A
                        && pure_ctrl(*modifiers)
                        && !ctrl_a_selects
                    {
                        continue;
                    }
                    if bindings.matches_key(action, *key, *physical_key, *modifiers) {
                        if *key == KeyboardKey::V {
                            state.v_sent = *pressed;
                        }
                        if *pressed && !*repeat {
                            paired_text = Some(*key);
                            intents.push(intent);
                        }
                        return false;
                    }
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
                } else if bindings.matches(ActionId::TerminalCopy, event) {
                    intents.push(Intent::Copy);
                }
                false
            }
            Event::Cut => {
                if pure_ctrl(state.modifiers) {
                    bytes(&mut intents, vec![24]);
                } else if bindings.matches(ActionId::TerminalCopy, event) {
                    intents.push(Intent::Copy);
                }
                false
            }
            Event::Paste(text) => {
                if pure_ctrl(state.modifiers) {
                    bytes(&mut intents, vec![22]);
                    state.v_sent = true;
                } else if bindings.matches(ActionId::TerminalPaste, event) {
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
        }
    });
    state.observe(final_mods, true);
    intents
}
