//! Выпрямление обходов между двумя карточками по всему допустимому диапазону портов.
use super::super::{ARROW_TIP_LENGTH, BRIDGE_HALF_HEIGHT, BRIDGE_TRIM, clearance};
use super::*;
const PORT_MARGIN: i32 = 8;
const LANE_GAP: i32 = 6;
const CARD_MARGIN: i32 = 4;
const MAX_CHECKS: usize = 24_000;
const MIN_TERMINAL: i32 = ARROW_TIP_LENGTH * 2;
#[derive(Clone, Copy, Debug)]
struct Range {
    lo: i32,
    hi: i32,
}
impl Range {
    fn new(lo: i32, hi: i32) -> Self {
        Self { lo, hi }
    }
    fn overlaps(self, a: Self) -> bool {
        self.lo <= a.hi && a.lo <= self.hi
    }
}
#[derive(Clone, Copy, Debug)]
struct Facing {
    h: bool,
    start: i32,
    end: i32,
    axes: Range,
}
impl Facing {
    fn make(self, v: i32) -> [P; 2] {
        if self.h {
            [P::new(self.start, v), P::new(self.end, v)]
        } else {
            [P::new(v, self.start), P::new(v, self.end)]
        }
    }
    fn along(self) -> Range {
        Range::new(min(self.start, self.end), max(self.start, self.end))
    }
    fn len(self) -> u32 {
        self.start.abs_diff(self.end)
    }
}
fn facing(src: R, dst: R) -> Vec<Facing> {
    let y = Range::new(
        max(src.y, dst.y) + PORT_MARGIN,
        min(src.bottom(), dst.bottom()) - PORT_MARGIN,
    );
    let x = Range::new(
        max(src.x, dst.x) + PORT_MARGIN,
        min(src.right(), dst.right()) - PORT_MARGIN,
    );
    let mut out = Vec::new();
    if y.lo <= y.hi {
        if dst.x - src.right() >= MIN_TERMINAL {
            out.push(Facing {
                h: true,
                start: src.right(),
                end: dst.x,
                axes: y,
            });
        }
        if src.x - dst.right() >= MIN_TERMINAL {
            out.push(Facing {
                h: true,
                start: src.x,
                end: dst.right(),
                axes: y,
            });
        }
    }
    if x.lo <= x.hi {
        if dst.y - src.bottom() >= MIN_TERMINAL {
            out.push(Facing {
                h: false,
                start: src.bottom(),
                end: dst.y,
                axes: x,
            });
        }
        if src.y - dst.bottom() >= MIN_TERMINAL {
            out.push(Facing {
                h: false,
                start: src.y,
                end: dst.bottom(),
                axes: x,
            });
        }
    }
    out
}
fn block_axes(
    b: &BoardLayout,
    e: LayoutEdge,
    f: Facing,
    other: &[Seg],
    ports: &[(usize, P)],
) -> Vec<Range> {
    let along = f.along();
    let mut blocked = Vec::new();
    for (i, c) in b.cards.iter().enumerate() {
        if i == e.source || i == e.target {
            continue;
        }
        let (a, t) = if f.h {
            (Range::new(c.x, c.right()), Range::new(c.y, c.bottom()))
        } else {
            (Range::new(c.y, c.bottom()), Range::new(c.x, c.right()))
        };
        if along.lo < a.hi + CARD_MARGIN && along.hi > a.lo - CARD_MARGIN {
            blocked.push(Range::new(t.lo - CARD_MARGIN + 1, t.hi + CARD_MARGIN - 1));
        }
    }
    for &s in other {
        if s.h == f.h {
            if along.overlaps(Range::new(s.l, s.r)) {
                blocked.push(Range::new(s.f - LANE_GAP + 1, s.f + LANE_GAP - 1));
            } else if along.lo < s.r + LANE_GAP && along.hi > s.l - LANE_GAP {
                blocked.push(Range::new(s.f, s.f));
            }
        } else {
            // Взаимные запасы у концов обеих полос, а не только точка пересечения.
            let own_margin = if f.h { BRIDGE_TRIM } else { BRIDGE_HALF_HEIGHT };
            let other_margin = if s.h { BRIDGE_TRIM } else { BRIDGE_HALF_HEIGHT };
            if s.f.abs_diff(along.lo) <= own_margin as u32
                || s.f.abs_diff(along.hi) <= own_margin as u32
            {
                blocked.push(Range::new(s.l, s.r));
            }
            if along.lo <= s.f && s.f <= along.hi {
                blocked.push(Range::new(s.l - other_margin, s.l + other_margin));
                blocked.push(Range::new(s.r - other_margin, s.r + other_margin));
            }
        }
    }
    for &(id, p) in ports {
        let side = if f.h { p.x } else { p.y };
        let axis = if f.h { p.y } else { p.x };
        if (id == e.source && side == f.start) || (id == e.target && side == f.end) {
            blocked.push(Range::new(axis - PORT_MARGIN + 1, axis + PORT_MARGIN - 1));
        }
    }
    blocked.retain(|r| r.overlaps(f.axes));
    blocked.sort_unstable_by_key(|r| (r.lo, r.hi));
    blocked
}
fn free_intervals(f: Range, blocked: &[Range]) -> Vec<Range> {
    let mut out = Vec::new();
    let mut cursor = f.lo;
    for r in blocked {
        if r.hi < cursor {
            continue;
        }
        if cursor < r.lo {
            out.push(Range::new(cursor, min(r.lo - 1, f.hi)));
        }
        cursor = max(cursor, r.hi + 1);
        if cursor > f.hi {
            break;
        }
    }
    if cursor <= f.hi {
        out.push(Range::new(cursor, f.hi));
    }
    out
}
fn try_route(
    b: &mut BoardLayout,
    e: &[LayoutEdge],
    id: usize,
    checks: &mut usize,
    cancel: &impl Fn() -> bool,
) -> bool {
    let edge = e[id];
    let path = &b.routes[id].points;
    if edge.source == edge.target || path.len() <= 2 {
        return false;
    }
    let faces = facing(b.cards[edge.source], b.cards[edge.target]);
    if faces.is_empty() {
        return false;
    }
    let mut other = Vec::new();
    let mut ports = Vec::new();
    for (r, oe) in b.routes.iter().zip(e) {
        if r.edge == id {
            continue;
        }
        other.extend(r.points.windows(2).map(|p| Seg::new(p[0], p[1])));
        for (i, p) in [
            (oe.source, r.points[0]),
            (oe.target, *r.points.last().unwrap()),
        ] {
            if i == edge.source || i == edge.target {
                ports.push((i, p));
            }
        }
    }
    let old = measure(path, &other);
    let local = clearance::Local::new(b, e, id);
    let oldspace = local.score(path);
    let mut valid = Vec::new();
    for f in faces {
        if f.len() > old.1 {
            continue;
        }
        let blocked = block_axes(b, edge, f, &other, &ports);
        for span in free_intervals(f.axes, &blocked) {
            // Координаты карты целые: проверяем каждую координату свободного
            // непрерывного отрезка, не только центральные или кратные шагу.
            for axis in span.lo..=span.hi {
                if *checks >= MAX_CHECKS || cancel() {
                    break;
                }
                *checks += 1;
                let p = f.make(axis);
                let q = measure(&p, &other);
                if q.0 > old.0 {
                    continue;
                }
                let c = local.score(&p);
                if !c.no_worse(oldspace) {
                    continue;
                }
                let port_motion = path[0].x.abs_diff(p[0].x)
                    + path[0].y.abs_diff(p[0].y)
                    + path.last().unwrap().x.abs_diff(p[1].x)
                    + path.last().unwrap().y.abs_diff(p[1].y);
                valid.push((q, c, port_motion, axis, p));
            }
        }
    }
    drop(local);
    valid.sort_by_key(|(q, c, m, a, _)| (*q, *c, *m, *a));
    for (_, _, _, _, p) in valid {
        if cancel() {
            return false;
        }
        let old = std::mem::replace(&mut b.routes[id].points, p.to_vec());
        if b.validate(b.cards.len(), e) {
            return true;
        }
        b.routes[id].points = old;
    }
    false
}
pub(in super::super) fn improve(
    b: &mut BoardLayout,
    e: &[LayoutEdge],
    cancel: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    if cancel() {
        return Err(LayoutError::Cancelled);
    }
    if b.cards.len() > 90
        || e.len() > 160
        || b.bounds.width > MAX_AXIS
        || b.bounds.height > MAX_AXIS
        || b.routes
            .iter()
            .map(|r| r.points.len().saturating_sub(1))
            .sum::<usize>()
            > MAX_SEGMENTS
    {
        return Ok(());
    }
    let mut checks = 0;
    for _ in 0..2 {
        let mut order = Vec::new();
        for r in &b.routes {
            if r.points.len() <= 2 {
                continue;
            }
            let n = r.points.len();
            let l = |i: usize| {
                r.points[i].x.abs_diff(r.points[i + 1].x)
                    + r.points[i].y.abs_diff(r.points[i + 1].y)
            };
            let short =
                u32::from(l(0) < MIN_TERMINAL as u32) + u32::from(l(n - 2) < MIN_TERMINAL as u32);
            let micro = (1..n - 2).filter(|&i| l(i) <= 6).count();
            order.push((Reverse(short), Reverse(micro), Reverse(n), r.edge));
        }
        order.sort_unstable();
        let mut changed = false;
        for (_, _, _, id) in order {
            if cancel() {
                return Err(LayoutError::Cancelled);
            }
            if checks >= MAX_CHECKS {
                break;
            }
            changed |= try_route(b, e, id, &mut checks, cancel);
        }
        if !changed {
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
    use super::super::super::Route;
    use super::*;

    fn cards() -> Vec<R> {
        vec![R::new(16, 16, 208, 60), R::new(248, 22, 208, 60)]
    }

    #[test]
    fn exact_single_port_survives_without_grid_sampling() {
        let b = BoardLayout {
            bounds: R::new(0, 0, 480, 120),
            cards: cards(),
            routes: vec![],
        };
        let e = LayoutEdge {
            source: 0,
            target: 1,
        };
        let f = facing(b.cards[0], b.cards[1])[0];
        let ports = [
            (0, P::new(224, 34)),
            (0, P::new(224, 50)),
            (0, P::new(224, 65)),
        ];
        let allowed = free_intervals(f.axes, &block_axes(&b, e, f, &[], &ports));
        assert_eq!(allowed.len(), 1);
        assert_eq!((allowed[0].lo, allowed[0].hi), (42, 42));
        let obstacles = [Seg::new(P::new(230, 42), P::new(242, 42))];
        assert!(free_intervals(f.axes, &block_axes(&b, e, f, &obstacles, &ports)).is_empty());
    }

    #[test]
    fn tiny_step_becomes_one_segment_without_clearance_regression() {
        let e = [LayoutEdge {
            source: 0,
            target: 1,
        }];
        let mut b = BoardLayout {
            bounds: R::new(0, 0, 480, 120),
            cards: cards(),
            routes: vec![Route {
                edge: 0,
                points: vec![
                    P::new(224, 40),
                    P::new(236, 40),
                    P::new(236, 46),
                    P::new(248, 46),
                ],
            }],
        };
        assert!(b.validate(2, &e));
        let before = clearance::measure(&b, &e).0;
        assert!(try_route(&mut b, &e, 0, &mut 0, &|| false));
        assert!(b.validate(2, &e));
        assert_eq!(b.routes[0].points.len(), 2);
        assert_eq!(measure(&b.routes[0].points, &[]), Score(0, 24, 0));
        assert!(clearance::measure(&b, &e).0.no_worse(before));
    }

    #[test]
    fn opposite_directions_preserve_dependency_orientation() {
        let a = R::new(40, 40, 208, 60);
        let b = R::new(272, 50, 208, 60);
        let c = R::new(50, 130, 208, 60);
        for (src, dst, expected) in [
            (a, b, (true, a.right(), b.x)),
            (b, a, (true, b.x, a.right())),
            (a, c, (false, a.bottom(), c.y)),
            (c, a, (false, c.y, a.bottom())),
        ] {
            let f = facing(src, dst)[0];
            assert_eq!((f.h, f.start, f.end), expected);
        }
    }
}
