//! Локальная перепрокладка самых конфликтных стрелок с выбором свободных портов.
use super::{BoardLayout, LayoutEdge, LayoutError, WorldPoint as P, WorldRect as R};
use std::cmp::{Reverse, max, min};
// Ограничения на всю операцию: очень большие доски сохраняют уже готовый маршрут.
const MAX_LANE_QUERIES: usize = 6_000_000;
const MAX_SEGMENTS: usize = 384;
const MAX_AXIS: i32 = 8192;
#[derive(Clone, Copy)]
struct LengthLimits {
    saved: u32,
    tail: u32,
    longest: u32,
}

#[derive(Clone, Copy)]
struct Seg {
    h: bool,
    f: i32,
    l: i32,
    r: i32,
}
impl Seg {
    fn new(a: P, b: P) -> Self {
        let h = a.y == b.y;
        let (f, l, r) = if h { (a.y, a.x, b.x) } else { (a.x, a.y, b.y) };
        Self {
            h,
            f,
            l: min(l, r),
            r: max(l, r),
        }
    }
    fn crosses(self, s: Self) -> bool {
        self.h != s.h && self.l < s.f && s.f < self.r && s.l < self.f && self.f < s.r
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Score(u32, u32, usize);
fn measure(p: &[P], others: &[Seg]) -> Score {
    let mut c = 0;
    let mut l = 0;
    for x in p.windows(2) {
        let s = Seg::new(x[0], x[1]);
        c += others.iter().filter(|&&b| s.crosses(b)).count() as u32;
        l += (s.r - s.l) as u32;
    }
    Score(c, l, p.len() - 2)
}
struct Lane {
    block: Vec<(i32, i32)>,
    cross: Vec<i32>,
    end_margin: i32,
}
impl Lane {
    fn new(h: bool, f: i32, cards: &[R], e: LayoutEdge, other: &[Seg]) -> Self {
        let mut block = Vec::new();
        let mut cross = Vec::new();
        for (i, c) in cards.iter().enumerate() {
            let margin = if i == e.source || i == e.target { 0 } else { 4 };
            let (a, b, l, r) = if h {
                (c.y, c.bottom(), c.x, c.right())
            } else {
                (c.x, c.right(), c.y, c.bottom())
            };
            if a - margin < f && f < b + margin {
                block.push((l - margin + 1, r + margin - 1));
            }
        }
        for &s in other {
            if s.h == h {
                let d = s.f.abs_diff(f);
                if d < 6 {
                    let m = if d == 0 { 5 } else { 0 };
                    block.push((s.l - m, s.r + m));
                }
            } else if s.l <= f && f <= s.r {
                let margin = if s.h {
                    super::BRIDGE_TRIM
                } else {
                    super::BRIDGE_HALF_HEIGHT
                };
                if f - s.l <= margin || s.r - f <= margin {
                    block.push((s.f, s.f));
                } else {
                    cross.push(s.f);
                }
            }
        }
        block.sort_unstable();
        let mut k = 0;
        for j in 0..block.len() {
            let (lo, hi) = block[j];
            if k != 0 && block[k - 1].1 + 1 >= lo {
                block[k - 1].1 = max(block[k - 1].1, hi);
            } else {
                block[k] = (lo, hi);
                k += 1;
            }
        }
        block.truncate(k);
        cross.sort_unstable();
        Self {
            block,
            cross,
            end_margin: if h {
                super::BRIDGE_TRIM
            } else {
                super::BRIDGE_HALF_HEIGHT
            },
        }
    }
    fn query(&self, a: i32, b: i32) -> Option<u32> {
        let (l, r) = (min(a, b), max(a, b));
        if r - l < 8 {
            return None;
        }
        let i = self.block.partition_point(|&(_, end)| end < l);
        if i < self.block.len() && self.block[i].0 <= r {
            return None;
        }
        let i = self.cross.partition_point(|&v| v < l);
        let j = self.cross.partition_point(|&v| v <= r);
        if j > i
            && (self.cross[i] - l <= self.end_margin || r - self.cross[j - 1] <= self.end_margin)
        {
            return None;
        }
        Some((j - i) as u32)
    }
}
struct Rails<'a> {
    probes: &'a mut usize,
    budget: usize,
    cards: &'a [R],
    e: LayoutEdge,
    other: Vec<Seg>,
    index: [Vec<u16>; 2],
    lanes: Vec<Lane>,
}
impl Rails<'_> {
    fn probe(&mut self, h: bool, f: i32, a: i32, b: i32) -> Option<u32> {
        if *self.probes >= self.budget {
            return None;
        }
        *self.probes += 1;
        let slot = self.index[usize::from(h)].get_mut(usize::try_from(f).ok()?)?;
        if *slot == u16::MAX {
            *slot = u16::try_from(self.lanes.len()).ok()?;
            self.lanes
                .push(Lane::new(h, f, self.cards, self.e, &self.other));
        }
        self.lanes[usize::from(*slot)].query(a, b)
    }
}
#[derive(Clone, Copy, Debug)]
struct Port {
    h: bool,
    axis: i32,
    along: i32,
    sign: i32,
}
impl Port {
    fn p(self) -> P {
        if self.h {
            P::new(self.along, self.axis)
        } else {
            P::new(self.axis, self.along)
        }
    }
}
fn ports(c: R, occupied: &[P], old: P, against: R) -> Vec<Port> {
    let mut out = Vec::new();
    for (h, along, sign) in [
        (true, c.x, -1),
        (true, c.right(), 1),
        (false, c.y, -1),
        (false, c.bottom(), 1),
    ] {
        let (lo, hi, oldaxis, tlo, thi) = if h {
            (
                c.y + 8,
                c.bottom() - 8,
                old.y,
                against.y + 8,
                against.bottom() - 8,
            )
        } else {
            (
                c.x + 8,
                c.right() - 8,
                old.x,
                against.x + 8,
                against.right() - 8,
            )
        };
        if lo > hi {
            continue;
        }
        let step = if h { 6 } else { 8 };
        let mut coords = vec![
            lo,
            hi,
            (lo + hi) / 2,
            oldaxis.clamp(lo, hi),
            tlo.clamp(lo, hi),
            thi.clamp(lo, hi),
            ((tlo + thi) / 2).clamp(lo, hi),
        ];
        coords.extend((lo..=hi).step_by(step.max(((hi - lo + 31) / 32) as usize)));
        coords.sort_unstable();
        coords.dedup();
        for axis in coords {
            let p = Port {
                h,
                along,
                axis,
                sign,
            };
            if occupied.iter().all(|q| {
                let a = if h { q.x } else { q.y };
                let b = if h { q.y } else { q.x };
                a != along || axis.abs_diff(b) >= 8
            }) {
                out.push(p)
            }
        }
    }
    out
}
fn axes(h: bool, board: &BoardLayout, other: &[Seg], ps: &[P]) -> Vec<i32> {
    let mut v = Vec::new();
    for c in &board.cards {
        let (l, r) = if h {
            (c.x, c.right())
        } else {
            (c.y, c.bottom())
        };
        v.extend([l - 8, r + 8, l - 16, r + 16]);
    }
    for s in other {
        if s.h != h {
            v.extend([s.f - 8, s.f + 8]);
        }
    }
    v.extend(ps.iter().map(|p| if h { p.x } else { p.y }));
    v.sort_unstable();
    v.dedup();
    let bound = if h {
        board.bounds.right()
    } else {
        board.bounds.bottom()
    };
    v.retain(|&x| x >= 3 && x <= bound - 3);
    v
}
fn improve_one(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    id: usize,
    deep: bool,
    probes: &mut usize,
    limits: &mut LengthLimits,
    cancel: &impl Fn() -> bool,
) -> bool {
    let e = edges[id];
    if e.source == e.target {
        return false;
    }
    let oldp = &board.routes[id].points;
    let src = board.cards[e.source];
    let dst = board.cards[e.target];
    let mut op = [vec![], vec![]];
    let mut other = vec![];
    for (r, oe) in board.routes.iter().zip(edges) {
        if r.edge == id {
            continue;
        }
        for (j, n) in [e.source, e.target].iter().enumerate() {
            if oe.source == *n {
                op[j].push(r.points[0]);
            }
            if oe.target == *n {
                op[j].push(*r.points.last().unwrap());
            }
        }
        other.extend(r.points.windows(2).map(|p| Seg::new(p[0], p[1])));
    }
    let old = measure(oldp, &other);
    // Дополнительный локальный обход оплачивается только длиной, сэкономленной
    // ранее на этой же доске. Хвост распределения и максимум не растут.
    let cap = if old.1 <= limits.tail {
        limits.tail
    } else {
        limits.longest
    };
    let maxlen = old.1.saturating_add(limits.saved.min(old.1 / 4)).min(cap);
    let mut best = old;
    let mut path = vec![];
    let mut consider = |score: Score, p: &[P]| {
        if score.0 <= old.0 && score.1 <= maxlen && score < best {
            best = score;
            path.clear();
            path.extend(p)
        }
    };
    let ps = ports(src, &op[0], oldp[0], dst);
    let pt = ports(dst, &op[1], *oldp.last().unwrap(), src);
    let axes = [
        axes(false, board, &other, oldp),
        axes(true, board, &other, oldp),
    ];
    let mut rails = Rails {
        cards: &board.cards,
        probes,
        budget: MAX_LANE_QUERIES,
        e,
        other,
        index: [
            vec![u16::MAX; board.bounds.width as usize + 1],
            vec![u16::MAX; board.bounds.height as usize + 1],
        ],
        lanes: Vec::new(),
    };
    'search: {
        for &s in &ps {
            if *rails.probes >= MAX_LANE_QUERIES || cancel() {
                break 'search;
            }

            for &t in &pt {
                if s.h != t.h {
                    let l = (t.axis - s.along) * s.sign;
                    let r = (s.axis - t.along) * t.sign;
                    if l < 8 || r < 8 || (l + r) as u32 > maxlen {
                        continue;
                    }
                    if let Some(c) = rails.probe(s.h, s.axis, s.along, t.axis)
                        && let Some(d) = rails.probe(t.h, t.axis, t.along, s.axis)
                    {
                        let m = if s.h {
                            P::new(t.axis, s.axis)
                        } else {
                            P::new(s.axis, t.axis)
                        };
                        consider(Score(c + d, (l + r) as u32, 1), &[s.p(), m, t.p()]);
                    }
                } else if s.axis == t.axis {
                    let l = (t.along - s.along) * s.sign;
                    if s.sign != -t.sign || l < 8 || l as u32 > maxlen {
                        continue;
                    }
                    if let Some(c) = rails.probe(s.h, s.axis, s.along, t.along) {
                        consider(Score(c, l as u32, 0), &[s.p(), t.p()]);
                    }
                }
            }
        }
        // Для каждого канала строим допустимые отрезки от всех портов; средний
        // отрезок проверяем только между парами уже свободных подходов.
        let mut viable = [Vec::new(), Vec::new()];
        for h in [false, true] {
            let a = &axes[usize::from(h)];
            for &track in a {
                if *rails.probes >= MAX_LANE_QUERIES || cancel() {
                    break 'search;
                }
                let mut sides = [vec![], vec![]];
                for (j, list) in [&ps, &pt].iter().enumerate() {
                    for &p in list.iter().filter(|p| p.h == h) {
                        let len = (track - p.along) * p.sign;
                        if len < 8 || len as u32 > maxlen {
                            continue;
                        }
                        if let Some(c) = rails.probe(h, p.axis, p.along, track)
                            && c <= old.0
                        {
                            sides[j].push((p, c, len as u32));
                        }
                    }
                }
                for &(s, c, l) in &sides[0] {
                    for &(t, d, r) in &sides[1] {
                        let side = s.axis.abs_diff(t.axis);
                        let len = l + r + side;
                        if side < 8 || len > maxlen || c + d > old.0 {
                            continue;
                        }
                        if let Some(mid) = rails.probe(!h, track, s.axis, t.axis) {
                            let point = |v| {
                                if h {
                                    P::new(track, v)
                                } else {
                                    P::new(v, track)
                                }
                            };
                            consider(
                                Score(c + d + mid, len, 2),
                                &[s.p(), point(s.axis), point(t.axis), t.p()],
                            );
                        }
                    }
                }
                if deep && (!sides[0].is_empty() || !sides[1].is_empty()) {
                    viable[usize::from(h)].push((track, sides));
                }
            }
        }
        // Три поворота: выбираем две промежуточные полосы и соединяем лучшие
        // заходы из обоих концов. Ни один путь не занимает чужой порт.
        if deep {
            for h in [false, true] {
                let sa = &viable[usize::from(h)];
                let ta = &viable[usize::from(!h)];
                for (sx, ss) in sa.iter().filter(|x| !x.1[0].is_empty()) {
                    if *rails.probes >= MAX_LANE_QUERIES || cancel() {
                        break 'search;
                    }
                    for (ty, tt) in ta.iter().filter(|x| !x.1[1].is_empty()) {
                        let mut a = [None, None];
                        let mut b = [None, None];
                        for (legs, axis, along, f, o) in [
                            (&ss[0], *ty, *sx, !h, &mut a),
                            (&tt[1], *sx, *ty, h, &mut b),
                        ] {
                            for &(p, outer, l) in legs {
                                let len = l + p.axis.abs_diff(axis);
                                if len > maxlen {
                                    continue;
                                }
                                if let Some(inner) = rails.probe(f, along, p.axis, axis) {
                                    let c = outer + inner;
                                    if c > old.0 {
                                        continue;
                                    }
                                    if o[0].is_none_or(|(q, v, _)| (c, len) < (q, v)) {
                                        o[0] = Some((c, len, p));
                                    }
                                    if o[1].is_none_or(|(q, v, _)| (len, c) < (v, q)) {
                                        o[1] = Some((c, len, p));
                                    }
                                }
                            }
                        }
                        let make = |x, y| if h { P::new(x, y) } else { P::new(y, x) };
                        for (c, l, s) in a.into_iter().flatten() {
                            for (d, r, t) in b.into_iter().flatten() {
                                if l + r <= maxlen && c + d <= old.0 {
                                    consider(
                                        Score(c + d, l + r, 3),
                                        &[
                                            s.p(),
                                            make(*sx, s.axis),
                                            make(*sx, *ty),
                                            make(t.axis, *ty),
                                            t.p(),
                                        ],
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if path.is_empty() || cancel() {
        return false;
    }
    // Это только кандидат. Общий валидатор независимо проверяет диагонали,
    // собственные петли, допустимые концы и все остальные стрелки.
    let prior = std::mem::replace(&mut board.routes[id].points, path);
    if !board.validate(board.cards.len(), edges) {
        board.routes[id].points = prior;
        return false;
    }
    limits.saved = limits.saved + old.1 - best.1;
    true
}
pub(super) fn improve(
    b: &mut BoardLayout,
    e: &[LayoutEdge],
    cancel: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    if cancel() {
        return Err(LayoutError::Cancelled);
    }
    if !(20..=160).contains(&e.len())
        || b.cards.len() > 90
        || b.bounds.width > MAX_AXIS
        || b.bounds.height > MAX_AXIS
        || b.routes.iter().map(|r| r.points.len() - 1).sum::<usize>() > MAX_SEGMENTS
    {
        return Ok(());
    }
    let mut lengths: Vec<u32> = b.routes.iter().map(|r| measure(&r.points, &[]).1).collect();
    lengths.sort_unstable();
    let mut limits = LengthLimits {
        saved: 0,
        tail: lengths[(lengths.len() * 9).div_ceil(10) - 1],
        longest: *lengths.last().unwrap(),
    };

    let mut probes = 0;
    for _pass in 0..2 {
        let mut ord = vec![];
        for (i, r) in b.routes.iter().enumerate() {
            let others: Vec<_> = b
                .routes
                .iter()
                .filter(|t| t.edge != i)
                .flat_map(|t| t.points.windows(2).map(|p| Seg::new(p[0], p[1])))
                .collect();
            let q = measure(&r.points, &others);
            if q.0 != 0 || q.2 != 0 {
                ord.push((Reverse(q.0), Reverse(q.1), i));
            }
        }
        ord.sort_unstable();
        let mut improved = 0;
        for (rank, (_, _, i)) in ord.into_iter().take(40).enumerate() {
            if cancel() {
                return Err(LayoutError::Cancelled);
            }
            if probes >= MAX_LANE_QUERIES {
                break;
            }
            if improve_one(b, e, i, rank < 16, &mut probes, &mut limits, cancel) {
                improved += 1;
            }
        }

        if improved == 0 {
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
    use super::*;
    #[test]
    fn lane_counts_only_real_crossings_and_reserves_bends() {
        let lane = Lane::new(
            true,
            20,
            &[],
            LayoutEdge {
                source: 0,
                target: 1,
            },
            &[
                Seg::new(P::new(30, 0), P::new(30, 40)),
                Seg::new(P::new(60, 0), P::new(60, 20)),
                Seg::new(P::new(80, 24), P::new(100, 24)),
            ],
        );
        assert_eq!(lane.query(8, 50), Some(1));
        assert_eq!(lane.query(28, 50), None);
        assert_eq!(lane.query(48, 70), None);
        assert_eq!(lane.query(74, 92), None);
    }
    #[test]
    fn ports_reserve_shared_face_and_never_approach_corners() {
        let card = R::new(32, 64, 208, 60);
        let occupied = [P::new(32, 82), P::new(240, 94)];
        let ports = ports(card, &occupied, P::new(32, 82), R::new(0, 0, 208, 60));
        assert!(ports.iter().any(|p| p.p().y == 64));
        assert!(ports.iter().any(|p| p.p().y == 124));
        for p in ports {
            for q in occupied {
                let a = if p.h { q.x } else { q.y };
                let b = if p.h { q.y } else { q.x };
                assert!(a != p.along || b.abs_diff(p.axis) >= 8);
            }
        }
    }
}

// После сжатия доски свободные полосы могут быть уже прежнего шага
// портов. Проверяем характерные координаты границ карточек и линий.
const MAX_REFINE_QUERIES: usize = 400_000;
const MAX_REFINE_PAIRS: usize = 2_000_000;

#[derive(Default)]
struct RefineBudget {
    probes: usize,
    pairs: usize,
}

impl RefineBudget {
    fn exhausted(&self) -> bool {
        self.probes >= MAX_REFINE_QUERIES || self.pairs >= MAX_REFINE_PAIRS
    }
}

fn boundary_ports(
    c: R,
    occupied: &[P],
    old: P,
    against: R,
    cards: &[R],
    other: &[Seg],
) -> Vec<Port> {
    let mut out = ports(c, occupied, old, against);
    for (h, along, sign) in [
        (true, c.x, -1),
        (true, c.right(), 1),
        (false, c.y, -1),
        (false, c.bottom(), 1),
    ] {
        let (lo, hi) = if h {
            (c.y + 8, c.bottom() - 8)
        } else {
            (c.x + 8, c.right() - 8)
        };
        let mut coords = Vec::new();
        for r in cards {
            let (a, b) = if h {
                (r.y, r.bottom())
            } else {
                (r.x, r.right())
            };
            coords.extend([a - 4, b + 4]);
        }
        for s in other {
            if s.h == h {
                coords.extend([s.f - 6, s.f + 6]);
            } else {
                let m = if s.h {
                    super::BRIDGE_TRIM
                } else {
                    super::BRIDGE_HALF_HEIGHT
                };
                coords.extend([s.l - m - 1, s.l + m + 1, s.r - m - 1, s.r + m + 1]);
            }
        }
        for q in occupied {
            let (a, b) = if h { (q.x, q.y) } else { (q.y, q.x) };
            if a == along {
                coords.extend([b - 8, b + 8]);
            }
        }
        coords.retain(|&x| lo <= x && x <= hi);
        coords.sort_unstable();
        coords.dedup();
        for axis in coords {
            if occupied.iter().all(|q| {
                let (a, b) = if h { (q.x, q.y) } else { (q.y, q.x) };
                a != along || axis.abs_diff(b) >= 8
            }) {
                out.push(Port {
                    h,
                    along,
                    axis,
                    sign,
                });
            }
        }
    }
    out.sort_unstable_by_key(|p| (p.h, p.along, p.axis, p.sign));
    out.dedup_by_key(|p| (p.h, p.along, p.axis, p.sign));
    out
}

// Избегаем добавления длинных тесных параллельных участков.
fn near_parallel(path: &[P], other: &[Seg]) -> (u32, u32) {
    let mut pairs = 0;
    let mut total = 0;
    for w in path.windows(2) {
        let s = Seg::new(w[0], w[1]);
        for &t in other {
            if s.h == t.h && s.f.abs_diff(t.f) <= 8 && s.f != t.f {
                let overlap = min(s.r, t.r) - max(s.l, t.l);
                if overlap > 0 {
                    pairs += 1;
                    total += overlap as u32;
                }
            }
        }
    }
    (pairs, total)
}
fn refine_one(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    id: usize,
    budget: &mut RefineBudget,
    cancel: &impl Fn() -> bool,
) -> bool {
    let e = edges[id];
    if e.source == e.target {
        return false;
    }
    let oldp = &board.routes[id].points;
    let src = board.cards[e.source];
    let dst = board.cards[e.target];
    let mut op = [vec![], vec![]];
    let mut other = vec![];
    for (r, oe) in board.routes.iter().zip(edges) {
        if r.edge == id {
            continue;
        }
        for (j, n) in [e.source, e.target].iter().enumerate() {
            if oe.source == *n {
                op[j].push(r.points[0]);
            }
            if oe.target == *n {
                op[j].push(*r.points.last().unwrap());
            }
        }
        other.extend(r.points.windows(2).map(|p| Seg::new(p[0], p[1])));
    }
    let old = measure(oldp, &other);
    let ps = boundary_ports(src, &op[0], oldp[0], dst, &board.cards, &other);
    let pt = boundary_ports(
        dst,
        &op[1],
        *oldp.last().unwrap(),
        src,
        &board.cards,
        &other,
    );
    let mut rails = Rails {
        probes: &mut budget.probes,
        budget: MAX_REFINE_QUERIES,
        cards: &board.cards,
        e,
        other,
        index: [
            vec![u16::MAX; board.bounds.width as usize + 1],
            vec![u16::MAX; board.bounds.height as usize + 1],
        ],
        lanes: Vec::new(),
    };
    let old_pressure = near_parallel(oldp, &rails.other);
    let mut best = (old, old_pressure);
    let consider = |score: Score,
                    p: &[P],
                    path: &mut Vec<P>,
                    best: &mut (Score, (u32, u32)),
                    other: &[Seg]| {
        if score > best.0 {
            return;
        }
        let pressure = near_parallel(p, other);
        if pressure.0 <= old_pressure.0 && pressure.1 <= old_pressure.1 && (score, pressure) < *best
        {
            *best = (score, pressure);
            path.clear();
            path.extend_from_slice(p);
        }
    };
    let mut path = Vec::new();
    'ports: for &s in &ps {
        if *rails.probes >= MAX_REFINE_QUERIES || cancel() {
            break;
        }
        for &t in &pt {
            if budget.pairs >= MAX_REFINE_PAIRS {
                break 'ports;
            }
            budget.pairs += 1;
            if s.h != t.h {
                let l = (t.axis - s.along) * s.sign;
                let r = (s.axis - t.along) * t.sign;
                if l < 8 || r < 8 || (l + r) as u32 > old.1 {
                    continue;
                }
                let optimistic = Score(0, (l + r) as u32, 1);
                if optimistic > best.0 {
                    continue;
                }
                if let Some(c) = rails.probe(s.h, s.axis, s.along, t.axis)
                    && c <= best.0.0
                    && let Some(d) = rails.probe(t.h, t.axis, t.along, s.axis)
                {
                    let score = Score(c + d, (l + r) as u32, 1);
                    let mid = if s.h {
                        P::new(t.axis, s.axis)
                    } else {
                        P::new(s.axis, t.axis)
                    };
                    consider(
                        score,
                        &[s.p(), mid, t.p()],
                        &mut path,
                        &mut best,
                        &rails.other,
                    );
                }
            } else if s.axis == t.axis {
                let l = (t.along - s.along) * s.sign;
                if s.sign != -t.sign || l < 8 || l as u32 > old.1 || Score(0, l as u32, 0) > best.0
                {
                    continue;
                }
                if let Some(c) = rails.probe(s.h, s.axis, s.along, t.along) {
                    let score = Score(c, l as u32, 0);
                    consider(score, &[s.p(), t.p()], &mut path, &mut best, &rails.other);
                }
            }
        }
    }
    if path.is_empty() || cancel() {
        return false;
    }
    let prior = std::mem::replace(&mut board.routes[id].points, path);
    if !board.validate(board.cards.len(), edges) {
        board.routes[id].points = prior;
        return false;
    }
    true
}

pub(super) fn refine(
    b: &mut BoardLayout,
    edges: &[LayoutEdge],
    cancel: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    if cancel() {
        return Err(LayoutError::Cancelled);
    }
    if !(20..=160).contains(&edges.len())
        || b.cards.len() > 90
        || b.bounds.width > MAX_AXIS
        || b.bounds.height > MAX_AXIS
        || b.routes.iter().map(|r| r.points.len() - 1).sum::<usize>() > MAX_SEGMENTS
    {
        return Ok(());
    }
    let mut order = Vec::new();
    for (i, r) in b.routes.iter().enumerate() {
        let others: Vec<_> = b
            .routes
            .iter()
            .filter(|t| t.edge != i)
            .flat_map(|t| t.points.windows(2).map(|p| Seg::new(p[0], p[1])))
            .collect();
        let q = measure(&r.points, &others);
        if q.0 != 0 || q.2 != 0 {
            order.push((Reverse(q.0), Reverse(q.1), i));
        }
    }
    order.sort_unstable();
    let mut budget = RefineBudget::default();
    for (_, _, i) in order {
        if cancel() {
            return Err(LayoutError::Cancelled);
        }
        if budget.exhausted() {
            break;
        }
        refine_one(b, edges, i, &mut budget, cancel);
    }
    if cancel() {
        return Err(LayoutError::Cancelled);
    }
    Ok(())
}

#[cfg(test)]
mod refine_tests {
    use super::super::Route;
    use super::*;

    #[test]
    fn exact_boundary_port_reaches_narrow_channel_without_grid_dependency() {
        let edges = [LayoutEdge {
            source: 0,
            target: 1,
        }];
        let mut b = BoardLayout {
            bounds: R::new(0, 0, 500, 400),
            cards: vec![
                R::new(100, 300, 208, 60),
                R::new(0, 100, 208, 60),
                R::new(30, 200, 208, 60),
                R::new(246, 200, 208, 60),
            ],
            routes: vec![Route {
                edge: 0,
                points: vec![
                    P::new(308, 320),
                    P::new(464, 320),
                    P::new(464, 130),
                    P::new(208, 130),
                ],
            }],
        };
        assert!(b.validate(4, &edges));
        assert!(
            ports(b.cards[0], &[], b.routes[0].points[0], b.cards[1])
                .iter()
                .all(|p| p.p() != P::new(242, 300))
        );
        assert!(refine_one(
            &mut b,
            &edges,
            0,
            &mut RefineBudget::default(),
            &|| false
        ));
        assert_eq!(
            b.routes[0].points,
            [P::new(242, 300), P::new(242, 152), P::new(208, 152)]
        );
        assert!(b.validate(4, &edges));
    }

    #[test]
    fn nearby_parallel_pressure_measures_only_shared_direction_and_overlap() {
        let line = [P::new(10, 20), P::new(50, 20)];
        let others = [
            Seg::new(P::new(30, 28), P::new(80, 28)),
            Seg::new(P::new(20, 29), P::new(50, 29)),
            Seg::new(P::new(9, 12), P::new(10, 12)),
            Seg::new(P::new(30, 0), P::new(30, 40)),
        ];
        assert_eq!(near_parallel(&line, &others), (1, 20));
    }
}

mod safety;
pub(super) use safety::optimize as safety_optimize;

#[path = "repair/straight_all.rs"]
mod straight_all;
pub(super) use straight_all::improve as straighten_connections;

#[path = "repair/visibility.rs"]
mod visibility;
pub(super) use visibility::partial_path;
pub(super) use visibility::visibility as reroute_crossings;

pub(super) use visibility::without_tail_growth as reroute_without_tail_growth;
