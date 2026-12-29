//! Экранные просветы только в местах фактического пересечения стрелок.
use super::*;

// Список точных пересечений хранится только пока активна карта.
// Крупный граф ограничивает расчёт; сохраняем исходную отрисовку, если исчерпан бюджет.
const MAX_BRIDGE_PAIRS: usize = 1_000_000;
const MAX_BRIDGE_EVENTS: usize = 4096;
const MAX_BRIDGE_SEGMENTS: usize = 8192;

#[derive(Clone, Copy, Debug)]
pub(in super::super) struct BridgeEvent {
    pub(super) horizontal_route: usize,
    pub(super) horizontal_segment: usize,
    pub(super) vertical_route: usize,
    pub(super) vertical_segment: usize,
    pub(super) point: WorldPoint,
    pub(super) neighbour_half: f32,
}

#[derive(Default)]
pub(in super::super) enum BridgePlan {
    #[default]
    Unprepared,
    Legacy,
    Exact(Vec<BridgeEvent>),
}

#[derive(Clone, Copy)]
struct CrossingSegment {
    route: usize,
    segment: usize,
    a: WorldPoint,
    b: WorldPoint,
}

impl BridgePlan {
    pub(super) fn build(layout: &BoardLayout) -> Self {
        let mut horizontal = Vec::new();
        let mut vertical = Vec::new();
        for (route, path) in layout.routes.iter().enumerate() {
            for (segment, points) in path.points.windows(2).enumerate() {
                if horizontal.len() + vertical.len() == MAX_BRIDGE_SEGMENTS {
                    return Self::Legacy;
                }
                let item = CrossingSegment {
                    route,
                    segment,
                    a: points[0],
                    b: points[1],
                };
                if item.a.y == item.b.y {
                    horizontal.push(item);
                } else {
                    vertical.push(item);
                }
            }
        }
        if horizontal.len().saturating_mul(vertical.len()) > MAX_BRIDGE_PAIRS {
            return Self::Legacy;
        }
        let mut events = Vec::new();
        for h in &horizontal {
            for v in &vertical {
                if h.route == v.route {
                    continue;
                }
                let x = v.a.x;
                let y = h.a.y;
                if x <= h.a.x.min(h.b.x)
                    || x >= h.a.x.max(h.b.x)
                    || y <= v.a.y.min(v.b.y)
                    || y >= v.a.y.max(v.b.y)
                {
                    continue;
                }
                if events.len() == MAX_BRIDGE_EVENTS {
                    return Self::Legacy;
                }
                events.push(BridgeEvent {
                    horizontal_route: h.route,
                    horizontal_segment: h.segment,
                    vertical_route: v.route,
                    vertical_segment: v.segment,
                    point: WorldPoint { x, y },
                    neighbour_half: f32::INFINITY,
                });
            }
        }
        events.sort_unstable_by_key(|e| (e.vertical_route, e.vertical_segment, e.point.y));
        for i in 1..events.len() {
            let prev = events[i - 1];
            let next = events[i];
            if (prev.vertical_route, prev.vertical_segment)
                == (next.vertical_route, next.vertical_segment)
            {
                let half = prev.point.y.abs_diff(next.point.y) as f32 * 0.5;
                events[i - 1].neighbour_half = events[i - 1].neighbour_half.min(half);
                events[i].neighbour_half = events[i].neighbour_half.min(half);
            }
        }
        Self::Exact(events)
    }

    pub(super) fn prepare(&mut self, layout: &BoardLayout) {
        if matches!(self, Self::Unprepared) {
            *self = Self::build(layout);
        }
    }

    pub(super) fn events(&self, route: usize, segment: usize) -> &[BridgeEvent] {
        let Self::Exact(events) = self else {
            return &[];
        };
        let key = (route, segment);
        let start = events.partition_point(|e| (e.vertical_route, e.vertical_segment) < key);
        let end = events.partition_point(|e| (e.vertical_route, e.vertical_segment) <= key);
        &events[start..end]
    }
}

pub(super) fn dash_pitch(zoom: f32, view: Rect) -> f32 {
    if zoom >= 0.4 {
        (7. * zoom).max(3.)
    } else {
        (7. * zoom).max(view.size().max_elem() / 64.).max(3.)
    }
}

// Проверяем видимый штрих по исходной фазе пунктира. Просвет не
// появляется без горизонтального штриха над вертикалью.
pub(super) fn dash_at_crossing(
    geometry: SegmentGeometry,
    point: Pos2,
    zoom: f32,
    view: Rect,
    pixels: f32,
) -> bool {
    let dir = (geometry.end - geometry.start).normalized();
    let t = (point - geometry.start).dot(dir);
    let pitch = dash_pitch(zoom, view);
    let phase = t.rem_euclid(pitch);
    // Включаем область сглаживания штриха и ширину выбранной вертикали.
    let margin = 1.1 * zoom + 0.5 / pixels.max(0.01);
    phase <= pitch * 0.4 + margin || phase >= pitch - margin
}

pub(super) fn bridge_interval(
    event: &BridgeEvent,
    scene: Scene<'_>,
    camera: &Camera,
    view: Rect,
    pixels: f32,
    vertical: SegmentGeometry,
) -> Option<(f32, f32)> {
    let route = &scene.layout.routes[event.horizontal_route];
    let rel = scene.relation(route.edge).1;
    let horizontal = route_segment(
        camera,
        view,
        route,
        event.horizontal_segment,
        rel.reciprocal.is_some(),
    );
    let pt = camera.point(view, event.point);
    if pt.x <= horizontal.shaft_start.x.min(horizontal.shaft_end.x)
        || pt.x >= horizontal.shaft_start.x.max(horizontal.shaft_end.x)
        || pt.y <= vertical.shaft_start.y.min(vertical.shaft_end.y)
        || pt.y >= vertical.shaft_start.y.max(vertical.shaft_end.y)
    {
        return None;
    }
    if rel.strength == Strength::Soft
        && !dash_at_crossing(horizontal, pt, camera.zoom, view, pixels)
    {
        return None;
    }
    let zoom = camera.zoom;
    let pixel = pixels.max(0.01).recip();
    // Желательная ширина учитывает толстый выделенный штрих, но не
    // меняется при наведении. Сохраняем хотя бы часть соседнего участка.
    let wanted = ((BRIDGE_HALF_HEIGHT as f32 + 1.) * zoom).max(1.1 * zoom + 1.25 * pixel);
    let ends = (pt.y - vertical.shaft_start.y)
        .abs()
        .min((pt.y - vertical.shaft_end.y).abs());
    let neighbour = event.neighbour_half * zoom;
    let half = wanted
        .min(ends - (0.5 * pixel).min(ends * 0.25))
        .min(neighbour - (0.5 * pixel).min(neighbour * 0.25));
    (half > f32::EPSILON).then_some((pt.y - half, pt.y + half))
}

pub(super) fn draw_bridged_vertical(
    painter: &Painter,
    scene: Scene<'_>,
    camera: &Camera,
    view: Rect,
    plan: &BridgePlan,
    route_pos: usize,
    segment: usize,
    geometry: SegmentGeometry,
    ink: Ink,
    width: f32,
    soft: bool,
) {
    let events = plan.events(route_pos, segment);
    if events.is_empty() {
        draw_line(painter, geometry, view, ink, width, soft, camera.zoom);
        return;
    }
    let ascending = geometry.shaft_start.y <= geometry.shaft_end.y;
    let mut at = geometry.shaft_start.y;
    let piece = |a: f32, b: f32| {
        if (ascending && a < b) || (!ascending && a > b) {
            let mut piece = geometry;
            piece.shaft_start.y = a;
            piece.shaft_end.y = b;
            draw_line(painter, piece, view, ink, width, soft, camera.zoom);
        }
    };
    let iter = (0..events.len()).map(|i| if ascending { i } else { events.len() - 1 - i });
    for i in iter {
        if let Some((lo, hi)) = bridge_interval(
            &events[i],
            scene,
            camera,
            view,
            painter.pixels_per_point(),
            geometry,
        ) {
            let (before, after) = if ascending { (lo, hi) } else { (hi, lo) };
            piece(at, before);
            at = after;
        }
    }
    piece(at, geometry.shaft_end.y);
}
