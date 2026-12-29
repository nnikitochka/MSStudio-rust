//! Последний проход по готовой карте: простые углы и маршруты вокруг препятствий.
//! Кандидаты выбираются целиком, не отнимая полосы у соседних стрелок.
//!

use super::{BoardLayout, LayoutEdge, LayoutError, WorldPoint, WorldRect, ports::Side};
use std::cmp::Reverse;

const MAX_NODES: usize = 96;
const MAX_EDGES: usize = 192;
const MAX_CHECKS: usize = 5_000_000;
const MAX_VALIDATIONS: usize = 192;
const MIN_CLEARANCE: i32 = 8;
const SIDES: [Side; 4] = [Side::Left, Side::Right, Side::Top, Side::Bottom];

#[derive(Clone, Copy)]
struct Segment {
    horizontal: bool,
    fixed: i32,
    low: i32,
    high: i32,
}
impl Segment {
    fn new(a: WorldPoint, b: WorldPoint) -> Option<Self> {
        if a == b || (a.x != b.x && a.y != b.y) {
            return None;
        }
        let horizontal = a.y == b.y;
        let (fixed, c, d) = if horizontal {
            (a.y, a.x, b.x)
        } else {
            (a.x, a.y, b.y)
        };
        Some(Self {
            horizontal,
            fixed,
            low: c.min(d),
            high: c.max(d),
        })
    }
    fn length(self) -> u32 {
        self.high.abs_diff(self.low)
    }
    fn crosses(self, other: Self) -> bool {
        self.horizontal != other.horizontal
            && self.low < other.fixed
            && other.fixed < self.high
            && other.low < self.fixed
            && self.fixed < other.high
    }
    fn parallel_conflict(self, other: Self) -> bool {
        if self.horizontal != other.horizontal {
            return false;
        }
        let gap = self.fixed.abs_diff(other.fixed);
        if gap == 0 {
            self.low < other.high + 8 && other.low < self.high + 8
        } else {
            // При новом порте нельзя протиснуть линию в уже занятую
            // дорожку между двумя близкими параллельными стрелками.
            gap < 8 && self.low < other.high && other.low < self.high
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Score {
    crossings: usize,
    bends: usize,
    length: u32,
}
impl Score {
    fn of(segments: &[Segment], other: &[Segment]) -> Self {
        Self {
            crossings: segments
                .iter()
                .map(|&s| other.iter().filter(|&&t| s.crosses(t)).count())
                .sum(),
            bends: segments.len().saturating_sub(1),
            length: segments.iter().map(|&s| s.length()).sum(),
        }
    }
    fn improves(self, old: Self) -> bool {
        if self.crossings == old.crossings {
            self.bends <= old.bends && self.length <= old.length && self < old
        } else {
            self.crossings < old.crossings
                && self.length * 2 <= old.length * 3
                && self.bends <= old.bends + 2
        }
    }
}

pub(super) struct Budget {
    checks: usize,
    validations: usize,
}
impl Default for Budget {
    fn default() -> Self {
        Self {
            checks: MAX_CHECKS,
            validations: MAX_VALIDATIONS,
        }
    }
}
impl Budget {
    fn take(&mut self, checks: usize) -> bool {
        if let Some(left) = self.checks.checked_sub(checks) {
            self.checks = left;
            true
        } else {
            self.checks = 0;
            false
        }
    }
}
#[derive(Clone, Copy)]
struct Port {
    point: WorldPoint,
    side: Side,
}
impl Port {
    fn outward(self, next: WorldPoint) -> bool {
        match self.side {
            Side::Left => self.point.y == next.y && next.x <= self.point.x - MIN_CLEARANCE,
            Side::Right => self.point.y == next.y && next.x >= self.point.x + MIN_CLEARANCE,
            Side::Top => self.point.x == next.x && next.y <= self.point.y - MIN_CLEARANCE,
            Side::Bottom => self.point.x == next.x && next.y >= self.point.y + MIN_CLEARANCE,
        }
    }
}
fn range(card: WorldRect, side: Side) -> (i32, i32) {
    let (a, b) = if side.horizontal() {
        (card.y, card.bottom())
    } else {
        (card.x, card.right())
    };
    (a + MIN_CLEARANCE, b - MIN_CLEARANCE)
}
fn point(card: WorldRect, side: Side, coordinate: i32) -> WorldPoint {
    match side {
        Side::Left => WorldPoint::new(card.x, coordinate),
        Side::Right => WorldPoint::new(card.right(), coordinate),
        Side::Top => WorldPoint::new(coordinate, card.y),
        Side::Bottom => WorldPoint::new(coordinate, card.bottom()),
    }
}
fn tangent(p: WorldPoint, side: Side) -> i32 {
    if side.horizontal() { p.y } else { p.x }
}
fn on_side(card: WorldRect, side: Side, p: WorldPoint) -> bool {
    point(card, side, tangent(p, side)) == p
}

struct Context<'a> {
    source: WorldRect,
    target: WorldRect,
    old: Score,
    old_source: WorldPoint,
    old_target: WorldPoint,
    other: Vec<Segment>,
    reserved: [Vec<WorldPoint>; 2],
    cards: &'a [WorldRect],
    edge: LayoutEdge,
}
impl<'a> Context<'a> {
    fn new(board: &'a BoardLayout, edges: &[LayoutEdge], id: usize) -> Option<Self> {
        let edge = edges[id];
        if edge.source == edge.target {
            return None;
        }
        let old_path = &board.routes[id].points;
        let mut other = Vec::new();
        let mut reserved = [vec![], vec![]];
        for (i, r) in board.routes.iter().enumerate() {
            if i == id {
                continue;
            }
            other.extend(r.points.windows(2).filter_map(|p| Segment::new(p[0], p[1])));
            let e = edges[i];
            for (slot, n) in [edge.source, edge.target].into_iter().enumerate() {
                if e.source == n {
                    reserved[slot].push(*r.points.first()?);
                }
                if e.target == n {
                    reserved[slot].push(*r.points.last()?);
                }
            }
        }
        let old = Score::of(
            &old_path
                .windows(2)
                .filter_map(|p| Segment::new(p[0], p[1]))
                .collect::<Vec<_>>(),
            &other,
        );
        Some(Self {
            source: board.cards[edge.source],
            target: board.cards[edge.target],
            old,
            old_source: old_path[0],
            old_target: *old_path.last()?,
            other,
            reserved,
            cards: &board.cards,
            edge,
        })
    }
    fn free_port(&self, slot: usize, p: Port) -> bool {
        let card = if slot == 0 { self.source } else { self.target };
        let pitch = if p.side.horizontal() { 12 } else { 16 };
        self.reserved[slot].iter().all(|&q| {
            !on_side(card, p.side, q)
                || tangent(q, p.side).abs_diff(tangent(p.point, p.side)) >= pitch
        })
    }
    fn coordinates(&self, lo: i32, hi: i32, desired: i32, other: i32, side: Side) -> Vec<i32> {
        if lo > hi {
            return Vec::new();
        }
        let step = if side.horizontal() { 6 } else { 8 };
        let mut values = vec![
            desired.clamp(lo, hi),
            other.clamp(lo, hi),
            (lo + hi) / 2,
            lo,
            hi,
        ];
        // Существующие дорожки и соседние свободные полосы, даже после
        // монотонного раздвигания, когда оси уже не кратны старой сетке.
        for s in &self.other {
            if side.horizontal() != s.horizontal {
                continue;
            }
            for c in [s.fixed - step, s.fixed, s.fixed + step] {
                if lo <= c && c <= hi {
                    values.push(c);
                }
            }
        }
        let stride = step.max((hi - lo + 63) / 64);
        values.extend((lo..=hi).step_by(stride as usize));
        values.sort_unstable();
        values.dedup();
        let center = (lo + hi) / 2;
        values.sort_unstable_by_key(|&v| {
            (
                v.abs_diff(desired) + v.abs_diff(other),
                v.abs_diff(center),
                v,
            )
        });
        values.truncate(64);
        values
    }
    fn choices(&self, slot: usize, side: Side) -> Vec<Port> {
        let card = if slot == 0 { self.source } else { self.target };
        let other = if slot == 0 { self.target } else { self.source };
        let old = if slot == 0 {
            self.old_source
        } else {
            self.old_target
        };
        let (lo, hi) = range(card, side);
        let desired = tangent(old, side);
        let toward = tangent(
            WorldPoint::new(other.x + other.width / 2, other.y + other.height / 2),
            side,
        );
        self.coordinates(lo, hi, desired, toward, side)
            .into_iter()
            .map(|v| Port {
                point: point(card, side, v),
                side,
            })
            .filter(|&p| self.free_port(slot, p))
            .take(5)
            .collect()
    }
    fn candidate_score(&self, points: &[WorldPoint], budget: &mut Budget) -> Option<Score> {
        let segments: Vec<_> = points
            .windows(2)
            .map(|p| Segment::new(p[0], p[1]))
            .collect::<Option<_>>()?;
        if segments.iter().any(|s| s.length() < MIN_CLEARANCE as u32) {
            return None;
        }
        if !budget.take(segments.len() * (self.other.len() + self.cards.len())) {
            return None;
        }
        // Отсекаем столкновения с карточками до расчёта всех пар отрезков.
        for (i, &s) in segments.iter().enumerate() {
            for (n, &r) in self.cards.iter().enumerate() {
                let margin = if (n == self.edge.source && i == 0)
                    || (n == self.edge.target && i + 1 == segments.len())
                {
                    0
                } else {
                    3
                };
                let (fixed_lo, fixed_hi, span_lo, span_hi) = if s.horizontal {
                    (r.y, r.bottom(), r.x, r.right())
                } else {
                    (r.x, r.right(), r.y, r.bottom())
                };
                if fixed_lo - margin < s.fixed
                    && s.fixed < fixed_hi + margin
                    && s.low < span_hi + margin
                    && span_lo - margin < s.high
                {
                    return None;
                }
            }
            if self.other.iter().any(|&t| s.parallel_conflict(t)) {
                return None;
            }
        }
        let score = Score::of(&segments, &self.other);
        score.improves(self.old).then_some(score)
    }
    fn consider(
        &self,
        a: Port,
        b: Port,
        points: Vec<WorldPoint>,
        budget: &mut Budget,
        best: &mut Vec<(Score, Vec<WorldPoint>)>,
    ) {
        if !a.outward(points[1]) || !b.outward(points[points.len() - 2]) {
            return;
        }
        if let Some(score) = self.candidate_score(&points, budget) {
            best.push((score, points));
        }
    }
    /// Перенос главной полосы уже существующей стрелки: пробуем оба
    /// края препятствия и соседние дорожки, не меняя чужие порты.
    fn corridors(&self, old: &[WorldPoint], budget: &mut Budget) -> Vec<(Score, Vec<WorldPoint>)> {
        let mut best = vec![];
        let a = old[0];
        let b = old[old.len() - 1];
        let first = old[1];
        let last = old[old.len() - 2];
        let side = |p: WorldPoint, q: WorldPoint| match (p.x == q.x, q.x > p.x, q.y > p.y) {
            (true, _, true) => Side::Bottom,
            (true, _, false) => Side::Top,
            (false, true, _) => Side::Right,
            _ => Side::Left,
        };
        let pa = Port {
            point: a,
            side: side(a, first),
        };
        let pb = Port {
            point: b,
            side: side(b, last),
        };
        if pa.side.horizontal() != pb.side.horizontal() {
            return best;
        }
        let h = pa.side.horizontal();
        // Координаты общей перпендикулярной полосы для H-V-H или V-H-V.
        let (s, t) = if h {
            (first.x, last.x)
        } else {
            (first.y, last.y)
        };
        let mut axes = vec![s, t, (s + t) / 2];
        let mut detour = Vec::new();
        for r in self.cards {
            let (lo, hi) = if h {
                (r.x, r.right())
            } else {
                (r.y, r.bottom())
            };
            axes.extend([lo - 8, hi + 8]);
            let (lo, hi) = if h {
                (r.y, r.bottom())
            } else {
                (r.x, r.right())
            };
            detour.extend([lo - 8, hi + 8]);
        }
        let (lo, hi) = if h {
            (a.y.min(b.y), a.y.max(b.y))
        } else {
            (a.x.min(b.x), a.x.max(b.x))
        };
        detour.extend([lo, hi, (lo + hi) / 2]);
        for r in &self.other {
            if r.horizontal != h {
                axes.push(r.fixed);
                axes.push(r.fixed - 8);
                axes.push(r.fixed + 8);
            } else {
                detour.push(r.fixed);
                detour.push(r.fixed - 8);
                detour.push(r.fixed + 8);
            }
        }
        axes.retain(|&v| 0 <= v);
        axes.sort_unstable();
        axes.dedup();
        axes.sort_unstable_by_key(|&v| (v.abs_diff(s) + v.abs_diff(t), v));
        for v in axes.into_iter().take(40) {
            let (p, q) = if h {
                (WorldPoint::new(v, a.y), WorldPoint::new(v, b.y))
            } else {
                (WorldPoint::new(a.x, v), WorldPoint::new(b.x, v))
            };
            self.consider(pa, pb, vec![a, p, q, b], budget, &mut best);
        }
        // Два крайних подхода фиксированы: центральную полосу можно
        // провести над/под группой карточек, либо слева/справа неё.
        detour.retain(|&v| 0 <= v);
        detour.sort_unstable();
        detour.dedup();
        detour.sort_unstable_by_key(|&v| (v.abs_diff(lo) + v.abs_diff(hi), v));
        for v in detour.into_iter().take(48) {
            let (p, q) = if h {
                (WorldPoint::new(s, v), WorldPoint::new(t, v))
            } else {
                (WorldPoint::new(v, s), WorldPoint::new(v, t))
            };
            self.consider(pa, pb, vec![a, first, p, q, last, b], budget, &mut best);
        }
        best
    }
    fn doglegs(&self, budget: &mut Budget) -> Vec<(Score, Vec<WorldPoint>)> {
        let mut best = vec![];
        if self.old.bends < 3 {
            return best;
        }
        let aa = SIDES.map(|s| self.choices(0, s));
        let bb = SIDES.map(|s| self.choices(1, s));
        for (i, aslots) in aa.iter().enumerate() {
            for (j, bslots) in bb.iter().enumerate() {
                let h = SIDES[i].horizontal();
                if h != SIDES[j].horizontal() {
                    continue;
                }
                for &a in aslots.iter().take(3) {
                    for &b in bslots.iter().take(3) {
                        let (s, t) = if h {
                            (a.point.x, b.point.x)
                        } else {
                            (a.point.y, b.point.y)
                        };
                        let mut axes = vec![(s + t) / 2, s - 16, s + 16, t - 16, t + 16];
                        for r in self.cards {
                            let (lo, hi) = if h {
                                (r.x, r.right())
                            } else {
                                (r.y, r.bottom())
                            };
                            axes.extend([lo - 16, hi + 16]);
                        }
                        axes.sort_unstable();
                        axes.dedup();
                        axes.sort_unstable_by_key(|&v| (v.abs_diff(s) + v.abs_diff(t), v));
                        for v in axes.into_iter().filter(|&v| v >= 0).take(16) {
                            let (p, q) = if h {
                                (WorldPoint::new(v, a.point.y), WorldPoint::new(v, b.point.y))
                            } else {
                                (WorldPoint::new(a.point.x, v), WorldPoint::new(b.point.x, v))
                            };
                            self.consider(a, b, vec![a.point, p, q, b.point], budget, &mut best);
                        }
                    }
                }
            }
        }
        best
    }
    fn corners(&self, budget: &mut Budget) -> Vec<(Score, Vec<WorldPoint>)> {
        let mut best = vec![];
        let aa = SIDES.map(|s| self.choices(0, s));
        let bb = SIDES.map(|s| self.choices(1, s));
        for a in aa.iter().flatten() {
            for b in bb.iter().flatten() {
                if a.side.horizontal() != b.side.horizontal() {
                    let corner = if a.side.horizontal() {
                        WorldPoint::new(b.point.x, a.point.y)
                    } else {
                        WorldPoint::new(a.point.x, b.point.y)
                    };
                    self.consider(*a, *b, vec![a.point, corner, b.point], budget, &mut best);
                }
            }
        }
        best
    }
}
fn apply(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    id: usize,
    mut candidates: Vec<(Score, Vec<WorldPoint>)>,
    budget: &mut Budget,
) -> bool {
    // Координаты служат лишь детерминированным разрешением равенства при
    // одинаковом качестве. Не трогаем чужие маршруты и порты.
    candidates.sort_unstable_by(|(a, pa), (b, pb)| {
        a.cmp(b).then_with(|| {
            pa.iter()
                .map(|p| (p.x, p.y))
                .cmp(pb.iter().map(|p| (p.x, p.y)))
        })
    });
    for (_, path) in candidates.into_iter().take(6) {
        let Some(left) = budget.validations.checked_sub(1) else {
            break;
        };
        budget.validations = left;
        let old = std::mem::replace(&mut board.routes[id].points, path);
        if board.validate(board.cards.len(), edges) {
            return true;
        }
        board.routes[id].points = old;
    }
    false
}

pub(super) fn improve(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    budget: &mut Budget,
    cancelled: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    if board.cards.len() > MAX_NODES || edges.len() > MAX_EDGES {
        return Ok(());
    }
    let mut order: Vec<_> = (0..edges.len())
        .filter(|&i| board.routes[i].points.len() > 2)
        .collect();
    // В первую очередь убираем изломы между близкими карточками.
    order.sort_unstable_by_key(|&i| {
        let p = &board.routes[i].points;
        let l: u32 = p
            .windows(2)
            .map(|p| p[0].x.abs_diff(p[1].x) + p[0].y.abs_diff(p[1].y))
            .sum();
        (l, Reverse(p.len()), i)
    });
    for pass in 0..3 {
        if pass > 0 {
            order.sort_unstable_by_key(|&id| {
                let p = &board.routes[id].points;
                let l: u32 = p
                    .windows(2)
                    .map(|p| p[0].x.abs_diff(p[1].x) + p[0].y.abs_diff(p[1].y))
                    .sum();
                (Reverse(p.len()), Reverse(l), id)
            });
        }
        for &id in &order {
            if budget.checks == 0 || budget.validations == 0 {
                return Ok(());
            }
            if cancelled() {
                return Err(LayoutError::Cancelled);
            }
            if board.routes[id].points.len() <= if pass == 1 { 2 } else { 3 } {
                continue;
            }
            let candidates = if let Some(ctx) = Context::new(board, edges, id) {
                match pass {
                    0 => ctx.corners(budget),
                    1 => ctx.corridors(&board.routes[id].points, budget),
                    _ => ctx.doglegs(budget),
                }
            } else {
                continue;
            };
            apply(board, edges, id, candidates, budget);
        }
    }
    Ok(())
}
