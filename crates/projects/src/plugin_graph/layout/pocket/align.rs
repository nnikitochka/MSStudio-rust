//! Выравнивание связанных карточек и освобождение короткого коннектора.
use super::super::{clearance, elastic, quality};
use super::{
    BoardLayout, CARD_GAP, LayoutEdge, LayoutError, P, R, Score, Search, allsame, minlen, oldhint,
    oldscore, out, segments, vacant,
};
use std::cmp::Reverse;
/// Наконечник длиной 7 и не менее 7 единиц прямой линии до поворота.
const LEAD: u32 = (super::super::ARROW_TIP_LENGTH * 2) as u32;
const MAX_MOVED_CARDS: usize = 3;
const MAX_PLANS: usize = 192;
const MAX_BRANCHES: usize = 24;
const MAX_PUSH: u32 = 48;
const MAX_PATH_CHECKS: usize = 120_000_000;
const MAX_INCIDENT: usize = 12;
const MAX_HOT_EDGES: usize = 24;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Default)]
struct Micro {
    tips: u32,
    tip_def: u32,
    starts: u32,
    start_def: u32,
    inside: u32,
    inside_def: u32,
    bends: usize,
}
impl Micro {
    fn add(&mut self, p: &[P]) {
        if p.len() <= 2 {
            return;
        }
        self.bends += p.len() - 2;
        let length = |p: &[P]| p[0].x.abs_diff(p[1].x) + p[0].y.abs_diff(p[1].y);
        let n = p.len();
        let last = LEAD.saturating_sub(length(&p[n - 2..]));
        let first = LEAD.saturating_sub(length(&p[..2]));
        self.tips += u32::from(last > 0);
        self.tip_def += last;
        self.starts += u32::from(first > 0);
        self.start_def += first;
        for x in p[1..n - 1].windows(2) {
            let v = LEAD.saturating_sub(length(x));
            self.inside += u32::from(v > 0);
            self.inside_def += v;
        }
    }
    fn no_worse(self, old: Self) -> bool {
        self.tips <= old.tips
            && self.tip_def <= old.tip_def
            && self.starts <= old.starts
            && self.start_def <= old.start_def
            && self.inside <= old.inside
            && self.inside_def <= old.inside_def
            && self.bends <= old.bends
    }
}
fn micro(board: &BoardLayout) -> Micro {
    let mut m = Micro::default();
    for r in &board.routes {
        m.add(&r.points)
    }
    m
}
pub(super) fn not_more_micro(new: &BoardLayout, old: &BoardLayout) -> bool {
    micro(new).no_worse(micro(old))
}
fn gap_sum(board: &BoardLayout, edges: &[LayoutEdge]) -> u32 {
    edges
        .iter()
        .map(|e| minlen(board.cards[e.source], board.cards[e.target]))
        .sum()
}
fn collide(a: R, b: R) -> bool {
    a.x < b.right() + CARD_GAP
        && b.x < a.right() + CARD_GAP
        && a.y < b.bottom() + CARD_GAP
        && b.y < a.bottom() + CARD_GAP
}
#[derive(Clone, Debug)]
struct AlignPlan {
    cards: Vec<(usize, R)>,
    gap: u32,
    movement: u32,
}
/// Двигаем только карточки, которые действительно мешают разместить
/// связанную пару. Допускаются до двух малых компенсирующих сдвигов.
fn push_blockers(
    cs: Vec<(usize, R)>,
    target: usize,
    inc: &[Vec<usize>],
    board: &BoardLayout,
    edges: &[LayoutEdge],
    out: &mut Vec<Vec<(usize, R)>>,
) {
    if cs.len() > MAX_MOVED_CARDS || out.len() >= MAX_BRANCHES {
        return;
    }
    let card = |i: usize| {
        cs.iter()
            .find_map(|&(j, r)| (i == j).then_some(r))
            .unwrap_or(board.cards[i])
    };
    let inside = |r: R| {
        r.x >= 8
            && r.y >= 8
            && r.right() + 8 <= board.bounds.width
            && r.bottom() + 8 <= board.bounds.height
    };
    for &(i, r) in &cs {
        if !inside(r) {
            return;
        }
        for j in 0..board.cards.len() {
            if i == j || !collide(r, card(j)) {
                continue;
            }
            if cs.iter().any(|&(k, _)| k == j)
                || j == target
                || inc[j].len() > 6
                || inc[j].iter().any(|&i| edges[i].source == edges[i].target)
                || cs.len() == MAX_MOVED_CARDS
            {
                return;
            }
            let c = board.cards[j];
            for (dx, dy) in [
                (r.x - CARD_GAP - c.right(), 0),
                (r.right() + CARD_GAP - c.x, 0),
                (0, r.y - CARD_GAP - c.bottom()),
                (0, r.bottom() + CARD_GAP - c.y),
            ] {
                if dx.unsigned_abs() + dy.unsigned_abs() > MAX_PUSH {
                    continue;
                }
                let mut next = cs.clone();
                next.push((j, R::new(c.x + dx, c.y + dy, c.width, c.height)));
                push_blockers(next, target, inc, board, edges, out);
            }
            return;
        }
    }
    out.push(cs);
}
fn trim_plans(plans: &mut Vec<AlignPlan>, t: R) {
    plans.sort_by_key(|p| {
        let r = p.cards[0].1;
        (minlen(r, t), p.gap, p.movement, r.x, r.y)
    });
    plans.truncate(MAX_PLANS);
}
fn align_plans(
    id: usize,
    target: usize,
    inc: &[Vec<usize>],
    board: &BoardLayout,
    edges: &[LayoutEdge],
    gap_limit: u32,
) -> Vec<AlignPlan> {
    let base = board.cards[id];
    let t = board.cards[target];
    let mut candidates = vec![(base.x, base.y)];
    for gap in [CARD_GAP, 36, 48, 64, 80] {
        let mut xs = vec![
            t.x,
            t.right() - base.width,
            t.x + (t.width - base.width) / 2,
            base.x,
        ];
        let mut ys = vec![
            t.y,
            t.bottom() - base.height,
            t.y + (t.height - base.height) / 2,
            base.y,
        ];
        xs.extend((t.x - base.width + 16..=t.right() - 16).step_by(8));
        ys.extend((t.y - base.height + 16..=t.bottom() - 16).step_by(8));
        for c in &board.cards {
            xs.extend([c.x - base.width - CARD_GAP, c.right() + CARD_GAP, c.x]);
            ys.extend([c.y - base.height - CARD_GAP, c.bottom() + CARD_GAP, c.y]);
        }
        for x in xs {
            candidates.extend([(x, t.y - base.height - gap), (x, t.bottom() + gap)]);
        }
        for y in ys {
            candidates.extend([(t.x - base.width - gap, y), (t.right() + gap, y)]);
        }
    }
    for dx in -6..=6 {
        for dy in -6..=6 {
            candidates.push((base.x + dx * 4, base.y + dy * 4));
        }
    }
    candidates.sort_unstable();
    candidates.dedup();
    let mut plans = vec![];
    let inside = |r: R| {
        r.x >= 8
            && r.y >= 8
            && r.right() + 8 <= board.bounds.width
            && r.bottom() + 8 <= board.bounds.height
    };
    for (x, y) in candidates {
        let r = R::new(x, y, base.width, base.height);
        if !inside(r) || collide(r, t) {
            continue;
        }
        let mut options = vec![];
        push_blockers(vec![(id, r)], target, inc, board, edges, &mut options);
        for cs in options {
            let card = |i: usize| {
                cs.iter()
                    .find_map(|&(j, r)| (i == j).then_some(r))
                    .unwrap_or(board.cards[i])
            };
            let sum = edges
                .iter()
                .map(|e| minlen(card(e.source), card(e.target)))
                .sum::<u32>();
            if sum > gap_limit {
                continue;
            }
            let movement = cs
                .iter()
                .map(|&(i, r)| r.x.abs_diff(board.cards[i].x) + r.y.abs_diff(board.cards[i].y))
                .sum();
            plans.push(AlignPlan {
                cards: cs,
                gap: sum,
                movement,
            });
            if plans.len() >= 2 * MAX_PLANS {
                trim_plans(&mut plans, t);
            }
        }
    }
    trim_plans(&mut plans, t);
    plans
}
pub(super) fn preserved(search: &Search<'_>, p: &[P], cap: u32) -> Option<Score> {
    if p.len() < 2
        || p.windows(2)
            .any(|p| (p[0].x == p[1].x) == (p[0].y == p[1].y))
        || p.windows(3)
            .any(|p| (p[0].x == p[1].x) == (p[1].x == p[2].x))
    {
        return None;
    }
    let side = |r: R, p: P| {
        if p.x == r.x && r.y + 8 <= p.y && p.y <= r.bottom() - 8 {
            Some(0)
        } else if p.x == r.right() && r.y + 8 <= p.y && p.y <= r.bottom() - 8 {
            Some(1)
        } else if p.y == r.y && r.x + 8 <= p.x && p.x <= r.right() - 8 {
            Some(2)
        } else if p.y == r.bottom() && r.x + 8 <= p.x && p.x <= r.right() - 8 {
            Some(3)
        } else {
            None
        }
    };
    let n = p.len();
    let i = side(search.cards[search.a], p[0])?;
    let j = side(search.cards[search.b], p[n - 1])?;
    if !out(p[0], p[1], i)
        || !out(p[n - 1], p[n - 2], j)
        || !allsame(search.useda, p[0])
        || !allsame(search.usedb, p[n - 1])
    {
        return None;
    }
    let mut sc = Score {
        cross: 0,
        length: 0,
        bends: n - 2,
    };
    for (k, s) in segments(p).enumerate() {
        if s.b - s.a < 6 {
            return None;
        }
        sc.length += (s.b - s.a) as u32;
        if sc.length > cap {
            return None;
        }
        for (idx, &c) in search.cards.iter().enumerate() {
            if idx == search.a && k == 0 || idx == search.b && k + 2 == n {
                continue;
            }
            if s.blocks(c, 3) {
                return None;
            }
        }
        for &o in search.stat.iter().chain(search.new) {
            sc.cross += s.pair(o)?;
        }
    }
    Some(sc)
}
type RoutedMotion = (Micro, quality::Quality, Vec<(usize, Vec<P>)>);
type ChosenMotion = (Micro, quality::Quality, AlignPlan, Vec<(usize, Vec<P>)>);
/// Новые координаты и все затронутые маршруты проверяются атомарно.
struct TrialContext<'a> {
    inc: &'a [Vec<usize>],
    edges: &'a [LayoutEdge],
    limits: &'a quality::Quality,
    oldspace: clearance::Whitespace,
    oldmicro: Micro,
    oldq: &'a quality::Quality,
}
fn align_trial(
    ctx: &TrialContext<'_>,
    plan: &AlignPlan,
    edge: usize,
    board: &mut BoardLayout,
    budget: &mut usize,
) -> Option<RoutedMotion> {
    let TrialContext {
        inc,
        edges,
        limits,
        oldspace,
        oldmicro,
        oldq,
    } = *ctx;
    let mut ids: Vec<_> = plan
        .cards
        .iter()
        .flat_map(|(i, _)| inc[*i].iter().copied())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() > MAX_INCIDENT {
        return None;
    }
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
    let oldcards: Vec<_> = plan
        .cards
        .iter()
        .map(|&(i, _)| (i, board.cards[i]))
        .collect();
    let old: Vec<_> = ids
        .iter()
        .map(|&i| (i, board.routes[i].points.clone()))
        .collect();
    for &(i, r) in &plan.cards {
        board.cards[i] = r
    }
    if plan
        .cards
        .iter()
        .any(|&(i, r)| !vacant(r, &board.cards, i, stat.iter().copied(), board.bounds))
    {
        for (i, r) in oldcards {
            board.cards[i] = r
        }
        return None;
    }
    let orig = oldscore(&old, &stat);
    let len_allowed = limits
        .length()
        .saturating_sub(oldq.length() - u64::from(orig.length)) as u32;
    let mut best: Option<RoutedMotion> = None;
    for variant in 0..2 {
        let mut order = ids.clone();
        order.sort_unstable_by_key(|&i| {
            let e = edges[i];
            let mut m = Micro::default();
            m.add(&board.routes[i].points);
            if variant == 0 {
                (
                    i != edge,
                    Reverse(m.tips + m.starts + m.inside),
                    minlen(board.cards[e.source], board.cards[e.target]),
                    i,
                )
            } else {
                (
                    i != edge,
                    Reverse(0),
                    minlen(board.cards[e.source], board.cards[e.target]),
                    i,
                )
            }
        });
        let mut ports = used.clone();
        let mut added = vec![];
        let mut paths = vec![];
        let mut sc = Score::default();
        for i in order {
            let e = edges[i];
            let s = Search {
                cards: &board.cards,
                a: e.source,
                b: e.target,
                stat: &stat,
                new: &added,
                useda: &ports[e.source],
                usedb: &ports[e.target],
            };
            let cap = limits.longest().min(len_allowed.saturating_sub(sc.length));
            let h = Some(oldhint(&board.routes[i].points, true));
            let mut found = s.find_shape(budget, h, cap, LEAD).or_else(|| {
                if i != edge {
                    s.find_shape(budget, h, cap, 0)
                } else {
                    None
                }
            });
            if i != edge {
                for follow in [false, true] {
                    let mut p = board.routes[i].points.clone();
                    for &(node, oldcard) in &oldcards {
                        if e.source == node || e.target == node {
                            elastic::move_port(
                                &mut p,
                                e.target == node,
                                oldcard,
                                board.cards[node],
                                follow,
                            );
                        }
                    }
                    if let Some(q) = preserved(&s, &p, cap) {
                        let mut m = Micro::default();
                        m.add(&p);
                        if found.as_ref().is_none_or(|(a, b)| {
                            let mut b0 = Micro::default();
                            b0.add(b);
                            (q.cross, m, q.length) < (a.cross, b0, a.length)
                        }) {
                            found = Some((q, p));
                        }
                    }
                }
            }
            let Some((q, p)) = found else { break };
            if sc.cross + q.cross > orig.cross || sc.length + q.length > len_allowed {
                break;
            }
            sc.add(q);
            added.extend(segments(&p));
            ports[e.source].push(p[0]);
            ports[e.target].push(*p.last().unwrap());
            paths.push((i, p));
        }
        if paths.len() != ids.len() {
            continue;
        }
        for (i, p) in &paths {
            board.routes[*i].points = p.clone()
        }
        let q = quality::measure(board.routes.iter());
        let m = micro(board);
        if m.no_worse(oldmicro)
            && (m < oldmicro || q.length() < oldq.length())
            && q.no_worse(limits)
            && q.crossings() <= oldq.crossings()
            && board.validate(board.cards.len(), edges)
            && clearance::measure(board, edges).0.no_worse(oldspace)
            && best
                .as_ref()
                .is_none_or(|(m0, q0, _)| m < *m0 || m == *m0 && q.preferred_free(q0))
        {
            best = Some((m, q, paths));
        }
        for (i, p) in &old {
            board.routes[*i].points = p.clone()
        }
    }
    for (i, r) in oldcards {
        board.cards[i] = r
    }
    best
}
pub(super) fn align(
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
    {
        return Ok(());
    }
    let mut inc = vec![vec![]; n];
    for (i, e) in edges.iter().enumerate() {
        inc[e.source].push(i);
        inc[e.target].push(i);
    }
    let limits = quality::measure(board.routes.iter());
    let gap_limit = gap_sum(board, edges);
    let mut budget = MAX_PATH_CHECKS;
    let mut order: Vec<_> = board
        .routes
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            let mut m = Micro::default();
            m.add(&r.points);
            {
                let e = edges[i];
                let d = minlen(board.cards[e.source], board.cards[e.target]);
                let leaf = inc[e.source].len() == 1 || inc[e.target].len() == 1;
                let compact_leaf = r.points.len() == 2 && leaf && d >= CARD_GAP as u32 + 24;
                (m.tips + m.starts + m.inside > 0 || compact_leaf).then_some((Reverse(m), d, i))
            }
        })
        .collect();
    order.sort_unstable();

    for (_, _, i) in order.into_iter().take(MAX_HOT_EDGES) {
        if cancel() {
            return Err(LayoutError::Cancelled);
        }
        if budget == 0 {
            break;
        }
        let oldmicro = micro(board);
        let oldq = quality::measure(board.routes.iter());
        let oldspace = clearance::measure(board, edges).0;
        let e = edges[i];
        if e.source == e.target {
            continue;
        }
        let mut best = None::<ChosenMotion>;
        for (id, target) in [(e.source, e.target), (e.target, e.source)] {
            if inc[id].len() > 6 || inc[id].iter().any(|&j| edges[j].source == edges[j].target) {
                continue;
            }
            for p in align_plans(id, target, &inc, board, edges, gap_limit) {
                if cancel() || budget == 0 {
                    break;
                }
                let ctx = TrialContext {
                    inc: &inc,
                    edges,
                    limits: &limits,
                    oldspace,
                    oldmicro,
                    oldq: &oldq,
                };
                if let Some((m, q, paths)) = align_trial(&ctx, &p, i, board, &mut budget) {
                    if best.as_ref().is_none_or(|(bm, bq, bp, _)| {
                        m < *bm || m == *bm && (q.preferred_free(bq) || q == *bq && p.gap < bp.gap)
                    }) {
                        best = Some((m, q, p, paths))
                    }
                }
            }
        }
        if let Some((_, _, p, paths)) = best {
            for (i, r) in p.cards {
                board.cards[i] = r
            }
            for (i, p) in paths {
                board.routes[i].points = p
            }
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
    use super::super::super::Route;
    use super::*;

    fn sample() -> (BoardLayout, Vec<LayoutEdge>) {
        let edges = vec![
            LayoutEdge {
                source: 0,
                target: 1,
            },
            LayoutEdge {
                source: 2,
                target: 1,
            },
            LayoutEdge {
                source: 3,
                target: 1,
            },
            LayoutEdge {
                source: 4,
                target: 1,
            },
        ];
        let mut cards = vec![
            R::new(288, 178, 208, 60),
            R::new(552, 204, 208, 204),
            R::new(520, 120, 208, 60),
            R::new(732, 36, 208, 60),
            R::new(320, 282, 208, 60),
        ];
        for i in 0..19 {
            cards.push(R::new(16 + (i % 4) * 232, 520 + (i / 4) * 84, 208, 60))
        }
        let lines = [
            vec![P::new(496, 196), P::new(560, 196), P::new(560, 204)],
            vec![P::new(619, 180), P::new(619, 204)],
            vec![P::new(740, 96), P::new(740, 204)],
            vec![P::new(528, 312), P::new(552, 312)],
        ];
        let routes = lines
            .into_iter()
            .enumerate()
            .map(|(edge, points)| Route { edge, points })
            .collect();
        (
            BoardLayout {
                cards,
                routes,
                bounds: R::new(0, 0, 1200, 1000),
            },
            edges,
        )
    }

    #[test]
    fn frees_a_position_by_two_minimal_blocker_moves() {
        let (board, edges) = sample();
        assert!(board.validate(24, &edges));
        let mut inc = vec![vec![]; board.cards.len()];
        for (i, e) in edges.iter().enumerate() {
            inc[e.source].push(i);
            inc[e.target].push(i);
        }
        let dst = R::new(320, 198, 208, 60);
        let mut choices = vec![];
        push_blockers(vec![(0, dst)], 1, &inc, &board, &edges, &mut choices);
        assert!(
            choices
                .iter()
                .any(|c| c.contains(&(2, R::new(520, 114, 208, 60)))
                    && c.contains(&(3, R::new(732, 30, 208, 60))))
        );
        assert!(choices.iter().all(|c| c.len() <= MAX_MOVED_CARDS));
    }

    #[test]
    fn shortest_alignment_removes_tiny_terminal_and_preserves_every_edge() {
        let (mut board, edges) = sample();
        let base = board.clone();
        let q = quality::measure(board.routes.iter());
        let s = clearance::measure(&board, &edges).0;
        align(&mut board, &edges, &|| false).unwrap();
        assert!(board.validate(24, &edges));
        assert_eq!(board.routes.len(), edges.len());
        assert_eq!(board.routes[0].points.len(), 2);
        assert!(minlen(board.cards[0], board.cards[1]) <= minlen(base.cards[0], base.cards[1]));
        assert!(quality::measure(board.routes.iter()).no_worse(&q));
        assert!(clearance::measure(&board, &edges).0.no_worse(s));
        assert!(micro(&board).no_worse(micro(&base)));
    }

    #[test]
    fn cancellation_before_search_preserves_board() {
        let (mut board, edges) = sample();
        let old = board.clone();
        assert_eq!(
            align(&mut board, &edges, &|| true),
            Err(LayoutError::Cancelled)
        );
        assert_eq!(board, old);
    }
}
