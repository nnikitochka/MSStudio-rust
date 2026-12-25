//! Один подтверждённый Ctrl+click в текущем viewport и TabId.
use super::{Grid, pure_ctrl};
use eframe::egui::{self, Event, PointerButton, Pos2, Response};
use msstudio::terminal::{Screen, TabId, TerminalLink};

struct Press {
    tab: TabId,
    target: TerminalLink,
    grid: Grid,
    offset: usize,
    history: usize,
    origin: Pos2,
    canceled: bool,
}

#[derive(Default)]
pub(super) struct Gesture {
    press: Option<Press>,
    ready: Option<(TabId, String)>,
    released_frame: Option<u64>,
    requested: bool,
}

pub(super) fn hit(screen: &Screen, grid: Grid, pos: Pos2) -> Option<&TerminalLink> {
    if !grid.rect.contains(pos) {
        return None;
    }
    let point = grid.point(pos);
    screen.link_at(point.row, point.column)
}

impl Gesture {
    pub fn clear(&mut self) {
        self.press = None;
        self.ready = None;
        self.requested = false;
    }

    pub fn take(&mut self, tab: TabId) -> Option<String> {
        self.ready
            .take()
            .filter(|(id, _)| *id == tab)
            .map(|(_, url)| url)
    }

    pub fn cancel_press(&mut self) {
        if let Some(press) = &mut self.press {
            press.canceled = true;
        }
    }

    pub fn reconcile(&mut self, screen: &Screen, grid: Grid, tab: TabId) {
        if let Some(press) = &self.press
            && (press.tab != tab
                || press.grid != grid
                || press.offset != screen.scroll_offset
                || press.history != screen.history_size
                || hit(screen, grid, press.origin) != Some(&press.target))
        {
            self.cancel_press();
        }
    }

    pub fn route(
        &mut self,
        event: &Event,
        response: &Response,
        screen: &Screen,
        grid: Grid,
        tab: TabId,
        can_press: bool,
    ) -> bool {
        let frame = response.ctx.cumulative_frame_nr();
        if self.released_frame == Some(frame) {
            return matches!(
                event,
                Event::PointerButton {
                    button: PointerButton::Primary,
                    ..
                }
            );
        }
        match event {
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers,
            } if can_press && pure_ctrl(*modifiers) => {
                if let Some(target) = hit(screen, grid, *pos) {
                    self.ready = None;
                    self.requested = false;
                    self.press = Some(Press {
                        tab,
                        target: target.clone(),
                        grid,
                        offset: screen.scroll_offset,
                        history: screen.history_size,
                        origin: *pos,
                        canceled: false,
                    });
                    return true;
                }
            }
            Event::PointerMoved(pos) if self.press.is_some() => {
                if let Some(press) = &mut self.press
                    && pos.distance(press.origin) > 6.
                {
                    press.canceled = true;
                }
                return true;
            }
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers,
            } if self.press.is_some() => {
                self.reconcile(screen, grid, tab);
                let press = self.press.take().expect("active link press");
                self.released_frame = Some(frame);
                if !press.canceled
                    && pure_ctrl(*modifiers)
                    && response.clicked_by(PointerButton::Primary)
                    && response.contains_pointer()
                    && pos.distance(press.origin) <= 6.
                    && hit(screen, grid, *pos) == Some(&press.target)
                    && msstudio::links::is_http_link(&press.target.address)
                {
                    self.ready = Some((tab, press.target.address));
                }
                return true;
            }
            _ => {}
        }
        false
    }

    pub fn request_ready(&mut self) -> bool {
        if self.ready.is_none() || self.requested {
            return false;
        }
        self.requested = true;
        true
    }

    pub fn finish_frame(&mut self, ctx: &egui::Context) {
        if self.released_frame != Some(ctx.cumulative_frame_nr()) {
            self.ready = None;
        }
        if !ctx.input(|i| i.pointer.primary_down()) {
            self.press = None;
        }
    }
}

pub(super) fn ambiguous(events: &[Event]) -> bool {
    let mut presses = 0;
    let mut releases = 0;
    events.iter().any(|event| match event {
        Event::PointerButton {
            button: PointerButton::Primary,
            pressed,
            ..
        } => {
            if *pressed {
                presses += 1;
                presses > 1 || releases > 0
            } else {
                releases += 1;
                releases > 1
            }
        }
        Event::PointerButton { .. }
        | Event::MouseWheel { .. }
        | Event::PointerGone
        | Event::WindowFocused(false)
        | Event::Key { pressed: true, .. }
        | Event::Text(_)
        | Event::Copy
        | Event::Cut
        | Event::Paste(_)
        | Event::PasteImage(_)
        | Event::Ime(_) => true,
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::{Context, Id, Modifiers, RawInput, Rect, Sense, pos2, vec2};
    use msstudio::terminal::{CellView, Flags, Mode, RGB, Sessions};

    #[test]
    fn gesture_requires_same_target_owner_and_no_drag() {
        let mut sessions = Sessions::default();
        let id = sessions.open(|| ()).unwrap();
        let other = sessions.open(|| ()).unwrap();
        let grid = Grid {
            rect: Rect::from_min_size(pos2(0., 0.), vec2(100., 20.)),
            cell: vec2(10., 20.),
            cols: 10,
            rows: 1,
        };
        let black = RGB { r: 0, g: 0, b: 0 };
        let screen = Screen {
            columns: 10,
            rows: 1,
            mode: Mode::NONE,
            scroll_offset: 0,
            history_size: 0,
            selection_line: None,
            background: black,
            cursor: None,
            cells: (0..10)
                .map(|column| CellView {
                    row: 0,
                    column,
                    character: 'x',
                    combining: vec![],
                    foreground: black,
                    background: black,
                    flags: Flags::empty(),
                })
                .collect(),
            links: vec![TerminalLink {
                cells: 1..9,
                address: "https://example.test/".into(),
                osc: false,
            }],
        };
        let event = |pressed, ctrl| Event::PointerButton {
            pos: pos2(25., 10.),
            button: PointerButton::Primary,
            pressed,
            modifiers: if ctrl {
                Modifiers::CTRL
            } else {
                Modifiers::NONE
            },
        };
        let ctx = Context::default();
        let mut gesture = Gesture::default();
        let input = |event: Event| RawInput {
            events: vec![Event::PointerMoved(pos2(25., 10.)), event],
            ..Default::default()
        };
        // Establish actual egui hit geometry, then press in the same widget.
        for events in [vec![], vec![event(true, true)]] {
            let _ = ctx.run_headless_ui(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response =
                        ui.interact(grid.rect, Id::unique("test-link"), Sense::click_and_drag());
                    if ui.input(|i| i.pointer.primary_down()) {
                        assert!(gesture.route(
                            &event(true, true),
                            &response,
                            &screen,
                            grid,
                            id,
                            true
                        ));
                    }
                },
            );
        }
        let _ = ctx.run_headless_ui(input(event(false, true)), |ui| {
            let response = ui.interact(grid.rect, Id::unique("test-link"), Sense::click_and_drag());
            // The caller cancels even in a keyboard-only frame, without
            // invoking the pointer reducer. A later release cannot open.
            assert!(ambiguous(&[Event::Text("x".into())]));
            gesture.cancel_press();
            assert!(gesture.press.as_ref().unwrap().canceled);
            // A different session also cannot release the old target.
            gesture.reconcile(&screen, grid, other);
            assert!(gesture.route(&event(false, true), &response, &screen, grid, other, false));
            assert!(!gesture.request_ready());
        });
        assert!(ambiguous(&[event(true, true), Event::PointerGone]));
        assert!(ambiguous(&[
            event(true, true),
            event(false, true),
            event(true, true)
        ]));
    }
}
