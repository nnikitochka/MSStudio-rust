//! Локальная перестановка карточек по длине связей и их взаимному порядку.

use super::{
    LayoutEdge, WorldRect,
    layers::{Component, Topology},
};

fn crossing(a: LayoutEdge, b: LayoutEdge, rank: &[usize], y: &[i32]) -> bool {
    let (a0, a1, b0, b1) = (
        rank[a.source],
        rank[a.target],
        rank[b.source],
        rank[b.target],
    );
    let (left, right) = (a0.max(b0), a1.min(b1));
    if left >= right {
        return false;
    }
    let at = |edge: LayoutEdge, x: usize, x0: usize, x1: usize| {
        y[edge.source] as i64 * (x1 - x) as i64 + y[edge.target] as i64 * (x - x0) as i64
    };
    let diff = |x| at(a, x, a0, a1) * (b1 - b0) as i64 - at(b, x, b0, b1) * (a1 - a0) as i64;
    let (l, r) = (diff(left), diff(right));
    (l < 0 && r > 0) || (l > 0 && r < 0)
}

/// Сохраняем ранги и размер карточек. Соседние карточки разрешено поменять
/// местами, когда это сближает связанные плагины и распутывает связи.
/// Расчёт ведётся только по рёбрам затронутой пары и ограничен по объёму.
pub(super) fn improve(
    columns: &mut [Vec<usize>],
    component: &Component,
    topology: &Topology,
    edges: &[LayoutEdge],
    cards: &[WorldRect],
    gap: i32,
) {
    if component.edges.len() > 256 || component.nodes.len() > 160 || columns.len() < 2 {
        return;
    }
    let mut y: Vec<_> = cards.iter().map(|r| r.y + r.height / 2).collect();
    let mut incident = Vec::new();
    for pass in 0..10 {
        let mut changed = false;
        for ci in 0..columns.len() {
            let ci = if pass % 2 == 0 {
                ci
            } else {
                columns.len() - 1 - ci
            };
            let col = &mut columns[ci];
            for i in 1..col.len() {
                let i = if pass % 2 == 0 { i } else { col.len() - i };
                let (a, b) = (col[i - 1], col[i]);
                incident.clear();
                for n in [a, b] {
                    incident.extend_from_slice(&topology.incoming[n]);
                    incident.extend_from_slice(&topology.outgoing[n]);
                }
                incident.sort_unstable();
                incident.dedup();
                let score = |ys: &[i32]| -> i64 {
                    let mut sum = 0;
                    for &j in &incident {
                        let edge = edges[j];
                        sum += ys[edge.source].abs_diff(ys[edge.target]) as i64;
                        for &k in &component.edges {
                            // Пара изменившихся связей учитывается ровно один раз.
                            if j == k || (k < j && incident.binary_search(&k).is_ok()) {
                                continue;
                            }
                            if crossing(edge, edges[k], &topology.rank, ys) {
                                sum += 80;
                            }
                        }
                    }
                    sum
                };
                let before = score(&y);
                y[a] += cards[b].height + gap;
                y[b] -= cards[a].height + gap;
                if score(&y) < before {
                    col.swap(i - 1, i);
                    changed = true;
                } else {
                    y[a] -= cards[b].height + gap;
                    y[b] += cards[a].height + gap;
                }
            }
        }
        if !changed {
            break;
        }
    }
}

/// Колонка не обязана быть одним плотным столбцом по центру. Сдвигаем
/// карточки к соседям, не меняя порядка и не уменьшая зазор. Соседние
/// конфликтующие сдвиги объединяем в блок со средневзвешенным смещением.
pub(super) fn align(
    columns: &[Vec<usize>],
    topology: &Topology,
    edges: &[LayoutEdge],
    cards: &mut [WorldRect],
    top: i32,
    bottom: i32,
    spacing: (i32, i32),
) {
    let (gap, pitch) = spacing;
    #[derive(Copy, Clone)]
    struct Block {
        end: usize,
        sum: i64,
        weight: i64,
    }
    let mut blocks = Vec::<Block>::new();
    for pass in 0..8 {
        let mut changed = false;
        for ci in 0..columns.len() {
            let col = &columns[if pass % 2 == 0 {
                ci
            } else {
                columns.len() - 1 - ci
            }];
            if col.is_empty() {
                continue;
            }
            let used: i32 = col.iter().map(|&n| cards[n].height + gap).sum::<i32>() - gap;
            let spare = bottom - top - used;
            if spare < pitch {
                continue;
            }
            let mut natural = top;
            blocks.clear();
            for (i, &n) in col.iter().enumerate() {
                let adj = topology.incoming[n]
                    .iter()
                    .map(|&e| edges[e].source)
                    .chain(topology.outgoing[n].iter().map(|&e| edges[e].target))
                    .filter(|&m| m != n);
                let mut weight = 0;
                let mut sum = 0;
                for m in adj {
                    sum +=
                        i64::from(cards[m].y + cards[m].height / 2 - natural - cards[n].height / 2);
                    weight += 1;
                }
                if weight == 0 {
                    weight = 1;
                    sum = i64::from(cards[n].y - natural);
                }
                natural += cards[n].height + gap;
                let mut block = Block {
                    end: i + 1,
                    sum,
                    weight,
                };
                while let Some(p) = blocks.last() {
                    if p.sum * block.weight <= block.sum * p.weight {
                        break;
                    }
                    block.sum += p.sum;
                    block.weight += p.weight;
                    blocks.pop();
                }
                blocks.push(block);
            }
            let mut start = 0;
            natural = top;
            for b in &blocks {
                let step = b.weight * i64::from(pitch);
                let offset =
                    (((b.sum + step / 2) / step) as i32 * pitch).clamp(0, spare / pitch * pitch);
                for &n in &col[start..b.end] {
                    let y = natural + offset;
                    changed |= cards[n].y != y;
                    cards[n].y = y;
                    natural += cards[n].height + gap;
                }
                start = b.end;
            }
        }
        if !changed {
            break;
        }
    }
}
