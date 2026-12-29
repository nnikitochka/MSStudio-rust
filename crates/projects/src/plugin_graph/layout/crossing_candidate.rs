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
    tension: Option<&'a [i32]>,
    cross: i32,
    block: i32,
    len_weight: i32,
    tail_weight: i32,
}
impl Metric<'_> {
    fn pair(&self, a: LayoutEdge, b: LayoutEdge, p: &[Pos]) -> i64 {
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
                return i64::from(self.cross) / 5;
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
            return i64::from(self.cross);
        }
        if a == 0 && b == 0 && c == 0 && d == 0 {
            return i64::from(self.cross) / 2;
        }
        0
    }
    fn obstructed(&self, e: LayoutEdge, n: usize, p: &[Pos]) -> i64 {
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
        if pos && neg { i64::from(self.block) } else { 0 }
    }
    fn length(&self, e: LayoutEdge, p: &[Pos]) -> i64 {
        let (a, b) = (p[e.source], p[e.target]);
        let hx = (i64::from(a.x) - i64::from(b.x))
            .abs()
            .saturating_sub(i64::from(
                (self.cards[e.source].width + self.cards[e.target].width) / 2,
            ))
            .max(0);
        let vy = (i64::from(a.y) - i64::from(b.y))
            .abs()
            .saturating_sub(i64::from(
                (self.cards[e.source].height + self.cards[e.target].height) / 2,
            ))
            .max(0);
        let d = hx + vy;
        d / 8
            * i64::from(
                self.len_weight
                    + self
                        .tension
                        .map_or(0, |w| w[e.source * self.cards.len() + e.target]),
            )
            + ((d - 240).max(0) / 48).pow(2) * i64::from(self.tail_weight)
    }
    fn local(
        &self,
        p: &[Pos],
        affected: &[usize],
        mask: &[bool],
        a: usize,
        b: Option<usize>,
    ) -> i64 {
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
    fn total(&self, p: &[Pos]) -> (i64, i32) {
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
                if c == i64::from(self.cross) {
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
        tension: None,
        edges,
        cards,
        cross: CROSS_WEIGHT,
        block: OBSTACLE_WEIGHT,
        len_weight: 1,
        tail_weight: 0,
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
/// Свободная расстановка без вертикальных колонок и горизонтальных рядов.
/// Два профиля отличаются только оценкой длинных связей; решение выбирается
/// по фактической геометрии, а не по приближённой целевой функции.
pub(super) fn improve_free(
    topology: &Topology,
    edges: &[LayoutEdge],
    baseline: BoardLayout,
    cancelled: &impl Fn() -> bool,
) -> Result<BoardLayout, LayoutError> {
    improve_free_or_warm(topology, edges, baseline, false, cancelled)
}

/// Ограниченное уточнение существующей расстановки. Все связи остаются
/// на месте в модели; веса отражают результат реальной трассировки.
pub(super) fn improve_warm(
    topology: &Topology,
    edges: &[LayoutEdge],
    baseline: BoardLayout,
    cancelled: &impl Fn() -> bool,
) -> Result<BoardLayout, LayoutError> {
    improve_free_or_warm(topology, edges, baseline, true, cancelled)
}

fn improve_free_or_warm(
    topology: &Topology,
    edges: &[LayoutEdge],
    baseline: BoardLayout,
    warm: bool,
    cancelled: &impl Fn() -> bool,
) -> Result<BoardLayout, LayoutError> {
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    let candidate = topology
        .components
        .iter()
        .enumerate()
        .filter(|(_, c)| (24..=MAX_NODES).contains(&c.nodes.len()) && c.edges.len() <= MAX_EDGES)
        .map(|(i, c)| {
            (
                i,
                super::quality::measure(c.edges.iter().map(|&id| &baseline.routes[id])),
            )
        })
        .filter(|(_, q)| q.crossings() >= if warm { 8 } else { 32 })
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
    let mut route_budget = shortest::Budget::default();
    let mut direct_budget = super::direct::Budget::default();
    let mut alternative_budget = super::alternatives::Budget::default();
    let baseline_quality = super::quality::measure(baseline.routes.iter());
    let mut best: Option<(super::quality::Quality, BoardLayout)> = None;
    let warm_heat = if warm {
        match route_heat(c, &baseline, &local_edges, cancelled)? {
            Some(data) => Some(data),
            None => return Ok(baseline),
        }
    } else {
        None
    };
    let improves = |q: &super::quality::Quality, reference: &super::quality::Quality| {
        if warm {
            q.warm_improvement(reference)
        } else {
            q.free_improvement(reference)
        }
    };
    for pass in 0..2 {
        let profile = if warm {
            FreeProfile {
                seed: 1,
                tail_weight: 4,
            }
        } else {
            FreeProfile {
                seed: 1 + pass,
                tail_weight: if pass == 0 { 1 } else { 4 },
            }
        };
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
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
        let hint = warm_heat.as_ref().map(|(node, edge)| WarmHint {
            node,
            edge,
            mirror: pass != 0,
        });
        place_with_hint(&mut trial.cards, &local_edges, profile, hint, cancelled)?;
        let Some(ports) = super::ports::assign(&local_edges, &trial.cards) else {
            continue;
        };
        let Some(size) =
            shortest::flexible_free(group, &mut trial, &ports, &mut route_budget, cancelled)?
        else {
            continue;
        };
        let size = shortest::separate(group, &mut trial, size);
        trial.bounds = WorldRect::new(0, 0, size.0, size.1);
        if !trial.validate(c.nodes.len(), &local_edges) {
            continue;
        }
        super::direct::straighten(
            group,
            &mut trial,
            &local_edges,
            size,
            &mut direct_budget,
            cancelled,
        )?;
        super::alternatives::improve(&mut trial, &local_edges, &mut alternative_budget, cancelled)?;
        super::direct::straighten(
            group,
            &mut trial,
            &local_edges,
            size,
            &mut direct_budget,
            cancelled,
        )?;
        if !trial.validate(c.nodes.len(), &local_edges)
            || !improves(&super::quality::measure(trial.routes.iter()), &old)
        {
            continue;
        }
        let mut result = baseline.clone();
        for (&id, card) in c.nodes.iter().zip(trial.cards) {
            result.cards[id] = card;
        }
        for (&id, route) in c.edges.iter().zip(trial.routes) {
            result.routes[id].points = route.points;
        }
        let mut sizes = Vec::with_capacity(topology.components.len());
        for (i, c) in topology.components.iter().enumerate() {
            sizes.push(if i == index {
                size
            } else {
                normalize(c, &mut result)
            });
        }
        super::pack(&topology.components, &sizes, &mut result);
        let q = super::quality::measure(result.routes.iter());
        let old_area = i64::from(baseline.bounds.width) * i64::from(baseline.bounds.height);
        let new_area = i64::from(result.bounds.width) * i64::from(result.bounds.height);
        if (!warm
            || result.cards.iter().enumerate().all(|(i, a)| {
                result.cards[..i].iter().all(|b| {
                    (a.x - b.right())
                        .max(b.x - a.right())
                        .max(a.y - b.bottom())
                        .max(b.y - a.bottom())
                        >= super::router::CARD_GAP
                })
            }))
            && result.validate(baseline.cards.len(), edges)
            && improves(&q, &baseline_quality)
            && new_area * 5 <= old_area * 6
            && result.bounds.width * 5 <= baseline.bounds.width * 7
            && result.bounds.height * 5 <= baseline.bounds.height * 7
            && best.as_ref().is_none_or(|(old, _)| q.preferred_free(old))
        {
            best = Some((q, result));
        }
    }
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    Ok(best.map_or(baseline, |(_, result)| result))
}

#[derive(Clone, Copy)]
struct WarmHint<'a> {
    node: &'a [usize],
    edge: &'a [i32],
    mirror: bool,
}
type Heat = (Vec<usize>, Vec<i32>);
fn route_heat(
    c: &Component,
    board: &BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<Option<Heat>, LayoutError> {
    // На очень сложных картах уже есть проверенный результат. Не тратим
    // неограниченное время на попарный разбор полилиний.
    let segments = c
        .edges
        .iter()
        .map(|&i| board.routes[i].points.len().saturating_sub(1))
        .sum::<usize>();
    if segments > 768 {
        return Ok(None);
    }
    let n = c.nodes.len();
    let mut node = vec![0usize; n];
    let mut edge = vec![0i32; n * n];
    let mut crossing = vec![0usize; edges.len()];
    let hit = |v: &[super::WorldPoint], h: &[super::WorldPoint]| {
        v[0].x == v[1].x
            && h[0].y == h[1].y
            && h[0].x.min(h[1].x) < v[0].x
            && v[0].x < h[0].x.max(h[1].x)
            && v[0].y.min(v[1].y) < h[0].y
            && h[0].y < v[0].y.max(v[1].y)
    };
    for (i, &id) in c.edges.iter().enumerate() {
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
        let r = &board.routes[id];
        for (j, &other) in c.edges[..i].iter().enumerate() {
            let q = &board.routes[other];
            let mut cross = 0;
            for a in r.points.windows(2) {
                for b in q.points.windows(2) {
                    cross += usize::from(hit(a, b) || hit(b, a));
                }
            }
            crossing[i] += cross;
            crossing[j] += cross;
        }
    }
    for (i, &id) in c.edges.iter().enumerate() {
        let len = board.routes[id]
            .points
            .windows(2)
            .map(|p| p[0].x.abs_diff(p[1].x) as u64 + p[0].y.abs_diff(p[1].y) as u64)
            .sum::<u64>();
        let cr = crossing[i];
        let e = edges[i];
        edge[e.source * n + e.target] = 2 * ((len / 200 + cr as u64 / 2).min(10) as i32);
        let score = 1u64 + cr as u64 + (len / 140).pow(2);
        for v in [e.source, e.target] {
            node[v] = node[v].max(usize::try_from(score).unwrap_or(usize::MAX));
        }
    }
    Ok(Some((node, edge)))
}
#[derive(Clone, Copy)]
struct FreeProfile {
    seed: u64,
    tail_weight: i32,
}
fn free_collision(a: usize, p: Pos, b: usize, q: Pos, cards: &[WorldRect], gap: i32) -> bool {
    (p.x - q.x).abs() < (cards[a].width + cards[b].width) / 2 + gap
        && (p.y - q.y).abs() < (cards[a].height + cards[b].height) / 2 + gap
}
fn snap(p: Pos) -> Pos {
    Pos {
        x: (p.x + 4).div_euclid(8) * 8,
        y: (p.y + 3).div_euclid(6) * 6,
    }
}
fn extent(cards: &[WorldRect], pos: &[Pos]) -> i64 {
    let (a, b, c, d) = cards.iter().zip(pos).fold(
        (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
        |(x, y, xx, yy), (r, p)| {
            (
                x.min(p.x - r.width / 2),
                y.min(p.y - r.height / 2),
                xx.max(p.x + r.width / 2),
                yy.max(p.y + r.height / 2),
            )
        },
    );
    (i64::from(c) - i64::from(a) + i64::from(d) - i64::from(b)) / 8
}
#[cfg(test)]
fn place_free(
    cards: &mut [WorldRect],
    edges: &[LayoutEdge],
    profile: FreeProfile,
    cancelled: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    place_with_hint(cards, edges, profile, None, cancelled)
}

fn place_with_hint(
    cards: &mut [WorldRect],
    edges: &[LayoutEdge],
    profile: FreeProfile,
    hint: Option<WarmHint<'_>>,
    cancelled: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    let n = cards.len();
    let gap = super::router::CARD_GAP + super::router::PORT_PITCH / 2;
    let sx = super::router::CARD_WIDTH + super::router::PORT_PITCH;
    let sy = 2 * gap + cards.iter().map(|r| r.height).min().unwrap_or(60);
    let mut rng = Random(profile.seed + 0x9e3779b97f4a7c15);

    let mut pos = vec![Pos { x: 0, y: 0 }; n];
    let mut placed = Vec::<usize>::new();
    let mut neighbors = vec![vec![]; n];
    let mut incident = vec![vec![]; n];
    for (i, e) in edges.iter().enumerate() {
        neighbors[e.source].push(e.target);
        neighbors[e.target].push(e.source);
        incident[e.source].push(i);
        if e.target != e.source {
            incident[e.target].push(i);
        }
    }
    if let Some(hint) = hint {
        for (i, c) in cards.iter().enumerate() {
            pos[i] = snap(Pos {
                x: c.x + c.width / 2,
                y: c.y + c.height / 2,
            });
            if hint.mirror {
                pos[i].x = -pos[i].x;
                pos[i].y = -pos[i].y;
            }
        }
    } else {
        let force = force(edges, n, &mut rng, 150, cancelled)?;
        let mut order: Vec<_> = (0..n).collect();
        order.sort_unstable_by_key(|&i| (std::cmp::Reverse(incident[i].len()), i));
        for i in order {
            if cancelled() {
                return Err(LayoutError::Cancelled);
            }
            let start = snap(Pos {
                x: (force[i].0 * sx as f64) as i32,
                y: (force[i].1 * sy as f64) as i32,
            });
            let free = |p| {
                placed
                    .iter()
                    .all(|&j| !free_collision(i, p, j, pos[j], cards, gap))
            };
            let p = if free(start) {
                start
            } else {
                let mut xs = vec![start.x];
                let mut ys = vec![start.y];
                for &j in &placed {
                    let p = pos[j];
                    let x = (cards[i].width + cards[j].width) / 2 + gap + 8;
                    let y = (cards[i].height + cards[j].height) / 2 + gap + 6;
                    xs.extend([p.x - x, p.x + x]);
                    ys.extend([p.y - y, p.y + y]);
                }
                xs.sort_unstable_by_key(|&x| (x.abs_diff(start.x), x));
                xs.dedup();
                ys.sort_unstable_by_key(|&y| (y.abs_diff(start.y), y));
                ys.dedup();
                let mut best = None;
                for &x in xs.iter().take(24) {
                    for &y in ys.iter().take(24) {
                        let p = snap(Pos { x, y });
                        if !free(p) {
                            continue;
                        }
                        let dx = i64::from(p.x - start.x);
                        let dy = i64::from(p.y - start.y);
                        let key = (dx * dx + dy * dy, p.x, p.y);
                        if best.is_none_or(|b| key < b) {
                            best = Some(key);
                        }
                    }
                }
                if let Some((_, x, y)) = best {
                    Pos { x, y }
                } else {
                    let right = placed
                        .iter()
                        .map(|&j| pos[j].x + cards[j].width / 2)
                        .max()
                        .unwrap()
                        + gap
                        + cards[i].width / 2
                        + 8;
                    snap(Pos {
                        x: right,
                        y: start.y,
                    })
                }
            };
            pos[i] = p;
            placed.push(i);
        }
    }
    let metric = Metric {
        tension: hint.filter(|h| !h.mirror).map(|h| h.edge),
        edges,
        cards,
        cross: if hint.is_some() { 500 } else { CROSS_WEIGHT },
        block: OBSTACLE_WEIGHT,
        len_weight: 4,
        tail_weight: profile.tail_weight,
    };
    let space = if hint.is_some() { 15 } else { 20 };
    let (current0, _) = metric.total(&pos);
    let mut current = current0 + extent(cards, &pos) * space;
    let mut best = current;
    let mut bestpos = pos.clone();
    let iters = if hint.is_some() { 5_000 } else { 12_000 };
    let temp_factor = if hint.is_some() { 80.0_f64 } else { 240.0_f64 };
    let mut affected = Vec::new();
    let mut mask = vec![false; edges.len()];
    let mut work = 8_000_000usize;
    for it in 0..iters {
        if it % 64 == 0 && cancelled() {
            return Err(LayoutError::Cancelled);
        }
        let mut a = rng.idx(n);
        if let Some(hint) = hint
            && rng.idx(4) != 0
        {
            let b = rng.idx(n);
            if hint.node[b] > hint.node[a] {
                a = b;
            }
        }
        let old = pos[a];
        let typ = rng.idx(if hint.is_some() { 8 } else { 5 });
        let b = if typ == 0 {
            let b = rng.idx(n);
            (b != a).then_some(b)
        } else {
            None
        };
        let oldb = b.map(|b| pos[b]);
        let next = if let Some(b) = b {
            pos[b]
        } else if hint.is_some() && typ == 5 && neighbors[a].len() >= 2 {
            let mut xs: Vec<_> = neighbors[a].iter().map(|&n| pos[n].x).collect();
            let mut ys: Vec<_> = neighbors[a].iter().map(|&n| pos[n].y).collect();
            xs.sort_unstable();
            ys.sort_unstable();
            Pos {
                x: xs[xs.len() / 2] + (rng.idx(15) as i32 - 7) * 16,
                y: ys[ys.len() / 2] + (rng.idx(15) as i32 - 7) * 12,
            }
        } else if typ <= 2 && !neighbors[a].is_empty() {
            let k = neighbors[a][rng.idx(neighbors[a].len())];
            let p = pos[k];
            let x = (cards[a].width + cards[k].width) / 2 + gap + 8;
            let y = (cards[a].height + cards[k].height) / 2 + gap + 6;
            let ox = (rng.idx(9) as i32 - 4) * 16;
            let oy = (rng.idx(9) as i32 - 4) * 12;
            match rng.idx(4) {
                0 => Pos {
                    x: p.x - x,
                    y: p.y + oy,
                },
                1 => Pos {
                    x: p.x + x,
                    y: p.y + oy,
                },
                2 => Pos {
                    x: p.x + ox,
                    y: p.y - y,
                },
                _ => Pos {
                    x: p.x + ox,
                    y: p.y + y,
                },
            }
        } else {
            let radius = 30 * (iters - it) / iters + 4;
            Pos {
                x: old.x + (rng.idx((radius * 2 + 1) as usize) as i32 - radius) * 8,
                y: old.y + (rng.idx((radius * 2 + 1) as usize) as i32 - radius) * 6,
            }
        };
        let next = snap(next);
        if (next.x - old.x).abs() + (next.y - old.y).abs() == 0 {
            continue;
        }
        if (0..n).filter(|&j| j != a && Some(j) != b).any(|j| {
            free_collision(a, next, j, pos[j], cards, gap)
                || b.is_some_and(|b| free_collision(b, old, j, pos[j], cards, gap))
        }) {
            continue;
        }
        if b.is_some_and(|b| free_collision(a, next, b, old, cards, gap)) {
            continue;
        }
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
        let cost = 2 * (affected.len() * (n + edges.len()) + edges.len() * 2 + n);
        let Some(left) = work.checked_sub(cost) else {
            break;
        };
        work = left;
        let before = metric.local(&pos, &affected, &mask, a, b) + extent(cards, &pos) * space;
        pos[a] = next;
        if let Some(b) = b {
            pos[b] = old;
        }
        let after = metric.local(&pos, &affected, &mask, a, b) + extent(cards, &pos) * space;
        let delta = after - before;
        let temp = temp_factor * (1.0 - it as f64 / iters as f64).powi(2) + 1.0;
        if delta <= 0 || rng.unit() < (-(delta as f64) / temp).exp() {
            current += delta;
            if current < best {
                best = current;
                bestpos.clone_from(&pos);
            }
        } else {
            pos[a] = old;
            if let (Some(b), Some(q)) = (b, oldb) {
                pos[b] = q;
            }
        }
    }
    let x = bestpos
        .iter()
        .zip(cards.iter())
        .map(|(p, r)| p.x - r.width / 2)
        .min()
        .unwrap()
        - 72;
    let y = bestpos
        .iter()
        .zip(cards.iter())
        .map(|(p, r)| p.y - r.height / 2)
        .min()
        .unwrap()
        - 72;
    for (r, p) in cards.iter_mut().zip(bestpos) {
        r.x = p.x - r.width / 2 - x;
        r.y = p.y - r.height / 2 - y;
    }
    Ok(())
}

#[cfg(test)]
mod free_tests {
    use super::*;
    #[test]
    fn free_placement_stops_on_cancellation() {
        let edges: Vec<_> = (1..30)
            .map(|target| LayoutEdge {
                source: target - 1,
                target,
            })
            .collect();
        let mut cards = vec![WorldRect::new(0, 0, 208, 60); 30];
        let count = std::cell::Cell::new(0);
        let cancelled = || {
            count.set(count.get() + 1);
            count.get() > 2
        };
        assert_eq!(
            place_free(
                &mut cards,
                &edges,
                FreeProfile {
                    seed: 1,
                    tail_weight: 1
                },
                &cancelled
            ),
            Err(LayoutError::Cancelled)
        );
    }
}
