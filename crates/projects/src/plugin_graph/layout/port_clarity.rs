//! Разносим совпавшие порты разных связей на противоположных гранях карточки.
//! Их линии иначе могут выглядеть сквозным каналом. Обычная цепочка
//! вход–выход имеет меньший приоритет, чем два входа или два выхода.
use super::{BoardLayout, LayoutEdge, LayoutError, Route, WorldPoint, WorldRect};
use std::mem;
const MIN_OFFSET: i32 = 12;
const MAX_SHIFT: i32 = 32;
const MAX_ATTEMPTS: usize = 16;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Side {
    Left,
    Right,
    Top,
    Bottom,
}
impl Side {
    fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
        }
    }
    fn horizontal(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
    fn lane(self, p: WorldPoint) -> i32 {
        if self.horizontal() { p.y } else { p.x }
    }
    fn shift(self, p: &mut WorldPoint, delta: i32) {
        if self.horizontal() {
            p.y += delta
        } else {
            p.x += delta
        }
    }
    fn bounds(self, r: WorldRect) -> (i32, i32) {
        if self.horizontal() {
            (r.y + 8, r.bottom() - 8)
        } else {
            (r.x + 8, r.right() - 8)
        }
    }
}
#[derive(Clone, Copy, Debug)]
struct End {
    node: usize,
    edge: usize,
    outgoing: bool,
    side: Side,
    lane: i32,
}
fn end(board: &BoardLayout, edges: &[LayoutEdge], route: &Route, outgoing: bool) -> End {
    let edge = edges[route.edge];
    let (node, p) = if outgoing {
        (edge.source, route.points[0])
    } else {
        (edge.target, *route.points.last().expect("валидный маршрут"))
    };
    let r = board.cards[node];
    let side = if p.x == r.x {
        Side::Left
    } else if p.x == r.right() {
        Side::Right
    } else if p.y == r.y {
        Side::Top
    } else {
        Side::Bottom
    };
    End {
        node,
        edge: route.edge,
        outgoing,
        side,
        lane: side.lane(p),
    }
}
#[derive(Default, Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Ambiguity {
    proximity: i32,
    exact: usize,
    near8: usize,
    near12: usize,
}
impl Ambiguity {
    fn add(&mut self, other: Self) {
        self.exact += other.exact;
        self.near8 += other.near8;
        self.near12 += other.near12;
        self.proximity += other.proximity
    }
    fn insert(&mut self, gap: i32) {
        self.exact += usize::from(gap == 0);
        self.near8 += usize::from(gap < 8);
        self.near12 += 1;
        self.proximity += MIN_OFFSET - gap
    }
}
#[derive(Default, Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Score {
    same: Ambiguity,
    mixed: Ambiguity,
}
impl Score {
    fn add(&mut self, other: Self) {
        self.same.add(other.same);
        self.mixed.add(other.mixed)
    }
    fn improves(self, old: Self) -> bool {
        self < old
            && self.same.exact <= old.same.exact
            && self.same.near8 <= old.same.near8
            && self.same.near12 <= old.same.near12
            && self.same.proximity <= old.same.proximity
            && self.mixed.exact <= old.mixed.exact
            && self.mixed.near8 <= old.mixed.near8
            && self.mixed.near12 <= old.mixed.near12
            && self.mixed.proximity <= old.mixed.proximity
    }
}
fn score(p: End, peers: &[End]) -> Score {
    let mut result = Score::default();
    for q in peers {
        if q.edge == p.edge || q.side != p.side.opposite() {
            continue;
        }
        let gap = (q.lane - p.lane).abs();
        if gap < MIN_OFFSET {
            if q.outgoing == p.outgoing {
                result.same.insert(gap)
            } else {
                result.mixed.insert(gap)
            }
        }
    }
    result
}
fn separated(old: End, new: End, peers: &[End]) -> bool {
    peers
        .iter()
        .filter(|p| p.edge != old.edge && p.side == old.side)
        .all(|p| {
            // Не создаём тесноту между портами на одной стороне; прежнюю не увеличиваем.
            (p.lane - new.lane).abs() >= (p.lane - old.lane).abs().min(8)
        })
}
fn shifted(points: &[WorldPoint], side: Side, outgoing: bool, delta: i32) -> Vec<WorldPoint> {
    let mut trial = points.to_vec();
    let n = trial.len();
    let i = if outgoing { 0 } else { n - 2 };
    side.shift(&mut trial[i], delta);
    side.shift(&mut trial[i + 1], delta);
    trial
}
fn length(points: &[WorldPoint]) -> u32 {
    points
        .windows(2)
        .map(|p| p[0].x.abs_diff(p[1].x) + p[0].y.abs_diff(p[1].y))
        .sum()
}
fn local_crossings(points: &[WorldPoint], board: &BoardLayout, id: usize) -> usize {
    let mut crosses = 0;
    for segment in points.windows(2) {
        let (a, b) = (segment[0], segment[1]);
        for r in &board.routes {
            if r.edge == id {
                continue;
            }
            for p in r.points.windows(2) {
                let (c, d) = (p[0], p[1]);
                if a.y == b.y && c.x == d.x {
                    crosses += usize::from(
                        a.x.min(b.x) < c.x
                            && c.x < a.x.max(b.x)
                            && c.y.min(d.y) < a.y
                            && a.y < c.y.max(d.y),
                    );
                } else if a.x == b.x && c.y == d.y {
                    crosses += usize::from(
                        c.x.min(d.x) < a.x
                            && a.x < c.x.max(d.x)
                            && a.y.min(b.y) < c.y
                            && c.y < a.y.max(b.y),
                    );
                }
            }
        }
    }
    crosses
}
#[derive(Clone, Copy)]
struct Candidate {
    delta: i32,
    score: Score,
    length: u32,
}

/// Совпадение на противоположных гранях может выглядеть как одна сквозная
/// линия, хотя у обеих связей правильные отдельные точки подключения.
pub(super) fn exact_pairs(board: &BoardLayout, edges: &[LayoutEdge]) -> usize {
    let mut peers = vec![Vec::<End>::new(); board.cards.len()];
    let mut total = 0;
    for route in &board.routes {
        for out in [true, false] {
            let p = end(board, edges, route, out);
            total += peers[p.node]
                .iter()
                .filter(|q| q.edge != p.edge && q.side == p.side.opposite() && q.lane == p.lane)
                .count();
            peers[p.node].push(p);
        }
    }
    total
}
pub(super) fn improve(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    improve_with_credit(board, edges, cancelled, false)
}
pub(super) fn improve_with_credit(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
    credit: bool,
) -> Result<(), LayoutError> {
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    if board.cards.len() > 96
        || edges.len() > 192
        || board
            .routes
            .iter()
            .map(|r| r.points.len().saturating_sub(1))
            .sum::<usize>()
            > 768
    {
        return Ok(());
    }
    if !board.validate(board.cards.len(), edges) {
        return Ok(());
    }
    let mut peers = vec![Vec::<End>::new(); board.cards.len()];
    for r in &board.routes {
        for outgoing in [true, false] {
            let p = end(board, edges, r, outgoing);
            peers[p.node].push(p);
        }
    }
    let limits: Vec<u32> = if credit {
        board
            .routes
            .iter()
            .map(|r| length(&r.points) + 12)
            .collect()
    } else {
        vec![]
    };
    let mut budget = 3_000_000usize;
    for _pass in 0..2 {
        for id in 0..edges.len() {
            if cancelled() {
                return Err(LayoutError::Cancelled);
            }
            if edges[id].source == edges[id].target {
                continue;
            }
            for outgoing in [true, false] {
                let points = &board.routes[id].points;
                let source = end(board, edges, &board.routes[id], outgoing);
                let opposite = end(board, edges, &board.routes[id], !outgoing);
                let b = score(source, &peers[source.node]);
                if b == Score::default() {
                    continue;
                }
                let shared = points.len() == 2;
                let mut before = b;
                if shared {
                    before.add(score(opposite, &peers[opposite.node]))
                }
                let len = length(points);
                let mut candidates = Vec::new();
                for delta in -MAX_SHIFT..=MAX_SHIFT {
                    if delta == 0 {
                        continue;
                    }
                    let mut s = source;
                    s.lane += delta;
                    let (lo, hi) = s.side.bounds(board.cards[s.node]);
                    if !(lo..=hi).contains(&s.lane) || !separated(source, s, &peers[s.node]) {
                        continue;
                    }
                    let mut value = score(s, &peers[s.node]);
                    if shared {
                        let mut o = opposite;
                        o.lane += delta;
                        let (lo, hi) = o.side.bounds(board.cards[o.node]);
                        if !(lo..=hi).contains(&o.lane) || !separated(opposite, o, &peers[o.node]) {
                            continue;
                        }
                        value.add(score(o, &peers[o.node]));
                    }
                    if !value.improves(before) {
                        continue;
                    }
                    let trial = shifted(points, s.side, outgoing, delta);
                    let l = length(&trial);
                    if (credit && l > limits[id])
                        || (!credit && l > len)
                        || (credit
                            && trial
                                .windows(2)
                                .zip(points.windows(2))
                                .any(|(x, y)| length(x) < length(y).min(14)))
                    {
                        continue;
                    }
                    candidates.push(Candidate {
                        delta,
                        score: value,
                        length: l,
                    });
                }
                if candidates.is_empty() {
                    continue;
                }
                // Сначала проверяем наиболее отчётливые варианты, затем минимальный сдвиг.
                candidates.sort_unstable_by_key(|c| (c.score, c.length, c.delta.abs(), c.delta));
                let segments = board
                    .routes
                    .iter()
                    .map(|r| r.points.len().saturating_sub(1))
                    .sum::<usize>();
                let cost = segments * (points.len() - 1);
                let old_cross = local_crossings(points, board, id);
                let previous_stations = if credit {
                    super::stations::measure(board, cancelled)?
                } else {
                    None
                };
                for c in candidates
                    .into_iter()
                    .take(if credit { 32 } else { MAX_ATTEMPTS })
                {
                    if cancelled() {
                        return Err(LayoutError::Cancelled);
                    }
                    let Some(left) = budget
                        .checked_sub(cost + 8 * segments + board.cards.len() * board.cards.len())
                    else {
                        return Ok(());
                    };
                    budget = left;
                    let trial = shifted(&board.routes[id].points, source.side, outgoing, c.delta);
                    if local_crossings(&trial, board, id) > old_cross {
                        continue;
                    }
                    if credit {
                        let local = super::clearance::Local::new(board, edges, id);
                        if !local
                            .score(&trial)
                            .no_worse(local.score(&board.routes[id].points))
                        {
                            continue;
                        }
                    }
                    let old = mem::replace(&mut board.routes[id].points, trial);
                    if super::elastic::clear_spacing(board, edges, &[id])
                        && board.validate(board.cards.len(), edges)
                        && (!credit
                            || previous_stations
                                .zip(super::stations::measure(board, cancelled)?)
                                .is_some_and(|(x, y)| y.no_worse(x)))
                    {
                        for out in [true, false] {
                            let p = end(board, edges, &board.routes[id], out);
                            let q = peers[p.node]
                                .iter_mut()
                                .find(|q| q.edge == id && q.outgoing == out)
                                .expect("известный порт");
                            *q = p;
                        }
                        break;
                    }
                    board.routes[id].points = old;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aligned_opposite_outputs_are_separated_without_lengthening_routes() {
        let mut b = BoardLayout {
            cards: vec![
                WorldRect::new(16, 16, 208, 60),
                WorldRect::new(16, 100, 208, 60),
                WorldRect::new(16, 184, 208, 60),
            ],
            routes: vec![
                Route {
                    edge: 0,
                    points: vec![WorldPoint::new(100, 100), WorldPoint::new(100, 76)],
                },
                Route {
                    edge: 1,
                    points: vec![WorldPoint::new(100, 160), WorldPoint::new(100, 184)],
                },
            ],
            bounds: WorldRect::new(0, 0, 240, 260),
        };
        let edges = [
            LayoutEdge {
                source: 1,
                target: 0,
            },
            LayoutEdge {
                source: 1,
                target: 2,
            },
        ];
        let old_cards = b.cards.clone();
        improve(&mut b, &edges, &|| false).unwrap();
        assert!(b.validate(3, &edges));
        assert_eq!(b.cards, old_cards);
        assert!(b.routes[0].points[0].x.abs_diff(b.routes[1].points[0].x) >= MIN_OFFSET as u32);
        assert_eq!(b.routes.iter().map(|r| length(&r.points)).sum::<u32>(), 48);
        let once = b.clone();
        improve(&mut b, &edges, &|| false).unwrap();
        assert_eq!(b, once);
    }
    #[test]
    fn cancellation_keeps_board_unchanged() {
        let mut b = BoardLayout {
            cards: vec![],
            routes: vec![],
            bounds: WorldRect::default(),
        };
        let old = b.clone();
        assert_eq!(improve(&mut b, &[], &|| true), Err(LayoutError::Cancelled));
        assert_eq!(b, old);
    }
}
