//! Размер модальных настроек: ограниченная геометрия и один жест захвата.

use eframe::egui::{
    self, Area, Context, CursorIcon, Id, LayerId, Order, PointerButton, Pos2, Rect, Sense, Ui,
    UiKind, Vec2, pos2, vec2,
};
use msstudio::session::SettingsWindowSize;

use crate::theme::metrics;

const ORDER: Order = Order::Foreground;
const INSET: Vec2 = vec2(16., 20.);
const EDGE: f32 = 6.;
const CORNER: f32 = 12.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Side {
    Left,
    Stationary,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Edges {
    x: Side,
    y: Side,
}

impl Edges {
    const ALL: [Self; 8] = {
        use Side::{Left as L, Right as R, Stationary as S};
        [
            Self { x: L, y: L },
            Self { x: S, y: L },
            Self { x: R, y: L },
            Self { x: L, y: S },
            Self { x: R, y: S },
            Self { x: L, y: R },
            Self { x: S, y: R },
            Self { x: R, y: R },
        ]
    };

    fn id(self, dialog: Id) -> Id {
        dialog.with(("resize", self))
    }

    fn from_id(id: Id, handle: Id) -> Option<Self> {
        Self::ALL.into_iter().find(|edge| edge.id(id) == handle)
    }

    fn cursor(self) -> CursorIcon {
        match (self.x, self.y) {
            (Side::Stationary, _) => CursorIcon::ResizeVertical,
            (_, Side::Stationary) => CursorIcon::ResizeHorizontal,
            (x, y) if x == y => CursorIcon::ResizeNwSe,
            _ => CursorIcon::ResizeNeSw,
        }
    }

    fn hit(self, rect: Rect) -> Rect {
        let span = |side, min: f32, max: f32, other| {
            let corner = CORNER.min((max - min) / 3.);
            let thickness = if other == Side::Stationary {
                EDGE.min(corner)
            } else {
                corner
            };
            match side {
                Side::Left => (min, min + thickness),
                Side::Stationary => (min + corner, max - corner),
                Side::Right => (max - thickness, max),
            }
        };
        let (left, right) = span(self.x, rect.left(), rect.right(), self.y);
        let (top, bottom) = span(self.y, rect.top(), rect.bottom(), self.x);
        Rect::from_min_max(pos2(left, top), pos2(right, bottom))
    }
}

fn points(size: SettingsWindowSize) -> Vec2 {
    let [x, y] = size.points().map(f32::from);
    vec2(x, y)
}

#[derive(Clone, Copy)]
struct Limits {
    bounds: Rect,
    center: Pos2,
    frame: Vec2,
}

impl Limits {
    fn new(viewport: Rect, frame: Vec2) -> Self {
        let inset = INSET.min(viewport.size() / 4.);
        let bounds = viewport.shrink2(inset);
        // Нативный заголовок сохраняет управление даже под модалью:
        // внутренние зоны захвата не должны пересекать его хитбоксы.
        let top = bounds
            .top()
            .max((viewport.top() + metrics::HEADER_HEIGHT + 1.).min(viewport.center().y));
        // В тесном окне используем свободное место между диалогом и
        // нативной нижней зоной захвата, не сжимая содержимое раньше времени.
        let min_bottom = (crate::ui::window::RESIZE_EDGE + 1.).min(inset.y);
        let bottom = (viewport.bottom() - top - f32::from(SettingsWindowSize::MIN[1]) - frame.y)
            .clamp(min_bottom, inset.y);
        Self {
            bounds: bounds
                .with_min_y(top)
                .with_max_y(viewport.bottom() - bottom),
            center: viewport.center(),
            frame,
        }
    }

    fn minimum(self) -> Vec2 {
        let [width, height] = SettingsWindowSize::MIN.map(f32::from);
        (vec2(width, height) + self.frame).min(self.bounds.size())
    }

    fn maximum(self) -> Vec2 {
        (Vec2::splat(f32::from(SettingsWindowSize::MAX)) + self.frame).min(self.bounds.size())
    }

    fn place(self, preferred: SettingsWindowSize, position: Option<Pos2>) -> Rect {
        let size = (points(preferred) + self.frame).min(self.maximum());
        let position = position.unwrap_or(self.center - size / 2.);
        let position = position.clamp(self.bounds.min, self.bounds.max - size);
        Rect::from_min_size(position, size)
    }
}

#[derive(Clone, Copy)]
struct Drag {
    edges: Edges,
    start: Rect,
    pointer: Pos2,
    current: Rect,
}

impl Drag {
    fn new(edges: Edges, start: Rect, pointer: Pos2) -> Self {
        Self {
            edges,
            start,
            pointer,
            current: start,
        }
    }

    fn moved(self, pointer: Pos2, limits: Limits) -> Rect {
        let delta = pointer - self.pointer;
        let minimum = limits.minimum();
        let maximum = limits.maximum();
        let (left, right) = resize_axis(
            self.edges.x,
            self.start.x_range(),
            limits.bounds.x_range(),
            delta.x,
            minimum.x,
            maximum.x,
        );
        let (top, bottom) = resize_axis(
            self.edges.y,
            self.start.y_range(),
            limits.bounds.y_range(),
            delta.y,
            minimum.y,
            maximum.y,
        );
        Rect::from_min_max(pos2(left, top), pos2(right, bottom))
    }

    fn committed(self, preferred: SettingsWindowSize, frame: Vec2) -> SettingsWindowSize {
        let before = self.start.size() - frame;
        let after = self.current.size() - frame;
        let mut next = preferred.points();
        // Не трогаем временно сжатую ось, если её размер не изменился.
        for (index, (old, new)) in [(before.x, after.x), (before.y, after.y)]
            .into_iter()
            .enumerate()
        {
            if old.round() != new.round() {
                next[index] = new.round() as u16;
            }
        }
        SettingsWindowSize::from_points(next).unwrap_or(preferred)
    }
}

fn resize_axis(
    side: Side,
    start: egui::Rangef,
    bounds: egui::Rangef,
    delta: f32,
    min: f32,
    max: f32,
) -> (f32, f32) {
    // Квантуем монотонно от исходной геометрии, а не суммируем округлённые кадры.
    let delta = delta.round();
    match side {
        Side::Left => {
            let low = bounds.min.max(start.max - max);
            let high = (start.max - min).max(low);
            ((start.min + delta).clamp(low, high), start.max)
        }
        Side::Right => {
            let high = bounds.max.min(start.min + max);
            let low = (start.min + min).min(high);
            (start.min, (start.max + delta).clamp(low, high))
        }
        Side::Stationary => (start.min, start.max),
    }
}

#[derive(Clone, Copy)]
struct State {
    limits: Limits,
    pixels_per_point: f32,
    position: Option<Pos2>,
    drag: Option<Drag>,
}

fn state_id(id: Id) -> Id {
    id.with("resize-state")
}

pub(super) fn active(ctx: &Context, id: Id) -> bool {
    ctx.data(|data| {
        data.get_temp::<State>(state_id(id))
            .is_some_and(|state| state.drag.is_some())
    })
}

pub(super) fn clear(ctx: &Context, id: Id) {
    ctx.data_mut(|data| data.remove::<State>(state_id(id)));
}

pub(super) struct Geometry {
    rect: Rect,
    pub size: Vec2,
    pub commit: Option<SettingsWindowSize>,
    pub dragging: bool,
}

impl Geometry {
    pub fn prepare(ctx: &Context, id: Id, preferred: SettingsWindowSize, frame: Vec2) -> Self {
        let limits = Limits::new(ctx.content_rect(), frame);
        let pixels_per_point = ctx.pixels_per_point();
        let previous = ctx.data(|data| data.get_temp::<State>(state_id(id)));
        let mut state = previous
            .filter(|saved| {
                saved.limits.bounds == limits.bounds
                    && saved.limits.center == limits.center
                    && saved.limits.frame == frame
                    && saved.pixels_per_point == pixels_per_point
            })
            .unwrap_or(State {
                limits,
                pixels_per_point,
                position: None,
                drag: None,
            });
        let mut rect = limits.place(preferred, state.position);
        let mut commit = None;
        let layer = LayerId::new(ORDER, id);
        let top = ctx.memory(|memory| memory.top_modal_layer()) == Some(layer);
        let available = top && !egui::Popup::is_any_open(ctx) && ctx.input(|input| input.focused);

        if available
            && let Some(edges) = ctx
                .drag_started_id()
                .and_then(|handle| Edges::from_id(id, handle))
            && let Some(pointer) = ctx.input(|input| {
                input
                    .pointer
                    .primary_down()
                    .then(|| input.pointer.press_origin())
                    .flatten()
            })
        {
            state.drag = Some(Drag::new(edges, rect, pointer));
        }
        if let Some(mut drag) = state.drag.take() {
            let handle = drag.edges.id(id);
            if available {
                let cancel = ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                if cancel {
                    ctx.stop_dragging();
                } else {
                    if let Some(pointer) = ctx.pointer_interact_pos() {
                        drag.current = drag.moved(pointer, limits);
                    }
                    if ctx.drag_stopped_id() == Some(handle)
                        && ctx.input(|input| input.pointer.button_released(PointerButton::Primary))
                    {
                        let next = drag.committed(preferred, frame);
                        if next != preferred {
                            state.position = Some(drag.current.min);
                            rect = limits.place(next, state.position);
                            commit = Some(next);
                        }
                    } else if ctx.is_being_dragged(handle)
                        && ctx.input(|input| input.pointer.primary_down())
                    {
                        rect = drag.current;
                        state.drag = Some(drag);
                    }
                }
            }
        }
        let dragging = state.drag.is_some();
        ctx.data_mut(|data| data.insert_temp(state_id(id), state));
        Self {
            rect,
            size: (rect.size() - frame).max(Vec2::ZERO),
            commit,
            dragging,
        }
    }

    pub fn area(&self, id: Id) -> Area {
        // Не используем сохранённый egui размер предыдущего кадра для
        // ограничения: границы уже рассчитаны для текущей позиции и размера.
        Area::new(id)
            .kind(UiKind::Modal)
            .order(ORDER)
            .sense(Sense::hover())
            .default_size(self.rect.size())
            .fixed_pos(self.rect.min)
            .constrain(false)
    }

    pub fn handles(&self, ui: &Ui, id: Id, rect: Rect) {
        if egui::Popup::is_any_open(ui.ctx()) {
            return;
        }
        for edge in Edges::ALL {
            ui.interact(edge.hit(rect), edge.id(id), Sense::DRAG)
                .on_hover_and_drag_cursor(edge.cursor());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;

    #[test]
    fn edges_anchor_opposite_sides_and_cannot_exceed_bounds() {
        let viewport = Rect::from_min_size(pos2(20., 35.), vec2(1180., 760.));
        let limits = Limits::new(viewport, vec2(2., 2.));
        let start = limits.place(SettingsWindowSize::default(), None);
        for edges in Edges::ALL {
            let pointer = edges.hit(start).center();
            let drag = Drag::new(edges, start, pointer);
            for offset in [
                vec2(-2_000., -2_000.),
                vec2(2_000., 2_000.),
                vec2(30., -50.),
            ] {
                let result = drag.moved(pointer + offset, limits);
                assert!(limits.bounds.contains_rect(result));
                assert!(result.top() > viewport.top() + metrics::HEADER_HEIGHT);
                assert!(result.size().x >= limits.minimum().x);
                assert!(result.size().y >= limits.minimum().y);
                if edges.x != Side::Left {
                    assert_eq!(result.left(), start.left());
                }
                if edges.x != Side::Right {
                    assert_eq!(result.right(), start.right());
                }
                if edges.y != Side::Left {
                    assert_eq!(result.top(), start.top());
                }
                if edges.y != Side::Right {
                    assert_eq!(result.bottom(), start.bottom());
                }
            }
        }
    }

    #[test]
    fn compact_viewport_keeps_the_preferred_unmoved_axis() {
        let saved = SettingsWindowSize::from_points([1040, 620]).unwrap();
        let small = Limits::new(
            Rect::from_min_size(Pos2::ZERO, vec2(960., 440.)),
            vec2(2., 2.),
        );
        let large = Limits::new(
            Rect::from_min_size(Pos2::ZERO, vec2(1280., 800.)),
            small.frame,
        );
        let start = small.place(saved, None);
        assert!(start.width() < 1040. && start.height() < 620.);
        let edge = Edges {
            x: Side::Right,
            y: Side::Stationary,
        };
        let pointer = edge.hit(start).center();
        let mut drag = Drag::new(edge, start, pointer);
        drag.current = drag.moved(pointer + vec2(80., 0.), small);
        assert_eq!(drag.committed(saved, small.frame), saved);
        drag.current = drag.moved(pointer - vec2(48., 0.), small);
        assert_eq!(drag.committed(saved, small.frame).points(), [878, 620]);
        assert_eq!(large.place(saved, None).size() - large.frame, points(saved));
    }

    #[test]
    fn modal_drag_changes_live_size_but_commits_only_on_release() {
        let ctx = Context::default();
        let id = Id::unique("settings-resize-test");
        let viewport = Rect::from_min_size(Pos2::ZERO, vec2(1180., 760.));
        let mut saved = SettingsWindowSize::default();
        let mut result = None;
        let mut run = |events| {
            let output = ctx.run_headless_ui(
                egui::RawInput {
                    screen_rect: Some(viewport),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let frame = egui::Frame::popup(ui.style()).inner_margin(0);
                    let geometry =
                        Geometry::prepare(ui.ctx(), id, saved, frame.total_margin().sum());
                    egui::Modal::new(id)
                        .area(geometry.area(id))
                        .frame(frame)
                        .show(ui.ctx(), |ui| {
                            let (rect, _) = ui.allocate_exact_size(geometry.size, Sense::hover());
                            geometry.handles(ui, id, rect);
                        });
                    result = Some((geometry.size, geometry.commit, geometry.dragging));
                    if let Some(commit) = geometry.commit {
                        saved = commit;
                    }
                },
            );
            (result.unwrap(), output.platform_output.cursor_icon)
        };
        run(vec![]);
        run(vec![]);
        let start = pos2(938., 563.);
        let end = start + vec2(100., 80.);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(
            run(vec![egui::Event::PointerMoved(start)]).1,
            CursorIcon::ResizeNwSe
        );
        assert_eq!(
            run(vec![button(start, true)]).0,
            (vec2(700., 370.), None, true)
        );
        assert_eq!(
            run(vec![egui::Event::PointerMoved(end)]).0,
            (vec2(800., 450.), None, true)
        );
        assert_eq!(
            run(vec![button(end, false)]).0,
            (
                vec2(800., 450.),
                SettingsWindowSize::from_points([800, 450]),
                false
            )
        );
        assert_eq!(run(vec![]).0, (vec2(800., 450.), None, false));
    }
}
