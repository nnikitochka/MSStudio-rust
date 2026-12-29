//! Поиск свободных мест для карточек с небольшим числом связей.
//! Остальные маршруты неподвижны. Сохраняем ход только после проверки
//! реальных пересечений, суммарной длины, длинного хвоста и всей геометрии.
use super::{BoardLayout, LayoutEdge, LayoutError, WorldPoint as P, WorldRect as R};
use std::cmp::{Reverse, max, min};

const MAX_PROPOSALS: usize = 8192;
const MAX_FREE_POSITIONS: usize = 256;
// Верхняя оценка числа сравнений карточек и участков для всех перебираемых путей.
const MAX_PATH_CHECKS: usize = 120_000_000;
// Отдельный ограниченный бюджет для переноса небольших ветвей после перепрокладки.
const MAX_PENDANT_PATH_CHECKS: usize = 36_000_000;
const MAX_PENDANT_POSITIONS: usize = 768;
use super::router::CARD_GAP;
const TRACK_GAP: u32 = 6;
const PORT_GAP: u32 = 8;

#[derive(Clone, Copy, Debug)]
struct Seg {
    v: bool,
    k: i32,
    a: i32,
    b: i32,
}
impl Seg {
    fn new(a: P, b: P) -> Self {
        if a.x == b.x {
            Self {
                v: true,
                k: a.x,
                a: min(a.y, b.y),
                b: max(a.y, b.y),
            }
        } else {
            Self {
                v: false,
                k: a.y,
                a: min(a.x, b.x),
                b: max(a.x, b.x),
            }
        }
    }
    fn blocks(self, r: R, gap: i32) -> bool {
        let (lo, hi, a, b) = if self.v {
            (r.x, r.right(), r.y, r.bottom())
        } else {
            (r.y, r.bottom(), r.x, r.right())
        };
        self.k >= lo - gap && self.k <= hi + gap && self.a <= b + gap && self.b >= a - gap
    }
    fn pair(self, s: Self) -> Option<u32> {
        if self.v == s.v {
            if self.k.abs_diff(s.k) < TRACK_GAP && self.a < s.b + 6 && s.a < self.b + 6 {
                return None;
            }
            return Some(0);
        }
        if self.a <= s.k && s.k <= self.b && s.a <= self.k && self.k <= s.b {
            if min(self.b - s.k, s.k - self.a) <= 3 || min(s.b - self.k, self.k - s.a) <= 3 {
                return None;
            }
            return Some(1);
        }
        Some(0)
    }
    fn crosses(self, s: Self) -> u32 {
        u32::from(self.v != s.v && self.a < s.k && s.k < self.b && s.a < self.k && self.k < s.b)
    }
}
fn segments(p: &[P]) -> impl Iterator<Item = Seg> + '_ {
    p.windows(2).map(|p| Seg::new(p[0], p[1]))
}
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Score {
    cross: u32,
    length: u32,
    bends: usize,
}
impl Score {
    fn add(&mut self, o: Self) {
        self.cross += o.cross;
        self.length += o.length;
        self.bends += o.bends
    }
}
fn oldscore(paths: &[(usize, Vec<P>)], others: &[Seg]) -> Score {
    let mut s = Score::default();
    for (i, (_, p)) in paths.iter().enumerate() {
        s.bends += p.len() - 2;
        for l in segments(p) {
            s.length += (l.b - l.a) as u32;
            s.cross += others.iter().map(|&v| l.crosses(v)).sum::<u32>();
            for (_, q) in &paths[..i] {
                s.cross += segments(q).map(|v| l.crosses(v)).sum::<u32>()
            }
        }
    }
    s
}
fn interval(r: R, dir: usize) -> (i32, i32) {
    if dir < 2 {
        (r.y + 10, r.bottom() - 10)
    } else {
        (r.x + 10, r.right() - 10)
    }
}
fn pt(r: R, d: usize, t: i32) -> P {
    match d {
        0 => P::new(r.x, t),
        1 => P::new(r.right(), t),
        2 => P::new(t, r.y),
        _ => P::new(t, r.bottom()),
    }
}
fn out(p: P, q: P, d: usize) -> bool {
    match d {
        0 => p.x - q.x >= 8,
        1 => q.x - p.x >= 8,
        2 => p.y - q.y >= 8,
        _ => q.y - p.y >= 8,
    }
}
fn allsame(a: &[P], p: P) -> bool {
    a.iter()
        .all(|q| p.x.abs_diff(q.x) + p.y.abs_diff(q.y) >= PORT_GAP)
}
struct Search<'a> {
    cards: &'a [R],
    a: usize,
    b: usize,
    stat: &'a [Seg],
    new: &'a [Seg],
    useda: &'a [P],
    usedb: &'a [P],
}
fn minlen(a: R, b: R) -> u32 {
    let dx = max(a.x - b.right(), b.x - a.right()).max(0);
    let dy = max(a.y - b.bottom(), b.y - a.bottom()).max(0);
    (dx + dy) as u32
}
impl Search<'_> {
    fn find(&self, budget: &mut usize) -> Option<(Score, Vec<P>)> {
        self.find_hint(budget, None)
    }
    fn find_hint(&self, budget: &mut usize, hint: Option<(P, P)>) -> Option<(Score, Vec<P>)> {
        self.find_shape(budget, hint, u32::MAX, 0)
    }
    fn find_shape(
        &self,
        budget: &mut usize,
        hint: Option<(P, P)>,
        limit: u32,
        lead: u32,
    ) -> Option<(Score, Vec<P>)> {
        let r = self.cards[self.a];
        let t = self.cards[self.b];
        let mut best = None;
        let mut propose = |points: &[P], i: usize, j: usize| {
            let n = points.len();
            let (s, e) = (points[0], points[n - 1]);
            if !out(s, points[1], i)
                || !out(e, points[n - 2], j)
                || !allsame(self.useda, s)
                || !allsame(self.usedb, e)
            {
                return;
            }
            let len: u32 = segments(points).map(|s| (s.b - s.a) as u32).sum();
            if len > limit {
                return;
            }
            if n > 2 && lead != 0 && segments(points).any(|s| ((s.b - s.a) as u32) < lead) {
                return;
            }
            let mut sc = Score {
                length: len,
                bends: n - 2,
                ..Default::default()
            };
            if best.as_ref().is_some_and(|(b, _)| sc >= *b) {
                return;
            }
            let charge = (n - 1) * (self.cards.len() + self.stat.len() + self.new.len());
            if *budget < charge {
                *budget = 0;
                return;
            }
            *budget -= charge;
            for (k, l) in segments(points).enumerate() {
                for (idx, &c) in self.cards.iter().enumerate() {
                    if idx == self.a && k == 0 || idx == self.b && k + 2 == n {
                        continue;
                    }
                    if l.blocks(c, 3) {
                        return;
                    }
                }
                for &o in self.stat.iter().chain(self.new) {
                    match l.pair(o) {
                        None => return,
                        Some(v) => sc.cross += v,
                    }
                }
            }
            if best.as_ref().is_none_or(|(b, _)| sc < *b) {
                best = Some((sc, points.to_vec()))
            }
        };
        for i in 0..4 {
            for j in 0..4 {
                let (mut a, mut b) = interval(r, i);
                let (mut c, mut d) = interval(t, j);
                if hint.is_some() {
                    a -= 2;
                    b += 2;
                    c -= 2;
                    d += 2;
                }
                let a0 = hint
                    .map(|h| if i < 2 { h.0.y } else { h.0.x })
                    .unwrap_or((a + b) / 2)
                    .clamp(a, b);
                let b0 = hint
                    .map(|h| if j < 2 { h.1.y } else { h.1.x })
                    .unwrap_or((c + d) / 2)
                    .clamp(c, d);
                if i ^ 1 == j {
                    let lo = max(a, c);
                    let hi = min(b, d);
                    if lo <= hi {
                        let mid = (lo + hi) / 2;
                        let mut candidates = [
                            mid,
                            if hint.is_some() {
                                a0.clamp(lo, hi)
                            } else {
                                mid
                            },
                            if hint.is_some() {
                                b0.clamp(lo, hi)
                            } else {
                                mid
                            },
                            lo,
                            hi,
                            (lo + mid) / 2,
                            (mid + hi) / 2,
                            (mid - 8).max(lo),
                            (mid + 8).min(hi),
                        ];
                        candidates.sort_unstable();
                        for (ii, v) in candidates.iter().copied().enumerate() {
                            if ii > 0 && v == candidates[ii - 1] {
                                continue;
                            }
                            propose(&[pt(r, i, v), pt(t, j, v)], i, j)
                        }
                    }
                }
                if i ^ 1 == j {
                    let p1 = pt(r, i, (a + b) / 2);
                    let p2 = pt(t, j, (c + d) / 2);
                    if out(p1, p2, i) && out(p2, p1, j) {
                        for u in [(a + b) / 2, a, b, a0].into_iter().take(if hint.is_some() {
                            4
                        } else {
                            3
                        }) {
                            for v in [(c + d) / 2, c, d, b0].into_iter().take(if hint.is_some() {
                                4
                            } else {
                                3
                            }) {
                                let p = pt(r, i, u);
                                let q = pt(t, j, v);
                                let (u0, u1) = if i < 2 { (p.x, q.x) } else { (p.y, q.y) };
                                let lo = min(u0, u1) + 8;
                                let hi = max(u0, u1) - 8;
                                if hi < lo {
                                    continue;
                                }
                                for w in [(lo + hi) / 2, lo, hi] {
                                    let (b1, b2) = if i < 2 {
                                        (P::new(w, p.y), P::new(w, q.y))
                                    } else {
                                        (P::new(p.x, w), P::new(q.x, w))
                                    };
                                    if b1 != b2 && b1.x.abs_diff(b2.x) + b1.y.abs_diff(b2.y) >= 8 {
                                        propose(&[p, b1, b2, q], i, j)
                                    }
                                }
                            }
                        }
                    }
                } else if (i < 2) != (j < 2) {
                    let x = if i < 2 {
                        min(max(t.y + t.height / 2, a), b)
                    } else {
                        min(max(t.x + t.width / 2, a), b)
                    };
                    let y = if j < 2 {
                        min(max(r.y + r.height / 2, c), d)
                    } else {
                        min(max(r.x + r.width / 2, c), d)
                    };
                    let us = [x, (a + b) / 2, a, b, a0];
                    let vs = [y, (c + d) / 2, c, d, b0];
                    for (iu, &u) in us.iter().enumerate() {
                        if us[..iu].contains(&u) {
                            continue;
                        }
                        for (iv, &v) in vs.iter().enumerate() {
                            if vs[..iv].contains(&v) {
                                continue;
                            }
                            let p = pt(r, i, u);
                            let q = pt(t, j, v);
                            let bend = if i < 2 {
                                P::new(q.x, p.y)
                            } else {
                                P::new(p.x, q.y)
                            };
                            propose(&[p, bend, q], i, j)
                        }
                    }
                }
            }
        }
        best
    }
}
/// Запрещённые интервалы по X — это положения левого края карточки,
/// при которых она заденет прямоугольник или зафиксированную стрелку.
/// Достаточно проверить свободные промежутки вдоль границ препятствий.
fn pockets(
    pos: &mut Vec<(i32, i32)>,
    id: usize,
    near: &[usize],
    board: &BoardLayout,
    fixed: &[Seg],
) {
    let base = board.cards[id];
    let (w, h) = (base.width, base.height);
    let mut obstacles = vec![];
    for (i, c) in board.cards.iter().enumerate() {
        if i != id {
            obstacles.push((c.x - w - 23, c.right() + 23, c.y - h - 23, c.bottom() + 23))
        }
    }
    for &s in fixed {
        let (l, r, t, b) = if s.v {
            (s.k, s.k, s.a, s.b)
        } else {
            (s.a, s.b, s.k, s.k)
        };
        obstacles.push((l - w - 5, r + 5, t - h - 5, b + 5));
    }
    let (lx, hx, ly, hy) = (
        8,
        board.bounds.width - w - 8,
        8,
        board.bounds.height - h - 8,
    );
    if lx > hx || ly > hy {
        return;
    }
    let mut ys = vec![base.y, ly, hy];
    let mut xs = vec![base.x];
    for &i in near {
        let r = board.cards[i];
        ys.extend([
            r.y - h - 24,
            r.y,
            r.y + (r.height - h) / 2,
            r.bottom() - h,
            r.bottom() + 24,
        ]);
        xs.extend([
            r.x - w - 24,
            r.x,
            r.x + (r.width - w) / 2,
            r.right() - w,
            r.right() + 24,
        ]);
    }
    for &(_, _, t, b) in &obstacles {
        ys.extend([t - 1, b + 1])
    }
    ys.retain(|&y| y >= ly && y <= hy);
    ys.sort_unstable();
    ys.dedup();
    xs.sort_unstable();
    xs.dedup();
    let mut blocks = Vec::with_capacity(obstacles.len());
    for y in ys {
        if pos.len() >= MAX_PROPOSALS {
            break;
        }
        blocks.clear();
        blocks.extend(
            obstacles
                .iter()
                .copied()
                .filter(|&(_, _, t, b)| t <= y && y <= b)
                .map(|(l, r, _, _)| (l, r))
                .filter(|&(l, r)| r >= lx && l <= hx),
        );
        blocks.sort_unstable();
        let mut start = lx;
        let mut add = |l: i32, r: i32| {
            if l > r {
                return;
            }
            for x in [l, (l + r) / 2, r]
                .into_iter()
                .chain(xs.iter().copied().filter(|x| l < *x && *x < r))
            {
                if pos.len() >= MAX_PROPOSALS {
                    return;
                }
                pos.push((x, y))
            }
        };
        for &(l, r) in &blocks {
            if start < l {
                add(start, l - 1)
            }
            start = start.max(r + 1);
            if start > hx {
                break;
            }
        }
        add(start, hx);
    }
}
fn attempt(
    id: usize,
    edges: &[LayoutEdge],
    board: &mut BoardLayout,
    ids: &[usize],
    near: &[usize],
    budget: &mut usize,
    cancel: &impl Fn() -> bool,
) -> bool {
    let base = board.cards[id];
    let old: Vec<_> = ids
        .iter()
        .map(|&i| (i, board.routes[i].points.clone()))
        .collect();
    let mut stat = vec![];
    let mut used = vec![vec![]; board.cards.len()];
    for (i, r) in board.routes.iter().enumerate() {
        if ids.contains(&i) {
            continue;
        }
        stat.extend(segments(&r.points));
        used[edges[i].source].push(r.points[0]);
        used[edges[i].target].push(*r.points.last().unwrap());
    }
    let orig = oldscore(&old, &stat);
    if orig.cross == 0 && orig.length < 128 {
        return false;
    }
    let mut pos = vec![];
    for &nid in near {
        let r = board.cards[nid];
        for gap in [24, 48, 80] {
            for w in [-1, 0, 1] {
                let x = r.x + (r.width - base.width) / 2 + w * (r.width + base.width - 32) / 4;
                let y = r.y + (r.height - base.height) / 2 + w * (r.height + base.height - 32) / 4;
                pos.extend([
                    (x, r.y - gap - base.height),
                    (x, r.bottom() + gap),
                    (r.x - gap - base.width, y),
                    (r.right() + gap, y),
                ]);
            }
        }
    }
    for dx in -4i32..=4 {
        for dy in -4i32..=4 {
            pos.push((base.x + dx * 32, base.y + dy * 24));
        }
    }
    for &nid in near {
        let r = board.cards[nid];
        for gap in [24, 48, 96, 144, 192] {
            for w in -4..=4 {
                let x = r.x + (r.width - base.width) / 2 + w * 64;
                let y = r.y + (r.height - base.height) / 2 + w * 40;
                pos.extend([
                    (x, r.y - gap - base.height),
                    (x, r.bottom() + gap),
                    (r.x - gap - base.width, y),
                    (r.right() + gap, y),
                ]);
            }
        }
    }
    pockets(&mut pos, id, near, board, &stat);
    pos.sort_unstable();
    pos.dedup();
    pos.sort_by_cached_key(|&(x, y)| {
        let r = R::new(x, y, base.width, base.height);
        let cost = near
            .iter()
            .map(|&nb| minlen(r, board.cards[nb]))
            .sum::<u32>();
        (cost, x, y)
    });
    type MovedRoutes = Vec<(usize, Vec<P>)>;
    let mut best: Option<(Score, R, MovedRoutes)> = None;
    let mut work = 0;
    for (x, y) in pos {
        let c = R::new(x, y, base.width, base.height);
        let lb = near.iter().map(|&k| minlen(c, board.cards[k])).sum::<u32>();
        if lb > orig.length
            || best
                .as_ref()
                .is_some_and(|(s, _, _)| s.cross == 0 && lb > s.length)
        {
            break;
        }
        if *budget == 0 || (work % 16 == 0 && cancel()) {
            break;
        }
        if c.x < 8
            || c.y < 8
            || c.right() + 8 > board.bounds.width
            || c.bottom() + 8 > board.bounds.height
        {
            continue;
        }
        if board.cards.iter().enumerate().any(|(i, r)| {
            i != id
                && c.x < r.right() + CARD_GAP
                && c.right() + CARD_GAP > r.x
                && c.y < r.bottom() + CARD_GAP
                && c.bottom() + CARD_GAP > r.y
        }) || stat.iter().any(|s| s.blocks(c, 5))
        {
            continue;
        }
        if work >= MAX_FREE_POSITIONS {
            break;
        }
        board.cards[id] = c;
        let mut chosen = vec![];
        let mut added = vec![];
        let mut ports = vec![];
        let mut other_ports = vec![];
        let mut sc = Score::default();
        work += 1;
        for (&i, &nb) in ids.iter().zip(near) {
            let mut used_target = used[nb].clone();
            used_target.extend(
                other_ports
                    .iter()
                    .filter_map(|&(j, p)| (j == nb).then_some(p)),
            );
            let search = Search {
                cards: &board.cards,
                a: id,
                b: nb,
                stat: &stat,
                new: &added,
                useda: &ports,
                usedb: &used_target,
            };
            if let Some((q, mut p)) = search.find(budget) {
                sc.add(q);
                added.extend(segments(&p));
                ports.push(p[0]);
                other_ports.push((nb, *p.last().unwrap()));
                if edges[i].source != id {
                    p.reverse()
                };
                chosen.push((i, p));
            } else {
                break;
            }
        }
        if chosen.len() == ids.len()
            && sc.cross <= orig.cross
            && sc.length <= orig.length
            && sc < orig
            && best.as_ref().is_none_or(|(q, _, _)| sc < *q)
        {
            best = Some((sc, c, chosen))
        }
    }
    board.cards[id] = base;
    let Some((_, c, chosen)) = best else {
        return false;
    };
    let global_old = super::quality::measure(board.routes.iter());
    board.cards[id] = c;
    for (i, p) in chosen {
        board.routes[i].points = p
    }
    let global = super::quality::measure(board.routes.iter());
    if global.improves(global_old) && board.validate(board.cards.len(), edges) {
        return true;
    }
    board.cards[id] = base;
    for (i, p) in old {
        board.routes[i].points = p
    }
    false
}
pub(super) fn refine(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    cancel: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    if cancel() {
        return Err(LayoutError::Cancelled);
    }
    let n = board.cards.len();
    if !(24..=72).contains(&n)
        || edges.len() > 128
        || board
            .routes
            .iter()
            .map(|r| r.points.len().saturating_sub(1))
            .sum::<usize>()
            > 320
        || super::quality::measure(board.routes.iter()).crossings() < 8
    {
        return Ok(());
    }
    let mut budget = MAX_PATH_CHECKS;
    let mut inc = vec![vec![]; n];
    let mut nb = vec![vec![]; n];
    for (i, e) in edges.iter().enumerate() {
        inc[e.source].push(i);
        inc[e.target].push(i);
        nb[e.source].push(e.target);
        nb[e.target].push(e.source);
    }
    for pass_num in 0..3 {
        let per: Vec<_> = board
            .routes
            .iter()
            .enumerate()
            .map(|(i, r)| {
                segments(&r.points)
                    .map(|s| {
                        board
                            .routes
                            .iter()
                            .enumerate()
                            .filter(|(k, _)| *k != i)
                            .map(|(_, q)| segments(&q.points).map(|p| s.crosses(p)).sum::<u32>())
                            .sum::<u32>()
                    })
                    .sum::<u32>()
            })
            .collect();
        let mut order: Vec<_> = (0..n)
            .filter(|&i| (1..=6).contains(&inc[i].len()) && !nb[i].contains(&i))
            .collect();
        order.sort_by_key(|&i| {
            Reverse(
                inc[i]
                    .iter()
                    .map(|&j| {
                        (if pass_num % 2 == 0 { 240 } else { 0 }) * per[j] as i32
                            + segments(&board.routes[j].points)
                                .map(|l| l.b - l.a)
                                .sum::<i32>()
                    })
                    .sum::<i32>(),
            )
        });
        let mut pass = 0;
        for id in order {
            if cancel() {
                return Err(LayoutError::Cancelled);
            }
            if budget == 0 {
                break;
            }
            pass += usize::from(attempt(
                id,
                edges,
                board,
                &inc[id],
                &nb[id],
                &mut budget,
                cancel,
            ))
        }
        if pass == 0 || budget == 0 {
            break;
        }
    }
    if cancel() {
        Err(LayoutError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relocates_leaf_into_clear_pocket_without_changing_unrelated_card() {
        let edges = [LayoutEdge {
            source: 0,
            target: 1,
        }];
        let mut board = BoardLayout {
            cards: vec![
                R::new(700, 300, 208, 60),
                R::new(100, 300, 208, 60),
                R::new(300, 520, 208, 60),
            ],
            routes: vec![super::super::Route {
                edge: 0,
                points: vec![P::new(700, 330), P::new(308, 330)],
            }],
            bounds: R::new(0, 0, 1100, 680),
        };
        assert!(board.validate(3, &edges));
        let unmoved = board.cards[1..].to_vec();
        let mut budget = MAX_PATH_CHECKS;
        assert!(attempt(
            0,
            &edges,
            &mut board,
            &[0],
            &[1],
            &mut budget,
            &|| false
        ));
        assert_eq!(board.cards[1..], unmoved);
        assert!(board.validate(3, &edges));
        assert_eq!(board.routes[0].points.len(), 2);
        assert_eq!(
            segments(&board.routes[0].points)
                .map(|s| s.b - s.a)
                .sum::<i32>(),
            CARD_GAP
        );
    }
    #[test]
    fn cancellation_is_reported_before_any_search() {
        let mut board = BoardLayout {
            cards: vec![],
            routes: vec![],
            bounds: R::default(),
        };
        assert_eq!(
            refine(&mut board, &[], &|| true),
            Err(LayoutError::Cancelled)
        );
    }
    #[test]
    fn same_track_and_nearby_bends_do_not_count_as_free_crossing() {
        let a = Seg::new(P::new(0, 10), P::new(80, 10));
        assert_eq!(a.pair(Seg::new(P::new(0, 12), P::new(70, 12))), None);
        assert_eq!(a.pair(Seg::new(P::new(3, 0), P::new(3, 60))), None);
        assert_eq!(a.pair(Seg::new(P::new(40, 0), P::new(40, 60))), Some(1));
    }
}

// Лист не удерживает своего единственного соседа на старом месте: рассматриваем
// их как фрагмент с общими внешними связями. Длины между несвязанными карточками
// не входят в оценку.
fn vacant(c: R, cards: &[R], i: usize, fixed: impl Iterator<Item = Seg>, bounds: R) -> bool {
    c.x >= 8
        && c.y >= 8
        && c.right() + 8 <= bounds.width
        && c.bottom() + 8 <= bounds.height
        && !cards.iter().enumerate().any(|(j, r)| {
            j != i
                && c.x < r.right() + CARD_GAP
                && c.right() + CARD_GAP > r.x
                && c.y < r.bottom() + CARD_GAP
                && c.bottom() + CARD_GAP > r.y
        })
        && !fixed.into_iter().any(|s| s.blocks(c, 5))
}
fn adjacent(c: R, base: R) -> Vec<R> {
    let mut rs = Vec::new();
    for w in -4..=4 {
        let x = c.x + (c.width - base.width) / 2 + w * (c.width + base.width - 32) / 8;
        let y = c.y + (c.height - base.height) / 2 + w * (c.height + base.height - 32) / 8;
        rs.extend([
            R::new(x, c.y - CARD_GAP - base.height, base.width, base.height),
            R::new(x, c.bottom() + CARD_GAP, base.width, base.height),
            R::new(c.x - CARD_GAP - base.width, y, base.width, base.height),
            R::new(c.right() + CARD_GAP, y, base.width, base.height),
        ]);
    }
    rs.sort_by_key(|r| (r.x.abs_diff(base.x) + r.y.abs_diff(base.y), r.x, r.y));
    rs.dedup();
    rs
}
fn oldhint(p: &[P], forward: bool) -> (P, P) {
    if forward {
        (p[0], *p.last().unwrap())
    } else {
        (*p.last().unwrap(), p[0])
    }
}
struct Pendant<'a> {
    id: usize,
    leaf: usize,
    ids: &'a [usize],
    near: &'a [usize],
    leafedge: usize,
}
fn pendant_attempt(
    m: Pendant<'_>,
    edges: &[LayoutEdge],
    board: &mut BoardLayout,
    budget: &mut usize,
    cancel: &impl Fn() -> bool,
) -> bool {
    let Pendant {
        id,
        leaf,
        ids,
        near,
        leafedge,
    } = m;
    let base = board.cards[id];
    let oldleaf = board.cards[leaf];
    let old: Vec<_> = ids
        .iter()
        .chain(std::iter::once(&leafedge))
        .map(|&i| (i, board.routes[i].points.clone()))
        .collect();
    let mut stat = vec![];
    let mut used = vec![vec![]; board.cards.len()];
    for (i, r) in board.routes.iter().enumerate() {
        if ids.contains(&i) || i == leafedge {
            continue;
        }
        stat.extend(segments(&r.points));
        used[edges[i].source].push(r.points[0]);
        used[edges[i].target].push(*r.points.last().unwrap());
    }
    let orig = oldscore(&old, &stat);
    let origgap = ids
        .iter()
        .chain(std::iter::once(&leafedge))
        .map(|&i| minlen(board.cards[edges[i].source], board.cards[edges[i].target]))
        .sum::<u32>();
    if origgap <= CARD_GAP as u32 * (ids.len() + 1) as u32 {
        return false;
    }
    // Временно убираем лист вместе с его единственной стрелкой из поиска препятствий.
    // Состояние карты восстанавливается до принятия кандидата; отмена не публикует его.
    let dummy = R::new(-10000, -10000, 1, 1);
    board.cards[leaf] = dummy;
    let mut pos = adjacent(base, base)
        .into_iter()
        .map(|r| (r.x, r.y))
        .collect::<Vec<_>>();
    for &nid in near {
        let r = board.cards[nid];
        for gap in [CARD_GAP, 48, 80, 120, 160] {
            for w in -4..=4 {
                let x = r.x + (r.width - base.width) / 2 + w * (r.width + base.width - 32) / 8;
                let y = r.y + (r.height - base.height) / 2 + w * (r.height + base.height - 32) / 8;
                pos.extend([
                    (x, r.y - gap - base.height),
                    (x, r.bottom() + gap),
                    (r.x - gap - base.width, y),
                    (r.right() + gap, y),
                ]);
            }
        }
    }
    for dx in -18..=18 {
        for dy in -12..=12 {
            pos.push((base.x + dx * 16, base.y + dy * 12));
        }
    }
    pockets(&mut pos, id, near, board, &stat);
    pos.sort_unstable();
    pos.dedup();
    pos.sort_by_cached_key(|&(x, y)| {
        let r = R::new(x, y, base.width, base.height);
        let ls = near.iter().map(|&nb| minlen(r, board.cards[nb]));
        (ls.clone().sum::<u32>(), ls.max().unwrap_or(0), x, y)
    });
    let base_global = super::quality::measure(board.routes.iter());
    type PendantCandidate = ((u32, u32, Score), R, R, Vec<(usize, Vec<P>)>);
    let mut best: Option<PendantCandidate> = None;
    let mut work = 0;
    for (x, y) in pos {
        if *budget == 0 || (work % 16 == 0 && cancel()) {
            break;
        }
        let c = R::new(x, y, base.width, base.height);
        let lb = CARD_GAP as u32
            + near
                .iter()
                .map(|&nb| minlen(c, board.cards[nb]))
                .sum::<u32>();
        if lb >= orig.length || lb > origgap {
            break;
        }
        if !vacant(c, &board.cards, id, stat.iter().copied(), board.bounds) {
            continue;
        }
        if work >= MAX_PENDANT_POSITIONS {
            break;
        }
        work += 1;
        board.cards[id] = c;
        let mut chosen = vec![];
        let mut added = vec![];
        let mut ports = vec![];
        let mut other_ports = vec![];
        let mut sc = Score::default();
        for (&i, &nb) in ids.iter().zip(near) {
            let mut used_target = used[nb].clone();
            used_target.extend(
                other_ports
                    .iter()
                    .filter_map(|&(j, p)| (j == nb).then_some(p)),
            );
            let search = Search {
                cards: &board.cards,
                a: id,
                b: nb,
                stat: &stat,
                new: &added,
                useda: &ports,
                usedb: &used_target,
            };
            if let Some((q, mut p)) = search.find_hint(
                budget,
                Some(oldhint(&board.routes[i].points, edges[i].source == id)),
            ) {
                sc.add(q);
                added.extend(segments(&p));
                ports.push(p[0]);
                other_ports.push((nb, *p.last().unwrap()));
                if edges[i].source != id {
                    p.reverse()
                };
                chosen.push((i, p));
            } else {
                break;
            }
        }
        if chosen.len() != ids.len()
            || sc.cross > orig.cross
            || sc.length + CARD_GAP as u32 >= orig.length
        {
            continue;
        }
        for lr in adjacent(c, oldleaf) {
            if !vacant(
                lr,
                &board.cards,
                leaf,
                stat.iter().chain(added.iter()).copied(),
                board.bounds,
            ) {
                continue;
            }
            board.cards[leaf] = lr;
            let search = Search {
                cards: &board.cards,
                a: id,
                b: leaf,
                stat: &stat,
                new: &added,
                useda: &ports,
                usedb: &[],
            };
            if let Some((q, mut p)) = search.find(budget) {
                let mut s = sc;
                s.add(q);
                let gap = ids
                    .iter()
                    .chain(std::iter::once(&leafedge))
                    .map(|&i| minlen(board.cards[edges[i].source], board.cards[edges[i].target]))
                    .sum::<u32>();
                // Среди допустимых улучшений отдаём приоритет близости реально связанных карточек.
                let k = (s.cross, gap, s);
                if s.cross <= orig.cross
                    && s.length < orig.length
                    && gap < origgap
                    && best.as_ref().is_none_or(|(q, ..)| k < *q)
                {
                    if edges[leafedge].source != id {
                        p.reverse()
                    }
                    let mut complete = chosen.clone();
                    complete.push((leafedge, p));
                    // Проверяем все метрики до выбора кандидата, чтобы не выбросить второй допустимый вариант.
                    for (i, p) in &complete {
                        board.routes[*i].points = p.clone();
                    }
                    if super::quality::measure(board.routes.iter()).improves_ref(&base_global)
                        && board.validate(board.cards.len(), edges)
                    {
                        best = Some((k, c, lr, complete));
                    }
                    for (i, p) in &old {
                        board.routes[*i].points = p.clone();
                    }
                }
                board.cards[leaf] = dummy;
                if q.cross == 0 && q.length == CARD_GAP as u32 {
                    break;
                }
            } else {
                board.cards[leaf] = dummy;
            }
        }
    }
    board.cards[id] = base;
    board.cards[leaf] = oldleaf;
    if let Some((_, c, lr, paths)) = best {
        board.cards[id] = c;
        board.cards[leaf] = lr;
        for (i, p) in paths {
            board.routes[i].points = p
        }
        true
    } else {
        false
    }
}
pub(super) fn pendants(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    cancel: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    if cancel() {
        return Err(LayoutError::Cancelled);
    }
    let n = board.cards.len();
    if !(24..=72).contains(&n)
        || edges.len() > 128
        || board
            .routes
            .iter()
            .map(|r| r.points.len().saturating_sub(1))
            .sum::<usize>()
            > 320
        || super::quality::measure(board.routes.iter()).crossings() < 8
    {
        return Ok(());
    }
    let mut inc = vec![vec![]; n];
    let mut nb = vec![vec![]; n];
    for (i, e) in edges.iter().enumerate() {
        inc[e.source].push(i);
        inc[e.target].push(i);
        nb[e.source].push(e.target);
        nb[e.target].push(e.source);
    }
    let mut budget = MAX_PENDANT_PATH_CHECKS;
    let mut order: Vec<_> = (0..n)
        .filter(|&i| {
            (2..=6).contains(&inc[i].len())
                && !nb[i].contains(&i)
                && nb[i].iter().any(|&j| inc[j].len() == 1)
        })
        .collect();
    order.sort_by_key(|&i| {
        Reverse(
            inc[i]
                .iter()
                .map(|&j| {
                    segments(&board.routes[j].points)
                        .map(|s| s.b - s.a)
                        .sum::<i32>()
                })
                .sum::<i32>(),
        )
    });
    for i in order {
        if cancel() {
            return Err(LayoutError::Cancelled);
        }
        if budget == 0 {
            break;
        }
        if let Some(k) = nb[i].iter().position(|&j| inc[j].len() == 1) {
            let l = nb[i][k];
            let e = inc[i][k];
            let (ids, near): (Vec<_>, Vec<_>) = inc[i]
                .iter()
                .copied()
                .zip(nb[i].iter().copied())
                .filter(|&(e2, _)| e2 != e)
                .unzip();
            pendant_attempt(
                Pendant {
                    id: i,
                    leaf: l,
                    ids: &ids,
                    near: &near,
                    leafedge: e,
                },
                edges,
                board,
                &mut budget,
                cancel,
            );
        }
    }
    if cancel() {
        Err(LayoutError::Cancelled)
    } else {
        Ok(())
    }
}
#[cfg(test)]
mod pendant_tests {
    use super::*;
    #[test]
    fn pendant_does_not_anchor_its_only_neighbour() {
        let edges = [
            LayoutEdge {
                source: 0,
                target: 1,
            },
            LayoutEdge {
                source: 0,
                target: 2,
            },
            LayoutEdge {
                source: 0,
                target: 3,
            },
            LayoutEdge {
                source: 5,
                target: 6,
            },
        ];
        let mut board = BoardLayout {
            cards: vec![
                R::new(344, 390, 208, 60),
                R::new(168, 306, 208, 60),
                R::new(864, 434, 208, 60),
                R::new(312, 978, 208, 60),
                R::new(360, 508, 208, 60),
                R::new(24, 1200, 208, 60),
                R::new(862, 1200, 208, 60),
            ],
            routes: vec![
                super::super::Route {
                    edge: 0,
                    points: vec![P::new(354, 390), P::new(354, 366)],
                },
                super::super::Route {
                    edge: 1,
                    points: vec![P::new(552, 442), P::new(864, 442)],
                },
                super::super::Route {
                    edge: 2,
                    points: vec![P::new(354, 450), P::new(354, 978)],
                },
                super::super::Route {
                    edge: 3,
                    points: vec![P::new(232, 1230), P::new(862, 1230)],
                },
            ],
            bounds: R::new(0, 0, 1200, 1300),
        };
        assert!(board.validate(7, &edges));
        let initial = super::super::quality::measure(board.routes.iter());
        let orig = board.cards[2..].to_vec();
        let mut budget = MAX_PENDANT_PATH_CHECKS;
        assert!(pendant_attempt(
            Pendant {
                id: 0,
                leaf: 1,
                ids: &[1, 2],
                near: &[2, 3],
                leafedge: 0
            },
            &edges,
            &mut board,
            &mut budget,
            &|| false
        ));
        assert_eq!(board.cards[2..], orig);
        assert!(board.validate(7, &edges));
        assert!(super::super::quality::measure(board.routes.iter()).improves(initial));
        let len = segments(&board.routes[1].points)
            .map(|s| s.b - s.a)
            .sum::<i32>();
        assert!(len < 312);
        assert!(minlen(board.cards[0], board.cards[2]) < 312);
        assert_eq!(minlen(board.cards[0], board.cards[1]), CARD_GAP as u32);
    }
}

mod outlier;
pub(super) fn restore_short_neighbours(
    board: &BoardLayout,
    reference: &BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<Option<BoardLayout>, LayoutError> {
    outlier::candidate(board, reference, edges, cancelled)
}
mod align;
pub(super) fn align(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    cancel: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    align::align(board, edges, cancel)
}

pub(super) fn align_does_not_add_short_legs(new: &BoardLayout, old: &BoardLayout) -> bool {
    align::not_more_micro(new, old)
}
