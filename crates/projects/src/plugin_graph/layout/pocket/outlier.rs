use super::super::{clearance, elastic, quality};
use super::*;

// Отдельные длинные связи оцениваем относительно прежней геометрии,
// не перекладывая то же удлинение на другого соседа.
fn length(p: &[P]) -> u32 {
    segments(p).map(|s| (s.b - s.a) as u32).sum()
}
fn excess(l: u32, cap: u32) -> u32 {
    l.saturating_sub(cap)
}
fn loss(lens: &[u32], caps: &[u32]) -> u64 {
    lens.iter()
        .zip(caps)
        .map(|(&l, &c)| u64::from(excess(l, c)))
        .sum()
}
fn direct(board: &BoardLayout, e: &[LayoutEdge]) -> Vec<u32> {
    e.iter()
        .map(|e| minlen(board.cards[e.source], board.cards[e.target]))
        .collect()
}
fn lengths(board: &BoardLayout) -> Vec<u32> {
    board.routes.iter().map(|r| length(&r.points)).collect()
}
fn cap(l: u32) -> u32 {
    l + (14 + l / 5).min(64)
}
fn allowed(prior: u32, now: u32) -> u32 {
    if prior <= 80 {
        now.max(cap(prior) + 24)
    } else {
        now.max(prior + (prior / 2 + 80).min(288))
    }
}
fn overlap(a: R, b: R) -> bool {
    a.x < b.right() + CARD_GAP
        && a.right() + CARD_GAP > b.x
        && a.y < b.bottom() + CARD_GAP
        && a.bottom() + CARD_GAP > b.y
}
fn preserved(search: &Search<'_>, p: &[P], cap: u32) -> Option<Score> {
    // Используем прежнюю трассу только после повторной проверки обоих портов,
    // всех препятствий и остальных линий.
    super::align::preserved(search, p, cap)
}

#[derive(Clone, Debug)]
struct Plan {
    cs: Vec<(usize, R)>,
    delta: u64,
    gap: u32,
    motion: u32,
    ids: Vec<usize>,
}
fn consider(
    plan: Vec<(usize, R)>,
    board: &BoardLayout,
    edges: &[LayoutEdge],
    inc: &[Vec<usize>],
    caps: &[u32],
    oldlen: &[u32],
    oldgap: &[u32],
    oldloss: u64,
    prior: &[u32],
    plans: &mut Vec<Plan>,
) {
    if plan.iter().any(|&(i, r)| r == board.cards[i]) {
        return;
    }
    let mut cs = board.cards.clone();
    for &(i, r) in &plan {
        cs[i] = r
    }
    if plan.iter().any(|&(i, r)| {
        r.x < 8
            || r.y < 8
            || r.right() + 8 > board.bounds.width
            || r.bottom() + 8 > board.bounds.height
            || cs.iter().enumerate().any(|(j, &s)| i != j && overlap(r, s))
    }) {
        return;
    }
    let mut ids = plan
        .iter()
        .flat_map(|&(i, _)| inc[i].iter().copied())
        .collect::<Vec<_>>();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() > 16 || ids.iter().any(|&i| edges[i].source == edges[i].target) {
        return;
    }
    let mut d = oldloss;
    let mut gap: i64 = oldgap.iter().map(|&g| i64::from(g)).sum();
    for &i in &ids {
        let e = edges[i];
        let len = minlen(cs[e.source], cs[e.target]);
        let cap = allowed(prior[i], oldlen[i]);
        if len > cap {
            return;
        }
        d = d + u64::from(excess(len, caps[i])) - u64::from(excess(oldgap[i], caps[i]));
        gap += i64::from(len) - i64::from(oldgap[i]);
    }
    if d + 12 >= oldloss {
        return;
    }
    // Статические трассы обязаны оставаться на месте; освобождаем лишь порты
    // перемещаемых карточек и их собственные связи.
    if plan.iter().any(|&(i, r)| {
        !vacant(
            r,
            &cs,
            i,
            board
                .routes
                .iter()
                .filter(|z| !ids.contains(&z.edge))
                .flat_map(|z| segments(&z.points)),
            board.bounds,
        )
    }) {
        return;
    }
    let motion = plan
        .iter()
        .map(|&(i, r)| r.x.abs_diff(board.cards[i].x) + r.y.abs_diff(board.cards[i].y))
        .sum();
    let mut cs = plan;
    cs.sort_by_key(|&(i, _)| i);
    plans.push(Plan {
        cs,
        delta: oldloss - d,
        gap: gap as u32,
        motion,
        ids,
    });
}

fn enumerate(
    board: &BoardLayout,
    edges: &[LayoutEdge],
    caps: &[u32],
    inc: &[Vec<usize>],
    prior: &[u32],
) -> Vec<Plan> {
    let n = board.cards.len();
    let oldlen = lengths(board);
    let oldgap = direct(board, edges);
    let oldloss = loss(&oldgap, caps);
    let mut plans = vec![];
    for i in 0..n {
        for j in 0..i {
            if inc[i].len() > 8 || inc[j].len() > 8 {
                continue;
            }
            let r = board.cards[i];
            let t = board.cards[j];
            // Обмен только между одинаковыми прямоугольниками не меняет занятую область.
            if (r.width, r.height) != (t.width, t.height)
                || !inc[i]
                    .iter()
                    .chain(&inc[j])
                    .any(|&id| excess(oldlen[id], caps[id]) >= 64)
            {
                continue;
            }
            consider(
                vec![(i, t), (j, r)],
                board,
                edges,
                inc,
                caps,
                &oldlen,
                &oldgap,
                oldloss,
                prior,
                &mut plans,
            );
        }
    }
    plans.sort_by_key(|p| (Reverse(p.delta), p.gap, p.ids.len(), p.motion));
    plans.truncate(12);
    plans
}

fn trial(
    b: &BoardLayout,
    reference: &BoardLayout,
    e: &[LayoutEdge],
    caps: &[u32],
    plan: &Plan,
    order_id: usize,
    budget: &mut usize,
    maxcross: usize,
    prior_lengths: &[u32],
    vis_budget: &mut usize,
    cancel: &impl Fn() -> bool,
) -> Option<BoardLayout> {
    let oldlen = lengths(b);
    let q0 = quality::measure(b.routes.iter());
    let refq = quality::measure(reference.routes.iter());
    let oldspace = clearance::measure(b, e).0;
    let oldgap = direct(b, e);
    let mut trial = b.clone();
    let stat: Vec<_> = trial
        .routes
        .iter()
        .filter(|r| !plan.ids.contains(&r.edge))
        .flat_map(|r| segments(&r.points))
        .collect();
    let mut used = vec![vec![]; b.cards.len()];
    for r in &trial.routes {
        if plan.ids.contains(&r.edge) {
            continue;
        }
        used[e[r.edge].source].push(r.points[0]);
        used[e[r.edge].target].push(*r.points.last().unwrap());
    }
    let prior = plan
        .ids
        .iter()
        .map(|&id| (id, b.routes[id].points.clone()))
        .collect::<Vec<_>>();
    let oldsc = oldscore(&prior, &stat);
    for &(i, r) in &plan.cs {
        trial.cards[i] = r
    }
    let mut order = plan.ids.clone();
    let g = direct(&trial, e);
    let cap_of = |id: usize| {
        let old = oldlen[id];
        let cap = caps[id];
        let allowed = allowed(prior_lengths[id], old);
        let gain = oldgap[id].saturating_sub(g[id]);
        if excess(old, cap) > 32 && gain > 24 {
            (g[id] + if order_id % 2 == 0 { 24 } else { 56 })
                .max(cap)
                .min(allowed)
        } else {
            allowed
        }
    };
    let cpress = |id: usize| {
        segments(&b.routes[id].points)
            .map(|p| stat.iter().map(|&q| p.crosses(q)).sum::<u32>())
            .sum::<u32>()
    };
    order.sort_by_key(|&id| match order_id / 2 {
        0 => (
            cap_of(id).saturating_sub(g[id]),
            Reverse(excess(oldlen[id], caps[id])),
            id,
        ),
        1 => (
            u32::MAX - excess(oldlen[id], caps[id]),
            Reverse(cpress(id)),
            id,
        ),
        2 => (g[id], Reverse(cpress(id)), id),
        _ => (u32::MAX - cpress(id), Reverse(g[id]), id),
    });
    let mut added = vec![];
    let mut sc = Score::default();
    let mut active: Vec<bool> = (0..e.len()).map(|i| !plan.ids.contains(&i)).collect();
    let max_local_cross =
        (maxcross as i32 - q0.crossings() as i32 + oldsc.cross as i32).max(0) as u32;
    for id in order {
        if cancel() {
            return None;
        }
        let edge = e[id];
        let search = Search {
            cards: &trial.cards,
            a: edge.source,
            b: edge.target,
            stat: &stat,
            new: &added,
            useda: &used[edge.source],
            usedb: &used[edge.target],
        };
        let limit = cap_of(id);
        if g[id] > limit {
            return None;
        }
        let mut best: Option<(Score, Vec<P>)> = None;
        let mut paths = vec![];
        let old = &b.routes[id].points;
        // Если возможен тот же занятый порт после пересадки, сохраняем его.
        for follow in [false, true] {
            let mut p = old.clone();
            if let Some((_, r)) = plan.cs.iter().find(|&&(i, _)| i == edge.source) {
                elastic::move_port(&mut p, false, b.cards[edge.source], *r, follow);
            }
            if let Some((_, r)) = plan.cs.iter().find(|&&(i, _)| i == edge.target) {
                elastic::move_port(&mut p, true, b.cards[edge.target], *r, follow);
            }
            paths.push(p);
        }
        // Переиспользуем уже существующую трассу занятого места, если связь
        // между теми же физическими позициями допустима после обмена.
        let map = |i: usize| {
            plan.cs
                .iter()
                .find(|&&(n, _)| n == i)
                .and_then(|&(_, r)| b.cards.iter().position(|&orig| orig == r))
                .unwrap_or(i)
        };
        let a = map(edge.source);
        let z = map(edge.target);
        for &j in &plan.ids {
            if (e[j].source, e[j].target) == (a, z) {
                paths.push(b.routes[j].points.clone())
            } else if (e[j].source, e[j].target) == (z, a) {
                let mut p = b.routes[j].points.clone();
                p.reverse();
                paths.push(p)
            }
        }
        for p in paths {
            if let Some(q) = preserved(&search, &p, limit) {
                if best.as_ref().is_none_or(|(a, _)| q < *a) {
                    best = Some((q, p));
                }
            }
        }
        let hint = Some(oldhint(old, true));
        let new = search.find_shape(budget, hint, limit, 8);
        if let Some((q, p)) = new {
            if best.as_ref().is_none_or(|(a, _)| q < *a) {
                best = Some((q, p))
            }
        }
        if best.is_none() && plan.delta >= 90 && *vis_budget > 0 {
            // Ограничиваем поиск ближайшими свободными каналами: широкий
            // допуск для длинной стрелки не должен сразу поглощать бюджет.
            let mut caps = if order_id >= 6 {
                [limit, limit, limit]
            } else {
                [limit.min(g[id] + 64), limit.min(g[id] + 128), limit]
            };
            caps.sort_unstable();
            for (i, bound) in caps.into_iter().enumerate() {
                if *vis_budget == 0 || cancel() {
                    break;
                }
                if i > 0 && bound == caps[i - 1] {
                    continue;
                }
                let (cost, found) = super::super::repair::partial_path(
                    &trial,
                    e,
                    id,
                    (*vis_budget).min(180_000),
                    bound,
                    &active,
                    max_local_cross.saturating_sub(sc.cross),
                    cancel,
                );
                *vis_budget = vis_budget.saturating_sub(cost);
                if let Some(p) = found
                    && let Some(q) = preserved(&search, &p, bound)
                {
                    best = Some((q, p));
                    break;
                }
            }
        }
        let (q, p) = best?;
        if sc.cross + q.cross > max_local_cross {
            return None;
        }
        sc.add(q);
        added.extend(segments(&p));
        used[edge.source].push(p[0]);
        used[edge.target].push(*p.last().unwrap());
        trial.routes[id].points = p;
        active[id] = true;
    }
    if !trial.validate(b.cards.len(), e) {
        return None;
    }
    let q = quality::measure(trial.routes.iter());
    let l = lengths(&trial);
    if loss(&l, caps) + 16 >= loss(&oldlen, caps)
        || q.crossings() > maxcross
        || q.length() * 100 > refq.length() * 105
        || q.tail() * 100 > refq.tail() * 120
        || q.longest() * 100 > refq.longest() * 125
    {
        return None;
    }
    if gap_sum(&trial, e) > gap_sum(reference, e) * 110 / 100 {
        return None;
    }
    let ws = clearance::measure(&trial, e).0;
    // В промежуточном вложении допустим один конфликт наконечника для
    // последующей компенсации; тесные параллельные трассы исправить сложнее.
    if ws.critical_lanes() > oldspace.critical_lanes() || ws.body > oldspace.body + 1 {
        return None;
    }
    Some(trial)
}
fn gap_sum(b: &BoardLayout, e: &[LayoutEdge]) -> u32 {
    e.iter()
        .map(|e| minlen(b.cards[e.source], b.cards[e.target]))
        .sum()
}
/// Пробная перестановка уже уложенных карточек. Результат ещё требует
/// общего уплотнения и проверки визуальных просветов; нельзя публиковать его напрямую.
pub(super) fn candidate(
    board: &BoardLayout,
    base: &BoardLayout,
    e: &[LayoutEdge],
    cancel: &impl Fn() -> bool,
) -> Result<Option<BoardLayout>, LayoutError> {
    if cancel() {
        return Err(LayoutError::Cancelled);
    }
    let n = board.cards.len();
    if !(24..=72).contains(&n)
        || !(16..=128).contains(&e.len())
        || board.bounds.width <= 0
        || board.bounds.height <= 0
        || board.bounds.width > 8192
        || board.bounds.height > 8192
        || board
            .routes
            .iter()
            .map(|r| r.points.len().saturating_sub(1))
            .sum::<usize>()
            > 320
        || !board.validate(n, e)
        || !base.validate(n, e)
    {
        return Ok(None);
    }
    let mut trial_board = board.clone();
    let b = &mut trial_board;
    let mut inc = vec![vec![]; n];
    for (i, ed) in e.iter().enumerate() {
        inc[ed.source].push(i);
        inc[ed.target].push(i);
    }
    let prior = lengths(base);
    let caps: Vec<_> = prior.iter().copied().map(cap).collect();
    let mut budget = 8_000_000;
    let mut vis_budget = 2_000_000;
    let c0 = quality::measure(b.routes.iter()).crossings();
    let saved = quality::measure(base.routes.iter())
        .crossings()
        .saturating_sub(c0);
    if saved < 3 {
        return Ok(None);
    }
    let allowed_crossings = c0 + saved.div_ceil(3);
    for _ in 0..2 {
        if cancel() {
            return Err(LayoutError::Cancelled);
        }
        let ps = enumerate(b, e, &caps, &inc, &prior);
        let mut best = None::<((u64, usize, u64), BoardLayout)>;
        for plan in ps {
            if budget == 0 || cancel() {
                break;
            }
            for order in [6, 7, 0, 1, 2, 3, 4, 5] {
                if budget == 0 {
                    break;
                }
                if let Some(t) = trial(
                    b,
                    base,
                    e,
                    &caps,
                    &plan,
                    order,
                    &mut budget,
                    allowed_crossings,
                    &prior,
                    &mut vis_budget,
                    cancel,
                ) {
                    let q = quality::measure(t.routes.iter());
                    let x = (loss(&lengths(&t), &caps), q.crossings(), q.length());
                    if best.as_ref().is_none_or(|(a, _)| x < *a) {
                        best = Some((x, t));
                    }
                }
            }
        }
        let Some((_, t)) = best else { break };
        *b = t;
    }
    if cancel() {
        return Err(LayoutError::Cancelled);
    }
    Ok((trial_board != *board).then_some(trial_board))
}
