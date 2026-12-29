//! Единственный запасной порядок для сильно переплетённой компоненты.
//! Канонические идентификаторы карточек и направленные связи возвращаем
//! в исходный порядок до любого сравнения или отображения.
use super::{
    BoardLayout, LayoutEdge, LayoutError, clearance, hybrid, initial_layout, quality, tension,
    twins,
};
use std::collections::VecDeque;

pub(super) fn eligible(b: &BoardLayout, edges: &[LayoutEdge]) -> bool {
    (24..=72).contains(&b.cards.len())
        && (32..=128).contains(&edges.len())
        && b.routes
            .iter()
            .map(|r| r.points.len().saturating_sub(1))
            .sum::<usize>()
            <= 320
        && quality::measure(b.routes.iter()).crossings() * 2 >= edges.len()
}

fn order(
    n: usize,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<Vec<usize>, LayoutError> {
    let mut adj = vec![Vec::<usize>::new(); n];
    for e in edges {
        adj[e.source].push(e.target);
        adj[e.target].push(e.source);
    }
    for row in &mut adj {
        row.sort_unstable();
        row.dedup();
    }
    let mut keys = Vec::with_capacity(n);
    let mut distance = vec![usize::MAX; n];
    let mut queue = VecDeque::with_capacity(n);
    for start in 0..n {
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
        distance.fill(usize::MAX);
        distance[start] = 0;
        queue.push_back(start);
        while let Some(u) = queue.pop_front() {
            for &v in &adj[u] {
                if distance[v] == usize::MAX {
                    distance[v] = distance[u] + 1;
                    queue.push_back(v);
                }
            }
        }
        let sum: usize = distance
            .iter()
            .filter(|&&d| d != usize::MAX)
            .map(|d| d * d)
            .sum();
        keys.push((sum, adj[start].len(), start));
    }
    keys.sort_unstable();
    Ok(keys.into_iter().map(|(_, _, i)| i).collect())
}

pub(super) fn seed(
    original: &BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<Option<BoardLayout>, LayoutError> {
    let n = original.cards.len();
    let perm = order(n, edges, cancelled)?;
    let mut inverse = vec![0; n];
    for (j, &i) in perm.iter().enumerate() {
        inverse[i] = j;
    }
    let mut mapped: Vec<_> = edges
        .iter()
        .enumerate()
        .map(|(i, e)| (inverse[e.source], inverse[e.target], i))
        .collect();
    mapped.sort_unstable();
    let other: Vec<_> = mapped
        .iter()
        .map(|&(source, target, _)| LayoutEdge { source, target })
        .collect();
    let (mut alternative, optimized) = initial_layout(n, &other, cancelled)?;
    if !optimized {
        return Ok(None);
    }
    if !alternative.validate(n, &other) {
        return Ok(None);
    }
    let mut b = original.clone();
    b.bounds = alternative.bounds;
    for (j, &i) in perm.iter().enumerate() {
        b.cards[i] = alternative.cards[j];
    }
    for (j, &(_, _, i)) in mapped.iter().enumerate() {
        b.routes[i].points = std::mem::take(&mut alternative.routes[j].points);
    }
    Ok(b.validate(n, edges).then_some(b))
}

fn short_legs(b: &BoardLayout) -> [usize; 3] {
    let mut result = [0; 3];
    for r in &b.routes {
        if r.points.len() <= 2 {
            continue;
        }
        for (i, p) in r.points.windows(2).enumerate() {
            if p[0].x.abs_diff(p[1].x) + p[0].y.abs_diff(p[1].y)
                < 2 * super::ARROW_TIP_LENGTH as u32
            {
                result[if i == 0 {
                    0
                } else if i + 2 == r.points.len() {
                    1
                } else {
                    2
                }] += 1;
            }
        }
    }
    result
}
fn within_route_budget(old: u32, new: u32) -> bool {
    // Малые связи остаются в пределах одной короткой перемычки от исходной
    // длины; для более дальних разрешённый прирост также имеет потолок.
    let growth = if old <= 64 {
        84
    } else {
        (96 + old / 4).min(160)
    };
    new <= old.saturating_add(growth)
}

fn acceptable(
    b: &BoardLayout,
    old: &BoardLayout,
    e: &[LayoutEdge],
    cancel: &impl Fn() -> bool,
) -> Result<bool, LayoutError> {
    if !b.validate(old.cards.len(), e)
        || super::port_clarity::exact_pairs(b, e) > super::port_clarity::exact_pairs(old, e)
        || !tension::card_gaps(b)
        || super::legibility::area(b) * 100 > super::legibility::area(old) * 110
        || b.routes.iter().zip(&old.routes).any(|(x, y)| {
            x.edge != y.edge
                || !within_route_budget(super::legibility::length(y), super::legibility::length(x))
        })
        || short_legs(b)
            .into_iter()
            .zip(short_legs(old))
            .any(|(a, b)| a > b)
    {
        return Ok(false);
    }
    let before = quality::measure(old.routes.iter());
    let after = quality::measure(b.routes.iter());
    let saved = before.crossings().saturating_sub(after.crossings());
    if saved < before.crossings().div_ceil(10).max(3)
        || after.length() > before.length()
        || u64::from(after.longest()) * 100 > u64::from(before.longest()) * 110
        || u64::from(after.tail()) * 100 > u64::from(before.tail()) * 110
        || u64::from(super::elastic::neighbour_sum(b, e)) * 100
            > u64::from(super::elastic::neighbour_sum(old, e)) * 105
        || !clearance::measure(b, e)
            .0
            .safe_relayout(clearance::measure(old, e).0, saved as u32)
    {
        return Ok(false);
    }
    let (Some(a), Some(orig)) = (
        super::stations::measure(b, cancel)?,
        super::stations::measure(old, cancel)?,
    ) else {
        return Ok(false);
    };
    Ok(a.critical <= orig.critical
        && a.count <= orig.count + saved as u32
        && a.neighbours.critical <= orig.neighbours.critical)
}

pub(super) fn improve(
    current: &mut BoardLayout,
    previous: &BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    let Some(s) = seed(previous, edges, cancelled)? else {
        return Ok(());
    };
    let before = quality::measure(current.routes.iter());
    if quality::measure(s.routes.iter()).crossings() + 3 > before.crossings() {
        return Ok(());
    }
    let Some(h) = hybrid::candidate(&s, previous, edges, cancelled)? else {
        return Ok(());
    };
    let Some(mut q) = super::pocket::restore_short_neighbours(&h, current, edges, cancelled)?
    else {
        return Ok(());
    };
    let credit = tension::StationCredit::new(current);
    let p = tension::StationRelaxProfile {
        tail_weight: 4,
        all_bends: true,
        routing_slack: 0,
        segment_slack: 48,
        read_weight: 16,
        terminal_weight: 80,
        ..tension::StationRelaxProfile::new(before.longest(), before.tail())
    };
    let Some(compact) =
        tension::station_candidate_with_credit(&q, edges, false, p, Some(&credit), cancelled)?
    else {
        return Ok(());
    };
    q = compact;
    if !super::repair::reroute_without_tail_growth(&mut q, edges, current, cancelled)? {
        return Ok(());
    }
    let opening = tension::StationRelaxProfile {
        tail_weight: 2,
        routing_slack: 4,
        segment_slack: 100,
        read_weight: 4,
        terminal_weight: 0,
        ..p
    };
    let Some(opened) = tension::station_candidate(&q, edges, false, opening, cancelled)? else {
        return Ok(());
    };
    let final_profile = tension::StationRelaxProfile {
        tail_weight: 8,
        ..p
    };
    let Some(mut q) = tension::station_candidate_with_credit(
        &opened,
        edges,
        false,
        final_profile,
        Some(&credit),
        cancelled,
    )?
    else {
        return Ok(());
    };
    twins::improve(&mut q, current, edges, cancelled)?;
    super::legibility::frame(&mut q);
    // На свободной карте противоположные порты могут совпасть после уплотнения.
    // Разводим их тем же решателем, оставляя прежние ≥14 на коленах и не
    // меняя относительный порядок портов одной грани. Нельзя тратить на
    // это всю экономию: у каждой стрелки есть небольшой локальный бюджет.
    if super::port_clarity::exact_pairs(&q, edges) > 0 {
        // Второй и последний проход нужен лишь если визуально почти совпадающие
        // порты всё ещё присутствуют. Принимаем его только за реальный выигрыш.
        for _ in 0..2 {
            let white = clearance::measure(&q, edges).0;
            if white.opposed_rank().0 == 0 {
                break;
            }
            let limits = quality::measure(q.routes.iter());
            let mut profile = tension::StationRelaxProfile::new(limits.longest(), limits.tail());
            profile.separate_opposed = true;
            profile.terminal_weight = 8;
            profile.segment_slack = 12;
            profile.route_growth = Some(tension::StationRouteGrowth {
                absolute_cap: 12,
                minimum: 12,
                divisor: 8,
                preserve_direct: false,
                balanced: true,
            });
            let Some(mut separated) =
                tension::station_candidate(&q, edges, true, profile, cancelled)?
            else {
                break;
            };
            super::port_clarity::improve(&mut separated, edges, cancelled)?;
            super::port_clarity::improve_with_credit(&mut separated, edges, cancelled, true)?;
            if clearance::measure(&separated, edges).0.opposed_rank() >= white.opposed_rank()
                || super::port_clarity::exact_pairs(&separated, edges)
                    > super::port_clarity::exact_pairs(&q, edges)
                || !acceptable(&separated, current, edges, cancelled)?
            {
                break;
            }
            q = separated;
        }
        super::legibility::frame(&mut q);
    }
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    if acceptable(&q, current, edges, cancelled)? {
        *current = q;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn directed_ids_do_not_break_metric_ties() {
        let edges = [
            LayoutEdge {
                source: 2,
                target: 1,
            },
            LayoutEdge {
                source: 1,
                target: 0,
            },
        ];
        assert_eq!(order(3, &edges, &|| false).unwrap(), vec![1, 0, 2]);
        assert!(matches!(
            order(3, &edges, &|| true),
            Err(LayoutError::Cancelled)
        ));
    }
    #[test]
    fn rejects_disproportionate_growth_of_short_links() {
        assert!(!within_route_budget(32, 380));
        assert!(!within_route_budget(40, 282));
        assert!(within_route_budget(40, 64));
        assert!(!within_route_budget(2_000, 2_161));
    }
}
