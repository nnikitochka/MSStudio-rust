//! Вертикальная полоса VT-истории: геометрия и захват IDEA поверх снимка,
//! без отдельного ScrollArea, копии строк или передачи ввода в PTY.
use crate::{
    theme::{Palette, metrics},
    ui::scroll::hover::HoverFade,
};
use eframe::egui::{Color32, Event, PointerButton, Rect, Sense, Stroke, StrokeKind, Ui};
use msstudio::terminal::{Mode, Screen, ScrollbackAction, TabId};

const PAGE_DELAY: f64 = 0.300;
const PAGE_PERIOD: f64 = 0.060;

pub(super) fn track(body: Rect) -> Rect {
    body.with_min_x((body.right() - metrics::TERMINAL_SCROLLBAR_HIT_WIDTH).max(body.left()))
}

#[derive(Clone, Copy)]
struct Bar {
    track: Rect,
    thumb: Rect,
    history: usize,
    top_line: usize,
}
impl Bar {
    fn new(track: Rect, screen: &Screen) -> Option<Self> {
        if screen.history_size == 0 || screen.mode.contains(Mode::ALT_SCREEN) {
            return None;
        }
        let history = screen.history_size;
        let top_line = history.saturating_sub(screen.scroll_offset);
        // BoundedRangeModel: extent / (extent + scrollback), min = 2 * 14.
        let height = (track.height() * screen.rows as f32 / (history + screen.rows) as f32)
            .round()
            .max(2. * metrics::TERMINAL_SCROLLBAR_HIT_WIDTH);
        if !track.is_positive() || height >= track.height() {
            return None;
        }
        let travel = track.height() - height;
        let y = track.top()
            + (travel * top_line as f32 / history as f32)
                .round()
                .min(travel);
        Some(Self {
            track,
            thumb: track.with_min_y(y).with_max_y(y + height),
            history,
            top_line,
        })
    }

    fn position(self, y: f32, grip: f32) -> ScrollbackAction {
        let travel = self.track.height() - self.thumb.height();
        let fraction =
            ((y - self.track.top() - grip.min(self.thumb.height())) / travel).clamp(0., 1.);
        let line = (fraction * self.history as f32).round() as usize;
        if line >= self.history {
            ScrollbackAction::Bottom
        } else {
            ScrollbackAction::TopLine(line)
        }
    }

    fn can_page(self, up: bool, y: f32) -> bool {
        if up {
            y < self.thumb.top() && self.top_line > 0
        } else {
            y > self.thumb.bottom() && self.top_line < self.history
        }
    }
}

#[derive(Clone, Copy)]
enum Capture {
    Thumb {
        button: PointerButton,
        grip: f32,
        y: f32,
    },
    Page {
        up: bool,
        next: Option<f64>,
    },
}
impl Capture {
    fn button(self) -> PointerButton {
        match self {
            Self::Thumb { button, .. } => button,
            Self::Page { .. } => PointerButton::Primary,
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    tab: Option<TabId>,
    track: Option<Rect>,
    active: bool,
    track_fade: HoverFade,
    thumb_fade: HoverFade,
    capture: Option<Capture>,
    // После скрытия, смены вкладки/режима или потери фокуса не передавать
    // оставшееся движение/отпускание ранее захваченной кнопки в VT-сетку.
    blocked: Option<PointerButton>,
}
pub(super) struct View<'a> {
    pub track: Rect,
    pub tab: TabId,
    pub screen: &'a Screen,
    pub palette: &'a Palette,
    pub interactive: bool,
    pub active: bool,
    pub cell_height: f32,
}

impl State {
    pub(super) fn lose_owner(&mut self) {
        if self.active {
            self.cancel();
        }
        self.active = false;
    }

    pub(super) fn cancel(&mut self) {
        if let Some(capture) = self.capture.take() {
            self.blocked = Some(capture.button());
        }
        self.track_fade = HoverFade::default();
        self.thumb_fade = HoverFade::default();
    }

    /// Возвращает владение мышиным пакетом (включая кадр отпускания).
    pub(super) fn draw(
        &mut self,
        ui: &mut Ui,
        view: View<'_>,
        mut apply: impl FnMut(ScrollbackAction),
    ) -> bool {
        let View {
            track,
            tab,
            screen,
            palette,
            interactive,
            active,
            cell_height,
        } = view;
        if self.tab != Some(tab) || self.track != Some(track) || self.active && !active {
            self.cancel();
        }
        self.tab = Some(tab);
        self.track = Some(track);
        self.active = active;
        let bar = Bar::new(track, screen);
        if !interactive || bar.is_none() {
            self.cancel();
        }
        let mut claimed = self.blocked.is_some() || self.capture.is_some();
        if self
            .blocked
            .is_some_and(|b| !ui.input(|i| i.pointer.button_down(b)))
        {
            self.blocked = None;
        }
        let Some(bar) = bar else {
            return claimed;
        };
        if !interactive || self.blocked.is_some() {
            paint(ui, bar, palette, 0., 0.);
            return claimed;
        }
        let response = ui.interact(
            track,
            ui.make_persistent_id(("terminal-scrollback", tab)),
            // В IDEA сам JScrollBar non-focusable; клавиатурный владелец не меняется.
            Sense::CLICK | Sense::DRAG,
        );
        let (now, latest, events) = ui.input(|i| {
            (
                i.time,
                i.pointer.latest_pos(),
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
                    .collect::<Vec<_>>(),
            )
        });
        let hover = response.contains_pointer();
        let track_opacity = self
            .track_fade
            .update(ui, now, hover || self.capture.is_some());
        for event in events {
            match event {
                Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    ..
                } if self.capture.is_none()
                    && matches!(button, PointerButton::Primary | PointerButton::Middle)
                    && bar.track.contains(pos)
                    && (response.is_pointer_button_down_on() || response.clicked_by(button))
                    && (bar.thumb.contains(pos) || track_opacity > 0.) =>
                {
                    claimed = true;
                    if bar.thumb.contains(pos) || button == PointerButton::Middle {
                        let grip = if bar.thumb.contains(pos) {
                            pos.y - bar.thumb.top()
                        } else {
                            bar.thumb.height() * 0.5
                        };
                        if !bar.thumb.contains(pos) {
                            apply(bar.position(pos.y, grip));
                        }
                        self.capture = Some(Capture::Thumb {
                            button,
                            grip,
                            y: pos.y,
                        });
                    } else {
                        let up = pos.y < bar.thumb.top();
                        apply(if up {
                            ScrollbackAction::PageUp
                        } else {
                            ScrollbackAction::PageDown
                        });
                        self.capture = Some(Capture::Page {
                            up,
                            next: Some(now + PAGE_DELAY),
                        });
                    }
                }
                Event::PointerMoved(pos) => {
                    if let Some(Capture::Thumb { button, grip, y }) = self.capture
                        && y != pos.y
                    {
                        apply(bar.position(pos.y, grip));
                        self.capture = Some(Capture::Thumb {
                            button,
                            grip,
                            y: pos.y,
                        });
                    }
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed: false,
                    ..
                } if self
                    .capture
                    .is_some_and(|capture| capture.button() == button) =>
                {
                    if let Some(Capture::Thumb { grip, y, .. }) = self.capture
                        && pos.y != y
                    {
                        apply(bar.position(pos.y, grip));
                    }
                    self.capture = None;
                }
                Event::MouseWheel { delta, .. }
                    if hover && self.capture.is_none() && delta.y != 0. =>
                {
                    claimed = true;
                    let n = (delta.y.abs() / cell_height).ceil().clamp(1., 12.) as i32;
                    // Колесо самой полосы всегда локально, даже в режиме xterm mouse reporting.
                    apply(ScrollbackAction::Lines(if delta.y > 0. { n } else { -n }));
                }
                _ => {}
            }
        }
        if self
            .capture
            .is_some_and(|capture| !ui.input(|i| i.pointer.button_down(capture.button())))
        {
            // Потерянный release, например после смены окна.
            self.capture = None;
        }
        if let Some(Capture::Page { up, mut next }) = self.capture {
            if latest.is_some_and(|pos| bar.can_page(up, pos.y)) {
                let timer = next.get_or_insert(now + PAGE_DELAY);
                if now >= *timer {
                    apply(if up {
                        ScrollbackAction::PageUp
                    } else {
                        ScrollbackAction::PageDown
                    });
                    *timer = now + PAGE_PERIOD;
                }
                ui.ctx()
                    .request_repaint_after_secs((*timer - now).max(0.001) as f32);
            } else {
                next = None;
            }
            self.capture = Some(Capture::Page { up, next });
        }
        claimed |= self.capture.is_some();
        let thumb_hot = matches!(self.capture, Some(Capture::Thumb { .. }))
            || (hover && latest.is_some_and(|p| bar.thumb.contains(p)));
        let thumb_opacity = self.thumb_fade.update(ui, now, thumb_hot);
        paint(ui, bar, palette, track_opacity, thumb_opacity);
        claimed
    }
}

fn rgba(value: u32, opacity: f32) -> Color32 {
    let [r, g, b, a] = value.to_be_bytes();
    Color32::from_rgba_unmultiplied(r, g, b, (f32::from(a) * opacity).round() as u8)
}
fn paint(ui: &Ui, bar: Bar, palette: &Palette, track_hover: f32, thumb_hover: f32) {
    let track = bar
        .track
        .with_min_x(bar.track.right() - metrics::TERMINAL_SCROLLBAR_TRACK_WIDTH);
    let painter = ui.painter().with_clip_rect(bar.track);
    if track_hover > 0. {
        painter.rect_filled(track, 0., rgba(palette.scroll_track_hover, track_hover));
    }
    let thumb_track = bar.thumb.with_min_x(track.left());
    let fill = thumb_track.shrink(metrics::SCROLLBAR_EDGE_INSET);
    let idle = palette.scroll_thumb.to_be_bytes()[3];
    let hot = palette.scroll_thumb_hover.to_be_bytes()[3];
    let alpha = (f32::from(idle) + f32::from(hot - idle) * thumb_hover).round() as u8;
    painter.rect_filled(
        fill,
        metrics::SCROLLBAR_WIDTH * 0.5,
        rgba((palette.scroll_thumb & 0xFFFFFF00) | u32::from(alpha), 1.),
    );
    if thumb_hover > 0. {
        painter.rect_stroke(
            thumb_track.shrink(1.),
            (metrics::SCROLLBAR_WIDTH + 2.) * 0.5,
            Stroke::new(1., rgba(palette.scroll_thumb_border_hover, thumb_hover)),
            StrokeKind::Inside,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ISLAND_DARK;
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::{Context, Modifiers, Pos2, RawInput, pos2, vec2};
    use msstudio::terminal::{RGB, Sessions};

    fn screen(history_size: usize, scroll_offset: usize) -> Screen {
        Screen {
            columns: 80,
            rows: 20,
            mode: Mode::MOUSE_MODE,
            scroll_offset,
            history_size,
            selection_line: None,
            background: RGB { r: 0, g: 0, b: 0 },
            cells: Vec::new(),
            cursor: None,
            links: Vec::new(),
        }
    }
    fn bounds() -> Rect {
        Rect::from_min_size(pos2(200., 20.), vec2(14., 280.))
    }
    fn press(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }
    #[test]
    fn range_extent_and_exact_endpoints_use_actual_history() {
        let mut screen = screen(80, 80);
        let top = Bar::new(bounds(), &screen).unwrap();
        assert_eq!(top.thumb.top(), bounds().top());
        assert_eq!(top.thumb.height(), 56.);
        screen.scroll_offset = 0;
        let bottom = Bar::new(bounds(), &screen).unwrap();
        assert_eq!(bottom.thumb.bottom(), bounds().bottom());
        assert_eq!(bottom.position(0., 10.), ScrollbackAction::TopLine(0));
        assert_eq!(bottom.position(500., 10.), ScrollbackAction::Bottom);
        screen.history_size = 3000;
        assert_eq!(Bar::new(bounds(), &screen).unwrap().thumb.height(), 28.);
        screen.mode = Mode::ALT_SCREEN;
        assert!(Bar::new(bounds(), &screen).is_none());
        screen.mode = Mode::NONE;
        screen.history_size = 0;
        assert!(Bar::new(bounds(), &screen).is_none());
    }

    struct Harness {
        context: Context,
        state: State,
        tabs: Sessions<()>,
        screen: Screen,
        time: f64,
        interactive: bool,
        active: bool,
    }
    impl Harness {
        fn new() -> Self {
            let mut tabs = Sessions::default();
            tabs.open(|| ()).unwrap();
            let mut harness = Self {
                context: Context::default(),
                state: State::default(),
                tabs,
                screen: screen(500, 0),
                time: 0.,
                interactive: true,
                active: true,
            };
            harness.frame(0., vec![]);
            harness
        }
        fn frame(&mut self, delay: f64, events: Vec<Event>) -> (bool, Vec<ScrollbackAction>) {
            self.time += delay;
            let mut actions = Vec::new();
            let mut claimed = false;
            self.context
                .run_headless_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400., 400.))),
                        time: Some(self.time),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        claimed = self.state.draw(
                            ui,
                            View {
                                track: bounds(),
                                tab: self.tabs.active_id().unwrap(),
                                screen: &self.screen,
                                palette: &ISLAND_DARK,
                                interactive: self.interactive,
                                active: self.active,
                                cell_height: 19.,
                            },
                            |action| actions.push(action),
                        );
                    },
                )
                .drop_without_applying_deltas();
            for action in &actions {
                let offset = self.screen.scroll_offset;
                self.screen.scroll_offset = match action {
                    ScrollbackAction::TopLine(line) => {
                        self.screen.history_size.saturating_sub(*line)
                    }
                    ScrollbackAction::Bottom => 0,
                    ScrollbackAction::PageUp => {
                        (offset + self.screen.rows).min(self.screen.history_size)
                    }
                    ScrollbackAction::PageDown => offset.saturating_sub(self.screen.rows),
                    ScrollbackAction::Lines(lines) => offset
                        .saturating_add_signed(*lines as isize)
                        .min(self.screen.history_size),
                };
            }
            (claimed, actions)
        }
    }
    #[test]
    fn thumb_capture_preserves_grip_crosses_viewport_and_never_reissues_on_idle() {
        let mut h = Harness::new();
        let grab = pos2(208., 278.);
        h.frame(0.01, vec![Event::PointerMoved(grab)]);
        let (claimed, actions) = h.frame(0.01, vec![press(grab, PointerButton::Primary, true)]);
        assert!(claimed);
        assert!(actions.is_empty()); // no jump on ordinary grab
        let moved = pos2(100., 17.);
        assert_eq!(
            h.frame(0.01, vec![Event::PointerMoved(moved)]),
            (true, vec![ScrollbackAction::TopLine(0)])
        );
        assert_eq!(h.frame(1., vec![]), (true, vec![]));
        let release = pos2(100., 340.);
        assert_eq!(
            h.frame(0.01, vec![press(release, PointerButton::Primary, false)]),
            (true, vec![ScrollbackAction::Bottom])
        );
        assert_eq!(h.frame(0.01, vec![]), (false, vec![]));
        assert_eq!(h.screen.scroll_offset, 0);
    }

    #[test]
    fn track_click_page_repeat_stop_and_middle_jump_do_not_change_focus() {
        let mut h = Harness::new();
        h.active = false; // scrollbar never claims keyboard focus
        let at = pos2(208., 50.);
        h.frame(0.01, vec![Event::PointerMoved(at)]);
        h.frame(0.30, vec![]);
        assert_eq!(
            h.frame(0.01, vec![press(at, PointerButton::Primary, true)]),
            (true, vec![ScrollbackAction::PageUp])
        );
        assert_eq!(h.frame(0.20, vec![]), (true, vec![]));
        assert_eq!(
            h.frame(0.11, vec![]),
            (true, vec![ScrollbackAction::PageUp])
        );
        assert_eq!(
            h.frame(0.07, vec![]),
            (true, vec![ScrollbackAction::PageUp])
        );
        let thumb = Bar::new(bounds(), &h.screen).unwrap().thumb.center();
        assert_eq!(
            h.frame(0.07, vec![Event::PointerMoved(thumb)]),
            (true, vec![])
        );
        assert_eq!(h.frame(1., vec![]), (true, vec![]));
        h.frame(0.01, vec![press(thumb, PointerButton::Primary, false)]);
        let middle = bounds().center();
        h.frame(0.01, vec![Event::PointerMoved(middle)]);
        assert_eq!(
            h.frame(0.01, vec![press(middle, PointerButton::Middle, true)]),
            (true, vec![ScrollbackAction::TopLine(250)])
        );
        assert_eq!(
            h.frame(0.01, vec![press(middle, PointerButton::Middle, false)]),
            (true, vec![])
        );
    }

    #[test]
    fn switching_tab_or_alt_screen_cancels_capture_and_suppresses_late_release() {
        let mut h = Harness::new();
        let grab = pos2(208., 278.);
        h.frame(0.01, vec![Event::PointerMoved(grab)]);
        assert!(
            h.frame(0.01, vec![press(grab, PointerButton::Primary, true)])
                .0
        );
        h.tabs.open(|| ()).unwrap();
        let late = pos2(100., 50.);
        assert_eq!(
            h.frame(0.01, vec![Event::PointerMoved(late)]),
            (true, vec![])
        );
        assert_eq!(
            h.frame(0.01, vec![press(late, PointerButton::Primary, false)]),
            (true, vec![])
        );
        assert_eq!(h.frame(0.01, vec![]), (false, vec![]));
        h.frame(0.01, vec![Event::PointerMoved(grab)]);
        assert!(
            h.frame(0.01, vec![press(grab, PointerButton::Primary, true)])
                .0
        );
        h.screen.mode = Mode::ALT_SCREEN;
        assert_eq!(
            h.frame(0.01, vec![Event::PointerMoved(late)]),
            (true, vec![])
        );
        assert_eq!(
            h.frame(0.01, vec![press(late, PointerButton::Primary, false)]),
            (true, vec![])
        );
        assert_eq!(h.frame(0.01, vec![]), (false, vec![]));
    }
}
