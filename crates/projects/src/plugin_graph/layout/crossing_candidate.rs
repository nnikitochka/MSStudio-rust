//! Ограниченная детерминированная альтернатива для переплетённых компонент.

use super::{
    BoardLayout, LayoutEdge, LayoutError, Route, WorldRect,
    layers::{Component, Topology},
    shortest,
};
#[derive(Clone, Copy, Debug)]
struct Pos {
    x: i32,
    y: i32,
}
struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn idx(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 * (1.0 / ((1u64 << 53) as f64))
    }
}
const MIN_NODES: usize = 32;
const MAX_NODES: usize = 96;
const MAX_EDGES: usize = 192;
const FORCE_STEPS: usize = 150;
const SWAP_STEPS: usize = 6000;
const MAX_METRIC_CHECKS: usize = 18_000_000;
// Один переход через чужую линию в целевой функции дороже сотен
// пикселей пути; обход карточки тоже учитывается, а длина не игнорируется.
const CROSS_WEIGHT: i32 = 240;
const OBSTACLE_WEIGHT: i32 = 90;
fn orient(a: Pos, b: Pos, c: Pos) -> i64 {
    i64::from(b.x - a.x) * i64::from(c.y - a.y) - i64::from(b.y - a.y) * i64::from(c.x - a.x)
}
struct Metric<'a> {
    edges: &'a [LayoutEdge],
    cards: &'a [WorldRect],
    cross: i32,
    block: i32,
}
impl Metric<'_> {
    fn pair(&self, a: LayoutEdge, b: LayoutEdge, p: &[Pos]) -> i32 {
        let (u, v, x, y) = (p[a.source], p[a.target], p[b.source], p[b.target]);
        if a.source == b.source
            || a.source == b.target
            || a.target == b.source
            || a.target == b.target
        {
            let ray = if a.source == b.source {
                (v, u, y)
            } else if a.source == b.target {
                (v, u, x)
            } else if a.target == b.source {
                (u, v, y)
            } else {
                (u, v, x)
            };
            if orient(ray.0, ray.1, ray.2) == 0
                && (i64::from(ray.0.x - ray.1.x) * i64::from(ray.2.x - ray.1.x)
                    + i64::from(ray.0.y - ray.1.y) * i64::from(ray.2.y - ray.1.y))
                    > 0
            {
                return self.cross / 5;
            } else {
                return 0;
            }
        }
        if u.x.max(v.x) < x.x.min(y.x)
            || x.x.max(y.x) < u.x.min(v.x)
            || u.y.max(v.y) < x.y.min(y.y)
            || x.y.max(y.y) < u.y.min(v.y)
        {
            return 0;
        }
        let (a, b, c, d) = (
            orient(u, v, x),
            orient(u, v, y),
            orient(x, y, u),
            orient(x, y, v),
        );
        if a.signum() * b.signum() < 0 && c.signum() * d.signum() < 0 {
            return self.cross;
        }
        if a == 0 && b == 0 && c == 0 && d == 0 {
            return self.cross / 2;
        }
        0
    }
    fn obstructed(&self, e: LayoutEdge, n: usize, p: &[Pos]) -> i32 {
        if n == e.source || n == e.target {
            return 0;
        }
        let (a, b, c) = (p[e.source], p[e.target], p[n]);
        let w = self.cards[n].width / 2 + 8;
        let h = self.cards[n].height / 2 + 8;
        if a.x.max(b.x) < c.x - w
            || a.x.min(b.x) > c.x + w
            || a.y.max(b.y) < c.y - h
            || a.y.min(b.y) > c.y + h
        {
            return 0;
        }
        let corners = [
            Pos {
                x: c.x - w,
                y: c.y - h,
            },
            Pos {
                x: c.x - w,
                y: c.y + h,
            },
            Pos {
                x: c.x + w,
                y: c.y - h,
            },
            Pos {
                x: c.x + w,
                y: c.y + h,
            },
        ];
        let mut pos = false;
        let mut neg = false;
        for corner in corners {
            let o = orient(a, b, corner);
            pos |= o >= 0;
            neg |= o <= 0;
        }
        if pos && neg { self.block } else { 0 }
    }
    fn length(&self, e: LayoutEdge, p: &[Pos]) -> i32 {
        let (a, b) = (p[e.source], p[e.target]);
        let hx = (a.x - b.x)
            .abs()
            .saturating_sub((self.cards[e.source].width + self.cards[e.target].width) / 2)
            .max(0);
        let vy = (a.y - b.y)
            .abs()
            .saturating_sub((self.cards[e.source].height + self.cards[e.target].height) / 2)
            .max(0);
        (hx + vy) / 8
    }
    fn local(
        &self,
        p: &[Pos],
        affected: &[usize],
        mask: &[bool],
        a: usize,
        b: Option<usize>,
    ) -> i32 {
        let mut cost = 0;
        for &j in affected {
            let e = self.edges[j];
            cost += self.length(e, p);
            for n in 0..p.len() {
                cost += self.obstructed(e, n, p);
            }
            for (k, &f) in self.edges.iter().enumerate() {
                if j == k || (k < j && mask[k]) {
                    continue;
                }
                cost += self.pair(e, f, p);
            }
        }
        for (k, &e) in self.edges.iter().enumerate() {
            if mask[k] {
                continue;
            }
            cost += self.obstructed(e, a, p);
            if let Some(b) = b {
                cost += self.obstructed(e, b, p);
            }
        }
        cost
    }
    fn total(&self, p: &[Pos]) -> (i32, i32) {
        let mut cost = 0;
        let mut cross = 0;
        for (i, &e) in self.edges.iter().enumerate() {
            cost += self.length(e, p);
            for n in 0..p.len() {
                cost += self.obstructed(e, n, p);
            }
            for &f in &self.edges[..i] {
                let c = self.pair(e, f, p);
                cost += c;
                if c == self.cross {
                    cross += 1;
                }
            }
        }
        (cost, cross)
    }
}
fn force(
    edges: &[LayoutEdge],
    n: usize,
    rng: &mut Random,
    iterations: usize,
    cancelled: &impl Fn() -> bool,
) -> Result<Vec<(f64, f64)>, LayoutError> {
    let mut p: Vec<_> = (0..n)
        .map(|_| {
            (
                rng.unit() * (n as f64).sqrt(),
                rng.unit() * (n as f64).sqrt(),
            )
        })
        .collect();
    for iter in 0..iterations {
        if iter % 8 == 0 && cancelled() {
            return Err(LayoutError::Cancelled);
        }
        let mut delta = vec![(0f64, 0f64); n];
        for a in 0..n {
            for b in 0..a {
                let dx = p[a].0 - p[b].0;
                let dy = p[a].1 - p[b].1;
                let dd = (dx * dx + dy * dy).max(0.0001);
                let f = 1.0 / dd;
                delta[a].0 += dx * f;
                delta[a].1 += dy * f;
                delta[b].0 -= dx * f;
                delta[b].1 -= dy * f;
            }
        }
        for e in edges {
            let (a, b) = (e.source, e.target);
            let (dx, dy) = (p[a].0 - p[b].0, p[a].1 - p[b].1);
            let d = (dx * dx + dy * dy).sqrt();
            let f = d * 0.42;
            delta[a].0 -= dx * f;
            delta[a].1 -= dy * f;
            delta[b].0 += dx * f;
            delta[b].1 += dy * f;
        }
        let cool = 0.7 * (1.0 - iter as f64 / iterations as f64) + 0.01;
        let cx = p.iter().map(|p| p.0).sum::<f64>() / n as f64;
        let cy = p.iter().map(|p| p.1).sum::<f64>() / n as f64;
        for i in 0..n {
            delta[i].0 += (cx - p[i].0) * 0.02;
            delta[i].1 += (cy - p[i].1) * 0.02;
            let d = (delta[i].0 * delta[i].0 + delta[i].1 * delta[i].1)
                .sqrt()
                .max(0.0001);
            let f = cool.min(d) / d;
            p[i].0 += delta[i].0 * f;
            p[i].1 += delta[i].1 * f;
        }
    }
    Ok(p)
}
fn place(
    cards: &mut [WorldRect],
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<bool, LayoutError> {
    let n = cards.len();
    let mut rng = Random(1 + 0x9e3779b97f4a7c15);
    let height = cards.iter().map(|c| c.height).max().unwrap_or(60);
    let port_count = ((height - 24) / 12).clamp(4, 16);
    let xstep = super::router::CARD_WIDTH + (port_count + 1) * 8;
    let ystep = height + super::router::CARD_GAP + super::router::PORT_PITCH;
    // Ширина сетки учитывает вытянутые карточки и запас свободных ячеек.
    let columns_squared = (3 * n * ystep as usize).div_ceil(2 * xstep as usize);
    let r = columns_squared.isqrt();
    let cols = (r + usize::from(r * r < columns_squared)).clamp(4, 12);
    let rows = n.div_ceil(cols) + 2;
    if cols * rows > 256 {
        return Ok(false);
    }
    let slots: Vec<_> = (0..rows)
        .flat_map(|y| {
            (0..cols).map(move |x| Pos {
                x: 72 + 104 + x as i32 * xstep,
                y: 72 + ystep / 2 + y as i32 * ystep,
            })
        })
        .collect();
    let p = force(edges, n, &mut rng, FORCE_STEPS, cancelled)?;
    let minx = p.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let maxx = p.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
    let miny = p.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let maxy = p.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    let mut incident = vec![vec![]; n];
    for (i, e) in edges.iter().enumerate() {
        incident[e.source].push(i);
        if e.target != e.source {
            incident[e.target].push(i);
        }
    }
    let mut order: Vec<_> = (0..n).collect();
    order.sort_unstable_by_key(|&i| (std::cmp::Reverse(incident[i].len()), i));
    let mut owner = vec![usize::MAX; slots.len()];
    let mut node_slot = vec![0; n];
    let mut pos = vec![slots[0]; n];
    for i in order {
        let x = (p[i].0 - minx) / (maxx - minx).max(0.001) * (cols - 1) as f64;
        let y = (p[i].1 - miny) / (maxy - miny).max(0.001) * (rows - 1) as f64;
        let slot = (0..slots.len())
            .filter(|&s| owner[s] == usize::MAX)
            .min_by(|&a, &b| {
                let cost = |s: usize| {
                    let dx = (s % cols) as f64 - x;
                    let dy = (s / cols) as f64 - y;
                    dx * dx + dy * dy
                };
                cost(a).total_cmp(&cost(b)).then(a.cmp(&b))
            })
            .unwrap();
        owner[slot] = i;
        node_slot[i] = slot;
        pos[i] = slots[slot];
    }
    let m = Metric {
        edges,
        cards,
        cross: CROSS_WEIGHT,
        block: OBSTACLE_WEIGHT,
    };
    let (mut current, _) = m.total(&pos);
    let mut best = current;
    let mut bestpos = pos.clone();
    let iters = SWAP_STEPS;
    let mut work = MAX_METRIC_CHECKS;
    let mut affected = Vec::new();
    let mut mask = vec![false; edges.len()];
    let temp_factor = 250.0;
    for i in 0..iters {
        if i % 64 == 0 && cancelled() {
            return Err(LayoutError::Cancelled);
        }
        let a = rng.idx(n);
        let old = node_slot[a];
        let next = if rng.idx(3) == 0 {
            rng.idx(slots.len())
        } else {
            let dx = rng.idx(5) as i32 - 2;
            let dy = rng.idx(5) as i32 - 2;
            let x = (old % cols) as i32 + dx;
            let y = (old / cols) as i32 + dy;
            if x < 0 || y < 0 || x >= cols as i32 || y >= rows as i32 {
                continue;
            }
            y as usize * cols + x as usize
        };
        if old == next {
            continue;
        }
        let b = (owner[next] != usize::MAX).then_some(owner[next]);
        affected.clear();
        affected.extend_from_slice(&incident[a]);
        if let Some(b) = b {
            affected.extend_from_slice(&incident[b]);
        }
        affected.sort_unstable();
        affected.dedup();
        mask.fill(false);
        for &id in &affected {
            mask[id] = true;
        }
        let cost = 2 * (affected.len() * (n + edges.len()) + edges.len() * 2);
        let Some(remaining) = work.checked_sub(cost) else {
            break;
        };
        work = remaining;
        let prev = m.local(&pos, &affected, &mask, a, b);
        pos[a] = slots[next];
        if let Some(b) = b {
            pos[b] = slots[old];
        }
        let delta = m.local(&pos, &affected, &mask, a, b) - prev;
        let temp = temp_factor * (1.0 - i as f64 / iters as f64).powi(2) + 1.0;
        if delta <= 0 || rng.unit() < (-(delta as f64) / temp).exp() {
            current += delta;
            owner[next] = a;
            node_slot[a] = next;
            owner[old] = b.unwrap_or(usize::MAX);
            if let Some(b) = b {
                node_slot[b] = old;
            }
            if current < best {
                best = current;
                bestpos.clone_from(&pos);
            }
        } else {
            pos[a] = slots[old];
            if let Some(b) = b {
                pos[b] = slots[next];
            }
        }
    }
    for (r, p) in cards.iter_mut().zip(bestpos) {
        r.x = p.x - r.width / 2;
        r.y = (p.y - r.height / 2).div_euclid(6) * 6;
    }
    Ok(true)
}

/// Одна альтернатива для самой переплетённой крупной компоненты. Остальные
/// карточки и связи остаются прежними. Если выигрыш не доказан, возврат к
/// уже готовой расстановке не меняет ни одну координату.
pub(super) fn improve(
    topology: &Topology,
    edges: &[LayoutEdge],
    baseline: BoardLayout,
    cancelled: &impl Fn() -> bool,
) -> Result<BoardLayout, LayoutError> {
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    let candidate = topology
        .components
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            (MIN_NODES..=MAX_NODES).contains(&c.nodes.len()) && c.edges.len() <= MAX_EDGES
        })
        .map(|(i, c)| {
            (
                i,
                super::quality::measure(c.edges.iter().map(|&id| &baseline.routes[id])),
            )
        })
        .filter(|(_, q)| q.crossings() >= 32)
        .max_by_key(|(i, q)| (q.crossings(), std::cmp::Reverse(*i)));
    let Some((index, old)) = candidate else {
        return Ok(baseline);
    };
    let c = &topology.components[index];
    let local_edges: Vec<_> = c
        .edges
        .iter()
        .map(|&id| {
            let e = edges[id];
            LayoutEdge {
                source: c.nodes.binary_search(&e.source).unwrap(),
                target: c.nodes.binary_search(&e.target).unwrap(),
            }
        })
        .collect();
    let local = Topology::new(c.nodes.len(), &local_edges);
    let group = &local.components[0];
    let mut trial = BoardLayout {
        cards: c.nodes.iter().map(|&n| baseline.cards[n]).collect(),
        routes: (0..local_edges.len())
            .map(|edge| Route {
                edge,
                points: vec![],
            })
            .collect(),
        bounds: WorldRect::default(),
    };
    if !place(&mut trial.cards, &local_edges, cancelled)? {
        return Ok(baseline);
    }
    let Some(ports) = super::ports::assign(&local_edges, &trial.cards) else {
        return Ok(baseline);
    };
    let Some(size) = shortest::flexible(
        group,
        &mut trial,
        &ports,
        &mut shortest::Budget::default(),
        cancelled,
    )?
    else {
        return Ok(baseline);
    };
    let size = shortest::separate(group, &mut trial, size);
    trial.bounds = WorldRect::new(0, 0, size.0, size.1);
    if !trial.validate(c.nodes.len(), &local_edges) {
        return Ok(baseline);
    }
    let mut direct_budget = super::direct::Budget::default();
    super::direct::straighten(
        group,
        &mut trial,
        &local_edges,
        size,
        &mut direct_budget,
        cancelled,
    )?;
    super::alternatives::improve(
        &mut trial,
        &local_edges,
        &mut super::alternatives::Budget::default(),
        cancelled,
    )?;
    super::direct::straighten(
        group,
        &mut trial,
        &local_edges,
        size,
        &mut direct_budget,
        cancelled,
    )?;
    let new = super::quality::measure(trial.routes.iter());
    if !trial.validate(c.nodes.len(), &local_edges) || !new.substantially_clearer(old) {
        return Ok(baseline);
    }
    // Перепаковываем только после выбора альтернативы, сохраняя исходные
    // размеры карточек, исходный порядок рёбер и взаимную геометрию прочих групп.
    let mut result = baseline.clone();
    for (&id, card) in c.nodes.iter().zip(trial.cards) {
        result.cards[id] = card;
    }
    for (&id, route) in c.edges.iter().zip(trial.routes) {
        result.routes[id].points = route.points;
    }
    let mut sizes = Vec::with_capacity(topology.components.len());
    for (i, c) in topology.components.iter().enumerate() {
        if i == index {
            sizes.push(size);
        } else {
            sizes.push(normalize(c, &mut result));
        }
    }
    super::pack(&topology.components, &sizes, &mut result);
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    let old_area = i64::from(baseline.bounds.width) * i64::from(baseline.bounds.height);
    let new_area = i64::from(result.bounds.width) * i64::from(result.bounds.height);
    if result.validate(baseline.cards.len(), edges)
        && super::quality::measure(result.routes.iter())
            .substantially_clearer(super::quality::measure(baseline.routes.iter()))
        && new_area * 2 <= old_area * 3
        && result.bounds.width * 2 <= baseline.bounds.width * 3
        && result.bounds.height * 2 <= baseline.bounds.height * 3
    {
        Ok(result)
    } else {
        Ok(baseline)
    }
}

fn normalize(c: &Component, board: &mut BoardLayout) -> (i32, i32) {
    let (mut left, mut top, mut right, mut bottom) = (i32::MAX, i32::MAX, 0, 0);
    for &id in &c.nodes {
        let r = board.cards[id];
        left = left.min(r.x);
        top = top.min(r.y);
        right = right.max(r.right());
        bottom = bottom.max(r.bottom());
    }
    for &id in &c.edges {
        for p in &board.routes[id].points {
            left = left.min(p.x);
            top = top.min(p.y);
            right = right.max(p.x);
            bottom = bottom.max(p.y);
        }
    }
    for &id in &c.nodes {
        board.cards[id].x -= left;
        board.cards[id].y -= top;
    }
    for &id in &c.edges {
        for p in &mut board.routes[id].points {
            p.x -= left;
            p.y -= top;
        }
    }
    (right - left, bottom - top)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn force_and_swap_search_observe_cancellation() {
        let edges: Vec<_> = (1..40)
            .map(|target| LayoutEdge {
                source: target - 1,
                target,
            })
            .collect();
        let mut cards = vec![WorldRect::new(0, 0, 208, 60); 40];
        let calls = std::cell::Cell::new(0);
        let cancelled = || {
            calls.set(calls.get() + 1);
            calls.get() > 2
        };
        assert_eq!(
            place(&mut cards, &edges, &cancelled),
            Err(LayoutError::Cancelled)
        );
    }
}
