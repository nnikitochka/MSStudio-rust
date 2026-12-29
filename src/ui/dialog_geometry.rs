//! Положение, размер и необязательный разделитель внутренних окон IDE.

use eframe::egui::{
    self, Area, Context, CursorIcon, Id, LayerId, Order, PointerButton, Pos2, Rect, Sense, Stroke,
    Ui, UiKind, Vec2, pos2, vec2,
};
use msstudio::session::{
    DialogWindowKind, DialogWindowPosition as SettingsWindowPosition,
    DialogWindowSize as SettingsWindowSize, DialogWindowState, SettingsSidebarWidth,
};

use super::widgets::color;
use crate::theme::{Palette, metrics};

const ORDER: Order = Order::Foreground;
const INSET: Vec2 = vec2(16., 20.);
const EDGE: f32 = 6.;
const CORNER: f32 = 12.;
// Радиусы в логических пунктах; гистерезис не даёт дрожать у границы.
const CENTER_CAPTURE: f32 = 8.;
const CENTER_RELEASE: f32 = 14.;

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
    processes: bool,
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
            processes: false,
        }
    }

    fn processes(viewport: Rect) -> Self {
        Self {
            bounds: viewport,
            center: viewport.center(),
            frame: Vec2::ZERO,
            processes: true,
        }
    }

    fn kind(self) -> DialogWindowKind {
        if self.processes {
            DialogWindowKind::Processes
        } else {
            // Все полноразмерные диалоги имеют общий минимум.
            DialogWindowKind::Settings
        }
    }

    fn minimum(self) -> Vec2 {
        let [width, height] = self.kind().minimum_size().map(f32::from);
        (vec2(width, height) + self.frame).min(self.bounds.size())
    }

    fn maximum(self) -> Vec2 {
        (Vec2::splat(f32::from(SettingsWindowSize::MAX)) + self.frame).min(self.bounds.size())
    }

    fn centered_origin(self, size: Vec2) -> Pos2 {
        (self.center - size / 2.).clamp(self.bounds.min, self.bounds.max - size)
    }

    fn place(self, preferred: SettingsWindowSize, position: SettingsWindowPosition) -> Rect {
        let size = (points(preferred) + self.frame).min(self.maximum());
        let span = self.bounds.size() - size;
        let mut origin = self.centered_origin(size);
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

    fn basis_point(self, rect: Rect, axis: usize) -> Option<u16> {
        let span = self.bounds.size()[axis] - rect.size()[axis];
        if span < 1. {
            return None;
        }
        let fraction = ((rect.min[axis] - self.bounds.min[axis]) / span).clamp(0., 1.);
        Some((fraction * f32::from(SettingsWindowPosition::MAX)).round() as u16)
    }

    /// Начальная геометрия popup берётся из содержимого, а не из
    /// центрированного значения по умолчанию. Запоминаем её только в ходе жеста.
    fn process_initial(self, initial: Rect) -> (Preferences, Rect) {
        let kind = self.kind();
        let minimum = kind.minimum_size();
        let mut preferred_points = [initial.width(), initial.height()].map(|v| v.round() as u16);
        for (point, min) in preferred_points.iter_mut().zip(minimum) {
            *point = (*point).clamp(min, SettingsWindowSize::MAX);
        }
        let size = kind
            .size_from_points(preferred_points)
            .unwrap_or(kind.default_geometry().size);
        let actual_size = points(size).min(self.maximum());
        let origin = initial
            .min
            .clamp(self.bounds.min, self.bounds.max - actual_size);
        let rect = Rect::from_min_size(origin, actual_size);
        let position = SettingsWindowPosition::from_basis_points([
            self.basis_point(rect, 0),
            self.basis_point(rect, 1),
        ])
        .unwrap_or_default();
        (
            Preferences {
                size,
                position,
                sidebar: None,
            },
            rect,
        )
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
                *axis_position = self.basis_point(after, axis);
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

/// Захват по каждой оси независимо. Положение мыши всегда отсчитываем
/// от начала жеста, поэтому движение за пределы магнита освобождает окно.
#[derive(Clone, Copy, Default)]
struct CenterMagnet {
    moved: bool,
    snapped: [bool; 2],
}

impl CenterMagnet {
    fn origin(&mut self, start: Rect, delta: Vec2, limits: Limits) -> Pos2 {
        let raw = start.min + delta;
        let rounded = vec2(delta.x.round(), delta.y.round());
        let max = limits.bounds.max - start.size();
        let mut origin = (start.min + rounded).clamp(limits.bounds.min, max);
        if !self.moved && rounded == Vec2::ZERO {
            // Обычное нажатие заголовка не меняет положение окна.
            return origin;
        }
        let first = !self.moved;
        self.moved = true;
        let target = limits.centered_origin(start.size());
        let ideal = limits.center - start.size() / 2.;
        for (axis, snapped) in self.snapped.iter_mut().enumerate() {
            // Если шапка или тесный viewport не позволяют достичь истинного
            // центра, обычное ограничение остаётся единственным правилом.
            let available =
                max[axis] - limits.bounds.min[axis] >= 1. && ideal[axis] == target[axis];
            let latched = *snapped || (first && start.min[axis] == target[axis]);
            let radius = if latched {
                CENTER_RELEASE
            } else {
                CENTER_CAPTURE
            };
            *snapped = available && (raw[axis] - target[axis]).abs() <= radius;
            if *snapped {
                origin[axis] = target[axis];
            }
        }
        origin
    }

    fn committed(self, position: SettingsWindowPosition) -> SettingsWindowPosition {
        let mut points = position.basis_points();
        for (axis, snapped) in self.snapped.into_iter().enumerate() {
            if snapped {
                // None уже означает точное центрирование относительно IDE,
                // независимо от размера и масштаба, а не округлённую долю.
                points[axis] = None;
            }
        }
        SettingsWindowPosition::from_basis_points(points).unwrap_or(position)
    }
}

#[derive(Clone, Copy)]
struct Drag {
    gesture: Gesture,
    start_sidebar: Option<Sidebar>,
    current_sidebar: Option<Sidebar>,
    magnet: CenterMagnet,
    start: Rect,
    pointer: Pos2,
    current: Rect,
}

impl Drag {
    fn new(
        gesture: Gesture,
        start: Rect,
        pointer: Pos2,
        start_sidebar: impl Into<Option<Sidebar>>,
    ) -> Self {
        let start_sidebar = start_sidebar.into();
        Self {
            gesture,
            start_sidebar,
            current_sidebar: start_sidebar,
            magnet: CenterMagnet::default(),
            start,
            pointer,
            current: start,
        }
    }

    fn moved(&mut self, pointer: Pos2, limits: Limits) -> Rect {
        let delta = pointer - self.pointer;
        let Gesture::Resize(edges) = self.gesture else {
            return if self.gesture == Gesture::Move {
                let origin = if limits.processes {
                    let delta = vec2(delta.x.round(), delta.y.round());
                    (self.start.min + delta)
                        .clamp(limits.bounds.min, limits.bounds.max - self.start.size())
                } else {
                    self.magnet.origin(self.start, delta, limits)
                };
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

    fn sidebar(self, pointer: Pos2) -> Option<Sidebar> {
        self.start_sidebar
            .map(|sidebar| sidebar.with_width(sidebar.width + (pointer.x - self.pointer.x).round()))
    }

    fn committed_position(
        self,
        previous: SettingsWindowPosition,
        limits: Limits,
    ) -> SettingsWindowPosition {
        let position = limits.committed_position(previous, self.start, self.current);
        if limits.processes {
            position
        } else {
            self.magnet.committed(position)
        }
    }

    fn committed_size(self, preferred: SettingsWindowSize, limits: Limits) -> SettingsWindowSize {
        let before = self.start.size() - limits.frame;
        let after = self.current.size() - limits.frame;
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
        limits.kind().size_from_points(next).unwrap_or(preferred)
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

fn active(ctx: &Context, id: Id) -> bool {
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

/// Идентификатор не зависит от стадии загрузки, вкладки и активной сборки.
pub(super) fn dialog_id(kind: DialogWindowKind) -> Id {
    Id::unique(match kind {
        DialogWindowKind::Settings => "application-settings",
        DialogWindowKind::RunSettings => "server-run-settings",
        DialogWindowKind::JavaDownload => "server-java-download",
        DialogWindowKind::Projects => "project-manager",
        DialogWindowKind::Materials => "material-catalog",
        DialogWindowKind::PluginDependencies => "plugin-dependencies",
        DialogWindowKind::Processes => "download-progress-docked",
        DialogWindowKind::ResourceReadiness => "resource-readiness-window",
    })
}

fn owner_id() -> Id {
    Id::unique("full-dialog-geometry-owner")
}

pub(super) fn sync_owner(ctx: &Context, kind: Option<DialogWindowKind>) {
    let next = kind.map(dialog_id);
    let previous = ctx.data(|data| data.get_temp::<Id>(owner_id()));
    if previous != next {
        if let Some(id) = previous {
            clear(ctx, id);
        }
        ctx.data_mut(|data| {
            if let Some(id) = next {
                data.insert_temp(owner_id(), id);
            } else {
                data.remove::<Id>(owner_id());
            }
        });
    }
}

pub(super) fn active_owner(ctx: &Context) -> bool {
    ctx.data(|data| data.get_temp::<Id>(owner_id()))
        .is_some_and(|id| active(ctx, id))
}

pub(super) struct DialogResult<T> {
    pub actions: Vec<T>,
    pub geometry: Option<DialogWindowState>,
}

pub(super) struct ChromeLayout {
    pub header: Rect,
    pub body: Rect,
    pub footer: Rect,
}

/// Общий заголовок и ряд действий остаются вне прокручиваемого тела.
pub(super) fn chrome(ui: &Ui, rect: Rect, footer_height: f32, palette: &Palette) -> ChromeLayout {
    let header = rect.with_max_y(rect.top() + 38_f32.min(rect.height() / 2.));
    let footer = rect.with_min_y(
        rect.bottom() - footer_height.min((rect.height() - header.height() - 1.).max(0.)),
    );
    let body = rect
        .with_min_y(header.bottom() + 1.)
        .with_max_y(footer.top());
    for y in [header.bottom(), footer.top()] {
        ui.painter().line_segment(
            [pos2(rect.left(), y), pos2(rect.right(), y)],
            Stroke::new(1., color(palette.outline)),
        );
    }
    ChromeLayout {
        header,
        body,
        footer,
    }
}

pub(super) struct Geometry {
    rect: Rect,
    pub size: Vec2,
    pub sidebar: Option<Sidebar>,
    pub commit: Option<Commit>,
    pub dragging: bool,
    processes: bool,
}

impl Geometry {
    pub fn prepare(
        ctx: &Context,
        id: Id,
        preferred: Preferences,
        measured_side: Option<f32>,
        frame: Vec2,
    ) -> Self {
        let limits = Limits::new(ctx.content_rect(), frame);
        let rect = limits.place(preferred.size, preferred.position);
        Self::prepare_in(ctx, id, preferred, measured_side, limits, rect)
    }

    pub fn prepare_processes(
        ctx: &Context,
        id: Id,
        saved: Option<DialogWindowState>,
        initial: Rect,
    ) -> Self {
        let limits = Limits::processes(ctx.content_rect());
        let (preferred, rect) = if let Some(saved) = saved {
            (
                Preferences {
                    size: saved.size,
                    position: saved.position,
                    sidebar: None,
                },
                limits.place(saved.size, saved.position),
            )
        } else {
            limits.process_initial(initial)
        };
        Self::prepare_in(ctx, id, preferred, None, limits, rect)
    }

    fn prepare_in(
        ctx: &Context,
        id: Id,
        preferred: Preferences,
        measured_side: Option<f32>,
        limits: Limits,
        mut rect: Rect,
    ) -> Self {
        let frame = limits.frame;
        let pixels_per_point = ctx.pixels_per_point();
        let previous = ctx.data(|data| data.get_temp::<State>(state_id(id)));
        let compatible = previous.filter(|saved| {
            saved.limits.bounds == limits.bounds
                && saved.limits.center == limits.center
                && saved.limits.frame == frame
                && saved.limits.processes == limits.processes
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
        let sidebar_for = |rect: Rect| {
            measured_side
                .map(|measured| Sidebar::new(rect.width() - frame.x, measured, preferred.sidebar))
        };
        let mut sidebar = sidebar_for(rect);
        let mut commit = None;
        let layer = LayerId::new(ORDER, id);
        let top = ctx.memory(|memory| {
            if limits.processes {
                memory.top_modal_layer().is_none_or(|m| m == layer)
            } else {
                memory.top_modal_layer() == Some(layer)
            }
        });
        let available = top && !egui::Popup::is_any_open(ctx) && ctx.input(|input| input.focused);

        if available
            && let Some(gesture) = ctx
                .drag_started_id()
                .and_then(|handle| Gesture::from_id(id, handle))
            && (gesture != Gesture::Divider || sidebar.is_some())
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
                            commit = sidebar
                                .zip(drag.start_sidebar)
                                .and_then(|(current, start)| current.committed(start))
                                .map(Commit::Sidebar);
                            if commit.is_none() {
                                sidebar = sidebar_for(rect);
                            }
                        } else {
                            let size = drag.committed_size(preferred.size, limits);
                            let position = drag.committed_position(preferred.position, limits);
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
            processes: limits.processes,
        }
    }

    pub fn rect(&self) -> Rect {
        self.rect
    }

    pub fn popup_area(&self, id: Id) -> Area {
        Area::new(id)
            .kind(UiKind::Window)
            .order(Order::Middle)
            .sense(Sense::hover())
            .movable(false)
            .default_size(self.rect.size())
            .fixed_pos(self.rect.min)
            .constrain(false)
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

    pub fn suppress_confirmation(&self, ctx: &Context) {
        if self.dragging {
            // Захват или отпускание рамки не должны подтверждать черновик.
            ctx.input_mut(|input| {
                input.events.retain(|event| {
                    !matches!(
                        event,
                        egui::Event::Key {
                            key: egui::Key::Enter,
                            ..
                        }
                    )
                });
            });
        }
    }

    pub fn window_commit(&self) -> Option<DialogWindowState> {
        self.commit.and_then(|commit| match commit {
            Commit::Window { size, position } => Some(DialogWindowState { size, position }),
            Commit::Sidebar(_) => None,
        })
    }

    pub fn handles(
        &self,
        ui: &Ui,
        id: Id,
        outer: Rect,
        header: Rect,
        divider: Option<Rect>,
    ) -> Option<egui::Response> {
        if egui::Popup::is_any_open(ui.ctx())
            || (self.processes
                && ui.memory(|memory| {
                    memory
                        .top_modal_layer()
                        .is_some_and(|layer| layer != ui.layer_id())
                }))
        {
            return None;
        }
        // Заголовок не отбирает захват у рамки и углов. Полоса разделителя
        // касается только тела диалога, а не заголовка или кнопок.
        let title = header.intersect(outer.shrink2(vec2(CORNER, EDGE)));
        let grip = ui
            .interact(title, Gesture::Move.id(id), Sense::DRAG)
            .on_hover_and_drag_cursor(CursorIcon::Move);
        if let (Some(divider), Some(sidebar)) = (divider, self.sidebar)
            && divider.is_positive()
            && sidebar.max > sidebar.min
        {
            ui.interact(divider, Gesture::Divider.id(id), Sense::DRAG)
                .on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
        }
        for edge in Edges::ALL {
            ui.interact(edge.hit(outer), edge.id(id), Sense::DRAG)
                .on_hover_and_drag_cursor(edge.cursor());
        }
        Some(grip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;

    #[test]
    fn process_geometry_initial_fit_and_resize_limits_use_the_whole_viewport() {
        let viewport = Rect::from_min_size(pos2(10., 20.), vec2(1180., 760.));
        let limits = Limits::processes(viewport);
        let initial = Rect::from_min_size(pos2(900., 610.), vec2(330., 115.));
        let (preferred, rect) = limits.process_initial(initial);
        assert_eq!(rect.right(), viewport.right());
        assert_eq!(rect.top(), initial.top());
        assert_eq!(points(preferred.size), vec2(330., 115.));
        let edges = Edges {
            x: Side::Right,
            y: Side::Left,
        };
        let pointer = edges.hit(rect).center();
        let mut drag = Drag::new(Gesture::Resize(edges), rect, pointer, None);
        drag.current = drag.moved(pointer + vec2(-100., 100.), limits);
        assert_eq!(drag.current.size(), vec2(300., 100.));
        assert_eq!(drag.current.left(), rect.left());
        assert_eq!(drag.current.bottom(), rect.bottom());
        assert_eq!(
            drag.committed_size(preferred.size, limits).points(),
            [300, 100]
        );
        let small = Limits::processes(Rect::from_min_size(viewport.min, vec2(220., 90.)));
        let (preferred, rect) = small.process_initial(initial);
        assert_eq!(rect, small.bounds);
        assert_eq!(points(preferred.size), vec2(330., 115.));
        let mut drag = Drag::new(Gesture::Resize(edges), rect, rect.right_top(), None);
        drag.current = drag.moved(rect.right_top() + vec2(-200., 100.), small);
        assert_eq!(drag.current, rect);
        assert_eq!(drag.committed_size(preferred.size, small), preferred.size);
    }

    #[test]
    fn process_window_header_and_edges_commit_only_on_release_without_center_snap() {
        let ctx = Context::default();
        let id = dialog_id(DialogWindowKind::Processes);
        let viewport = Rect::from_min_size(Pos2::ZERO, vec2(1180., 760.));
        let initial = Rect::from_min_size(pos2(800., 590.), vec2(360., 140.));
        let mut saved = None;
        let mut rect = Rect::NOTHING;
        let mut commit = None;
        let mut run = |events| {
            let output = ctx.run_headless_ui(
                egui::RawInput {
                    screen_rect: Some(viewport),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let geometry = Geometry::prepare_processes(ui.ctx(), id, saved, initial);
                    assert!(geometry.sidebar.is_none());
                    geometry.popup_area(id).show(ui.ctx(), |ui| {
                        let (content, _) = ui.allocate_exact_size(geometry.size, Sense::hover());
                        let header = content.with_max_y(content.top() + 30.);
                        assert!(geometry.handles(ui, id, content, header, None).is_some());
                    });
                    assert!(ui.memory(|m| m.top_modal_layer().is_none()));
                    rect = geometry.rect();
                    commit = geometry.window_commit();
                    if commit.is_some() {
                        saved = commit;
                    }
                },
            );
            (rect, commit, output.platform_output.cursor_icon)
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        run(vec![]);
        assert_eq!(run(vec![]).0, initial);

        let body = initial.center();
        run(vec![egui::Event::PointerMoved(body)]);
        assert_eq!(run(vec![button(body, true)]).1, None);
        assert_eq!(
            run(vec![egui::Event::PointerMoved(body + vec2(-50., -50.))]).0,
            initial
        );
        assert_eq!(run(vec![button(body + vec2(-50., -50.), false)]).1, None);

        let start = initial.min + vec2(120., 18.);
        let near_center =
            Rect::from_center_size(viewport.center(), initial.size()).translate(vec2(5., -4.));
        let end = start + (near_center.min - initial.min);
        assert_eq!(
            run(vec![egui::Event::PointerMoved(start)]).2,
            CursorIcon::Move
        );
        assert_eq!(run(vec![button(start, true)]).1, None);
        let live = run(vec![egui::Event::PointerMoved(end)]);
        assert_eq!(live.0, near_center);
        assert_eq!(live.1, None);
        let done = run(vec![button(end, false)]);
        assert_eq!(done.0, near_center);
        assert_eq!(done.1.unwrap().size.points(), [360, 140]);
        assert_eq!(run(vec![]).0, near_center);

        let start = near_center.right_center() - vec2(3., 0.);
        let end = start + vec2(-200., 0.);
        assert_eq!(
            run(vec![egui::Event::PointerMoved(start)]).2,
            CursorIcon::ResizeHorizontal
        );
        assert_eq!(run(vec![button(start, true)]).1, None);
        let live = run(vec![egui::Event::PointerMoved(end)]);
        assert_eq!(live.0.width(), 300.);
        assert_eq!(live.0.height(), 140.);
        assert_eq!(live.0.min, near_center.min);
        assert_eq!(live.1, None);
        let done = run(vec![button(end, false)]);
        assert_eq!(done.0, live.0);
        assert_eq!(done.1.unwrap().size.points(), [300, 140]);
        assert_eq!(run(vec![]).0, live.0);
    }

    #[test]
    fn full_window_without_categories_has_no_divider_and_ids_are_independent() {
        let ctx = Context::default();
        let kind = DialogWindowKind::RunSettings;
        let preferred = kind.default_geometry();
        let id = dialog_id(kind);
        let mut size = Vec2::ZERO;
        let _ = ctx.run_headless_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1180., 760.))),
                ..Default::default()
            },
            |ui| {
                let geometry = Geometry::prepare(
                    ui.ctx(),
                    id,
                    Preferences {
                        size: preferred.size,
                        position: preferred.position,
                        sidebar: None,
                    },
                    None,
                    vec2(2., 2.),
                );
                assert!(geometry.sidebar.is_none());
                size = geometry.size;
                assert_eq!(geometry.rect.center(), ui.ctx().content_rect().center());
                sync_owner(ui.ctx(), Some(kind));
                assert!(!active_owner(ui.ctx()));
                sync_owner(ui.ctx(), Some(DialogWindowKind::Materials));
                assert!(!active_owner(ui.ctx()));
            },
        );
        assert_eq!(size, points(preferred.size));
        assert_ne!(id, dialog_id(DialogWindowKind::Settings));
        assert_ne!(id, dialog_id(DialogWindowKind::Projects));
        assert_ne!(id, dialog_id(DialogWindowKind::Materials));
    }

    #[test]
    fn edges_anchor_opposite_sides_and_cannot_exceed_bounds() {
        let viewport = Rect::from_min_size(pos2(20., 35.), vec2(1180., 760.));
        let limits = Limits::new(viewport, vec2(2., 2.));
        let start = limits.place(SettingsWindowSize::default(), Default::default());
        for edges in Edges::ALL {
            let pointer = edges.hit(start).center();
            let mut drag = Drag::new(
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
        assert_eq!(drag.committed_size(saved, small), saved);
        drag.current = drag.moved(pointer - vec2(48., 0.), small);
        assert_eq!(drag.committed_size(saved, small).points(), [878, 620]);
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
        let mut drag = Drag::new(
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
    fn center_magnet_captures_each_axis_releases_and_recaptures_without_drift() {
        let limits = Limits::new(
            Rect::from_min_size(pos2(20., 35.), vec2(1181., 761.)),
            vec2(2., 2.),
        );
        let centered = limits.place(
            SettingsWindowSize::from_points([820, 460]).unwrap(),
            Default::default(),
        );
        let start = centered.translate(vec2(-70., 40.));
        let pointer = start.left_top() + vec2(80., 22.);
        let mut drag = Drag::new(
            Gesture::Move,
            start,
            pointer,
            Sidebar::new(820., 193., None),
        );
        let cases = [
            (vec2(75., -10.), vec2(0., 30.)),
            (vec2(80., -35.), vec2(0., 0.)),
            (vec2(84., -53.), vec2(0., 0.)),
            (vec2(85., -55.), vec2(15., -15.)),
            // После выхода окно больше не удерживается в промежутке 8–14.
            (vec2(80., -50.), vec2(10., -10.)),
            (vec2(63., -20.), vec2(0., 20.)),
            (vec2(70., -40.), Vec2::ZERO),
        ];
        for (delta, offset) in cases {
            let actual = drag.moved(pointer + delta, limits);
            assert_eq!(actual, centered.translate(offset), "{delta:?}");
        }
    }

    #[test]
    fn snap_uses_existing_center_preference_and_leaves_inaccessible_axes_intact() {
        let limits = Limits::new(
            Rect::from_min_size(Pos2::ZERO, vec2(1181., 761.)),
            vec2(2., 2.),
        );
        let size = SettingsWindowSize::default();
        let previous = SettingsWindowPosition::from_basis_points([Some(2200), Some(7400)]).unwrap();
        let start = limits.place(size, previous);
        let centered = limits.place(size, Default::default());
        let pointer = start.left_top() + vec2(80., 22.);
        let mut drag = Drag::new(
            Gesture::Move,
            start,
            pointer,
            Sidebar::new(700., 193., None),
        );
        let dx = centered.left() - start.left();
        drag.current = drag.moved(pointer + vec2(dx + 5., 0.), limits);
        let position = drag.committed_position(previous, limits);
        assert_eq!(position.basis_points(), [None, Some(7400)]);
        assert_eq!(limits.place(size, position), drag.current);
        let shifted = Limits::new(
            Rect::from_min_size(pos2(31., 17.), vec2(1445., 812.)),
            limits.frame,
        );
        assert_eq!(shifted.place(size, position).center().x, shifted.center.x);

        let dy = centered.top() - start.top();
        drag.current = drag.moved(pointer + vec2(dx + 5., dy - 7.), limits);
        let position = drag.committed_position(previous, limits);
        assert_eq!(position, SettingsWindowPosition::default());
        assert_eq!(limits.place(size, position), centered);
        assert_eq!(shifted.place(size, position).center(), shifted.center);

        let compact = Limits::new(
            Rect::from_min_size(Pos2::ZERO, vec2(600., 590.)),
            limits.frame,
        );
        let start = compact.place(size, previous);
        let pointer = start.left_top() + vec2(80., 22.);
        let mut drag = Drag::new(
            Gesture::Move,
            start,
            pointer,
            Sidebar::new(start.width(), 193., None),
        );
        let dy = compact.centered_origin(start.size()).y - start.top();
        drag.current = drag.moved(pointer + vec2(100., dy + 3.), compact);
        assert_eq!(
            drag.committed_position(previous, compact).basis_points(),
            [Some(2200), None]
        );
    }

    #[test]
    fn no_motion_no_magnet_and_unreachable_center_uses_only_bounds() {
        let limits = Limits::new(
            Rect::from_min_size(Pos2::ZERO, vec2(1180., 760.)),
            vec2(2., 2.),
        );
        let size = SettingsWindowSize::default();
        let center = limits.place(size, Default::default());
        let start = center.translate(vec2(5., -4.));
        let pointer = start.left_top() + vec2(80., 22.);
        let mut drag = Drag::new(
            Gesture::Move,
            start,
            pointer,
            Sidebar::new(700., 193., None),
        );
        assert_eq!(drag.moved(pointer, limits), start);
        assert_eq!(drag.magnet.snapped, [false, false]);

        let pointer = center.left_top() + vec2(80., 22.);
        let mut drag = Drag::new(
            Gesture::Move,
            center,
            pointer,
            Sidebar::new(700., 193., None),
        );
        assert_eq!(drag.moved(pointer + vec2(12., -12.), limits), center);
        assert_eq!(
            drag.moved(pointer + vec2(15., -15.), limits),
            center.translate(vec2(15., -15.))
        );

        let tight = Limits::new(
            Rect::from_min_size(Pos2::ZERO, vec2(1180., 455.)),
            limits.frame,
        );
        let preferred = SettingsWindowPosition::from_basis_points([None, Some(5000)]).unwrap();
        let start = tight.place(size, preferred);
        assert!(tight.centered_origin(start.size()).y > tight.center.y - start.height() / 2.);
        let pointer = start.left_top() + vec2(80., 22.);
        let mut drag = Drag::new(
            Gesture::Move,
            start,
            pointer,
            Sidebar::new(700., 193., None),
        );
        let near = drag.moved(pointer - vec2(0., 4.), tight);
        assert_eq!(near.top(), start.top() - 4.);
        assert!(!drag.magnet.snapped[1]);
        let edge = drag.moved(pointer - vec2(0., 100.), tight);
        assert_eq!(edge.top(), tight.bounds.top());
        assert!(!drag.magnet.snapped[1]);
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
                    let geometry = Geometry::prepare(
                        ui.ctx(),
                        id,
                        saved,
                        Some(193.),
                        frame.total_margin().sum(),
                    );
                    egui::Modal::new(id)
                        .area(geometry.area(id))
                        .frame(frame)
                        .show(ui.ctx(), |ui| {
                            let (content, _) =
                                ui.allocate_exact_size(geometry.size, Sense::hover());
                            let header = content.with_max_y(content.top() + 38.);
                            let divider = content
                                .with_min_y(header.bottom() + 1.)
                                .with_min_x(content.left() + geometry.sidebar.unwrap().width)
                                .with_max_x(
                                    content.left()
                                        + geometry.sidebar.unwrap().width
                                        + geometry.sidebar.unwrap().gap,
                                )
                                .with_max_y(content.bottom() - 52.);
                            let _ = geometry.handles(
                                ui,
                                id,
                                frame.outer_rect(content),
                                header,
                                Some(divider),
                            );
                        });
                    rect = geometry.rect;
                    sidebar = geometry.sidebar.unwrap().width;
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

        // Перемещение чуть мимо центра защёлкивает обе оси только на время
        // жеста; при отпускании сохраняется точное семантическое центрирование.
        let start = committed.0.min + vec2(100., 22.);
        let end = start + (initial.0.min - committed.0.min) + vec2(5., -6.);
        run(vec![egui::Event::PointerMoved(start)]);
        assert_eq!(run(vec![button(start, true)]).2, None);
        let snapped = run(vec![egui::Event::PointerMoved(end)]);
        assert_eq!(snapped.0, initial.0);
        assert_eq!(snapped.2, None);
        let centered = run(vec![button(end, false)]);
        assert_eq!(centered.0, initial.0);
        assert_eq!(centered.1, committed.1);
        assert_eq!(
            centered.2,
            Some(Commit::Window {
                size: SettingsWindowSize::default(),
                position: SettingsWindowPosition::default(),
            })
        );
        assert_eq!(run(vec![]).0, initial.0);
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
                    let geometry = Geometry::prepare(
                        ui.ctx(),
                        id,
                        saved,
                        Some(193.),
                        frame.total_margin().sum(),
                    );
                    egui::Modal::new(id)
                        .area(geometry.area(id))
                        .frame(frame)
                        .show(ui.ctx(), |ui| {
                            let (rect, _) = ui.allocate_exact_size(geometry.size, Sense::hover());
                            let header = rect.with_max_y(rect.top() + 38.);
                            let divider = rect
                                .with_min_y(header.bottom() + 1.)
                                .with_min_x(rect.left() + geometry.sidebar.unwrap().width)
                                .with_max_x(
                                    rect.left()
                                        + geometry.sidebar.unwrap().width
                                        + geometry.sidebar.unwrap().gap,
                                )
                                .with_max_y(rect.bottom() - 52.);
                            let _ = geometry.handles(
                                ui,
                                id,
                                frame.outer_rect(rect),
                                header,
                                Some(divider),
                            );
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
