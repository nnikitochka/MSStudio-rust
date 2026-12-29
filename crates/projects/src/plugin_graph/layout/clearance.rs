//! Единая оценка визуального просвета. Координаты не зависят от масштаба камеры.
use super::{BoardLayout, LayoutEdge, WorldPoint as P, WorldRect as R};
use std::cmp::{max, min};

const WHITESPACE: i32 = super::WIRE_CLEARANCE;
/// Треугольник наконечника: 7 в длину, 2.8 в полуширину (2/5 от длины).
/// Защитная зона учитывает ещё толщину выбранной стрелки и сглаживание.
const TIP_LENGTH: i32 = super::ARROW_TIP_LENGTH;
const HEAD_SIDE: i32 = 5;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Default)]
pub(super) struct Deficit {
    critical: u32,
    penalty: u64,
    pub(super) count: u32,
}
impl Deficit {
    fn add(&mut self, dist: i32) {
        if dist < WHITESPACE {
            self.count += 1;
            self.critical += u32::from(dist < 8);
            self.penalty += (WHITESPACE - dist).pow(2) as u64;
        }
    }
    fn no_worse(self, old: Self) -> bool {
        self.critical <= old.critical && self.penalty <= old.penalty && self.count <= old.count
    }
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct Whitespace {
    /// Попадание чужой осевой линии в рисуемый конечный наконечник.
    pub(super) body: u32,
    /// Запас для возможного встречного наконечника на исходящем порте.
    pub(super) source_body: u32,
    pub(super) protected: u32,
    pub(super) source_protected: u32,
    heads: Deficit,
    cards: Deficit,
    lanes: Deficit,
    lane_overlap: u64,
    lane_weight: u64,
    opposed: Deficit,
}
impl Whitespace {
    pub(super) fn opposed_rank(&self) -> (u32, u64, u32) {
        (
            self.opposed.critical,
            self.opposed.penalty,
            self.opposed.count,
        )
    }

    pub(super) fn critical_lanes(&self) -> u32 {
        self.lanes.critical
    }

    /// Перепланировка обязана сохранить физические просветы, а не только уменьшить
    /// среднюю длину. Допускаем небольшой рост неоднозначных противоположных
    /// портов только при устранении нескольких реальных пересечений.
    pub(super) fn safe_relayout(&self, old: Self, saved: u32) -> bool {
        self.body == 0
            && self.source_body == 0
            && self.protected <= old.protected
            && self.source_protected <= old.source_protected
            && self.cards.no_worse(old.cards)
            && self.lanes.no_worse(old.lanes)
            && self.lane_overlap <= old.lane_overlap
            && self.lane_weight <= old.lane_weight
            && self.opposed.count <= old.opposed.count + saved.div_ceil(4)
            && self.opposed.critical <= old.opposed.critical
            && self.opposed.penalty <= old.opposed.penalty
    }

    pub(super) fn no_worse(self, old: Self) -> bool {
        self.body <= old.body
            && self.source_body <= old.source_body
            && self.protected <= old.protected
            && self.source_protected <= old.source_protected
            && self.heads.no_worse(old.heads)
            && self.cards.no_worse(old.cards)
            && self.lanes.no_worse(old.lanes)
            && self.lane_overlap <= old.lane_overlap
            && self.lane_weight <= old.lane_weight
            && self.opposed.no_worse(old.opposed)
    }
    pub(super) fn improves(self, old: Self) -> bool {
        self != old && self.no_worse(old)
    }
}
#[derive(Clone, Copy)]
struct Flat {
    h: bool,
    k: i32,
    l: i32,
    r: i32,
    edge: usize,
}
impl Flat {
    fn new(a: P, b: P, edge: usize) -> Self {
        let h = a.y == b.y;
        let (k, l, r) = if h {
            (a.y, min(a.x, b.x), max(a.x, b.x))
        } else {
            (a.x, min(a.y, b.y), max(a.y, b.y))
        };
        Self { h, k, l, r, edge }
    }
    fn card(self, c: R) -> i32 {
        let (lo, hi, a, b) = if self.h {
            (c.y, c.bottom(), c.x, c.right())
        } else {
            (c.x, c.right(), c.y, c.bottom())
        };
        max(
            max(lo - self.k, self.k - hi).max(0),
            max(a - self.r, self.l - b).max(0),
        )
    }
    fn crosses(self, s: Self) -> bool {
        self.h != s.h && self.l < s.k && s.k < self.r && s.l < self.k && self.k < s.r
    }
    fn parallel(self, t: Self) -> Option<(i32, i32)> {
        if self.h != t.h {
            return None;
        }
        let overlap = min(self.r, t.r) - max(self.l, t.l);
        (overlap > 0).then_some(((self.k - t.k).abs(), overlap))
    }
}
#[derive(Clone, Copy)]
struct Head {
    tip: P,
    sign: i32,
    end: Flat,
    node: usize,
    source: bool,
}
impl Head {
    fn new(tip: P, prev: P, edge: usize, node: usize, source: bool) -> Self {
        let end = Flat::new(tip, prev, edge);
        let sign = if end.h {
            (prev.x - tip.x).signum()
        } else {
            (prev.y - tip.y).signum()
        };
        Self {
            tip,
            sign,
            end,
            node,
            source,
        }
    }
    fn inspect(self, s: Flat, w: &mut Whitespace) -> Option<i32> {
        if self.end.edge == s.edge {
            return None;
        }
        let (a, b, l, h, k, t) = if self.end.h {
            let (a, b) = if s.h { (s.l, s.r) } else { (s.k, s.k) };
            let (l, h) = if s.h { (s.k, s.k) } else { (s.l, s.r) };
            (a, b, l, h, self.tip.x, self.tip.y)
        } else {
            let (a, b) = if s.h { (s.k, s.k) } else { (s.l, s.r) };
            let (l, h) = if s.h { (s.l, s.r) } else { (s.k, s.k) };
            (a, b, l, h, self.tip.y, self.tip.x)
        };
        let (a, b) = ((a - k) * self.sign, (b - k) * self.sign);
        let (tlo, thi) = (min(a, b), max(a, b));
        let q = max(l - t, t - h).max(0);
        let protected = tlo < WHITESPACE && thi >= -1 && q <= HEAD_SIDE;
        let body = thi >= 0 && tlo <= TIP_LENGTH && 5 * q <= 2 * min(thi, TIP_LENGTH);
        if self.source {
            w.source_protected += u32::from(protected);
            w.source_body += u32::from(body);
        } else {
            w.protected += u32::from(protected);
            w.body += u32::from(body);
        }
        let cross = self.end.crosses(s);
        if cross {
            w.heads.add(tlo.abs());
        }
        if cross || protected {
            Some(tlo.max(q).max(0))
        } else {
            None
        }
    }
}
#[derive(Clone, Copy)]
struct Port {
    node: usize,
    side: u8,
    axis: i32,
    edge: usize,
}
impl Port {
    fn new(node: usize, p: P, edge: usize, c: R) -> Self {
        let (side, axis) = if p.x == c.x {
            (0, p.y)
        } else if p.x == c.right() {
            (1, p.y)
        } else if p.y == c.y {
            (2, p.x)
        } else {
            (3, p.x)
        };
        Self {
            node,
            side,
            axis,
            edge,
        }
    }
    fn opposed(self, b: Self, w: &mut Whitespace) {
        if self.node == b.node && self.edge != b.edge && self.side ^ 1 == b.side {
            w.opposed.add((self.axis - b.axis).abs());
        }
    }
}
fn terminals(cards: &[R], e: LayoutEdge, p: &[P], i: usize) -> ([Head; 2], [Port; 2]) {
    let n = p.len();
    (
        [
            Head::new(p[n - 1], p[n - 2], i, e.target, false),
            Head::new(p[0], p[1], i, e.source, true),
        ],
        [
            Port::new(e.source, p[0], i, cards[e.source]),
            Port::new(e.target, p[n - 1], i, cards[e.target]),
        ],
    )
}
fn card_gap(ss: &[Flat], e: LayoutEdge, k: usize, c: R) -> i32 {
    ss.iter()
        .enumerate()
        .filter(|(j, _)| !(k == e.source && *j == 0 || k == e.target && *j + 1 == ss.len()))
        .map(|(_, s)| s.card(c))
        .min()
        .unwrap_or(WHITESPACE)
}
fn add_lane(w: &mut Whitespace, d: i32, overlap: i32) {
    w.lanes.add(d);
    if d < WHITESPACE {
        w.lane_overlap += overlap as u64;
        w.lane_weight += (WHITESPACE - d) as u64 * overlap as u64;
    }
}
/// Счётчик всей доски и нагрузка на каждую карточку для выбора локальных сдвигов.
pub(super) fn measure(b: &BoardLayout, e: &[LayoutEdge]) -> (Whitespace, Vec<Deficit>) {
    let mut w = Whitespace::default();
    let mut pressure = vec![Deficit::default(); b.cards.len()];
    let mut ss = Vec::new();
    let mut hh = Vec::new();
    let mut pp = Vec::new();
    for r in &b.routes {
        let i = r.edge;
        let seg: Vec<_> = r
            .points
            .windows(2)
            .map(|p| Flat::new(p[0], p[1], i))
            .collect();
        for (k, &c) in b.cards.iter().enumerate() {
            let d = card_gap(&seg, e[i], k, c);
            w.cards.add(d);
            pressure[k].add(d);
        }
        let (h, p) = terminals(&b.cards, e[i], &r.points, i);
        hh.extend(h);
        pp.extend(p);
        ss.extend(seg);
    }
    for (i, s) in ss.iter().enumerate() {
        for &t in &ss[..i] {
            if let Some((d, overlap)) = s.parallel(t) {
                add_lane(&mut w, d, overlap);
                for edge in [e[s.edge], e[t.edge]] {
                    pressure[edge.source].add(d);
                    pressure[edge.target].add(d);
                }
            }
        }
    }
    for h in hh {
        for &s in &ss {
            if let Some(d) = h.inspect(s, &mut w) {
                pressure[h.node].add(d);
                pressure[e[s.edge].source].add(d);
                pressure[e[s.edge].target].add(d);
            }
        }
    }
    for (i, p) in pp.iter().enumerate() {
        for &q in &pp[..i] {
            p.opposed(q, &mut w);
        }
    }
    (w, pressure)
}
/// Счётчик по всей карте не отличает устранённое попадание от нового на другой стрелке.
/// Сохраняем пары владельцев и сторону: начальный порт может быть встречным наконечником.
/// Порядок обхода фиксирован, а список нужен лишь при ненулевом числе попаданий.
pub(super) fn touched_heads(
    board: &BoardLayout,
    edges: &[LayoutEdge],
) -> Vec<(usize, bool, usize)> {
    let segments: Vec<_> = board
        .routes
        .iter()
        .flat_map(|r| r.points.windows(2).map(|p| Flat::new(p[0], p[1], r.edge)))
        .collect();
    let mut touched = Vec::new();
    for r in &board.routes {
        let (heads, _) = terminals(&board.cards, edges[r.edge], &r.points, r.edge);
        for head in heads {
            for s in &segments {
                let mut w = Whitespace::default();
                head.inspect(*s, &mut w);
                if w.body != 0 || w.source_body != 0 {
                    touched.push((r.edge, head.source, s.edge))
                }
            }
        }
    }
    touched.sort_unstable();
    touched.dedup();
    touched
}
/// Карточки, перемещение которых может устранить реальное попадание в наконечник.
pub(super) fn body_pressure(b: &BoardLayout, e: &[LayoutEdge]) -> Vec<u32> {
    let mut hot = vec![0; b.cards.len()];
    let segments: Vec<_> = b
        .routes
        .iter()
        .flat_map(|r| r.points.windows(2).map(|p| Flat::new(p[0], p[1], r.edge)))
        .collect();
    for r in &b.routes {
        let i = r.edge;
        let n = r.points.len();
        let h = Head::new(r.points[n - 1], r.points[n - 2], i, e[i].target, false);
        for &s in &segments {
            let mut w = Whitespace::default();
            h.inspect(s, &mut w);
            if w.body != 0 {
                hot[h.node] += 2;
                hot[e[s.edge].source] += 1;
                hot[e[s.edge].target] += 1;
            }
        }
    }
    hot
}

/// Точная часть глобальной оценки, изменяемая заменой одного маршрута.
pub(super) struct Local<'a> {
    cards: &'a [R],
    edge: LayoutEdge,
    index: usize,
    segments: Vec<Flat>,
    heads: Vec<Head>,
    ports: Vec<Port>,
}
impl<'a> Local<'a> {
    pub(super) fn new(b: &'a BoardLayout, e: &[LayoutEdge], id: usize) -> Self {
        let mut s = Self {
            cards: &b.cards,
            edge: e[id],
            index: id,
            segments: Vec::new(),
            heads: Vec::new(),
            ports: Vec::new(),
        };
        for r in &b.routes {
            if r.edge == id {
                continue;
            }
            let (h, p) = terminals(&b.cards, e[r.edge], &r.points, r.edge);
            s.heads.extend(h);
            s.ports.extend(p);
            s.segments
                .extend(r.points.windows(2).map(|p| Flat::new(p[0], p[1], r.edge)));
        }
        s
    }
    pub(super) fn score(&self, p: &[P]) -> Whitespace {
        let mut w = Whitespace::default();
        let seg: Vec<_> = p
            .windows(2)
            .map(|p| Flat::new(p[0], p[1], self.index))
            .collect();
        let (h, ports) = terminals(self.cards, self.edge, p, self.index);
        for (k, &c) in self.cards.iter().enumerate() {
            w.cards.add(card_gap(&seg, self.edge, k, c));
        }
        for (i, s) in seg.iter().enumerate() {
            for &t in self.segments.iter().chain(&seg[..i]) {
                if let Some((d, overlap)) = s.parallel(t) {
                    add_lane(&mut w, d, overlap);
                }
            }
            for &head in &self.heads {
                head.inspect(*s, &mut w);
            }
        }
        for head in h {
            for &s in &self.segments {
                head.inspect(s, &mut w);
            }
        }
        for p in ports {
            for &q in &self.ports {
                p.opposed(q, &mut w);
            }
        }
        w
    }
}

#[cfg(test)]
mod tests {
    use super::super::Route;
    use super::*;

    #[test]
    fn actual_tip_and_reserve_have_distinct_geometric_extents() {
        let h = Head::new(P::new(100, 50), P::new(80, 50), 0, 1, false);
        for (x, body, reserve) in [(96, 1, 1), (93, 1, 1), (92, 0, 1), (89, 0, 1), (88, 0, 0)] {
            let s = Flat::new(P::new(x, 20), P::new(x, 90), 1);
            let mut w = Whitespace::default();
            h.inspect(s, &mut w);
            assert_eq!((w.body, w.protected), (body, reserve));
        }
    }

    #[test]
    fn local_measure_is_exact_delta_of_the_global_measure() {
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
        assert!(b.validate(4, &edges));
        let before = measure(&b, &edges).0;
        let local = Local::new(&b, &edges, 1);
        let old = local.score(&b.routes[1].points);
        let shifted = vec![P::new(386, 60), P::new(386, 200)];
        let new = local.score(&shifted);
        drop(local);
        b.routes[1].points = shifted;
        assert!(b.validate(4, &edges));
        let after = measure(&b, &edges).0;
        assert!(after.improves(before) && new.improves(old));
        assert_eq!((before.body, after.body), (1, 0));
        fn values(w: Whitespace) -> [i64; 20] {
            [
                w.body as i64,
                w.source_body as i64,
                w.protected as i64,
                w.source_protected as i64,
                w.heads.critical as i64,
                w.heads.penalty as i64,
                w.heads.count as i64,
                w.cards.critical as i64,
                w.cards.penalty as i64,
                w.cards.count as i64,
                w.lanes.critical as i64,
                w.lanes.penalty as i64,
                w.lanes.count as i64,
                w.lane_overlap as i64,
                w.lane_weight as i64,
                w.opposed.critical as i64,
                w.opposed.penalty as i64,
                w.opposed.count as i64,
                0,
                0,
            ]
        }
        let delta = |a: Whitespace, b: Whitespace| {
            let a = values(a);
            let b = values(b);
            std::array::from_fn::<_, 20, _>(|i| a[i] - b[i])
        };
        assert_eq!(delta(before, after), delta(old, new));
    }
}
