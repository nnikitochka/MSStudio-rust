//! Положение, размер и разделитель настроек: ограниченная геометрия и один жест захвата.

use eframe::egui::{
    self, Area, Context, CursorIcon, Id, LayerId, Order, PointerButton, Pos2, Rect, Sense, Ui,
    UiKind, Vec2, pos2, vec2,
};
use msstudio::session::{SettingsSidebarWidth, SettingsWindowPosition, SettingsWindowSize};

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

    fn place(self, preferred: SettingsWindowSize, position: SettingsWindowPosition) -> Rect {
        let size = (points(preferred) + self.frame).min(self.maximum());
        let span = self.bounds.size() - size;
        let mut origin = (self.center - size / 2.).clamp(self.bounds.min, self.bounds.max - size);
        for (axis, preferred) in position.basis_points().into_iter().enumerate() {
            if let Some(value) = preferred {
                origin[axis] = self.bounds.min[axis]
                    + (span[axis] * f32::from(value) / f32::from(SettingsWindowPosition::MAX))
                        .round();
            }
        }
        let origin = origin.clamp(self.bounds.min, self.bounds.max - size);
        Rect::from_min_size(origin, size)
    }

    fn committed_position(
        self,
        previous: SettingsWindowPosition,
        before: Rect,
        after: Rect,
    ) -> SettingsWindowPosition {
        let span = self.bounds.size() - after.size();
        let mut position = previous.basis_points();
        for (axis, axis_position) in position.iter_mut().enumerate() {
            // Если ось полностью занята, предпочтение недоступно, но не потеряно.
            if span[axis] >= 1.
                && (before.min[axis].round() != after.min[axis].round()
                    || before.size()[axis].round() != after.size()[axis].round())
            {
                let fraction =
                    ((after.min[axis] - self.bounds.min[axis]) / span[axis]).clamp(0., 1.);
                *axis_position =
                    Some((fraction * f32::from(SettingsWindowPosition::MAX)).round() as u16);
            }
        }
        SettingsWindowPosition::from_basis_points(position).unwrap_or(previous)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gesture {
    Resize(Edges),
    Move,
    Divider,
}

impl Gesture {
    fn id(self, dialog: Id) -> Id {
        match self {
            Self::Resize(edges) => edges.id(dialog),
            Self::Move => dialog.with(("settings-geometry", "move")),
            Self::Divider => dialog.with(("settings-geometry", "divider")),
        }
    }

    fn from_id(dialog: Id, handle: Id) -> Option<Self> {
        if Self::Move.id(dialog) == handle {
            Some(Self::Move)
        } else if Self::Divider.id(dialog) == handle {
            Some(Self::Divider)
        } else {
            Edges::from_id(dialog, handle).map(Self::Resize)
        }
    }
}

#[derive(Clone, Copy)]
struct Drag {
    gesture: Gesture,
    start_sidebar: Sidebar,
    current_sidebar: Sidebar,
    start: Rect,
    pointer: Pos2,
    current: Rect,
}

impl Drag {
    fn new(gesture: Gesture, start: Rect, pointer: Pos2, start_sidebar: Sidebar) -> Self {
        Self {
            gesture,
            start_sidebar,
            current_sidebar: start_sidebar,
            start,
            pointer,
            current: start,
        }
    }

    fn moved(self, pointer: Pos2, limits: Limits) -> Rect {
        let delta = pointer - self.pointer;
        let Gesture::Resize(edges) = self.gesture else {
            return if self.gesture == Gesture::Move {
                let origin = (self.start.min + vec2(delta.x.round(), delta.y.round()))
                    .clamp(limits.bounds.min, limits.bounds.max - self.start.size());
                Rect::from_min_size(origin, self.start.size())
            } else {
                self.start
            };
        };
        let minimum = limits.minimum();
        let maximum = limits.maximum();
        let (left, right) = resize_axis(
            edges.x,
            self.start.x_range(),
            limits.bounds.x_range(),
            delta.x,
            minimum.x,
            maximum.x,
        );
        let (top, bottom) = resize_axis(
            edges.y,
            self.start.y_range(),
            limits.bounds.y_range(),
            delta.y,
            minimum.y,
            maximum.y,
        );
        Rect::from_min_max(pos2(left, top), pos2(right, bottom))
    }

    fn sidebar(self, pointer: Pos2) -> Sidebar {
        self.start_sidebar
            .with_width(self.start_sidebar.width + (pointer.x - self.pointer.x).round())
    }

    fn committed_size(self, preferred: SettingsWindowSize, frame: Vec2) -> SettingsWindowSize {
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

/// Разделитель занимает отдельную полосу, не перекрывающую ни один виджет.
#[derive(Clone, Copy, Debug)]
pub(super) struct Sidebar {
    pub width: f32,
    pub gap: f32,
    min: f32,
    max: f32,
}

impl Sidebar {
    pub fn new(dialog_width: f32, measured: f32, preferred: Option<SettingsSidebarWidth>) -> Self {
        let gap = metrics::SPLITTER_MOUSE_ZONE.min(dialog_width * 0.1);
        let extent = (dialog_width - gap).max(0.);
        // При тесном окне обе половины сохраняют доступную долю.
        let max = extent - 240_f32.min(extent * 0.54);
        let min = 112_f32
            .min(extent * 0.4)
            .max(f32::from(SettingsSidebarWidth::MIN).min(max));
        let default = (dialog_width * 0.25)
            .clamp(168., 220.)
            .max(measured)
            .min(extent * 0.46);
        Self {
            width: preferred
                .map_or(default, |width| f32::from(width.points()))
                .clamp(min, max),
            gap,
            min,
            max,
        }
    }

    fn with_width(self, width: f32) -> Self {
        Self {
            width: width.clamp(self.min, self.max),
            ..self
        }
    }

    fn committed(self, previous: Self) -> Option<SettingsSidebarWidth> {
        // Автоматическое сжатие и упор в уже достигнутый предел ничего не записывают.
        (self.width.round() != previous.width.round())
            .then(|| SettingsSidebarWidth::from_points(self.width.round() as u16))
            .flatten()
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Preferences {
    pub size: SettingsWindowSize,
    pub position: SettingsWindowPosition,
    pub sidebar: Option<SettingsSidebarWidth>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Commit {
    Window {
        size: SettingsWindowSize,
        position: SettingsWindowPosition,
    },
    Sidebar(SettingsSidebarWidth),
}

#[derive(Clone, Copy)]
struct State {
    limits: Limits,
    pixels_per_point: f32,
    drag: Option<Drag>,
}

fn state_id(id: Id) -> Id {
    id.with("geometry-state")
}

pub(super) fn active(ctx: &Context, id: Id) -> bool {
    ctx.data(|data| {
        data.get_temp::<State>(state_id(id))
            .is_some_and(|state| state.drag.is_some())
    })
}

pub(super) fn clear(ctx: &Context, id: Id) {
    ctx.data_mut(|data| data.remove::<State>(state_id(id)));
    if ctx
        .dragged_id()
        .and_then(|handle| Gesture::from_id(id, handle))
        .is_some()
    {
        ctx.stop_dragging();
    }
}

pub(super) struct Geometry {
    rect: Rect,
    pub size: Vec2,
    pub sidebar: Sidebar,
    pub commit: Option<Commit>,
    pub dragging: bool,
}

impl Geometry {
    pub fn prepare(
        ctx: &Context,
        id: Id,
        preferred: Preferences,
        measured_side: f32,
        frame: Vec2,
    ) -> Self {
        let limits = Limits::new(ctx.content_rect(), frame);
        let pixels_per_point = ctx.pixels_per_point();
        let previous = ctx.data(|data| data.get_temp::<State>(state_id(id)));
        let compatible = previous.filter(|saved| {
            saved.limits.bounds == limits.bounds
                && saved.limits.center == limits.center
                && saved.limits.frame == frame
                && saved.pixels_per_point == pixels_per_point
        });
        if compatible.is_none() && previous.is_some_and(|saved| saved.drag.is_some()) {
            clear(ctx, id);
        }
        let mut state = compatible.unwrap_or(State {
            limits,
            pixels_per_point,
            drag: None,
        });
        let mut rect = limits.place(preferred.size, preferred.position);
        let sidebar_for =
            |rect: Rect| Sidebar::new(rect.width() - frame.x, measured_side, preferred.sidebar);
        let mut sidebar = sidebar_for(rect);
        let mut commit = None;
        let layer = LayerId::new(ORDER, id);
        let top = ctx.memory(|memory| memory.top_modal_layer()) == Some(layer);
        let available = top && !egui::Popup::is_any_open(ctx) && ctx.input(|input| input.focused);

        if available
            && let Some(gesture) = ctx
                .drag_started_id()
                .and_then(|handle| Gesture::from_id(id, handle))
            && let Some(pointer) = ctx.input(|input| {
                input
                    .pointer
                    .primary_down()
                    .then(|| input.pointer.press_origin())
                    .flatten()
            })
        {
            state.drag = Some(Drag::new(gesture, rect, pointer, sidebar));
        }
        // Включая кадр отпускания/отмены: клавиша подтверждения не должна
        // применить черновик одновременно с завершением жеста.
        let dragging = state.drag.is_some();
        if let Some(mut drag) = state.drag.take() {
            let handle = drag.gesture.id(id);
            if available {
                let cancel = ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                if cancel {
                    ctx.stop_dragging();
                } else {
                    if let Some(pointer) = ctx.pointer_interact_pos() {
                        drag.current = drag.moved(pointer, limits);
                        if drag.gesture == Gesture::Divider {
                            drag.current_sidebar = drag.sidebar(pointer);
                        }
                    }
                    if drag.gesture == Gesture::Divider {
                        sidebar = drag.current_sidebar;
                    }
                    if ctx.drag_stopped_id() == Some(handle)
                        && ctx.input(|input| input.pointer.button_released(PointerButton::Primary))
                    {
                        if drag.gesture == Gesture::Divider {
                            commit = sidebar.committed(drag.start_sidebar).map(Commit::Sidebar);
                            if commit.is_none() {
                                sidebar = sidebar_for(rect);
                            }
                        } else {
                            let size = drag.committed_size(preferred.size, frame);
                            let position = limits.committed_position(
                                preferred.position,
                                drag.start,
                                drag.current,
                            );
                            if size != preferred.size || position != preferred.position {
                                rect = limits.place(size, position);
                                sidebar = sidebar_for(rect);
                                commit = Some(Commit::Window { size, position });
                            }
                        }
                    } else if ctx.is_being_dragged(handle)
                        && ctx.input(|input| input.pointer.primary_down())
                    {
                        rect = drag.current;
                        if drag.gesture != Gesture::Divider {
                            sidebar = sidebar_for(rect);
                        }
                        state.drag = Some(drag);
                    } else {
                        sidebar = sidebar_for(rect);
                    }
                }
            } else if ctx.is_being_dragged(handle) {
                ctx.stop_dragging();
            }
        }
        ctx.data_mut(|data| data.insert_temp(state_id(id), state));
        Self {
            rect,
            size: (rect.size() - frame).max(Vec2::ZERO),
            sidebar,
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

    pub fn handles(&self, ui: &Ui, id: Id, outer: Rect, header: Rect, divider: Rect) {
        if egui::Popup::is_any_open(ui.ctx()) {
            return;
        }
        // Заголовок не отбирает захват у рамки и углов. Полоса разделителя
        // касается только тела диалога, а не заголовка или кнопок.
        let title = header
            .intersect(outer.shrink(EDGE))
            .with_min_y(header.top().max(outer.top() + CORNER));
        ui.interact(title, Gesture::Move.id(id), Sense::DRAG)
            .on_hover_and_drag_cursor(CursorIcon::Move);
        if divider.is_positive() && self.sidebar.max > self.sidebar.min {
            ui.interact(divider, Gesture::Divider.id(id), Sense::DRAG)
                .on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
        }
        for edge in Edges::ALL {
            ui.interact(edge.hit(outer), edge.id(id), Sense::DRAG)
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
        let start = limits.place(SettingsWindowSize::default(), Default::default());
        for edges in Edges::ALL {
            let pointer = edges.hit(start).center();
            let drag = Drag::new(
                Gesture::Resize(edges),
                start,
                pointer,
                Sidebar::new(start.width(), 193., None),
            );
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
        let start = small.place(saved, Default::default());
        assert!(start.width() < 1040. && start.height() < 620.);
        let edge = Edges {
            x: Side::Right,
            y: Side::Stationary,
        };
        let pointer = edge.hit(start).center();
        let mut drag = Drag::new(
            Gesture::Resize(edge),
            start,
            pointer,
            Sidebar::new(start.width(), 193., None),
        );
        drag.current = drag.moved(pointer + vec2(80., 0.), small);
        assert_eq!(drag.committed_size(saved, small.frame), saved);
        drag.current = drag.moved(pointer - vec2(48., 0.), small);
        assert_eq!(drag.committed_size(saved, small.frame).points(), [878, 620]);
        assert_eq!(
            large.place(saved, Default::default()).size() - large.frame,
            points(saved)
        );
    }

    #[test]
    fn position_clamps_and_recovers_without_overwriting_inaccessible_axis() {
        let limits = Limits::new(
            Rect::from_min_size(Pos2::ZERO, vec2(1180., 760.)),
            vec2(2., 2.),
        );
        let size = SettingsWindowSize::default();
        let initial = limits.place(size, Default::default());
        let drag = Drag::new(
            Gesture::Move,
            initial,
            initial.center(),
            Sidebar::new(700., 193., None),
        );
        let moved = drag.moved(initial.center() + vec2(5000., -5000.), limits);
        assert_eq!(moved.right(), limits.bounds.right());
        assert_eq!(moved.top(), limits.bounds.top());
        assert_eq!(moved.size(), initial.size());
        let position = limits.committed_position(Default::default(), initial, moved);
        assert_eq!(position.basis_points(), [Some(10_000), Some(0)]);
        assert_eq!(limits.place(size, position), moved);
        let compact = Limits::new(
            Rect::from_min_size(Pos2::ZERO, vec2(600., 590.)),
            limits.frame,
        );
        let clamped = compact.place(size, position);
        let below = clamped.translate(vec2(0., 90.));
        let new_position = compact.committed_position(position, clamped, below);
        assert_eq!(new_position.basis_points()[0], Some(10_000));
        assert_eq!(
            limits.place(size, new_position).right(),
            limits.bounds.right()
        );
        assert_eq!(limits.place(size, position), moved);
    }

    #[test]
    fn sidebar_uses_independent_preferred_width_and_minimums() {
        let preferred = SettingsSidebarWidth::from_points(310).unwrap();
        let normal = Sidebar::new(820., 193., Some(preferred));
        assert_eq!(normal.width, 310.);
        assert_eq!(normal.gap, metrics::SPLITTER_MOUSE_ZONE);
        let compact = Sidebar::new(336., 193., Some(preferred));
        assert!(compact.width < 310.);
        assert_eq!(compact.with_width(999.).committed(compact), None);
        let resized = normal.with_width(-1000.);
        assert_eq!(resized.width, normal.min);
        assert!(resized.committed(normal).is_some());
        assert_eq!(
            Sidebar::new(820., 193., Some(preferred)).width,
            normal.width
        );
        for width in [180., 240., 336., 480., 700., 1180.] {
            let layout = Sidebar::new(width, 193., Some(preferred));
            assert!(layout.min > 0. && layout.max < width - layout.gap);
            assert!(layout.with_width(9999.).width <= layout.max);
            assert!(layout.with_width(0.).width >= layout.min);
        }
    }

    #[test]
    fn title_and_divider_capture_commit_cancel_and_cursor_are_independent() {
        let ctx = Context::default();
        let id = Id::unique("settings-gestures-test");
        let viewport = Rect::from_min_size(Pos2::ZERO, vec2(1180., 760.));
        let mut saved = Preferences::default();
        let mut rect = Rect::NOTHING;
        let mut sidebar = 0.;
        let mut commit = None;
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
                        Geometry::prepare(ui.ctx(), id, saved, 193., frame.total_margin().sum());
                    egui::Modal::new(id)
                        .area(geometry.area(id))
                        .frame(frame)
                        .show(ui.ctx(), |ui| {
                            let (content, _) =
                                ui.allocate_exact_size(geometry.size, Sense::hover());
                            let header = content.with_max_y(content.top() + 38.);
                            let divider = content
                                .with_min_y(header.bottom() + 1.)
                                .with_min_x(content.left() + geometry.sidebar.width)
                                .with_max_x(
                                    content.left() + geometry.sidebar.width + geometry.sidebar.gap,
                                )
                                .with_max_y(content.bottom() - 52.);
                            geometry.handles(ui, id, frame.outer_rect(content), header, divider);
                        });
                    rect = geometry.rect;
                    sidebar = geometry.sidebar.width;
                    commit = geometry.commit;
                    match commit {
                        Some(Commit::Window { size, position }) => {
                            saved.size = size;
                            saved.position = position;
                        }
                        Some(Commit::Sidebar(width)) => saved.sidebar = Some(width),
                        None => {}
                    }
                },
            );
            (rect, sidebar, commit, output.platform_output.cursor_icon)
        };
        run(vec![]);
        let initial = run(vec![]);
        let start = initial.0.min + vec2(100., 22.);
        let end = start + vec2(-90., 70.);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(
            run(vec![egui::Event::PointerMoved(start)]).3,
            CursorIcon::Move
        );
        assert_eq!(run(vec![button(start, true)]).2, None);
        let live = run(vec![egui::Event::PointerMoved(end)]);
        assert_eq!(live.0, initial.0.translate(vec2(-90., 70.)));
        assert_eq!(live.1, initial.1);
        assert_eq!(live.2, None);
        let done = run(vec![button(end, false)]);
        assert_eq!(done.0, live.0);
        assert!(
            matches!(done.2, Some(Commit::Window { size, .. }) if size == SettingsWindowSize::default())
        );
        let start = done.0.min + vec2(done.1 + 4., 120.);
        let end = start + vec2(85., 55.);
        assert_eq!(
            run(vec![egui::Event::PointerMoved(start)]).3,
            CursorIcon::ResizeHorizontal
        );
        assert_eq!(run(vec![button(start, true)]).2, None);
        let resized = run(vec![egui::Event::PointerMoved(end)]);
        assert_eq!(resized.0, done.0);
        assert_eq!(resized.1, done.1 + 85.);
        assert_eq!(resized.2, None);
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(run(vec![escape]).1, done.1);
        assert_eq!(run(vec![button(end, false)]).2, None);
        run(vec![egui::Event::PointerMoved(start)]);
        run(vec![button(start, true)]);
        run(vec![egui::Event::PointerMoved(end)]);
        let committed = run(vec![button(end, false)]);
        assert_eq!(committed.0, done.0);
        assert_eq!(
            committed.2,
            Some(Commit::Sidebar(
                SettingsSidebarWidth::from_points((done.1 + 85.).round() as u16).unwrap()
            ))
        );
        assert_eq!(run(vec![]).1, committed.1);
    }

    #[test]
    fn modal_drag_changes_live_size_but_commits_only_on_release() {
        let ctx = Context::default();
        let id = Id::unique("settings-resize-test");
        let viewport = Rect::from_min_size(Pos2::ZERO, vec2(1180., 760.));
        let mut saved = Preferences::default();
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
                        Geometry::prepare(ui.ctx(), id, saved, 193., frame.total_margin().sum());
                    egui::Modal::new(id)
                        .area(geometry.area(id))
                        .frame(frame)
                        .show(ui.ctx(), |ui| {
                            let (rect, _) = ui.allocate_exact_size(geometry.size, Sense::hover());
                            let header = rect.with_max_y(rect.top() + 38.);
                            let divider = rect
                                .with_min_y(header.bottom() + 1.)
                                .with_min_x(rect.left() + geometry.sidebar.width)
                                .with_max_x(
                                    rect.left() + geometry.sidebar.width + geometry.sidebar.gap,
                                )
                                .with_max_y(rect.bottom() - 52.);
                            geometry.handles(ui, id, frame.outer_rect(rect), header, divider);
                        });
                    result = Some((geometry.size, geometry.commit.is_some(), geometry.dragging));
                    if let Some(Commit::Window { size, position }) = geometry.commit {
                        saved.size = size;
                        saved.position = position;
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
            (vec2(700., 370.), false, true)
        );
        assert_eq!(
            run(vec![egui::Event::PointerMoved(end)]).0,
            (vec2(800., 450.), false, true)
        );
        assert_eq!(
            run(vec![button(end, false)]).0,
            (vec2(800., 450.), true, true)
        );
        assert_eq!(run(vec![]).0, (vec2(800., 450.), false, false));
    }
}
