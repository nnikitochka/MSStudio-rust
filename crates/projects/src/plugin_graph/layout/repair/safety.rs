//! Локальный свободный просвет около наконечников, соседних линий и карточек.
use super::*;

use super::super::clearance::{Local, Whitespace};
use super::super::{elastic, quality};
const MAX_SHIFTS: usize = 14_000;
const MAX_COMPENSATION_TRIALS: usize = 200;

struct Budget<'a> {
    shifts: usize,
    compensation: usize,
    limits: &'a quality::Quality,
    gap_limit: u32,
}

fn side(c: R, p: P) -> usize {
    if p.x == c.x {
        0
    } else if p.x == c.right() {
        1
    } else if p.y == c.y {
        2
    } else {
        3
    }
}
struct Context<'a> {
    b: &'a BoardLayout,
    edge: LayoutEdge,
    lines: Vec<Seg>,
    ports: Vec<(usize, P)>,
}
impl<'a> Context<'a> {
    fn new(b: &'a BoardLayout, edges: &[LayoutEdge], id: usize) -> Self {
        let edge = edges[id];
        let mut lines = Vec::new();
        let mut ports = Vec::new();
        for r in &b.routes {
            if r.edge == id {
                continue;
            }
            lines.extend(r.points.windows(2).map(|p| Seg::new(p[0], p[1])));
            let e = edges[r.edge];
            for (i, p) in [
                (e.source, r.points[0]),
                (e.target, *r.points.last().unwrap()),
            ] {
                if i == edge.source || i == edge.target {
                    ports.push((i, p));
                }
            }
        }
        Self {
            b,
            edge,
            lines,
            ports,
        }
    }
    fn valid_ports(&self, p: &[P]) -> bool {
        for (i, v) in [
            (self.edge.source, p[0]),
            (self.edge.target, *p.last().unwrap()),
        ] {
            let c = self.b.cards[i];
            if self.ports.iter().any(|&(j, u)| {
                j == i && side(c, u) == side(c, v) && u.x.abs_diff(v.x) + u.y.abs_diff(v.y) < 8
            }) {
                return false;
            }
        }
        true
    }
    fn no_new_near_parallel(&self, p: &[P]) -> bool {
        for w in p.windows(2) {
            let s = Seg::new(w[0], w[1]);
            if self
                .lines
                .iter()
                .any(|&t| t.h == s.h && s.f.abs_diff(t.f) < 6 && min(s.r, t.r) > max(s.l, t.l))
            {
                return false;
            }
        }
        true
    }
}
fn shifts(p: &[P], j: usize, d: i32) -> Vec<P> {
    let mut v = p.to_vec();
    if p[j].y == p[j + 1].y {
        v[j].y += d;
        v[j + 1].y += d;
    } else {
        v[j].x += d;
        v[j + 1].x += d;
    }
    v
}
fn improve(
    b: &mut BoardLayout,
    e: &[LayoutEdge],
    i: usize,
    budget: &mut Budget<'_>,
    cancel: &impl Fn() -> bool,
) -> bool {
    let limits = budget.limits;
    let gap_limit = budget.gap_limit;
    let ctx = Context::new(b, e, i);
    let p = &b.routes[i].points;
    let local = Local::new(b, e, i);
    let old = local.score(p);
    let q = measure(p, &ctx.lines);
    if old == Whitespace::default() {
        return false;
    }
    let current_total: u64 = b
        .routes
        .iter()
        .map(|r| u64::from(measure(&r.points, &[]).1))
        .sum();
    let credit = limits.length().saturating_sub(current_total) as u32;
    let cap = (q.1 + credit).min(limits.longest());
    let over_count = b
        .routes
        .iter()
        .filter(|r| measure(&r.points, &[]).1 > limits.tail())
        .count();
    let allowed_over = e.len() - (e.len() * 9).div_ceil(10);
    let mut candidates = Vec::new();
    let mut consider = |v: Vec<P>| {
        if budget.shifts >= MAX_SHIFTS {
            return;
        }
        budget.shifts += 1;
        if !v
            .windows(2)
            .all(|w| w[0] != w[1] && (w[0].x == w[1].x || w[0].y == w[1].y))
        {
            return;
        }
        let nq = measure(&v, &ctx.lines);
        let geometry = ctx.valid_ports(&v) && ctx.no_new_near_parallel(&v);
        let fits = nq.0 <= q.0
            && nq.1 <= cap
            && (nq.1 <= limits.tail() || q.1 > limits.tail() || over_count < allowed_over)
            && geometry;
        if old.body == 0 && (!fits || nq.1 > q.1) {
            return;
        }
        let c = local.score(&v);
        let body_improves = c.body < old.body && c.source_body <= old.source_body;
        let direct = fits && c.no_worse(old) && (nq.1 <= q.1 || body_improves);
        if (direct && (c, nq) < (old, q)) || body_improves {
            candidates.push((c, nq, v, direct));
        }
    };
    for delta in 1..=16 {
        if cancel() {
            break;
        }
        for d in [-delta, delta] {
            for j in 0..p.len() - 1 {
                consider(shifts(p, j, d));
            }
            // Параллельные крайние сегменты сдвигаются вместе, не изменяя
            // длину промежуточного отрезка и сохраняя исходящую сторону порта.
            for j in 0..p.len().saturating_sub(3) {
                consider(shifts(&shifts(p, j, d), j + 2, d));
            }
        }
    }
    drop(ctx);
    drop(local);
    candidates.sort_by_key(|(c, q, _, _)| (*c, *q));
    let mut pending = Vec::new();
    let mut soft = Vec::new();
    for (c, nq, v, direct) in candidates {
        if cancel() {
            return false;
        }
        if c.body < old.body {
            let prior = std::mem::replace(&mut b.routes[i].points, v.clone());
            let valid = b.validate(b.cards.len(), e);
            if direct && valid && quality::measure(b.routes.iter()).no_worse(limits) {
                return true;
            }
            b.routes[i].points = prior;
            pending.push((!valid, c.protected, nq.1, c, v));
        } else if direct {
            soft.push(v);
        }
    }
    // Сначала пробуем геометрически допустимый коридор с достаточным
    // просветом и наименьшим удлинением.
    pending.sort_by_key(|(bad, prot, len, c, _)| (*bad, *prot, *len, *c));
    for (_, _, _, _, v) in pending.into_iter().take(6) {
        if budget.compensation == 0 || cancel() {
            break;
        }
        if elastic::compensate(
            b,
            e,
            i,
            &v,
            (limits, gap_limit),
            &mut budget.compensation,
            cancel,
        ) {
            return true;
        }
    }
    for v in soft {
        if cancel() {
            return false;
        }
        let prior = std::mem::replace(&mut b.routes[i].points, v);
        if b.validate(b.cards.len(), e) && quality::measure(b.routes.iter()).no_worse(limits) {
            return true;
        }
        b.routes[i].points = prior;
    }
    false
}
pub(in super::super) fn optimize(
    b: &mut BoardLayout,
    e: &[LayoutEdge],
    limits: &quality::Quality,
    gap_limit: u32,
    cancel: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    if cancel() {
        return Err(LayoutError::Cancelled);
    }
    if !(2..=128).contains(&e.len())
        || b.cards.len() > 90
        || b.bounds.width > MAX_AXIS
        || b.bounds.height > MAX_AXIS
        || b.routes.iter().map(|r| r.points.len() - 1).sum::<usize>() > MAX_SEGMENTS
    {
        return Ok(());
    }
    let mut budget = Budget {
        shifts: 0,
        compensation: 0,
        limits,
        gap_limit,
    };
    for pass in 0..3 {
        if pass == 1 {
            budget.compensation = MAX_COMPENSATION_TRIALS;
        }
        let mut order: Vec<_> = b
            .routes
            .iter()
            .map(|r| {
                let c = Local::new(b, e, r.edge).score(&r.points);
                (Reverse(c), r.edge)
            })
            .filter(|(r, _)| r.0 != Whitespace::default())
            .collect();
        order.sort_unstable();
        let mut changed = false;
        for (_, i) in order {
            if cancel() {
                return Err(LayoutError::Cancelled);
            }
            if budget.shifts >= MAX_SHIFTS {
                break;
            }
            changed |= improve(b, e, i, &mut budget, cancel);
        }
        if !changed && pass != 0 {
            break;
        }
    }
    if cancel() {
        return Err(LayoutError::Cancelled);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::super::{Route, clearance};
    use super::*;

    #[test]
    fn shift_removes_foreign_line_from_tip_without_increasing_length() {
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
        let mut b = BoardLayout {
            bounds: R::new(0, 0, 640, 280),
            cards: vec![
                R::new(0, 100, 208, 60),
                R::new(400, 100, 208, 60),
                R::new(300, 0, 208, 60),
                R::new(300, 200, 208, 60),
            ],
            routes: vec![
                Route {
                    edge: 0,
                    points: vec![P::new(208, 130), P::new(400, 130)],
                },
                Route {
                    edge: 1,
                    points: vec![P::new(394, 60), P::new(394, 200)],
                },
            ],
        };
        let limits = quality::measure(b.routes.iter());
        let before = clearance::measure(&b, &edges).0;
        assert_eq!(before.body, 1);
        let mut budget = Budget {
            shifts: 0,
            compensation: 0,
            limits: &limits,
            gap_limit: elastic::neighbour_sum(&b, &edges),
        };
        assert!(improve(&mut b, &edges, 1, &mut budget, &|| false));
        assert!(b.validate(4, &edges));
        assert!(quality::measure(b.routes.iter()).no_worse(&limits));
        let after = clearance::measure(&b, &edges).0;
        assert_eq!(after.body, 0);
        assert!(after.improves(before));
    }
}
