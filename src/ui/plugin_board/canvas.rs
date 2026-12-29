//! Камера и отрисовка уже проложенных маршрутов; никакой геометрии графа в кадре.

mod bridges;
pub(super) use bridges::BridgePlan;
use bridges::{bridge_interval, dash_at_crossing, dash_pitch, draw_bridged_vertical};

use super::super::widgets::color;
use super::details;
use crate::{
    localization::{Key, Localization},
    theme::Palette,
};
use eframe::egui::{
    Color32, CursorIcon, FontFamily, FontId, Painter, Pos2, Rect, Response, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2, pos2, vec2,
};
use msstudio_projects::plugin_graph::{
    DependencyGraph, DependencyTrace, GraphRelation, NodeStatus, Strength,
    layout::{
        ARROW_TIP_HALF, ARROW_TIP_LENGTH, BRIDGE_HALF_HEIGHT, BRIDGE_TRIM, BoardLayout, Route,
        WorldPoint, WorldRect,
    },
};

const MIN_ZOOM: f32 = 0.0001;
const MAX_ZOOM: f32 = 3.;
const WORLD_INSET: f32 = 18.;
const STROKE: f32 = 1.65;
const TIP_LENGTH: f32 = ARROW_TIP_LENGTH as f32;
const TIP_HALF: f32 = ARROW_TIP_HALF;

#[derive(Clone, Copy)]
pub(super) struct Scene<'a> {
    pub graph: &'a DependencyGraph,
    pub layout: &'a BoardLayout,
    pub nodes: Option<&'a [usize]>,
    pub relations: &'a [usize],
}

impl<'a> Scene<'a> {
    fn node(self, card: usize) -> usize {
        self.nodes.map_or(card, |indices| indices[card])
    }
    fn relation(self, edge: usize) -> (usize, &'a GraphRelation) {
        let index = self.relations[edge];
        (index, &self.graph.relations[index])
    }

    pub(super) fn anchor(self, selected: Option<usize>) -> Option<WorldRect> {
        if let Some(card) = selected
            .and_then(|node| {
                self.nodes
                    .map_or(Some(node), |nodes| nodes.binary_search(&node).ok())
            })
            .and_then(|card| self.layout.cards.get(card))
        {
            return Some(*card);
        }
        self.initial_card()
    }

    pub(super) fn initial_card(self) -> Option<WorldRect> {
        let local = |node| {
            self.nodes
                .map_or(Some(node), |nodes| nodes.binary_search(&node).ok())
        };
        let edges = self.relations.iter().filter_map(|&index| {
            let relation = self.graph.relations.get(index)?;
            Some((local(relation.source)?, local(relation.target)?))
        });
        initial_card(self.layout, edges)
    }
}

/// При первом открытии большой карты показываем наиболее связанный узел.
/// Степень считаем по видимым стрелкам, без искусственных транзитивных рёбер.
/// При равенстве сохраняем прежний детерминированный порядок слева направо.
fn initial_card(
    layout: &BoardLayout,
    edges: impl Iterator<Item = (usize, usize)>,
) -> Option<WorldRect> {
    let mut degree = vec![0usize; layout.cards.len()];
    for (from, to) in edges {
        if from != to && from < degree.len() && to < degree.len() {
            degree[from] += 1;
            degree[to] += 1;
        }
    }
    layout
        .cards
        .iter()
        .enumerate()
        .min_by_key(|&(index, card)| (std::cmp::Reverse(degree[index]), card.x, card.y, index))
        .map(|(_, card)| *card)
}

#[derive(Clone, Copy)]
pub(super) struct Camera {
    center: Pos2,
    pub zoom: f32,
    fit: bool,
    initial: bool,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            center: Pos2::ZERO,
            zoom: 1.,
            fit: true,
            initial: true,
        }
    }
}

impl Camera {
    pub fn fit(&mut self) {
        self.fit = true;
        self.initial = false;
    }

    pub fn prepare(&mut self, view: Rect, bounds: WorldRect) {
        if self.fit {
            self.center = pos2(
                bounds.x as f32 + 0.5 * bounds.width as f32,
                bounds.y as f32 + 0.5 * bounds.height as f32,
            );
            let inset = WORLD_INSET.min(view.size().min_elem() * 0.07);
            let available = (view.size() - Vec2::splat(2. * inset)).max(Vec2::splat(1.));
            self.zoom = (available.x / (bounds.width.max(1) as f32))
                .min(available.y / (bounds.height.max(1) as f32))
                .clamp(MIN_ZOOM, 1.);
        }
    }

    pub fn prepare_scene(
        &mut self,
        view: Rect,
        layout: &BoardLayout,
        anchor: impl FnOnce() -> Option<WorldRect>,
    ) {
        self.prepare(view, layout.bounds);
        if std::mem::take(&mut self.initial)
            && self.zoom < 0.70
            && let Some(card) = anchor()
        {
            // Показываем читаемый связанный узел, ограничивая пустые поля.
            // Замыкание вычисляет степень только один раз при открытии.
            self.center_card(card, view);
            let inset = WORLD_INSET.min(view.size().min_elem() * 0.07);
            let horizontal = ((view.width() - 2. * inset).max(1.) / card.width.max(1) as f32)
                .clamp(MIN_ZOOM, MAX_ZOOM);
            self.zoom = self.zoom.min(horizontal);
            let half = view.size() / (2. * self.zoom);
            let pad = inset / self.zoom;
            let fit_axis = |value: f32, start: f32, extent: f32, half: f32| {
                let margin = (half - pad).max(0.);
                let low = start + margin;
                let high = start + extent - margin;
                if low <= high {
                    value.clamp(low, high)
                } else {
                    start + extent * 0.5
                }
            };
            self.center = pos2(
                fit_axis(
                    self.center.x,
                    layout.bounds.x as f32,
                    layout.bounds.width as f32,
                    half.x,
                ),
                fit_axis(
                    self.center.y,
                    layout.bounds.y as f32,
                    layout.bounds.height as f32,
                    half.y,
                ),
            );
        }
    }

    pub fn center_card(&mut self, card: WorldRect, view: Rect) {
        // Поиск делает карточку читаемой. В тесном холсте не увеличиваем
        // масштаб сверх того, что помещает карточку, если пользователь уже
        // не выбрал больший масштаб. При большом масштабе виден её заголовок.
        let inset = WORLD_INSET.min(view.size().min_elem() * 0.07);
        let horizontal = ((view.width() - 2. * inset).max(1.) / card.width.max(1) as f32)
            .clamp(MIN_ZOOM, MAX_ZOOM);
        self.zoom = self.zoom.max(0.85_f32.min(horizontal));
        let margin = ((view.size() / 2. - Vec2::splat(inset)) / self.zoom).max(Vec2::ZERO);
        self.center = pos2(
            card.x as f32 + (card.width as f32 / 2.).min(margin.x),
            card.y as f32 + (card.height as f32 / 2.).min(30.).min(margin.y),
        );
        self.fit = false;
        self.initial = false;
    }

    pub fn screen(&self, view: Rect, x: f32, y: f32) -> Pos2 {
        view.center() + (pos2(x, y) - self.center) * self.zoom
    }

    fn world(&self, view: Rect, point: Pos2) -> Pos2 {
        self.center + (point - view.center()) / self.zoom
    }

    fn point(&self, view: Rect, p: WorldPoint) -> Pos2 {
        self.screen(view, p.x as f32, p.y as f32)
    }

    fn rect(&self, view: Rect, rect: WorldRect) -> Rect {
        Rect::from_min_size(
            self.screen(view, rect.x as f32, rect.y as f32),
            vec2(rect.width as f32, rect.height as f32) * self.zoom,
        )
    }

    pub fn zoom_at(&mut self, view: Rect, point: Pos2, factor: f32) {
        let anchor = self.world(view, point);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.center = anchor - (point - view.center()) / self.zoom;
        self.fit = false;
    }

    pub fn original(&mut self) {
        self.zoom = 1.;
        self.fit = false;
    }

    fn pan(&mut self, delta: Vec2) {
        self.center -= delta / self.zoom;
        self.fit = false;
    }
}

#[derive(Clone, Copy)]
enum Hover {
    Node(usize),
    Edge(usize),
}

pub(super) enum Pick {
    Node(usize),
    Edge(usize),
    Empty,
}

fn clip_line(a: Pos2, b: Pos2, view: Rect) -> Option<(Pos2, Pos2)> {
    let line = Rect::from_two_pos(a, b);
    if !line.intersects(view) {
        return None;
    }
    // Маршруты ортогональные. Отсекаем невидимую часть ДО рисования
    // пунктира, чтобы масштаб длинной цепочки не создавал тысячи штрихов.
    if a.y == b.y {
        Some((
            pos2(a.x.clamp(view.left(), view.right()), a.y),
            pos2(b.x.clamp(view.left(), view.right()), b.y),
        ))
    } else {
        Some((
            pos2(a.x, a.y.clamp(view.top(), view.bottom())),
            pos2(b.x, b.y.clamp(view.top(), view.bottom())),
        ))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Ink {
    start: Color32,
    end: Color32,
}

impl Ink {
    fn flat(color: Color32) -> Self {
        Self {
            start: color,
            end: color,
        }
    }

    fn at(self, t: f32) -> Color32 {
        if self.start == self.end {
            self.start
        } else {
            self.start.lerp_to_gamma(self.end, t.clamp(0., 1.))
        }
    }

    fn range(self, a: f32, b: f32) -> Self {
        Self {
            start: self.at(a),
            end: self.at(b),
        }
    }
}

fn trace_ink(palette: &Palette, t: f32) -> Color32 {
    color(palette.success).lerp_to_gamma(color(palette.dependency_trace_leaf), t)
}

#[derive(Clone, Copy)]
struct ArrowHead {
    tip: Pos2,
    base: Pos2,
    normal: Vec2,
}

impl ArrowHead {
    fn paint(self, painter: &Painter, ink: Color32, view: Rect) {
        let points = [self.tip, self.base + self.normal, self.base - self.normal];
        if Rect::from_points(&points).intersects(view) {
            painter.add(Shape::convex_polygon(points.to_vec(), ink, Stroke::NONE));
        }
    }

    fn contains(self, point: Pos2) -> bool {
        let delta = point - self.tip;
        let axis = self.base - self.tip;
        let axis_square = axis.length_sq();
        let normal_square = self.normal.length_sq();
        if axis_square == 0. || normal_square == 0. {
            return false;
        }
        let longitudinal = delta.dot(axis) / axis_square;
        let transverse = delta.dot(self.normal) / normal_square;
        (0. ..=1.).contains(&longitudinal) && transverse.abs() <= longitudinal
    }
}

#[derive(Clone, Copy)]
struct SegmentGeometry {
    // Исходный отрезок сохраняет фазу штрихов и положение градиента.
    start: Pos2,
    end: Pos2,
    shaft_start: Pos2,
    shaft_end: Pos2,
    start_head: Option<ArrowHead>,
    end_head: Option<ArrowHead>,
}

impl SegmentGeometry {
    fn new(a: Pos2, b: Pos2, zoom: f32, start_head: bool, end_head: bool) -> Self {
        let mut segment = Self {
            start: a,
            end: b,
            shaft_start: a,
            shaft_end: b,
            start_head: None,
            end_head: None,
        };
        let heads = u8::from(start_head) + u8::from(end_head);
        if heads == 0 {
            return segment;
        }
        let distance = a.distance(b);
        if distance <= f32::EPSILON {
            return segment;
        }
        let direction = (b - a) / distance;
        // На коротком двунаправленном отрезке оба наконечника делят место,
        // оставляя ненулевую ножку и сохраняя пропорции треугольников.
        let reserve = zoom.min(distance / 8.);
        let head_length = (TIP_LENGTH * zoom).min((distance - reserve) / f32::from(heads));
        let normal = vec2(-direction.y, direction.x) * (TIP_HALF * head_length / TIP_LENGTH);
        if start_head {
            segment.shaft_start = a + direction * head_length;
            segment.start_head = Some(ArrowHead {
                tip: a,
                base: segment.shaft_start,
                normal: -normal,
            });
        }
        if end_head {
            segment.shaft_end = b - direction * head_length;
            segment.end_head = Some(ArrowHead {
                tip: b,
                base: segment.shaft_end,
                normal,
            });
        }
        segment
    }
}

fn route_segment(
    camera: &Camera,
    view: Rect,
    route: &Route,
    segment: usize,
    reciprocal: bool,
) -> SegmentGeometry {
    SegmentGeometry::new(
        camera.point(view, route.points[segment]),
        camera.point(view, route.points[segment + 1]),
        camera.zoom,
        segment == 0 && reciprocal,
        segment + 2 == route.points.len(),
    )
}

fn draw_line(
    painter: &Painter,
    geometry: SegmentGeometry,
    view: Rect,
    ink: Ink,
    width: f32,
    soft: bool,
    zoom: f32,
) {
    let a = geometry.start;
    let b = geometry.end;
    let Some((c, d)) = clip_line(geometry.shaft_start, geometry.shaft_end, view) else {
        return;
    };
    if c == d {
        return;
    }
    if !soft && ink.start == ink.end {
        painter.line_segment([c, d], Stroke::new(width, ink.start));
        return;
    }
    let distance = a.distance(b);
    if distance <= f32::EPSILON {
        return;
    }
    let direction = (b - a) / distance;
    let visible_start = (c - a).dot(direction);
    let visible_end = (d - a).dot(direction);
    if !soft {
        // Шейдер интерполирует вершины одного сглаженного штриха. Положение
        // цвета привязано к полному отрезку, а не к краям видимого холста.
        let stroke = eframe::egui::epaint::PathStroke::new_uv(width, move |_, p| {
            ink.at((p - a).dot(direction) / distance)
        });
        painter.add(Shape::line(vec![c, d], stroke));
        return;
    }
    let pitch = dash_pitch(zoom, view);
    let dash = pitch * 0.40;
    let mut at = (visible_start / pitch).floor() * pitch;
    while at < visible_end {
        let start = at.max(visible_start);
        let end = (at + dash).min(visible_end);
        if end > start {
            let rgb = ink.at((start + end) / (2. * distance));
            painter.line_segment(
                [a + direction * start, a + direction * end],
                Stroke::new(width, rgb),
            );
        }
        let next = at + pitch;
        if next <= at {
            break;
        }
        at = next;
    }
}

fn bridge_mask(a: Pos2, b: Pos2, zoom: f32, view: Rect) -> Option<Rect> {
    if a.y != b.y {
        return None;
    }
    let trim = BRIDGE_TRIM as f32 * zoom;
    let half = BRIDGE_HALF_HEIGHT as f32 * zoom;
    // Просвет продолжается и под треугольником, чтобы поперечная стрелка
    // не проступала сквозь наконечник. Запас у порта и поворота прежний.
    let left = a.x.min(b.x) + trim;
    let right = a.x.max(b.x) - trim;
    if left >= right {
        return None;
    }
    let mask = Rect::from_min_max(pos2(left, a.y - half), pos2(right, a.y + half)).intersect(view);
    mask.is_positive().then_some(mask)
}

#[derive(Clone, Copy)]
struct EdgeHit {
    distance: f32,
    projection: Pos2,
    route: usize,
    route_pos: usize,
    segment: usize,
}

#[cfg(test)]
fn edge_at(
    camera: &Camera,
    view: Rect,
    layout: &BoardLayout,
    pointer: Pos2,
    reciprocal: impl Fn(usize) -> bool,
) -> Option<usize> {
    edge_at_with_plan(camera, view, layout, pointer, reciprocal, None)
}

fn edge_at_with_plan(
    camera: &Camera,
    view: Rect,
    layout: &BoardLayout,
    pointer: Pos2,
    reciprocal: impl Fn(usize) -> bool,
    bridge: Option<(Scene<'_>, &BridgePlan, f32)>,
) -> Option<usize> {
    let (mut horizontal, mut vertical): (Option<EdgeHit>, Option<EdgeHit>) = (None, None);
    let limit = (camera.zoom * 3.).clamp(2., 6.);
    let mut head_hit = None;
    for (route_pos, route) in layout.routes.iter().enumerate() {
        let both = reciprocal(route.edge);
        for id in 0..route.points.len().saturating_sub(1) {
            let geometry = route_segment(camera, view, route, id, both);
            if [geometry.start_head, geometry.end_head]
                .into_iter()
                .flatten()
                .any(|head| head.contains(pointer))
            {
                // Наконечники рисуются после линий; последнее видимое ребро
                // также получает приоритет над остальными при наведении.
                head_hit = Some(route.edge);
            }
            let a = geometry.shaft_start;
            let b = geometry.shaft_end;
            if !Rect::from_two_pos(a, b).expand(limit).contains(pointer) {
                continue;
            }
            let delta = b - a;
            let within =
                ((pointer - a).dot(delta) / delta.length_sq().max(f32::EPSILON)).clamp(0., 1.);
            let projection = a + delta * within;
            let distance = pointer.distance(projection);
            let best = if a.y == b.y {
                &mut horizontal
            } else {
                &mut vertical
            };
            if distance <= limit && best.is_none_or(|old| distance < old.distance) {
                *best = Some(EdgeHit {
                    distance,
                    projection,
                    route: route.edge,
                    route_pos,
                    segment: id,
                });
            }
        }
    }
    if head_hit.is_some() {
        return head_hit;
    }
    // Если в точке пересечения верхняя линия попала в пустую фазу
    // пунктира, видимая вертикаль получает приоритет и при равной дистанции.
    let upper_dash_gap = match (vertical, horizontal, bridge) {
        (Some(under), Some(upper), Some((scene, plan @ BridgePlan::Exact(_), pixels))) => {
            let route = &layout.routes[upper.route_pos];
            let relation = scene.relation(route.edge).1;
            relation.strength == Strength::Soft
                && plan
                    .events(under.route_pos, under.segment)
                    .iter()
                    .any(|event| {
                        if (event.horizontal_route, event.horizontal_segment)
                            != (upper.route_pos, upper.segment)
                        {
                            return false;
                        }
                        let point = camera.point(view, event.point);
                        if point.distance(pointer) > limit {
                            return false;
                        }
                        let geometry = route_segment(
                            camera,
                            view,
                            route,
                            upper.segment,
                            reciprocal(route.edge),
                        );
                        !dash_at_crossing(geometry, point, camera.zoom, view, pixels)
                            && !dash_at_crossing(
                                geometry,
                                upper.projection,
                                camera.zoom,
                                view,
                                pixels,
                            )
                    })
        }
        _ => false,
    };
    if let Some(under) = vertical
        && (upper_dash_gap || horizontal.is_none_or(|upper| under.distance < upper.distance))
    {
        // Проверяем ту же маску, которой рисуется просвет. Ближайшая
        // вертикаль в просвете невидима и не должна перехватывать подсказку.
        // Второй проход линейный и выполняется лишь при наведении.
        let masked = if let Some((scene, plan @ BridgePlan::Exact(_), pixels)) = bridge {
            let route = &layout.routes[under.route_pos];
            let geometry =
                route_segment(camera, view, route, under.segment, reciprocal(route.edge));
            plan.events(under.route_pos, under.segment)
                .iter()
                .any(|event| {
                    bridge_interval(event, scene, camera, view, pixels, geometry).is_some_and(
                        |(lo, hi)| lo <= under.projection.y && under.projection.y <= hi,
                    )
                })
        } else {
            layout.routes.iter().any(|route| {
                route.points.windows(2).any(|pair| {
                    bridge_mask(
                        camera.point(view, pair[0]),
                        camera.point(view, pair[1]),
                        camera.zoom,
                        view,
                    )
                    .is_some_and(|mask| mask.contains(under.projection))
                })
            })
        };
        if !masked {
            return Some(under.route);
        }
    }
    horizontal.map(|upper| upper.route)
}

#[cfg(test)]
fn hit(camera: &Camera, view: Rect, scene: Scene<'_>, pointer: Pos2) -> Option<Hover> {
    hit_with_plan(camera, view, scene, pointer, None)
}
fn hit_with_plan(
    camera: &Camera,
    view: Rect,
    scene: Scene<'_>,
    pointer: Pos2,
    bridge: Option<(&BridgePlan, f32)>,
) -> Option<Hover> {
    if !view.contains(pointer) {
        return None;
    }
    for (index, card) in scene.layout.cards.iter().enumerate() {
        if camera.rect(view, *card).contains(pointer) {
            return Some(Hover::Node(scene.node(index)));
        }
    }
    edge_at_with_plan(
        camera,
        view,
        scene.layout,
        pointer,
        |edge| scene.relation(edge).1.reciprocal.is_some(),
        bridge.map(|(plan, pixels)| (scene, plan, pixels)),
    )
    .map(|edge| Hover::Edge(scene.relation(edge).0))
}

fn edge_ink(
    palette: &Palette,
    marks: &details::Marks,
    index: usize,
    relation: &GraphRelation,
    trace: Option<&DependencyTrace>,
    selected_edge: Option<usize>,
    hovered: bool,
) -> Ink {
    if selected_edge == Some(index) {
        Ink::flat(color(palette.success))
    } else if hovered {
        Ink::flat(color(palette.accent))
    } else if marks.red(index) {
        Ink::flat(color(palette.danger))
    } else if marks.problem(index).is_some() {
        Ink::flat(color(palette.warning))
    } else if let Some((a, b)) = trace.and_then(|trace| trace.edge_levels(relation)) {
        Ink {
            start: trace_ink(palette, a),
            end: trace_ink(palette, b),
        }
    } else {
        let normal = color(if relation.strength == Strength::Soft {
            palette.secondary
        } else {
            palette.muted
        });
        Ink::flat(if selected_edge.is_some() || trace.is_some() {
            normal.gamma_multiply(0.62)
        } else {
            normal
        })
    }
}

fn span(a: WorldPoint, b: WorldPoint) -> f32 {
    (a.x.abs_diff(b.x) + a.y.abs_diff(b.y)) as f32
}

fn draw_routes(
    painter: &Painter,
    scene: Scene<'_>,
    camera: &Camera,
    view: Rect,
    palette: &Palette,
    trace: Option<&DependencyTrace>,
    selected_edge: Option<usize>,
    hover: Option<Hover>,
    marks: &details::Marks,
    bridge_plan: &BridgePlan,
) {
    // Вертикали → фоновые просветы → горизонтали. Наконечники рисуются
    // отдельно поверх окончательной обводки карточек.
    // Детерминированные отдельные дорожки не совпадают коллинеарно;
    // даже непланарный граф не выглядит как соединение посторонних дуг.
    for horizontal in [false, true] {
        if horizontal && !matches!(bridge_plan, BridgePlan::Exact(_)) {
            for route in &scene.layout.routes {
                for pair in route.points.windows(2) {
                    if pair[0].y != pair[1].y {
                        continue;
                    }
                    let a = camera.point(view, pair[0]);
                    let b = camera.point(view, pair[1]);
                    if let Some(mask) = bridge_mask(a, b, camera.zoom, view) {
                        painter.rect_filled(mask, 0., color(palette.island));
                    }
                }
            }
        }
        for (route_pos, route) in scene.layout.routes.iter().enumerate() {
            let (index, relation) = scene.relation(route.edge);
            let hovered = matches!(hover,Some(Hover::Edge(id)) if id == index);
            let width = if selected_edge == Some(index) {
                2.2
            } else {
                STROKE
            } * camera.zoom;
            let ink = edge_ink(
                palette,
                marks,
                index,
                relation,
                trace,
                selected_edge,
                hovered,
            );
            let ramp = ink.start != ink.end;
            let total = if ramp {
                route
                    .points
                    .windows(2)
                    .map(|p| span(p[0], p[1]))
                    .sum::<f32>()
                    .max(1.)
            } else {
                1.
            };
            let mut offset = 0.;
            for (id, pair) in route.points.windows(2).enumerate() {
                let segment = if ramp {
                    let before = offset;
                    offset += span(pair[0], pair[1]);
                    ink.range(before / total, offset / total)
                } else {
                    ink
                };
                if (pair[0].y == pair[1].y) != horizontal {
                    continue;
                }
                let geometry =
                    route_segment(camera, view, route, id, relation.reciprocal.is_some());
                if !horizontal && matches!(bridge_plan, BridgePlan::Exact(_)) {
                    draw_bridged_vertical(
                        painter,
                        scene,
                        camera,
                        view,
                        bridge_plan,
                        route_pos,
                        id,
                        geometry,
                        segment,
                        width,
                        relation.strength == Strength::Soft,
                    );
                } else {
                    draw_line(
                        painter,
                        geometry,
                        view,
                        segment,
                        width,
                        relation.strength == Strength::Soft,
                        camera.zoom,
                    );
                }
            }
        }
    }
}

fn draw_heads(
    painter: &Painter,
    scene: Scene<'_>,
    camera: &Camera,
    view: Rect,
    palette: &Palette,
    trace: Option<&DependencyTrace>,
    selected_edge: Option<usize>,
    hover: Option<Hover>,
    marks: &details::Marks,
) {
    for route in &scene.layout.routes {
        let (index, relation) = scene.relation(route.edge);
        let hovered = matches!(hover,Some(Hover::Edge(id)) if id == index);
        let ink = edge_ink(
            palette,
            marks,
            index,
            relation,
            trace,
            selected_edge,
            hovered,
        );
        let both = relation.reciprocal.is_some();
        let Some(last) = route.points.len().checked_sub(2) else {
            continue;
        };
        let geometry = route_segment(camera, view, route, last, both);
        if let Some(head) = geometry.end_head {
            head.paint(painter, ink.end, view);
        }
        if both {
            // Для прямой двусторонней стрелки используем ту же геометрию,
            // чтобы обе головы не пересеклись и ножка не укоротилась дважды.
            let first = if last == 0 {
                geometry
            } else {
                route_segment(camera, view, route, 0, true)
            };
            if let Some(head) = first.start_head {
                head.paint(painter, ink.start, view);
            }
        }
    }
}

fn card_label(
    painter: &Painter,
    rect: Rect,
    world_width: f32,
    label: &str,
    mut font: FontId,
    ink: Color32,
    zoom: f32,
) {
    use eframe::egui::{emath::GuiRounding, epaint::TextShape};

    let painter = painter.with_clip_rect(rect);
    // Не создаём глифы, когда область отсечения не покрывает ни одного
    // пикселя. Это физическое ограничение, а не порог масштаба камеры.
    if !painter
        .clip_rect()
        .round_to_pixels(painter.pixels_per_point())
        .is_positive()
    {
        return;
    }
    // Три размера в атласе вместо создания новых глифов на каждый шаг
    // колеса. Разметка и сокращение строки происходят в координатах
    // карточки, а готовая геометрия букв масштабируется вместе с ней.
    let raster_zoom = zoom.round().clamp(1., MAX_ZOOM);
    font.size *= raster_zoom;
    let mut job = eframe::egui::text::LayoutJob::simple(
        label.to_owned(),
        font,
        Color32::PLACEHOLDER,
        world_width * raster_zoom,
    );
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = painter.layout_job(job);
    if !galley.is_empty() {
        let mut shape = TextShape::new(Pos2::ZERO, galley, ink);
        if zoom != raster_zoom {
            shape.transform(eframe::egui::emath::TSTransform::from_scaling(
                zoom / raster_zoom,
            ));
        }
        shape.pos = rect.min;
        painter.add(shape);
    }
}

fn draw_cards(
    painter: &Painter,
    scene: Scene<'_>,
    camera: &Camera,
    view: Rect,
    palette: &Palette,
    selected: Option<usize>,
    selected_edge: Option<usize>,
    trace: Option<&DependencyTrace>,
    hover: Option<Hover>,
    required_targets: &[bool],
    t: Localization,
) {
    for (local, card) in scene.layout.cards.iter().copied().enumerate() {
        let rect = camera.rect(view, card);
        if !rect.intersects(view) {
            continue;
        }
        let index = scene.node(local);
        let node = &scene.graph.nodes[index];
        let endpoint = selected_edge
            .and_then(|edge| scene.graph.relations.get(edge))
            .is_some_and(|relation| relation.source == index || relation.target == index);
        let highlighted = endpoint
            || selected == Some(index)
            || matches!(hover,Some(Hover::Node(id)) if id == index);
        let status_ink = details::node_color(
            scene.graph,
            index,
            required_targets.get(index).copied().unwrap_or(false),
            palette,
        );
        let outline = if endpoint {
            color(palette.success)
        } else if node.status != NodeStatus::Present {
            status_ink
        } else if let Some(t) = trace.and_then(|trace| trace.level(index)) {
            trace_ink(palette, t)
        } else if highlighted {
            color(palette.accent)
        } else {
            color(palette.outline)
        };
        painter.rect_filled(
            rect,
            6. * camera.zoom,
            color(if highlighted {
                palette.alternate
            } else {
                palette.window
            }),
        );
        painter.rect_stroke(
            rect,
            6. * camera.zoom,
            Stroke::new(
                (if endpoint || selected == Some(index) {
                    2.
                } else {
                    1.3
                }) * camera.zoom,
                outline,
            ),
            StrokeKind::Inside,
        );
        let world_width = card.width as f32 - 24.;
        let inner = rect.shrink2(vec2(12., 9.) * camera.zoom);
        let name_row = inner.with_max_y(inner.top() + 18. * camera.zoom);
        card_label(
            painter,
            name_row,
            world_width,
            &node.name,
            FontId::new(13.5, FontFamily::Name("inter-reference-bold".into())),
            status_ink,
            camera.zoom,
        );
        let info = if node.status == NodeStatus::Present {
            node.version
                .as_deref()
                .unwrap_or(t.text(Key::PluginBoardPresent))
        } else {
            t.text(details::status(node))
        };
        let row = inner.with_min_y(name_row.bottom() + 3. * camera.zoom);
        card_label(
            painter,
            row,
            world_width,
            info,
            FontId::proportional(11.5),
            color(palette.muted),
            camera.zoom,
        );
    }
}

pub(super) fn show(
    ui: &mut Ui,
    view: Rect,
    scene: Scene<'_>,
    camera: &mut Camera,
    palette: &Palette,
    t: Localization,
    selected: Option<usize>,
    selected_edge: Option<usize>,
    trace: Option<&DependencyTrace>,
    marks: &details::Marks,
    interactive: bool,
    bridge_plan: &mut BridgePlan,
) -> Option<Pick> {
    if !view.is_positive() {
        return None;
    }
    camera.prepare_scene(view, scene.layout, || scene.anchor(selected));
    bridge_plan.prepare(scene.layout);
    let response: Response = ui.interact(
        view,
        ui.make_persistent_id("dependency-board-canvas"),
        Sense::click_and_drag(),
    );
    let painter = ui.painter().with_clip_rect(view.intersect(ui.clip_rect()));
    painter.rect_filled(view, 4., color(palette.island));
    if ui.is_enabled() && response.dragged() {
        camera.pan(response.drag_delta());
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
    if ui.is_enabled() && response.hovered() {
        // То же преобразование единиц нативного колеса, что у просмотра
        // изображений: шаги не зависят от Wayland/X11 и единиц тачпада.
        let steps = ui.input_mut(|input| {
            let mut steps = 0_f32;
            let mut consumed = false;
            input.events.retain(|event| {
                if let eframe::egui::Event::MouseWheel { unit, delta, .. } = event {
                    let axis = if delta.y == 0. { delta.x } else { delta.y };
                    let delta = match unit {
                        eframe::egui::MouseWheelUnit::Point => axis / 40.,
                        eframe::egui::MouseWheelUnit::Line => axis,
                        eframe::egui::MouseWheelUnit::Page => axis * 3.,
                    };
                    if delta.is_finite() {
                        steps += delta.clamp(-32., 32.);
                    }
                    consumed = true;
                    false
                } else {
                    true
                }
            });
            if consumed {
                input.smooth_scroll_delta = Vec2::ZERO;
            }
            steps.clamp(-32., 32.)
        });
        if steps != 0.
            && let Some(pointer) = response.hover_pos()
        {
            camera.zoom_at(view, pointer, (steps * 0.2).exp());
        }
    }
    let hover = if !ui.is_enabled() || response.dragged() {
        None
    } else {
        response.hover_pos().and_then(|pointer| {
            hit_with_plan(
                camera,
                view,
                scene,
                pointer,
                Some((bridge_plan, painter.pixels_per_point())),
            )
        })
    };
    if !response.dragged()
        && response.hovered()
        && matches!(hover, Some(Hover::Node(_)) | Some(Hover::Edge(_)))
    {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    } else if !response.dragged() && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    draw_routes(
        &painter,
        scene,
        camera,
        view,
        palette,
        trace,
        selected_edge,
        hover,
        marks,
        bridge_plan,
    );
    draw_cards(
        &painter,
        scene,
        camera,
        view,
        palette,
        selected,
        selected_edge,
        trace,
        hover,
        &marks.required_targets,
        t,
    );
    // Обводка карточки лежит внутри её границ. Рисуем треугольник поверх
    // сглаженного края, иначе этот край перекрывает самый кончик стрелки.
    draw_heads(
        &painter,
        scene,
        camera,
        view,
        palette,
        trace,
        selected_edge,
        hover,
        marks,
    );
    painter.rect_stroke(
        view,
        4.,
        Stroke::new(1., color(palette.outline)),
        StrokeKind::Inside,
    );
    #[cfg(test)]
    crate::ui::test_support::ui_lab::observe::region(ui, "plugin-board.canvas", view);
    let picked = if ui.is_enabled() && interactive && response.clicked() {
        Some(match hover {
            Some(Hover::Node(node)) => Pick::Node(node),
            Some(Hover::Edge(edge)) => Pick::Edge(edge),
            None => Pick::Empty,
        })
    } else {
        None
    };
    if let Some(hover) = hover {
        response.on_hover_ui_at_pointer(|ui| match hover {
            Hover::Node(index) => details::node_tip(ui, &scene.graph.nodes[index], t),
            Hover::Edge(index) => details::edge_tip(ui, scene.graph, index, marks, t, palette),
        });
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn route_colors_progress_through_turns_preserving_pinned_and_hovered_edge_styles() {
        use crate::theme::ISLAND_DARK;
        use msstudio_projects::plugin_graph::RelationKind;
        let palette = &ISLAND_DARK;
        let origin = color(palette.success);
        let terminal = color(palette.dependency_trace_leaf);
        let ramp = Ink {
            start: trace_ink(palette, 0.),
            end: trace_ink(palette, 1.),
        };
        assert_eq!(ramp.start, origin);
        assert_eq!(ramp.end, terminal);
        assert_eq!(ramp.range(0., 0.25).end, ramp.range(0.25, 1.).start);
        assert_ne!(ramp.at(0.5), origin);
        assert_ne!(ramp.at(0.5), terminal);
        let r = GraphRelation {
            source: 0,
            target: 1,
            strength: Strength::Soft,
            kind: RelationKind::Dependency,
            declarations: vec![],
            cyclic: false,
            cycle_phases: vec![],
            optional_order_cycle_phases: vec![],
            hard_presence_cycle: false,
            reciprocal: None,
        };
        let marks = details::Marks::default();
        for hovered in [false, true] {
            let pinned = edge_ink(palette, &marks, 3, &r, None, Some(3), hovered);
            assert_eq!(pinned.start, origin);
            assert_eq!(pinned.end, origin);
        }
        let hovered = edge_ink(palette, &marks, 3, &r, None, None, true);
        assert_eq!(hovered.start, color(palette.accent));
        let cleared = edge_ink(palette, &marks, 3, &r, None, None, false);
        assert_eq!(cleared.start, color(palette.secondary));
    }

    #[test]
    fn large_board_opens_readably_but_explicit_fit_still_shows_extent() {
        let view = Rect::from_min_size(Pos2::ZERO, vec2(510., 320.));
        let layout = BoardLayout {
            cards: vec![WorldRect {
                x: 32,
                y: 32,
                width: 208,
                height: 60,
            }],
            routes: vec![],
            bounds: WorldRect {
                x: 0,
                y: 0,
                width: 5000,
                height: 2000,
            },
        };
        let mut camera = Camera::default();
        camera.prepare_scene(view, &layout, || initial_card(&layout, std::iter::empty()));
        assert!(camera.zoom >= 0.85);
        assert!(view.contains(camera.rect(view, layout.cards[0]).center()));
        let origin = camera.screen(view, 0., 0.);
        assert!((origin.x - view.left() - WORLD_INSET).abs() < 0.01);
        assert!((origin.y - view.top() - WORLD_INSET).abs() < 0.01);
        let mut compact = Camera::default();
        let narrow = Rect::from_min_size(Pos2::ZERO, vec2(140., 100.));
        compact.prepare_scene(narrow, &layout, || {
            initial_card(&layout, std::iter::empty())
        });
        let card = compact.rect(narrow, layout.cards[0]);
        assert!(card.left() >= narrow.left() && card.right() <= narrow.right());
        assert!(compact.zoom >= 0.42);
        // Пользовательский большой масштаб при поиске не сбрасывается,
        // но начало имени всё равно остаётся внутри видимой области.
        compact.zoom = 2.;
        compact.center_card(layout.cards[0], narrow);
        assert_eq!(compact.zoom, 2.);
        let card = compact.rect(narrow, layout.cards[0]);
        assert!(card.left() >= narrow.left() && card.left() < narrow.right());
        assert!(card.top() >= narrow.top() && card.top() < narrow.bottom());
        camera.fit();
        camera.prepare_scene(view, &layout, || initial_card(&layout, std::iter::empty()));
        assert!(camera.zoom < 0.2);
        camera.prepare_scene(view, &layout, || initial_card(&layout, std::iter::empty()));
        assert!(camera.zoom < 0.2);
    }

    #[test]
    fn initial_camera_prefers_connected_hub_over_peripheral_component() {
        let layout = BoardLayout {
            cards: vec![
                WorldRect {
                    x: 32,
                    y: 32,
                    width: 208,
                    height: 60,
                },
                WorldRect {
                    x: 320,
                    y: 32,
                    width: 208,
                    height: 60,
                },
                WorldRect {
                    x: 1500,
                    y: 750,
                    width: 208,
                    height: 120,
                },
                WorldRect {
                    x: 1200,
                    y: 620,
                    width: 208,
                    height: 60,
                },
                WorldRect {
                    x: 2000,
                    y: 810,
                    width: 208,
                    height: 60,
                },
                WorldRect {
                    x: 2000,
                    y: 950,
                    width: 208,
                    height: 60,
                },
            ],
            routes: vec![],
            bounds: WorldRect {
                x: 0,
                y: 0,
                width: 2400,
                height: 1400,
            },
        };
        let links = [(0, 1), (3, 2), (2, 4), (2, 5)];
        assert_eq!(
            initial_card(&layout, links.into_iter()),
            Some(layout.cards[2])
        );
        assert_eq!(
            initial_card(&layout, std::iter::empty()),
            Some(layout.cards[0])
        );
        assert_eq!(
            initial_card(&layout, [(4, 4)].into_iter()),
            Some(layout.cards[0])
        );
        let view = Rect::from_min_size(Pos2::ZERO, vec2(780., 520.));
        let mut camera = Camera::default();
        camera.prepare_scene(view, &layout, || initial_card(&layout, links.into_iter()));
        assert!(camera.zoom >= 0.85);
        assert!(view.contains(camera.rect(view, layout.cards[2]).center()));
        assert!(!view.intersects(camera.rect(view, layout.cards[0])));
        let narrow = Rect::from_min_size(Pos2::ZERO, vec2(140., 100.));
        let mut compact = Camera::default();
        compact.prepare_scene(narrow, &layout, || initial_card(&layout, links.into_iter()));
        let card = compact.rect(narrow, layout.cards[2]);
        assert!(card.left() >= narrow.left() && card.right() <= narrow.right());
        assert!(card.top() >= narrow.top() && card.top() < narrow.bottom());
        camera.prepare_scene(view, &layout, || panic!("повторный подсчёт степени"));
        camera.fit();
        camera.prepare_scene(view, &layout, || {
            panic!("явное вписывание не выбирает узел")
        });
        assert!(camera.zoom < 0.4);
    }

    #[test]
    fn arrows_follow_all_four_port_directions_without_rotating_the_tip() {
        use crate::ui::test_support::HeadlessContextExt;
        use eframe::egui::{Context, RawInput};

        let view = Rect::from_min_size(Pos2::ZERO, vec2(400., 400.));
        let ink = Color32::from_rgb(99, 211, 171);
        let ports = [
            (pos2(80., 80.), vec2(1., 0.)),
            (pos2(320., 80.), vec2(-1., 0.)),
            (pos2(80., 320.), vec2(0., 1.)),
            (pos2(320., 320.), vec2(0., -1.)),
        ];
        for zoom in [0.85, 1., 2., 3.] {
            let ctx = Context::default();
            let output = ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(view),
                    ..Default::default()
                },
                |ui| {
                    for (tip, direction) in ports {
                        SegmentGeometry::new(tip - direction * 24. * zoom, tip, zoom, false, true)
                            .end_head
                            .unwrap()
                            .paint(ui.painter(), ink, view);
                    }
                },
            );
            let triangles: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    Shape::Path(path) if path.fill == ink && path.points.len() == 3 => Some(path),
                    _ => None,
                })
                .collect();
            assert_eq!(triangles.len(), ports.len());
            for (tip, direction) in ports {
                let triangle = triangles
                    .iter()
                    .find(|triangle| triangle.points[0] == tip)
                    .expect("наконечник находится точно в порте");
                let base = triangle.points[1].lerp(triangle.points[2], 0.5);
                assert!((tip - base - direction * TIP_LENGTH * zoom).length() < 0.001);
                let side = triangle.points[1] - triangle.points[2];
                assert!(side.dot(direction).abs() < 0.001);
                assert!((side.length() - 2. * TIP_HALF * zoom).abs() < 0.001);
            }
        }
    }

    #[test]
    fn short_and_reciprocal_heads_leave_non_overlapping_shafts() {
        let start = pos2(100., 100.);
        for zoom in [0.1, 0.42, 0.85, 1., 2., 3.] {
            for length in [2., 8., 12., 24., 100.] {
                for direction in [vec2(1., 0.), vec2(-1., 0.), vec2(0., 1.), vec2(0., -1.)] {
                    let end = start + direction * length * zoom;
                    for both in [false, true] {
                        let g = SegmentGeometry::new(start, end, zoom, both, true);
                        let head = g.end_head.unwrap();
                        assert_eq!(head.tip, end);
                        assert_eq!(head.base, g.shaft_end);
                        assert!((head.tip - head.base).dot(direction) > 0.);
                        assert!((head.tip - head.base).length() <= TIP_LENGTH * zoom + 0.001);
                        assert!((g.shaft_end - g.shaft_start).dot(direction) > 0.);
                        if let Some(head) = g.start_head {
                            assert!(both);
                            assert_eq!(head.tip, start);
                            assert_eq!(head.base, g.shaft_start);
                            assert!((head.base - head.tip).dot(direction) > 0.);
                        } else {
                            assert!(!both);
                            assert_eq!(g.shaft_start, start);
                        }
                    }
                }
            }
        }
        assert!(
            SegmentGeometry::new(start, start, 1., true, true)
                .end_head
                .is_none()
        );
    }

    #[test]
    fn hard_soft_and_gradient_shafts_are_painted_only_between_head_bases() {
        use crate::ui::test_support::HeadlessContextExt;
        use eframe::egui::{Context, RawInput};
        let view = Rect::from_min_size(Pos2::ZERO, vec2(400., 400.));
        let color = Color32::from_rgb(99, 211, 171);
        let ramp = Ink {
            start: color,
            end: Color32::from_rgb(250, 190, 60),
        };
        let start = pos2(100., 150.);
        for direction in [vec2(1., 0.), vec2(-1., 0.), vec2(0., 1.), vec2(0., -1.)] {
            for both in [false, true] {
                let g = SegmentGeometry::new(start, start + direction * 52., 1., both, true);
                for (soft, ink) in [
                    (false, Ink::flat(color)),
                    (true, Ink::flat(color)),
                    (false, ramp),
                    (true, ramp),
                ] {
                    let ctx = Context::default();
                    let output = ctx.run_headless_ui(
                        RawInput {
                            screen_rect: Some(view),
                            ..Default::default()
                        },
                        |ui| draw_line(ui.painter(), g, view, ink, STROKE, soft, 1.),
                    );
                    let paths: Vec<_> = output
                        .shapes
                        .iter()
                        .filter_map(|s| match &s.shape {
                            Shape::LineSegment { points, .. } => Some(points.to_vec()),
                            Shape::Path(path) if path.points.len() == 2 => {
                                Some(path.points.clone())
                            }
                            _ => None,
                        })
                        .collect();
                    assert!(!paths.is_empty());
                    let from = (g.shaft_start - g.start).dot(direction);
                    let to = (g.shaft_end - g.start).dot(direction);
                    for path in &paths {
                        let distances: Vec<_> =
                            path.iter().map(|p| (*p - g.start).dot(direction)).collect();
                        assert!(
                            distances
                                .iter()
                                .all(|d| *d >= from - 0.001 && *d <= to + 0.001)
                        );
                        if soft {
                            // Фаза пунктира отсчитывается от исходного порта, а не от обрезанного.
                            let lo = distances[0];
                            let hi = distances[1];
                            let pitch = 7.;
                            let phase = (lo / pitch).floor() * pitch;
                            assert!(hi <= phase + pitch * 0.40 + 0.001);
                        }
                    }
                    if !soft {
                        assert_eq!(paths.len(), 1);
                        assert_eq!(paths[0], vec![g.shaft_start, g.shaft_end]);
                    }
                }
            }
        }
    }

    #[test]
    fn wide_triangle_wings_are_hittable_but_have_no_phantom_shaft() {
        let view = Rect::from_min_size(Pos2::ZERO, vec2(400., 400.));
        let mut camera = Camera {
            zoom: 3.,
            ..Default::default()
        };
        camera.fit = false;
        camera.initial = false;
        camera.center = pos2(50., 50.);
        let route = Route {
            edge: 0,
            points: vec![WorldPoint { x: 25, y: 50 }, WorldPoint { x: 75, y: 50 }],
        };
        let layout = BoardLayout {
            cards: vec![],
            routes: vec![route],
            bounds: WorldRect {
                x: 0,
                y: 0,
                width: 100,
                height: 100,
            },
        };
        let g = route_segment(&camera, view, &layout.routes[0], 0, true);
        for head in [g.start_head.unwrap(), g.end_head.unwrap()] {
            let wing = head.tip.lerp(head.base, 0.95) + head.normal * 0.85;
            assert!(
                (wing.y - head.tip.y).abs() > 6.,
                "за прежним пределом попадания"
            );
            assert!(head.contains(wing));
            assert_eq!(edge_at(&camera, view, &layout, wing, |_| true), Some(0));
            let exterior = head.tip + (head.tip - head.base) * 0.3 + head.normal * 1.5;
            assert!(!head.contains(exterior));
            assert_eq!(edge_at(&camera, view, &layout, exterior, |_| true), None);
        }
    }

    #[test]
    fn canvas_paints_heads_after_card_outlines_and_picks_the_canonical_relation() {
        use crate::theme::ISLAND_DARK;
        use crate::ui::test_support::HeadlessContextExt;
        use eframe::egui::{Context, RawInput};
        use msstudio_projects::plugin_graph::{GraphNode, RelationKind};
        let node = |name: &str| GraphNode {
            name: name.into(),
            version: None,
            status: NodeStatus::Present,
            aliases: vec![],
            jar: None,
            platforms: vec![],
            candidates: vec![],
            bootstrapper: false,
        };
        let relation = |source, target, reciprocal| GraphRelation {
            source,
            target,
            strength: Strength::Soft,
            kind: RelationKind::Dependency,
            declarations: vec![],
            cyclic: true,
            cycle_phases: vec![],
            optional_order_cycle_phases: vec![],
            hard_presence_cycle: true,
            reciprocal: Some(reciprocal),
        };
        let graph = DependencyGraph {
            nodes: vec![node("A"), node("B")],
            relations: vec![relation(1, 0, 1), relation(0, 1, 0)],
            displayed: vec![1],
            self_provided: Default::default(),
            complete: true,
            runtime_known: true,
            paper_loader: false,
            legacy_paper: false,
        };
        let layout = BoardLayout {
            cards: vec![
                WorldRect {
                    x: 16,
                    y: 16,
                    width: 208,
                    height: 60,
                },
                WorldRect {
                    x: 272,
                    y: 16,
                    width: 208,
                    height: 60,
                },
            ],
            routes: vec![Route {
                edge: 0,
                points: vec![WorldPoint { x: 224, y: 46 }, WorldPoint { x: 272, y: 46 }],
            }],
            bounds: WorldRect {
                x: 0,
                y: 0,
                width: 496,
                height: 92,
            },
        };
        let view = Rect::from_min_size(Pos2::ZERO, vec2(400., 400.));
        let scene = Scene {
            graph: &graph,
            layout: &layout,
            nodes: None,
            relations: &[1],
        };
        let mut camera = Camera {
            center: pos2(248., 46.),
            zoom: 0.38,
            fit: false,
            initial: false,
        };
        let marks = details::Marks::default();
        let ctx = Context::default();
        crate::ui::widgets::configure_theme(&ctx, &ISLAND_DARK);
        let frame = ctx.run_headless_ui(
            RawInput {
                screen_rect: Some(view),
                ..Default::default()
            },
            |ui| {
                show(
                    ui,
                    view,
                    scene,
                    &mut camera,
                    &ISLAND_DARK,
                    Localization::russian(),
                    None,
                    Some(1),
                    None,
                    &marks,
                    true,
                    &mut BridgePlan::default(),
                );
            },
        );
        let ink = color(ISLAND_DARK.success);
        let source = camera.rect(view, layout.cards[0]);
        let target = camera.rect(view, layout.cards[1]);
        let source_tip = camera.screen(view, 224., 46.);
        let target_tip = camera.screen(view, 272., 46.);
        for (rect, tip) in [(source, source_tip), (target, target_tip)] {
            let outline = frame
                .shapes
                .iter()
                .rposition(|s| match &s.shape {
                    Shape::Rect(shape) => shape.rect == rect && shape.stroke.color == ink,
                    _ => false,
                })
                .expect("видимая обводка выбранного конца");
            let triangle = frame
                .shapes
                .iter()
                .position(|s| match &s.shape {
                    Shape::Path(shape) => {
                        shape.fill == ink && shape.points.len() == 3 && shape.points[0] == tip
                    }
                    _ => false,
                })
                .expect("видимый наконечник выбранной связи");
            assert!(triangle > outline, "обводка не перекрывает наконечник");
            assert!(tip.x == rect.left() || tip.x == rect.right());
        }
        let shaft_middle = source_tip.lerp(target_tip, 0.5);
        assert!(matches!(
            hit(&camera, view, scene, shaft_middle),
            Some(Hover::Edge(1))
        ));
        assert!(matches!(
            hit(&camera, view, scene, source.center()),
            Some(Hover::Node(0))
        ));
        assert!(matches!(
            hit(&camera, view, scene, target.center()),
            Some(Hover::Node(1))
        ));
    }

    #[test]
    fn canvas_labels_scale_below_the_old_cutoff_and_stay_inside_card_rows() {
        use crate::{theme::ISLAND_DARK, ui::test_support::HeadlessContextExt};
        use eframe::egui::{Context, RawInput};
        use msstudio_projects::plugin_graph::GraphNode;

        let names = [
            "WorldEdit",
            "Очень длинное имя расширения с несколькими словами и Unicode 漢字",
        ];
        let long_version = "1.22.333-".repeat(10);
        let versions = ["7.4.5", long_version.as_str()];
        let graph = DependencyGraph {
            nodes: names
                .into_iter()
                .zip(versions)
                .map(|(name, version)| GraphNode {
                    name: name.into(),
                    version: Some(version.into()),
                    status: NodeStatus::Present,
                    aliases: vec![],
                    jar: None,
                    platforms: vec![],
                    candidates: vec![],
                    bootstrapper: false,
                })
                .collect(),
            relations: vec![],
            displayed: vec![],
            self_provided: Default::default(),
            complete: true,
            runtime_known: true,
            paper_loader: false,
            legacy_paper: false,
        };
        let layout = BoardLayout {
            cards: vec![
                WorldRect {
                    x: 16,
                    y: 16,
                    width: 208,
                    height: 60,
                },
                WorldRect {
                    x: 272,
                    y: 16,
                    width: 208,
                    height: 60,
                },
            ],
            routes: vec![],
            bounds: WorldRect {
                x: 0,
                y: 0,
                width: 496,
                height: 92,
            },
        };
        let view = Rect::from_min_size(Pos2::ZERO, vec2(1600., 500.));
        let scene = Scene {
            graph: &graph,
            layout: &layout,
            nodes: None,
            relations: &[],
        };
        for dpi in [1., 1.5, 2.] {
            let ctx = Context::default();
            crate::ui::widgets::configure_theme(&ctx, &ISLAND_DARK);
            let mut reference_sizes = None;
            for zoom in [
                0.07, 0.18, 0.35, 0.41, 0.42, 0.43, 0.85, 1., 1.25, 1.5, 2., 2.5, 3.,
            ] {
                let mut raw = RawInput {
                    screen_rect: Some(view),
                    ..Default::default()
                };
                raw.viewports
                    .get_mut(&raw.viewport_id)
                    .unwrap()
                    .native_pixels_per_point = Some(dpi);
                let mut camera = Camera {
                    center: pos2(248., 46.),
                    zoom,
                    fit: false,
                    initial: false,
                };
                let frame = ctx.run_headless_ui(raw, |ui| {
                    show(
                        ui,
                        view,
                        scene,
                        &mut camera,
                        &ISLAND_DARK,
                        Localization::russian(),
                        None,
                        None,
                        None,
                        &details::Marks::default(),
                        true,
                        &mut BridgePlan::default(),
                    );
                });
                let mut sizes = Vec::new();
                for (i, card) in layout.cards.iter().enumerate() {
                    let rect = camera.rect(view, *card);
                    let inner = rect.shrink2(vec2(12., 9.) * zoom);
                    let name = inner.with_max_y(inner.top() + 18. * zoom);
                    let version = inner.with_min_y(name.bottom() + 3. * zoom);
                    for (rect, label) in [(name, names[i]), (version, versions[i])] {
                        let (clipped, text) = frame
                            .shapes
                            .iter()
                            .find_map(|s| match &s.shape {
                                Shape::Text(text) if text.galley.text() == label => Some((s, text)),
                                _ => None,
                            })
                            .expect("имя и версия видимы без искусственного порога");
                        assert_eq!(text.pos, rect.min);
                        assert_eq!(
                            clipped.clip_rect,
                            rect.intersect(view).intersect(clipped.clip_rect)
                        );
                        assert!(clipped.clip_rect.is_positive());
                        assert_eq!(text.galley.rows.len(), 1);
                        assert_eq!(text.galley.elided, i == 1);
                        assert!(text.galley.num_vertices > 0);
                        assert!(text.galley.size().x <= rect.width() + zoom);
                        sizes.push(text.galley.size() / zoom);
                    }
                }
                if zoom < 1.5 {
                    // Один и тот же растровый размер: геометрия букв строго
                    // пропорциональна масштабу, включая прежнюю границу 42%.
                    let reference = reference_sizes.get_or_insert(sizes.clone());
                    for (first, current) in reference.iter().zip(sizes) {
                        assert!((*first - current).length() < 0.01);
                    }
                }
                let primitives = ctx.tessellate(frame.shapes, frame.pixels_per_point);
                assert!(!primitives.is_empty());
            }
        }
    }

    #[test]
    fn card_label_zoom_is_bounded_in_font_atlas_and_skips_only_empty_pixel_regions() {
        use crate::{theme::ISLAND_DARK, ui::test_support::HeadlessContextExt};
        use eframe::egui::{Context, RawInput};
        let ctx = Context::default();
        crate::ui::widgets::configure_theme(&ctx, &ISLAND_DARK);
        let view = Rect::from_min_size(Pos2::ZERO, vec2(800., 400.));
        let paint = |zoom: f32, origin: Pos2| {
            ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(view),
                    ..Default::default()
                },
                |ui| {
                    card_label(
                        ui.painter(),
                        Rect::from_min_size(origin, vec2(184., 18.) * zoom),
                        184.,
                        "WorldEdit 7.4.5",
                        FontId::proportional(13.5),
                        Color32::WHITE,
                        zoom,
                    );
                },
            )
        };
        // Подготавливаем весь ограниченный набор размеров растеризации.
        for zoom in [1., 2., 3.] {
            paint(zoom, pos2(32., 40.));
        }
        let warmed =
            ctx.fonts(|fonts| (fonts.font_image_resolution(), fonts.font_atlas_fill_ratio()));
        for step in 1..=240 {
            let zoom = step as f32 * MAX_ZOOM / 240.;
            paint(zoom, pos2(32., 40.));
        }
        let after =
            ctx.fonts(|fonts| (fonts.font_image_resolution(), fonts.font_atlas_fill_ratio()));
        assert_eq!(
            warmed, after,
            "произвольный масштаб не создаёт новые растры глифов"
        );
        let tiny = paint(MIN_ZOOM, pos2(32., 40.));
        assert!(
            !tiny
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(_)))
        );
        let small = paint(0.25, pos2(32., 40.));
        assert!(
            small
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(_)))
        );
        let outside = paint(1., pos2(-400., 40.));
        assert!(
            !outside
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(_)))
        );
    }

    #[test]
    fn adaptive_bridge_splits_only_intersecting_verticals_and_keeps_adjacent_spans() {
        use msstudio_projects::plugin_graph::RelationKind;
        let relation = |strength| GraphRelation {
            source: 0,
            target: 1,
            strength,
            kind: RelationKind::Dependency,
            declarations: vec![],
            cyclic: false,
            cycle_phases: vec![],
            optional_order_cycle_phases: vec![],
            hard_presence_cycle: false,
            reciprocal: None,
        };
        let graph = DependencyGraph {
            nodes: vec![],
            relations: vec![relation(Strength::Hard); 4],
            displayed: vec![0, 1, 2, 3],
            self_provided: Default::default(),
            complete: true,
            runtime_known: true,
            paper_loader: false,
            legacy_paper: false,
        };
        let route = |edge, a: (i32, i32), b: (i32, i32)| Route {
            edge,
            points: vec![WorldPoint { x: a.0, y: a.1 }, WorldPoint { x: b.0, y: b.1 }],
        };
        let layout = BoardLayout {
            cards: vec![],
            routes: vec![
                route(0, (50, 0), (50, 100)),
                route(1, (0, 50), (100, 50)),
                route(2, (0, 58), (100, 58)),
                route(3, (102, 0), (102, 100)),
            ],
            bounds: WorldRect {
                x: 0,
                y: 0,
                width: 110,
                height: 100,
            },
        };
        let plan = BridgePlan::build(&layout);
        let events = plan.events(0, 0);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].neighbour_half, 4.);
        assert!(plan.events(3, 0).is_empty());
        let scene = Scene {
            graph: &graph,
            layout: &layout,
            nodes: None,
            relations: &[0, 1, 2, 3],
        };
        let view = Rect::from_min_size(Pos2::ZERO, vec2(200., 200.));
        let camera = Camera {
            center: pos2(55., 50.),
            zoom: 0.41,
            fit: false,
            initial: false,
        };
        let vertical = route_segment(&camera, view, &layout.routes[0], 0, false);
        let first = bridge_interval(&events[0], scene, &camera, view, 1., vertical).unwrap();
        let second = bridge_interval(&events[1], scene, &camera, view, 1., vertical).unwrap();
        let old_half = 2. * camera.zoom;
        assert!((first.1 - first.0) * 0.5 > old_half);
        assert!(first.1 < second.0);
    }

    #[test]
    fn adaptive_bridge_respects_soft_dash_gaps_in_both_directions() {
        let view = Rect::from_min_size(Pos2::ZERO, vec2(200., 200.));
        let geometry = SegmentGeometry::new(pos2(0., 20.), pos2(100., 20.), 1., false, false);
        assert!(dash_at_crossing(geometry, pos2(50., 20.), 1., view, 1.));
        assert!(!dash_at_crossing(geometry, pos2(54., 20.), 1., view, 1.));
        let geometry = SegmentGeometry::new(pos2(100., 20.), pos2(0., 20.), 1., false, false);
        assert!(dash_at_crossing(geometry, pos2(50., 20.), 1., view, 1.));
        assert!(!dash_at_crossing(geometry, pos2(46., 20.), 1., view, 1.));
    }

    #[test]
    fn bridge_hover_uses_visible_route_at_and_near_crossing() {
        use msstudio_projects::plugin_graph::layout::Route;

        let view = Rect::from_min_size(Pos2::ZERO, vec2(200., 200.));
        for reverse_vertical in [false, true] {
            for reverse_horizontal in [false, true] {
                // Направление ребра больше не привязано к стороне порта.
                let mut vertical = vec![WorldPoint { x: 50, y: 0 }, WorldPoint { x: 50, y: 100 }];
                let mut horizontal = vec![WorldPoint { x: 0, y: 50 }, WorldPoint { x: 100, y: 50 }];
                if reverse_vertical {
                    vertical.reverse();
                }
                if reverse_horizontal {
                    horizontal.reverse();
                }
                let layout = BoardLayout {
                    cards: vec![],
                    routes: vec![
                        Route {
                            edge: 0,
                            points: vertical,
                        },
                        Route {
                            edge: 1,
                            points: horizontal,
                        },
                    ],
                    bounds: WorldRect {
                        x: 0,
                        y: 0,
                        width: 100,
                        height: 100,
                    },
                };
                let mut camera = Camera::default();
                camera.prepare(view, layout.bounds);
                for zoom in [0.85, 1., 2., 3.] {
                    camera.zoom = zoom;
                    let middle = camera.screen(view, 50., 50.);
                    let half = BRIDGE_HALF_HEIGHT as f32 * zoom;
                    // У пересечения видна горизонталь, за просветом — вертикаль.
                    for y in [-0.75 * half, 0., 0.75 * half] {
                        assert_eq!(
                            edge_at(&camera, view, &layout, middle + vec2(0., y), |_| false),
                            Some(1)
                        );
                    }
                    for sign in [-1., 1.] {
                        assert_eq!(
                            edge_at(
                                &camera,
                                view,
                                &layout,
                                middle + vec2(0., sign * (half + 2.)),
                                |_| false,
                            ),
                            Some(0)
                        );
                        assert_eq!(
                            edge_at(
                                &camera,
                                view,
                                &layout,
                                middle + vec2(sign * 12. * zoom, 0.),
                                |_| false
                            ),
                            Some(1)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cursor_anchored_zoom_preserves_world_point_and_pan() {
        let view = Rect::from_min_size(pos2(20., 50.), vec2(880., 510.));
        let bounds = WorldRect {
            x: 0,
            y: 0,
            width: 1500,
            height: 500,
        };
        let mut c = Camera::default();
        c.prepare(view, bounds);
        let pointer = pos2(430., 170.);
        let before = c.world(view, pointer);
        c.zoom_at(view, pointer, 1.8);
        assert!(c.world(view, pointer).distance(before) < 0.001);
        let before = c.world(view, pointer);
        c.pan(vec2(140., 0.));
        assert!((c.world(view, pointer).x - before.x + 140. / c.zoom).abs() < 0.001);
        assert_eq!(
            clip_line(pos2(-20., 80.), pos2(1500., 80.), view),
            Some((pos2(view.left(), 80.), pos2(view.right(), 80.)))
        );
        assert_eq!(
            clip_line(pos2(1500., 80.), pos2(-20., 80.), view),
            Some((pos2(view.right(), 80.), pos2(view.left(), 80.)))
        );
        assert_eq!(
            clip_line(pos2(80., -30.), pos2(80., 1500.), view),
            Some((pos2(80., view.top()), pos2(80., view.bottom())))
        );
        assert_eq!(
            clip_line(pos2(80., 1500.), pos2(80., -30.), view),
            Some((pos2(80., view.bottom()), pos2(80., view.top())))
        );
    }
}
