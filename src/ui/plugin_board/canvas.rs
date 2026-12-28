//! Камера и отрисовка уже проложенных маршрутов; никакой геометрии графа в кадре.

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
    layout::{BRIDGE_HALF_HEIGHT, BRIDGE_TRIM, BoardLayout, WorldPoint, WorldRect},
};

const MIN_ZOOM: f32 = 0.0001;
const MAX_ZOOM: f32 = 3.;
const WORLD_INSET: f32 = 18.;
const STROKE: f32 = 1.65;
const TIP_LENGTH: f32 = 7.;
const TIP_HALF: f32 = 2.8;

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

fn draw_line(
    painter: &Painter,
    a: Pos2,
    b: Pos2,
    view: Rect,
    ink: Ink,
    width: f32,
    soft: bool,
    zoom: f32,
) {
    let Some((c, d)) = clip_line(a, b, view) else {
        return;
    };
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
    let pitch = if zoom >= 0.4 {
        (7. * zoom).max(3.)
    } else {
        (7. * zoom).max(view.size().max_elem() / 64.).max(3.)
    };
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

fn arrow(painter: &Painter, tip: Pos2, previous: Pos2, ink: Color32, zoom: f32, view: Rect) {
    if !view.expand(TIP_LENGTH * zoom).contains(tip) {
        return;
    }
    let unit = (tip - previous).normalized();
    if unit == Vec2::ZERO {
        return;
    }
    let base = tip - unit * TIP_LENGTH * zoom;
    let normal = vec2(-unit.y, unit.x) * TIP_HALF * zoom;
    painter.add(Shape::convex_polygon(
        vec![tip, base + normal, base - normal],
        ink,
        Stroke::NONE,
    ));
}

fn bridge_mask(a: Pos2, b: Pos2, zoom: f32, view: Rect) -> Option<Rect> {
    if a.y != b.y {
        return None;
    }
    let trim = BRIDGE_TRIM as f32 * zoom;
    let half = BRIDGE_HALF_HEIGHT as f32 * zoom;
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
}

fn edge_at(camera: &Camera, view: Rect, layout: &BoardLayout, pointer: Pos2) -> Option<usize> {
    let (mut horizontal, mut vertical): (Option<EdgeHit>, Option<EdgeHit>) = (None, None);
    let limit = (camera.zoom * 3.).clamp(2., 6.);
    for route in &layout.routes {
        for pair in route.points.windows(2) {
            let a = camera.point(view, pair[0]);
            let b = camera.point(view, pair[1]);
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
                });
            }
        }
    }
    if let Some(under) = vertical
        && horizontal.is_none_or(|upper| under.distance < upper.distance)
    {
        // Проверяем ту же маску, которой рисуется просвет. Ближайшая
        // вертикаль в просвете невидима и не должна перехватывать подсказку.
        // Второй проход линейный и выполняется лишь при наведении.
        let masked = layout.routes.iter().any(|route| {
            route.points.windows(2).any(|pair| {
                bridge_mask(
                    camera.point(view, pair[0]),
                    camera.point(view, pair[1]),
                    camera.zoom,
                    view,
                )
                .is_some_and(|mask| mask.contains(under.projection))
            })
        });
        if !masked {
            return Some(under.route);
        }
    }
    horizontal.map(|upper| upper.route)
}

fn hit(camera: &Camera, view: Rect, scene: Scene<'_>, pointer: Pos2) -> Option<Hover> {
    if !view.contains(pointer) {
        return None;
    }
    for (index, card) in scene.layout.cards.iter().enumerate() {
        if camera.rect(view, *card).contains(pointer) {
            return Some(Hover::Node(scene.node(index)));
        }
    }
    edge_at(camera, view, scene.layout, pointer).map(|edge| Hover::Edge(scene.relation(edge).0))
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
) {
    // Вертикали → фоновые просветы → горизонтали → наконечники.
    // Детерминированные отдельные дорожки не совпадают коллинеарно;
    // даже непланарный граф не выглядит как соединение посторонних дуг.
    for horizontal in [false, true] {
        if horizontal {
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
        for route in &scene.layout.routes {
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
            for pair in route.points.windows(2) {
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
                draw_line(
                    painter,
                    camera.point(view, pair[0]),
                    camera.point(view, pair[1]),
                    view,
                    segment,
                    width,
                    relation.strength == Strength::Soft,
                    camera.zoom,
                );
            }
        }
    }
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
        if let [.., previous, tip] = route.points.as_slice() {
            arrow(
                painter,
                camera.point(view, *tip),
                camera.point(view, *previous),
                ink.end,
                camera.zoom,
                view,
            );
        }
        if relation.reciprocal.is_some()
            && let [tip, previous, ..] = route.points.as_slice()
        {
            arrow(
                painter,
                camera.point(view, *tip),
                camera.point(view, *previous),
                ink.start,
                camera.zoom,
                view,
            );
        }
    }
}

fn card_label(painter: &Painter, rect: Rect, label: &str, font: FontId, ink: Color32) {
    let mut job =
        eframe::egui::text::LayoutJob::simple(label.to_owned(), font, ink, rect.width().max(1.));
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = painter.layout_job(job);
    painter.with_clip_rect(rect).galley(rect.min, galley, ink);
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
        if camera.zoom < 0.42 {
            continue;
        }
        let inner = rect.shrink2(vec2(12., 9.) * camera.zoom);
        let name_row = inner.with_max_y(inner.top() + 18. * camera.zoom);
        card_label(
            painter,
            name_row,
            &node.name,
            FontId::new(
                13.5 * camera.zoom,
                FontFamily::Name("inter-reference-bold".into()),
            ),
            status_ink,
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
            info,
            FontId::proportional(11.5 * camera.zoom),
            color(palette.muted),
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
) -> Option<Pick> {
    if !view.is_positive() {
        return None;
    }
    camera.prepare_scene(view, scene.layout, || scene.anchor(selected));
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
        response
            .hover_pos()
            .and_then(|pointer| hit(camera, view, scene, pointer))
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
                        arrow(ui.painter(), tip, tip - direction * 24., ink, zoom, view);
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
                            edge_at(&camera, view, &layout, middle + vec2(0., y)),
                            Some(1)
                        );
                    }
                    for sign in [-1., 1.] {
                        assert_eq!(
                            edge_at(
                                &camera,
                                view,
                                &layout,
                                middle + vec2(0., sign * (half + 2.))
                            ),
                            Some(0)
                        );
                        assert_eq!(
                            edge_at(&camera, view, &layout, middle + vec2(sign * 12. * zoom, 0.)),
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
