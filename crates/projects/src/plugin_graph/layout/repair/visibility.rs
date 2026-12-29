//! Ограниченный поиск ортогонального маршрута по геометрическим границам свободных каналов.
use super::*;

const PROBES_PER_ROUTE: usize = 180_000;
const TOTAL_PROBES: usize = 2_000_000;
const MAX_AXES: usize = 190;
const MAX_GRID: usize = 100_000;
const MAX_HEAP: usize = 32_768;
const CROSS_WEIGHT: u32 = 192;
const TAIL_ALLOWANCE: u32 = 130;

fn dist_rect(p: P, r: R) -> u32 {
    ((r.x - p.x).max(p.x - r.right()).max(0) + (r.y - p.y).max(p.y - r.bottom()).max(0)) as u32
}
fn route(
    b: &BoardLayout,
    edges: &[LayoutEdge],
    id: usize,
    budget: usize,
    cap: u32,
    active: Option<&[bool]>,
    max_cross: Option<u32>,
    cancel: &impl Fn() -> bool,
) -> (usize, Option<Vec<P>>) {
    use std::collections::BinaryHeap;
    let e = edges[id];
    if e.source == e.target {
        return (0, None);
    }
    let s = b.cards[e.source];
    let t = b.cards[e.target];
    let original = &b.routes[id].points;
    let mut op = [vec![], vec![]];
    let mut other = vec![];
    for (r, oe) in b.routes.iter().zip(edges) {
        if r.edge == id || active.is_some_and(|mask| !mask[r.edge]) {
            continue;
        }
        for (j, &node) in [e.source, e.target].iter().enumerate() {
            if oe.source == node {
                op[j].push(r.points[0]);
            }
            if oe.target == node {
                op[j].push(*r.points.last().unwrap());
            }
        }
        other.extend(r.points.windows(2).map(|p| Seg::new(p[0], p[1])));
    }
    let mut old = measure(original, &other);
    old.1 = cap;
    if let Some(maximum) = max_cross {
        old.0 = maximum.saturating_add(1);
    }
    if old.0 == 0 {
        return (0, None);
    }
    let ps = boundary_ports(s, &op[0], original[0], t, &b.cards, &other);
    let pt = boundary_ports(t, &op[1], *original.last().unwrap(), s, &b.cards, &other);
    let mut probes = 0;
    let mut axes = [vec![], vec![]];
    for a in 0..2 {
        let v = &mut axes[a];
        let horiz = a == 0;
        for r in &b.cards {
            let (l, h) = if horiz {
                (r.x, r.right())
            } else {
                (r.y, r.bottom())
            };
            v.extend([l - 4, h + 4, l - 8, h + 8]);
        }
        for z in &other {
            if z.h != horiz {
                v.extend([z.f - 6, z.f + 6]);
            }
        }
        for p in ps
            .iter()
            .chain(&pt)
            .map(|p| p.p())
            .chain(original.iter().copied())
        {
            v.push(if horiz { p.x } else { p.y });
        }
        let (lo0, hi0, lo1, hi1, limit) = if horiz {
            (s.x, s.right(), t.x, t.right(), b.bounds.right())
        } else {
            (s.y, s.bottom(), t.y, t.bottom(), b.bounds.bottom())
        };
        let off = if horiz {
            (s.y - t.bottom()).max(t.y - s.bottom()).max(0)
        } else {
            (s.x - t.right()).max(t.x - s.right()).max(0)
        };
        v.retain(|&x| {
            x >= 3
                && x <= limit - 3
                && (lo0 - x).max(x - hi0).max(0) + (lo1 - x).max(x - hi1).max(0) + off
                    <= old.1 as i32
        });
        v.sort_unstable();
        v.dedup();
        if v.len() > if active.is_some() { 256 } else { MAX_AXES } {
            return (0, None);
        }
    }
    let nx = axes[0].len();
    let ny = axes[1].len();
    if nx == 0
        || ny == 0
        || nx.saturating_mul(ny) > if active.is_some() { 65_536 } else { MAX_GRID }
    {
        return (0, None);
    }
    let cell =
        |p: P| Some(axes[1].binary_search(&p.y).ok()? * nx + axes[0].binary_search(&p.x).ok()?);
    let point = |i: usize| P::new(axes[0][i % nx], axes[1][i / nx]);
    let mut target = vec![0u8; nx * ny];
    let mut start = vec![0i8; nx * ny * 2];
    let mut parent = vec![u32::MAX; nx * ny * 2];
    let mut best = vec![u32::MAX; nx * ny * 2];
    let mut pq = BinaryHeap::new();
    let encode = |h: bool, sign: i32| 1u8 << (h as u8 * 2 + u8::from(sign > 0));
    for q in &pt {
        if let Some(c) = cell(q.p()) {
            target[c] |= encode(q.h, -q.sign);
        }
    }
    for q in &ps {
        if let Some(c) = cell(q.p()) {
            let i = c * 2 + q.h as usize;
            best[i] = 0;
            start[i] = q.sign as i8;
            pq.push(Reverse((dist_rect(q.p(), t), 0u32, 0u32, 0u32, i)));
        }
    }
    let mut rails = Rails {
        probes: &mut probes,
        budget,
        cards: &b.cards,
        e,
        other,
        index: [
            vec![u16::MAX; b.bounds.width as usize + 1],
            vec![u16::MAX; b.bounds.height as usize + 1],
        ],
        lanes: vec![],
    };
    let mut winner = None::<(Score, Vec<P>)>;
    let weight = CROSS_WEIGHT;
    'search: while let Some(Reverse((est, cost, len, cc, i))) = pq.pop() {
        if *rails.probes >= budget || cancel() {
            break;
        }
        if cost != best[i] {
            continue;
        }
        if winner
            .as_ref()
            .is_some_and(|(x, _)| est > x.0 * weight + x.1)
        {
            break;
        }
        let c = i / 2;
        let p = point(c);
        let h = i % 2 == 1;
        let u = if h { p.x } else { p.y };
        let f = if h { p.y } else { p.x };
        let idx = usize::from(!h);
        let anchor = if h { c % nx } else { c / nx };
        for sign in [-1, 1] {
            if start[i] != 0 && sign != i32::from(start[i]) {
                continue;
            }
            let mut j = anchor as i32;
            loop {
                if *rails.probes >= budget || cancel() {
                    break 'search;
                }
                j += sign;
                if j < 0 || j >= axes[idx].len() as i32 {
                    break;
                }
                let v = axes[idx][j as usize];
                let dd = u.abs_diff(v);
                if dd < 8 {
                    continue;
                }
                let newlen = len + dd;
                if newlen > old.1 {
                    break;
                }
                let cc2 = if h {
                    c / nx * nx + j as usize
                } else {
                    j as usize * nx + c % nx
                };
                let q = point(cc2);
                let lb = dist_rect(q, t);
                if newlen + lb > old.1 {
                    continue;
                }
                let Some(extra) = rails.probe(h, f, u, v) else {
                    // За твёрдым препятствием продолжение этой же прямой невозможно.
                    let lane = rails.index[h as usize][f as usize];
                    if lane != u16::MAX {
                        let blocks = &rails.lanes[lane as usize].block;
                        let left = u.min(v);
                        let k = blocks.partition_point(|&(_, end)| end < left);
                        if k < blocks.len() && blocks[k].0 <= u.max(v) {
                            break;
                        }
                    }
                    continue;
                };
                let nxcc = cc + extra;
                if nxcc >= old.0 {
                    continue;
                }
                let key = nxcc * weight + newlen;
                if target[cc2] & encode(h, sign) != 0 {
                    let mut path = vec![q, p];
                    let mut a = i;
                    while parent[a] != u32::MAX {
                        a = parent[a] as usize;
                        path.push(point(a / 2));
                        if path.len() > 64 {
                            break;
                        }
                    }
                    path.reverse();
                    if path.len() > 64 {
                        continue;
                    }
                    let score = Score(nxcc, newlen, path.len() - 2);
                    if winner.as_ref().is_none_or(|(w, _)| score < *w) {
                        winner = Some((score, path));
                    }
                }
                // Повороты ставятся в свободной области, не на границе исходных карточек.
                if dist_rect(q, s) < 4 || dist_rect(q, t) < 4 {
                    continue;
                }
                let ni = cc2 * 2 + usize::from(!h);
                if key < best[ni] {
                    best[ni] = key;
                    parent[ni] = i as u32;
                    start[ni] = 0;
                    if pq.len() >= MAX_HEAP {
                        break 'search;
                    }
                    pq.push(Reverse((key + lb, key, newlen, nxcc, ni)));
                }
            }
        }
    }
    (
        *rails.probes,
        if cancel() {
            None
        } else {
            winner.map(|(_, path)| path)
        },
    )
}

pub(in super::super) fn partial_path(
    b: &BoardLayout,
    edges: &[LayoutEdge],
    id: usize,
    budget: usize,
    cap: u32,
    active: &[bool],
    max_cross: u32,
    cancel: &impl Fn() -> bool,
) -> (usize, Option<Vec<P>>) {
    if active.len() != edges.len() || id >= edges.len() {
        return (0, None);
    }
    route(
        b,
        edges,
        id,
        budget,
        cap,
        Some(active),
        Some(max_cross),
        cancel,
    )
}

fn vis_one(
    b: &mut BoardLayout,
    edges: &[LayoutEdge],
    id: usize,
    budget: usize,
    cap: u32,
    cancel: &impl Fn() -> bool,
) -> (usize, bool) {
    let (used, path) = route(b, edges, id, budget, cap, None, None, cancel);
    if let Some(path) = path {
        let old = std::mem::replace(&mut b.routes[id].points, path);
        if b.validate(b.cards.len(), edges) && super::super::elastic::clear_spacing(b, edges, &[id])
        {
            return (used, true);
        }
        b.routes[id].points = old;
    }
    (used, false)
}

pub(in super::super) fn visibility(
    b: &mut BoardLayout,
    edges: &[LayoutEdge],
    original: &BoardLayout,
    cancel: &impl Fn() -> bool,
) -> Result<bool, LayoutError> {
    visibility_with_tail(b, edges, original, TAIL_ALLOWANCE, cancel)
}

pub(in super::super) fn without_tail_growth(
    b: &mut BoardLayout,
    edges: &[LayoutEdge],
    original: &BoardLayout,
    cancel: &impl Fn() -> bool,
) -> Result<bool, LayoutError> {
    visibility_with_tail(b, edges, original, 100, cancel)
}

fn visibility_with_tail(
    b: &mut BoardLayout,
    edges: &[LayoutEdge],
    original: &BoardLayout,
    tail_allowance: u32,
    cancel: &impl Fn() -> bool,
) -> Result<bool, LayoutError> {
    if cancel() {
        return Err(LayoutError::Cancelled);
    }
    if edges.is_empty()
        || edges.len() != original.routes.len()
        || edges.len() != b.routes.len()
        || b.cards.len() != original.cards.len()
        || b.cards.len() > 90
        || edges.len() > 160
        || b.bounds.width > MAX_AXIS
        || b.bounds.height > MAX_AXIS
        || b.routes
            .iter()
            .map(|r| r.points.len().saturating_sub(1))
            .sum::<usize>()
            > MAX_SEGMENTS
    {
        return Ok(false);
    }
    let order = |b: &BoardLayout| {
        let mut v = vec![];
        for (i, r) in b.routes.iter().enumerate() {
            let other: Vec<_> = b
                .routes
                .iter()
                .filter(|t| t.edge != i)
                .flat_map(|t| t.points.windows(2).map(|p| Seg::new(p[0], p[1])))
                .collect();
            let q = measure(&r.points, &other);
            if q.0 != 0 {
                v.push((Reverse(q.0), Reverse(q.1), i));
            }
        }
        v.sort_unstable();
        v
    };
    let orig: Vec<_> = original
        .routes
        .iter()
        .map(|r| measure(&r.points, &[]).1)
        .collect();
    let mut lens = orig.clone();
    lens.sort_unstable();
    let tail = lens[(9 * lens.len()).div_ceil(10) - 1];
    let longest = *lens.last().unwrap();
    let oldsum: u32 = orig.iter().sum();
    let mut used = 0;
    let mut changed = false;
    for _ in 0..2 {
        for (_, _, i) in order(b).into_iter().take(40) {
            if cancel() {
                return Err(LayoutError::Cancelled);
            }
            if used >= TOTAL_PROBES {
                return Ok(changed);
            }
            let now: Vec<_> = b.routes.iter().map(|r| measure(&r.points, &[]).1).collect();
            let cur = now[i];
            let total = now.iter().sum::<u32>();
            let permitted = now.iter().filter(|&&l| l > tail).count()
                < now.len() - (9 * now.len()).div_ceil(10)
                || cur > tail;
            let allow = if permitted { longest } else { tail };
            let cap = cur
                .saturating_add(oldsum.saturating_sub(total))
                .min(allow.saturating_mul(tail_allowance) / 100);
            if cap == 0 {
                continue;
            }
            let budget = PROBES_PER_ROUTE.min(TOTAL_PROBES - used);
            let (q, pass) = vis_one(b, edges, i, budget, cap, cancel);
            used += q;
            changed |= pass;
        }
    }
    if cancel() {
        return Err(LayoutError::Cancelled);
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::super::super::{Route, quality};
    use super::*;

    fn crossing_example() -> (BoardLayout, [LayoutEdge; 2]) {
        let edges = [
            LayoutEdge {
                source: 0,
                target: 1,
            },
            LayoutEdge {
                source: 2,
                target: 3,
            },
        ];
        let b = BoardLayout {
            bounds: R::new(0, 0, 740, 300),
            cards: vec![
                R::new(16, 100, 208, 60),
                R::new(500, 100, 208, 60),
                R::new(40, 220, 208, 60),
                R::new(480, 220, 208, 60),
            ],
            routes: vec![
                Route {
                    edge: 0,
                    points: vec![
                        P::new(224, 130),
                        P::new(300, 130),
                        P::new(300, 260),
                        P::new(440, 260),
                        P::new(440, 130),
                        P::new(500, 130),
                    ],
                },
                Route {
                    edge: 1,
                    points: vec![P::new(248, 250), P::new(480, 250)],
                },
            ],
        };
        (b, edges)
    }

    #[test]
    fn visibility_finds_shorter_route_with_fewer_real_crossings() {
        let (mut b, edges) = crossing_example();
        assert!(b.validate(4, &edges));
        let original = b.clone();
        let before = quality::measure(b.routes.iter());
        assert_eq!(before.crossings(), 2);
        assert!(visibility(&mut b, &edges, &original, &|| false).unwrap());
        assert!(b.validate(4, &edges));
        let after = quality::measure(b.routes.iter());
        assert_eq!(after.crossings(), 0);
        assert!(after.no_worse(&before));
    }

    #[test]
    fn visibility_cancellation_has_no_partial_result() {
        let (mut b, edges) = crossing_example();
        let original = b.clone();
        assert_eq!(
            visibility(&mut b, &edges, &original, &|| true),
            Err(LayoutError::Cancelled)
        );
        assert_eq!(b, original);
    }
}
