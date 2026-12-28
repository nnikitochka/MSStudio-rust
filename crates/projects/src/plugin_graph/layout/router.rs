use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap};

use super::layers::{Component, Topology};
use super::{BoardLayout, LayoutEdge, WorldPoint, WorldRect};

pub(super) const CARD_WIDTH: i32 = 208;
const CARD_MIN_HEIGHT: i32 = 60;
pub(super) const CARD_GAP: i32 = 24;
pub(super) const PORT_PITCH: i32 = 12;
const OUTGOING_OFFSET: i32 = PORT_PITCH / 2;
const PORT_MARGIN: i32 = 12;
const TRACK_PITCH: i32 = 8;
const TRACK_MARGIN: i32 = 12;
const TRACK_REUSE_CLEARANCE: i32 = PORT_PITCH / 2;

#[derive(Default)]
struct Channel {
    up: Vec<Interval>,
    down: Vec<Interval>,
}

#[derive(Clone, Copy, Default)]
struct RouteData {
    source_port_y: i32,
    target_port_y: i32,
    source_track_x: i32,
    target_track_x: i32,
    express_y: Option<i32>,
}

#[derive(Clone, Copy)]
enum Leg {
    Source,
    Target,
    Both,
}

struct Interval {
    low: i32,
    high: i32,
    route: usize,
    leg: Leg,
    track: usize,
}

impl Interval {
    fn new(a: i32, b: i32, route: usize, leg: Leg) -> Self {
        Self {
            low: a.min(b),
            high: a.max(b),
            route,
            leg,
            track: 0,
        }
    }
}

pub(super) fn place(
    component: &Component,
    topology: &Topology,
    edges: &[LayoutEdge],
    result: &mut BoardLayout,
) -> (i32, i32) {
    let mut columns = topology.columns(component, edges);
    let mut routes = vec![RouteData::default(); component.edges.len()];

    // Длинные связи и циклы идут над карточками. Полосы можно делить только
    // между непересекающимися интервалами; повторное использование не склеивает стрелки.
    let mut express = Vec::new();
    for (local, &index) in component.edges.iter().enumerate() {
        let edge = edges[index];
        let source = topology.rank[edge.source] + 1;
        let target = topology.rank[edge.target];
        if source != target {
            express.push(Interval::new(
                source as i32,
                target as i32,
                local,
                Leg::Both,
            ));
        }
    }
    let express_count = assign_tracks(&mut express, 1, false);
    for interval in express {
        routes[interval.route].express_y = Some(interval.track as i32 * PORT_PITCH);
    }
    let top = if express_count == 0 {
        0
    } else {
        (express_count as i32 + 1) * PORT_PITCH
    };
    place_rows(&columns, topology, top, &mut result.cards);
    super::ordering::improve(
        &mut columns,
        component,
        topology,
        edges,
        &result.cards,
        CARD_GAP,
    );
    let height = place_rows(&columns, topology, top, &mut result.cards);
    super::ordering::align(
        &columns,
        topology,
        edges,
        &mut result.cards,
        top,
        height,
        (CARD_GAP, PORT_PITCH),
    );
    place_ports(
        component,
        topology,
        edges,
        &result.cards,
        &mut routes,
        |node| topology.rank[node] as i32,
    );

    let mut gutters: Vec<_> = (0..=columns.len()).map(|_| Channel::default()).collect();
    for (local, &index) in component.edges.iter().enumerate() {
        let edge = edges[index];
        let source = topology.rank[edge.source] + 1;
        let target = topology.rank[edge.target];
        let route = routes[local];
        if let Some(y) = route.express_y {
            gutters[source].push(route.source_port_y, y, local, Leg::Source);
            gutters[target].push(y, route.target_port_y, local, Leg::Target);
        } else {
            gutters[source].push(route.source_port_y, route.target_port_y, local, Leg::Both);
        }
    }

    let mut width = 0;
    for (gutter, column) in gutters
        .iter_mut()
        .zip(columns.iter().map(Some).chain(std::iter::once(None)))
    {
        width += gutter.place(width, &mut routes);
        if let Some(column) = column {
            for &node in column {
                result.cards[node].x = width;
            }
            width += CARD_WIDTH;
        }
    }
    for (local, &index) in component.edges.iter().enumerate() {
        let edge = edges[index];
        result.routes[index].points = points(
            routes[local],
            result.cards[edge.source],
            result.cards[edge.target],
        );
    }
    (width, height)
}

fn place_rows(
    columns: &[Vec<usize>],
    topology: &Topology,
    top: i32,
    cards: &mut [WorldRect],
) -> i32 {
    let heights: Vec<i32> = columns
        .iter()
        .map(|column| {
            let cards_height = column
                .iter()
                .map(|&node| {
                    let degree = topology.incoming[node]
                        .len()
                        .max(topology.outgoing[node].len()) as i32;
                    let content = PORT_MARGIN * 2 + degree * PORT_PITCH;
                    cards[node].height = CARD_MIN_HEIGHT.max(content);
                    cards[node].width = CARD_WIDTH;
                    cards[node].height
                })
                .sum::<i32>();
            cards_height + CARD_GAP * (column.len() as i32 - 1).max(0)
        })
        .collect();
    let height = heights.iter().copied().max().unwrap_or(0);
    for (column, used) in columns.iter().zip(heights) {
        let mut y = top + (height - used) / (PORT_PITCH * 2) * PORT_PITCH;
        for &node in column {
            cards[node].y = y;
            y += cards[node].height + CARD_GAP;
        }
    }
    top + height
}

pub(super) fn port_pairs(
    component: &Component,
    topology: &Topology,
    edges: &[LayoutEdge],
    cards: &[WorldRect],
) -> Vec<(WorldPoint, WorldPoint)> {
    let mut routes = vec![RouteData::default(); component.edges.len()];
    place_ports(component, topology, edges, cards, &mut routes, |n| {
        cards[n].x
    });
    component
        .edges
        .iter()
        .zip(routes)
        .map(|(&id, r)| {
            let e = edges[id];
            (
                WorldPoint::new(cards[e.source].right(), r.source_port_y),
                WorldPoint::new(cards[e.target].x, r.target_port_y),
            )
        })
        .collect()
}

fn place_ports(
    component: &Component,
    topology: &Topology,
    edges: &[LayoutEdge],
    cards: &[WorldRect],
    routes: &mut [RouteData],
    column: impl Fn(usize) -> i32,
) {
    let mut ordered = Vec::new();
    for &node in &component.nodes {
        for outgoing in [false, true] {
            ordered.clear();
            ordered.extend_from_slice(if outgoing {
                &topology.outgoing[node]
            } else {
                &topology.incoming[node]
            });
            ordered.sort_unstable_by_key(|&index| {
                let edge = edges[index];
                let neighbor = if outgoing { edge.target } else { edge.source };
                // Порты идут в том же порядке, что центры карточек на другой стороне.
                let card = cards[neighbor];
                (card.y + card.height / 2, column(neighbor), neighbor)
            });
            let card = cards[node];
            let unused = card.height - 2 * PORT_MARGIN - ordered.len() as i32 * PORT_PITCH;
            let start = card.y + PORT_MARGIN + (unused / (PORT_PITCH * 2)) * PORT_PITCH;
            for (slot, &index) in ordered.iter().enumerate() {
                let local = component
                    .edges
                    .binary_search(&index)
                    .expect("ребро относится к известной компоненте");
                let y = start + slot as i32 * PORT_PITCH;
                if outgoing {
                    routes[local].source_port_y = y + OUTGOING_OFFSET;
                } else {
                    routes[local].target_port_y = y;
                }
            }
        }
    }
}

impl Channel {
    fn push(&mut self, from: i32, to: i32, route: usize, leg: Leg) {
        let interval = Interval::new(from, to, route, leg);
        if from > to {
            self.up.push(interval);
        } else {
            self.down.push(interval);
        }
    }

    fn place(&mut self, x: i32, routes: &mut [RouteData]) -> i32 {
        let up_count = assign_tracks(&mut self.up, TRACK_REUSE_CLEARANCE, true);
        let down_count = assign_tracks(&mut self.down, TRACK_REUSE_CLEARANCE, true);
        let first_x = x + TRACK_MARGIN;
        let count = up_count + down_count;
        for interval in &self.up {
            let x = first_x + interval.track as i32 * TRACK_PITCH;
            assign_leg(&mut routes[interval.route], interval.leg, x);
        }
        for interval in &self.down {
            // Отражение нисходящих полос уменьшает пересечения вееров с одинаковым
            // порядком портов, не меняя самих связей и расстояний между полосами.
            let lane = count - 1 - interval.track;
            let x = first_x + lane as i32 * TRACK_PITCH;
            assign_leg(&mut routes[interval.route], interval.leg, x);
        }
        if count == 0 {
            0
        } else {
            2 * TRACK_MARGIN + (count as i32 - 1) * TRACK_PITCH
        }
    }
}

fn assign_leg(route: &mut RouteData, leg: Leg, x: i32) {
    match leg {
        Leg::Source => route.source_track_x = x,
        Leg::Target => route.target_track_x = x,
        Leg::Both => {
            route.source_track_x = x;
            route.target_track_x = x;
        }
    }
}

fn assign_tracks(intervals: &mut [Interval], clearance: i32, ordered_channel: bool) -> usize {
    intervals.sort_unstable_by_key(|interval| (interval.low, interval.high, interval.route));
    // Если порядок обоих концов монотонен, можно избежать пересечений
    // в однонаправленном канале. Переиспользование нижней полосы при
    // ещё занятых верхних меняет порядок путей в веере и создаёт лишний
    // мостик. Немонотонные каналы сохраняют компактную раскраску интервалов.
    if ordered_channel
        && intervals
            .windows(2)
            .all(|pair| pair[0].high <= pair[1].high)
    {
        return assign_ordered_tracks(intervals, clearance);
    }
    let mut next_track = 0;
    let mut busy = BinaryHeap::<Reverse<(i32, usize)>>::new();
    let mut free = BinaryHeap::<Reverse<usize>>::new();
    for interval in intervals {
        while let Some(&Reverse((until, track))) = busy.peek() {
            if until + clearance > interval.low {
                break;
            }
            busy.pop();
            free.push(Reverse(track));
        }
        let track = free.pop().map_or_else(
            || {
                let track = next_track;
                next_track += 1;
                track
            },
            |Reverse(track)| track,
        );
        interval.track = track;
        busy.push(Reverse((interval.high, track)));
    }
    next_track
}

fn assign_ordered_tracks(intervals: &mut [Interval], clearance: i32) -> usize {
    let mut busy = BinaryHeap::<Reverse<(i32, usize)>>::new();
    let mut occupied = BTreeSet::new();
    let mut count = 0;
    for interval in intervals {
        while let Some(&Reverse((until, track))) = busy.peek() {
            if until + clearance > interval.low {
                break;
            }
            busy.pop();
            occupied.remove(&track);
        }
        // Все пересекающиеся по вертикальной проекции предшественники
        // остаются в порядке полос. Раздельные группы начинают с нуля.
        let track = occupied.last().map_or(0, |track| track + 1);
        interval.track = track;
        count = count.max(track + 1);
        occupied.insert(track);
        busy.push(Reverse((interval.high, track)));
    }
    count
}

fn points(route: RouteData, source: WorldRect, target: WorldRect) -> Vec<WorldPoint> {
    let mut points = Vec::with_capacity(if route.express_y.is_some() { 6 } else { 4 });
    points.push(WorldPoint::new(source.right(), route.source_port_y));
    points.push(WorldPoint::new(route.source_track_x, route.source_port_y));
    if let Some(y) = route.express_y {
        points.push(WorldPoint::new(route.source_track_x, y));
        points.push(WorldPoint::new(route.target_track_x, y));
    }
    points.push(WorldPoint::new(route.target_track_x, route.target_port_y));
    points.push(WorldPoint::new(target.x, route.target_port_y));
    points
}
