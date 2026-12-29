//! Уплотнение уже уложенного ортогонального графа методом минимального разреза.
//! Прямоугольники сохраняют размеры, порты и повороты связаны ограничениями
//! разностей. Двигаем целые группы координат до первой новой границы.
use std::collections::BTreeMap;

use super::{
    BoardLayout, LayoutEdge, LayoutError, WorldPoint, WorldRect, quality, router::CARD_GAP,
};

const MAX_VARIABLES: usize = 512;
const MAX_SHAPES: usize = 384;
const MAX_CONSTRAINTS: usize = 12_000;
const MAX_STEPS: usize = 5_000_000;
const MAX_FLOW_CALLS: usize = 256;
const MAX_ZONE_MOVES: usize = 96;
const MAX_SWEEPS: usize = 3;
const CLEARANCE: i32 = super::WIRE_CLEARANCE;
const PORT_MARGIN: i32 = 8;
const NONE: usize = usize::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stop {
    Cancelled,
    Limit,
    Invalid,
}
type Solve<T> = Result<T, Stop>;

struct Work<'a> {
    remaining: usize,
    flows: usize,
    cancelled: &'a dyn Fn() -> bool,
}
impl Work<'_> {
    fn spend(&mut self, work: usize) -> Solve<()> {
        self.remaining = self.remaining.checked_sub(work).ok_or(Stop::Limit)?;
        Ok(())
    }
    fn check(&self) -> Solve<()> {
        if (self.cancelled)() {
            Err(Stop::Cancelled)
        } else {
            Ok(())
        }
    }
}

#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
}
impl Axis {
    fn point(self, p: WorldPoint) -> i32 {
        match self {
            Self::X => p.x,
            Self::Y => p.y,
        }
    }
    fn cross_point(self, p: WorldPoint) -> i32 {
        match self {
            Self::X => p.y,
            Self::Y => p.x,
        }
    }
    fn rect(self, r: WorldRect) -> (i32, i32, i32, i32) {
        match self {
            Self::X => (r.x, r.width, r.y, r.height),
            Self::Y => (r.y, r.height, r.x, r.width),
        }
    }
    fn move_card(self, r: &mut WorldRect, x: i32) {
        match self {
            Self::X => r.x = x,
            Self::Y => r.y = x,
        }
    }
    fn move_point(self, p: &mut WorldPoint, x: i32) {
        match self {
            Self::X => p.x = x,
            Self::Y => p.y = x,
        }
    }
}

#[derive(Clone, Copy)]
struct Term {
    var: usize,
    offset: i32,
}
impl Term {
    fn plus(self, offset: i32) -> Self {
        Self {
            var: self.var,
            offset: self.offset + offset,
        }
    }
}

#[derive(Clone, Copy)]
struct Constraint {
    a: usize,
    b: usize,
    gap: i32,
}
impl Constraint {
    fn slack(self, positions: &[i32]) -> i32 {
        positions[self.b] - positions[self.a] - self.gap
    }
    fn directed(self, direction: i32) -> (usize, usize) {
        if direction == 1 {
            (self.a, self.b)
        } else {
            (self.b, self.a)
        }
    }
}

struct Builder {
    positions: Vec<i32>,
    cost: Vec<i32>,
    constraints: BTreeMap<(usize, usize), i32>,
}
impl Builder {
    fn new() -> Self {
        Self {
            positions: vec![0],
            cost: vec![0],
            constraints: BTreeMap::new(),
        }
    }
    fn variable(&mut self, x: i32) -> Solve<Term> {
        if self.positions.len() >= MAX_VARIABLES {
            return Err(Stop::Limit);
        }
        let term = Term {
            var: self.positions.len(),
            offset: 0,
        };
        self.positions.push(x);
        self.cost.push(0);
        Ok(term)
    }
    fn pos(&self, t: Term) -> i32 {
        self.positions[t.var] + t.offset
    }
    // b − a ≥ gap. Для общей координаты условие либо уже выполняется,
    // либо указывает на недопустимое исходное вложение.
    fn gt(&mut self, a: Term, b: Term, gap: i32) -> Solve<()> {
        if self.pos(b) - self.pos(a) < gap {
            return Err(Stop::Invalid);
        }
        if a.var != b.var {
            let weight = gap + a.offset - b.offset;
            self.constraints
                .entry((a.var, b.var))
                .and_modify(|w| *w = (*w).max(weight))
                .or_insert(weight);
            if self.constraints.len() > MAX_CONSTRAINTS {
                return Err(Stop::Limit);
            }
        }
        Ok(())
    }
    fn eq(&mut self, a: Term, b: Term) -> Solve<()> {
        self.gt(a, b, 0)?;
        self.gt(b, a, 0)
    }
    fn inside(&mut self, lo: Term, point: Term, hi: Term, margin: i32) -> Solve<()> {
        self.gt(lo, point, (self.pos(point) - self.pos(lo)).min(margin))?;
        self.gt(point, hi, (self.pos(hi) - self.pos(point)).min(margin))
    }
}

#[derive(Clone, Copy)]
struct Shape {
    lo: Term,
    hi: Term,
    cross_lo: i32,
    cross_hi: i32,
    route: Option<usize>,
}
impl Shape {
    fn separation(self, other: Self) -> i32 {
        (self.cross_lo - other.cross_hi)
            .max(other.cross_lo - self.cross_hi)
            .max(0)
    }
}

fn preserve_shapes(b: &mut Builder, shapes: &[Shape], work: &mut Work<'_>) -> Solve<()> {
    for (i, &a) in shapes.iter().enumerate() {
        work.check()?;
        work.spend(i)?;
        for &c in &shapes[..i] {
            let clearance = if a.route.is_none() && c.route.is_none() {
                CARD_GAP
            } else {
                CLEARANCE
            };
            if a.separation(c) >= clearance {
                continue;
            }
            let (lo, hi, l, h) = (b.pos(a.lo), b.pos(a.hi), b.pos(c.lo), b.pos(c.hi));
            if hi < l {
                b.gt(a.hi, c.lo, (l - hi).min(clearance))?;
                continue;
            }
            if h < lo {
                b.gt(c.hi, a.lo, (lo - h).min(clearance))?;
                continue;
            }
            if hi == l {
                b.gt(a.hi, c.lo, 0)?;
            }
            if h == lo {
                b.gt(c.hi, a.lo, 0)?;
            }
            // Пересечение двух разных дуг остаётся между их поворотами.
            // Не подводим его ближе к концу, чем было, пока есть запас 8.
            if let (Some(a_route), Some(c_route)) = (a.route, c.route)
                && a_route != c_route
            {
                if a.cross_lo == a.cross_hi
                    && c.cross_lo < a.cross_lo
                    && a.cross_lo < c.cross_hi
                    && l == h
                    && lo < l
                    && l < hi
                {
                    b.inside(a.lo, c.lo, a.hi, PORT_MARGIN)?;
                }
                if c.cross_lo == c.cross_hi
                    && a.cross_lo < c.cross_lo
                    && c.cross_lo < a.cross_hi
                    && lo == hi
                    && l < lo
                    && lo < h
                {
                    b.inside(c.lo, a.lo, c.hi, PORT_MARGIN)?;
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Arc {
    to: usize,
    next: usize,
    capacity: i32,
}
/// Плоские списки смежности: обратное ребро находится по индексу xor 1.
/// Рабочая память ограничена числом активных ограничений.
struct Flow {
    head: Vec<usize>,
    arcs: Vec<Arc>,
    level: Vec<i32>,
    current: Vec<usize>,
    queue: Vec<usize>,
}
impl Flow {
    fn new(vertices: usize) -> Self {
        Self {
            head: vec![NONE; vertices],
            arcs: Vec::with_capacity(vertices * 4),
            level: vec![-1; vertices],
            current: vec![NONE; vertices],
            queue: Vec::with_capacity(vertices),
        }
    }
    fn add(&mut self, a: usize, b: usize, capacity: i32) {
        let forward = self.arcs.len();
        self.arcs.push(Arc {
            to: b,
            next: self.head[a],
            capacity,
        });
        self.arcs.push(Arc {
            to: a,
            next: self.head[b],
            capacity: 0,
        });
        self.head[a] = forward;
        self.head[b] = forward + 1;
    }
    fn bfs(&mut self, source: usize, work: &mut Work<'_>) -> Solve<()> {
        work.check()?;
        self.level.fill(-1);
        self.queue.clear();
        self.level[source] = 0;
        self.queue.push(source);
        let mut i = 0;
        while i < self.queue.len() {
            let v = self.queue[i];
            i += 1;
            let mut k = self.head[v];
            while k != NONE {
                work.spend(1)?;
                let edge = self.arcs[k];
                if edge.capacity > 0 && self.level[edge.to] < 0 {
                    self.level[edge.to] = self.level[v] + 1;
                    self.queue.push(edge.to);
                }
                k = edge.next;
            }
        }
        Ok(())
    }
    // Рекурсия идёт по строго возрастающим уровням и ограничена MAX_VARIABLES.
    fn push(&mut self, v: usize, sink: usize, capacity: i32, work: &mut Work<'_>) -> Solve<i32> {
        if v == sink {
            return Ok(capacity);
        }
        while self.current[v] != NONE {
            work.spend(1)?;
            let id = self.current[v];
            let e = self.arcs[id];
            if e.capacity > 0 && self.level[e.to] == self.level[v] + 1 {
                let sent = self.push(e.to, sink, capacity.min(e.capacity), work)?;
                if sent > 0 {
                    self.arcs[id].capacity -= sent;
                    self.arcs[id ^ 1].capacity += sent;
                    return Ok(sent);
                }
            }
            self.current[v] = e.next;
        }
        Ok(0)
    }
    fn reachable(
        mut self,
        source: usize,
        sink: usize,
        capacity: i32,
        work: &mut Work<'_>,
    ) -> Solve<Vec<bool>> {
        loop {
            self.bfs(source, work)?;
            if self.level[sink] < 0 {
                return Ok(self.level.into_iter().map(|d| d >= 0).collect());
            }
            self.current.copy_from_slice(&self.head);
            loop {
                work.check()?;
                if self.push(source, sink, capacity, work)? == 0 {
                    break;
                }
            }
        }
    }
}

/// Максимально выгодное замкнутое множество переменных. Если тесное
/// ограничение i→j не позволяет сдвинуть i без j, разрез не должен разделять их.
fn closure(
    positions: &[i32],
    constraints: &[Constraint],
    gain: &[i32],
    direction: i32,
    work: &mut Work<'_>,
) -> Solve<(Vec<bool>, i32)> {
    work.flows = work.flows.checked_sub(1).ok_or(Stop::Limit)?;
    work.spend(positions.len() + constraints.len())?;
    let n = gain.len();
    let source = n;
    let sink = n + 1;
    // Цена разрыва импликации строго больше всей возможной выгоды сдвига.
    let infinite = 1 + gain.iter().map(|&g| g.max(0)).sum::<i32>();
    let mut flow = Flow::new(n + 2);
    for (i, &g) in gain.iter().enumerate() {
        if g > 0 {
            flow.add(source, i, g);
        } else if g < 0 {
            flow.add(i, sink, -g);
        }
    }
    for &c in constraints {
        let slack = c.slack(positions);
        if slack < 0 {
            return Err(Stop::Invalid);
        }
        if slack == 0 {
            let (a, b) = c.directed(direction);
            flow.add(a, b, infinite);
        }
    }
    flow.add(0, sink, infinite);
    let mut selected = flow.reachable(source, sink, infinite, work)?;
    selected.truncate(n);
    if selected[0] {
        return Err(Stop::Invalid);
    }
    let profit = selected
        .iter()
        .zip(gain)
        .filter_map(|(&yes, &g)| yes.then_some(g))
        .sum();
    Ok((selected, profit))
}

fn solve_axis(builder: &mut Builder, work: &mut Work<'_>) -> Solve<usize> {
    let constraints: Vec<_> = std::mem::take(&mut builder.constraints)
        .into_iter()
        .map(|((a, b), gap)| Constraint { a, b, gap })
        .collect();
    let mut total_moves = 0;
    for _ in 0..10 {
        let mut moved = false;
        for direction in [-1, 1] {
            let gain: Vec<_> = builder.cost.iter().map(|&c| -direction * c).collect();
            for _ in 0..MAX_ZONE_MOVES {
                work.check()?;
                let (selected, profit) =
                    closure(&builder.positions, &constraints, &gain, direction, work)?;
                if profit <= 0 {
                    break;
                }
                work.spend(constraints.len() + selected.len())?;
                let delta = constraints
                    .iter()
                    .filter_map(|&c| {
                        let (a, b) = c.directed(direction);
                        (selected[a] && !selected[b]).then_some(c.slack(&builder.positions))
                    })
                    .min()
                    .ok_or(Stop::Invalid)?;
                if delta <= 0 {
                    return Err(Stop::Invalid);
                }
                for (i, x) in builder.positions.iter_mut().enumerate() {
                    if selected[i] {
                        *x += direction * delta;
                    }
                }
                total_moves += 1;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    work.spend(constraints.len())?;
    if constraints.iter().any(|c| c.slack(&builder.positions) < 0) {
        return Err(Stop::Invalid);
    }
    Ok(total_moves)
}

fn squeeze(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    axis: Axis,
    work: &mut Work<'_>,
) -> Solve<usize> {
    work.check()?;
    let mut b = Builder::new();
    let mut shapes = Vec::new();
    let mut cards = Vec::<(Term, Term)>::new();
    let mut points = Vec::<Vec<Term>>::new();
    let anchor = Term { var: 0, offset: 0 };
    let (_, extent, _, _) = axis.rect(board.bounds);
    for &r in &board.cards {
        let (x, size, y, height) = axis.rect(r);
        let lo = b.variable(x)?;
        let hi = lo.plus(size);
        b.gt(anchor, lo, 0)?;
        b.gt(hi, anchor.plus(extent), 0)?;
        cards.push((lo, hi));
        shapes.push(Shape {
            lo,
            hi,
            cross_lo: y,
            cross_hi: y + height,
            route: None,
        });
    }
    let mut ports = vec![Vec::<(Term, i32)>::new(); cards.len()];
    for (i, route) in board.routes.iter().enumerate() {
        work.check()?;
        let e = edges[i];
        let terms: Vec<_> = route
            .points
            .iter()
            .map(|&p| b.variable(axis.point(p)))
            .collect::<Solve<_>>()?;
        for &t in &terms {
            b.gt(anchor, t, 0)?;
            b.gt(t, anchor.plus(extent), 0)?;
        }
        for (j, pair) in route.points.windows(2).enumerate() {
            let (mut lo, mut hi) = (terms[j], terms[j + 1]);
            if axis.point(pair[0]) != axis.point(pair[1]) {
                if b.pos(lo) > b.pos(hi) {
                    std::mem::swap(&mut lo, &mut hi);
                }
                b.cost[lo.var] -= 1;
                b.cost[hi.var] += 1;
                let length = b.pos(hi) - b.pos(lo);
                b.gt(lo, hi, length.min(PORT_MARGIN))?;
                // Не оплачиваем общее уплотнение удлинением чужой стрелки:
                // каждый её участок остаётся не длиннее исходного.
                b.gt(hi, lo, -length)?;
            } else {
                b.eq(lo, hi)?;
            }
            let a = axis.cross_point(pair[0]);
            let z = axis.cross_point(pair[1]);
            shapes.push(Shape {
                lo,
                hi,
                cross_lo: a.min(z),
                cross_hi: a.max(z),
                route: Some(i),
            });
        }
        for (j, node) in [(0, e.source), (terms.len() - 1, e.target)] {
            let (a, z) = cards[node];
            let point = terms[j];
            if b.pos(point) == b.pos(a) {
                b.eq(a, point)?;
            } else if b.pos(point) == b.pos(z) {
                b.eq(z, point)?;
            } else {
                b.inside(a, point, z, PORT_MARGIN)?;
            }
            ports[node].push((point, axis.cross_point(route.points[j])));
        }
        points.push(terms);
    }
    if shapes.len() > MAX_SHAPES {
        return Err(Stop::Limit);
    }
    preserve_shapes(&mut b, &shapes, work)?;
    for (i, ends) in ports.iter().enumerate() {
        work.check()?;
        let (_, _, cross, height) = axis.rect(board.cards[i]);
        let on_face = |v| v == cross || v == cross + height;
        for (j, &(a, y)) in ends.iter().enumerate() {
            work.spend(j)?;
            for &(z, v) in &ends[..j] {
                if b.pos(a) == b.pos(z) || !(y == v || on_face(y) && on_face(v)) {
                    continue;
                }
                let (lo, hi) = if b.pos(a) < b.pos(z) { (a, z) } else { (z, a) };
                b.gt(lo, hi, (b.pos(hi) - b.pos(lo)).min(CLEARANCE))?;
            }
        }
    }
    drop(shapes);
    drop(ports);
    let moved = solve_axis(&mut b, work)?;
    for (r, (x, _)) in board.cards.iter_mut().zip(cards) {
        axis.move_card(r, b.pos(x));
    }
    for (r, terms) in board.routes.iter_mut().zip(points) {
        for (p, t) in r.points.iter_mut().zip(terms) {
            axis.move_point(p, b.pos(t));
        }
    }
    Ok(moved)
}

fn segments_not_longer(old: &BoardLayout, new: &BoardLayout) -> bool {
    old.routes.iter().zip(&new.routes).all(|(a, b)| {
        a.points.len() == b.points.len()
            && a.points.windows(2).zip(b.points.windows(2)).all(|(p, q)| {
                let length = |s: &[WorldPoint]| s[0].x.abs_diff(s[1].x) + s[0].y.abs_diff(s[1].y);
                length(q) <= length(p)
            })
    })
}

fn card_gaps(board: &BoardLayout) -> bool {
    board.cards.iter().enumerate().all(|(i, a)| {
        board.cards[..i].iter().all(|b| {
            (a.x - b.right())
                .max(b.x - a.right())
                .max(a.y - b.bottom())
                .max(b.y - a.bottom())
                >= CARD_GAP
        })
    })
}

/// Возвращаем альтернативу, не трогая исходную доску при исчерпании бюджета,
/// недопустимой геометрии, ухудшении качества или отмене.
pub(super) fn candidate(
    board: &BoardLayout,
    edges: &[LayoutEdge],
    vertical_first: bool,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<BoardLayout>, LayoutError> {
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    if !(16..=96).contains(&board.cards.len())
        || !(16..=192).contains(&edges.len())
        || board.cards.len() + board.routes.iter().map(|r| r.points.len()).sum::<usize>() + 1
            > MAX_VARIABLES
        || !board.validate(board.cards.len(), edges)
    {
        return Ok(None);
    }
    let reference = quality::measure(board.routes.iter());
    let mut trial = board.clone();
    let mut work = Work {
        remaining: MAX_STEPS,
        flows: MAX_FLOW_CALLS,
        cancelled,
    };
    let axes = if vertical_first {
        [Axis::Y, Axis::X]
    } else {
        [Axis::X, Axis::Y]
    };
    let result = (|| {
        for _ in 0..MAX_SWEEPS {
            let first = squeeze(&mut trial, edges, axes[0], &mut work)?;
            let second = squeeze(&mut trial, edges, axes[1], &mut work)?;
            if !card_gaps(&trial)
                || !trial.validate(board.cards.len(), edges)
                || !segments_not_longer(board, &trial)
            {
                return Err(Stop::Invalid);
            }
            if first + second == 0 {
                break;
            }
        }
        work.check()?;
        Ok(())
    })();
    match result {
        Err(Stop::Cancelled) => return Err(LayoutError::Cancelled),
        Err(Stop::Limit | Stop::Invalid) => return Ok(None),
        Ok(()) => {}
    }
    // Стрелка может временно удлиниться на одной оси, поэтому проверяем
    // длину, P90 и максимум только после завершения полного X/Y-прохода.
    Ok(quality::measure(trial.routes.iter())
        .improves_ref(&reference)
        .then_some(trial))
}

#[cfg(test)]
mod tests {
    use super::super::Route;
    use super::*;
    fn work<'a>(cancelled: &'a dyn Fn() -> bool) -> Work<'a> {
        Work {
            remaining: MAX_STEPS,
            flows: MAX_FLOW_CALLS,
            cancelled,
        }
    }
    #[test]
    fn min_cut_moves_profitable_group_without_unpinning_anchor() {
        // Отдельно перемещать 1 выгодно, но тесное ограничение заставляет
        // переместить также 2. Вместе группа сохраняет положительный выигрыш.
        let constraints = [
            Constraint { a: 1, b: 2, gap: 5 },
            Constraint { a: 0, b: 1, gap: 0 },
            Constraint {
                a: 2,
                b: 0,
                gap: -20,
            },
        ];
        let mut budget = work(&|| false);
        let (selected, profit) =
            closure(&[0, 10, 15], &constraints, &[0, 4, -2], 1, &mut budget).unwrap();
        assert_eq!(selected, vec![false, true, true]);
        assert_eq!(profit, 2);
        // Когда 2 достигает закреплённой границы, выгодный сдвиг исчезает.
        let (selected, profit) =
            closure(&[0, 15, 20], &constraints, &[0, 4, -2], 1, &mut budget).unwrap();
        assert_eq!(selected, vec![false, false, false]);
        assert_eq!(profit, 0);
    }
    fn chain() -> (BoardLayout, Vec<LayoutEdge>) {
        let n = 17;
        let cards: Vec<_> = (0..n)
            .map(|i| WorldRect::new(16 + i as i32 * 320, 16, 208, 60))
            .collect();
        let routes = (0..n - 1)
            .map(|i| Route {
                edge: i,
                points: vec![
                    WorldPoint::new(cards[i].right(), 46),
                    WorldPoint::new(cards[i + 1].x, 46),
                ],
            })
            .collect();
        let edges = (0..n - 1)
            .map(|i| LayoutEdge {
                source: i,
                target: i + 1,
            })
            .collect();
        let bounds = WorldRect::new(0, 0, cards[n - 1].right() + 16, 92);
        (
            BoardLayout {
                cards,
                routes,
                bounds,
            },
            edges,
        )
    }
    #[test]
    fn compact_chain_preserves_cards_routes_ports_and_determinism() {
        let (board, edges) = chain();
        assert!(board.validate(17, &edges));
        for vertical_first in [false, true] {
            let result = candidate(&board, &edges, vertical_first, &|| false)
                .unwrap()
                .unwrap();
            assert!(result.validate(17, &edges));
            assert!(card_gaps(&result));
            assert_eq!(result.routes.len(), edges.len());
            assert!(
                result
                    .cards
                    .iter()
                    .zip(&board.cards)
                    .all(|(a, b)| a.width == b.width && a.height == b.height)
            );
            assert!(result.routes.iter().all(|r| r.points.len() == 2
                && r.points[0].x.abs_diff(r.points[1].x) == 24
                && r.points[0].y == r.points[1].y));
            assert_eq!(
                result,
                candidate(&board, &edges, vertical_first, &|| false)
                    .unwrap()
                    .unwrap()
            );
        }
    }
    #[test]
    fn individual_segments_never_pay_for_shorter_neighbouring_routes() {
        let (mut board, mut edges) = chain();
        let a = board.cards[0];
        let b = board.cards[3];
        let from = a.x + a.width / 2;
        let to = b.x + b.width / 2;
        edges.push(LayoutEdge {
            source: 0,
            target: 3,
        });
        board.routes.push(Route {
            edge: board.routes.len(),
            points: vec![
                WorldPoint::new(from, a.y),
                WorldPoint::new(from, 4),
                WorldPoint::new(to, 4),
                WorldPoint::new(to, b.y),
            ],
        });
        assert!(board.validate(17, &edges));
        for vertical_first in [false, true] {
            let trial = candidate(&board, &edges, vertical_first, &|| false)
                .unwrap()
                .unwrap();
            assert!(trial.validate(17, &edges));
            assert!(segments_not_longer(&board, &trial));
            let original = &board.routes[16].points;
            let compact = &trial.routes[16].points;
            assert!(original[0].x.abs_diff(original[3].x) > compact[0].x.abs_diff(compact[3].x));
        }
    }

    #[test]
    fn small_graphs_budget_exhaustion_and_cancellation_do_not_publish() {
        use std::cell::Cell;
        let (board, edges) = chain();
        let original = board.clone();
        let calls = Cell::new(0);
        let cancelled = || {
            calls.set(calls.get() + 1);
            calls.get() > 4
        };
        assert_eq!(
            candidate(&board, &edges, false, &cancelled),
            Err(LayoutError::Cancelled)
        );
        assert_eq!(board, original);
        let mut budget = Work {
            remaining: 1,
            flows: 1,
            cancelled: &|| false,
        };
        assert_eq!(
            closure(&[0, 10], &[], &[0, 1], 1, &mut budget),
            Err(Stop::Limit)
        );
        let small = BoardLayout {
            cards: vec![WorldRect::new(16, 16, 208, 60)],
            routes: vec![],
            bounds: WorldRect::new(0, 0, 240, 92),
        };
        assert_eq!(candidate(&small, &[], false, &|| false).unwrap(), None);
    }
}
