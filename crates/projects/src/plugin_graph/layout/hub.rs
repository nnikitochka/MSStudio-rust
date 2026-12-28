//! Свободная компактная расстановка для группы с несколькими узлами ветвления.
//! Слоистая доска всегда уже готова: публикуем новый вариант лишь при измеримом выигрыше.

use super::{
    BoardLayout, LayoutEdge, LayoutError, Route, WorldRect,
    layers::{Component, Topology},
    router::{CARD_GAP, CARD_WIDTH, PORT_PITCH},
    shortest,
};
use std::{cmp::Reverse, collections::BTreeSet};

pub(super) const MARGIN: i32 = 72;
const STEP: i32 = 8;
const MAX_NODES: usize = 96;
const MAX_EDGES: usize = 192;
const MAX_WORK: usize = 6_000_000;

pub(super) struct Budget {
    placement: usize,
    routing: shortest::Budget,
}
impl Default for Budget {
    fn default() -> Self {
        Self {
            placement: MAX_WORK,
            routing: shortest::Budget::default(),
        }
    }
}

pub(super) fn try_component(
    c: &Component,
    topology: &Topology,
    edges: &[LayoutEdge],
    board: &mut BoardLayout,
    size: (i32, i32),
    budget: &mut Budget,
    cancelled: &impl Fn() -> bool,
) -> Result<(i32, i32), LayoutError> {
    // Цепям и простым веерам достаточно гарантированной слоистой раскладки.
    if !(6..=MAX_NODES).contains(&c.nodes.len())
        || c.edges.len() > MAX_EDGES
        || budget.placement == 0
        || c.nodes
            .iter()
            .filter(|&&id| topology.incoming[id].len() + topology.outgoing[id].len() > 2)
            .take(2)
            .count()
            < 2
    {
        return Ok(shortest::separate(c, board, size));
    }
    let local_edges: Vec<_> = c
        .edges
        .iter()
        .map(|&id| {
            let e = edges[id];
            LayoutEdge {
                source: c.nodes.binary_search(&e.source).unwrap(),
                target: c.nodes.binary_search(&e.target).unwrap(),
            }
        })
        .collect();
    let local = Topology::new(c.nodes.len(), &local_edges);
    let group = &local.components[0];

    let mut size = size;
    let mut spaced = false;
    // Сначала прежняя гарантированная оптимизация, затем — более свободная
    // раскладка с четырьмя сторонами карточек. Не публикуем частичный результат.
    for flexible in [false, true] {
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
        let mut trial = BoardLayout {
            cards: c.nodes.iter().map(|&n| board.cards[n]).collect(),
            routes: (0..c.edges.len())
                .map(|edge| Route {
                    edge,
                    points: vec![],
                })
                .collect(),
            bounds: WorldRect::default(),
        };
        if !place(
            &local,
            &local_edges,
            &mut trial.cards,
            &mut budget.placement,
            cancelled,
            flexible,
            false,
        )? {
            continue;
        }
        let candidate = if flexible {
            let Some(ports) = super::ports::assign(&local_edges, &trial.cards) else {
                continue;
            };
            shortest::flexible(group, &mut trial, &ports, &mut budget.routing, cancelled)?
        } else {
            let ports = super::router::port_pairs(group, &local, &local_edges, &trial.cards);
            shortest::fresh(group, &mut trial, &ports, &mut budget.routing, cancelled)?
        };
        let Some(mut new_size) = candidate else {
            continue;
        };
        if flexible {
            new_size = shortest::separate(group, &mut trial, new_size);
        }
        trial.bounds = WorldRect::new(0, 0, new_size.0, new_size.1);
        if !trial.validate(c.nodes.len(), &local_edges) {
            continue;
        }
        let old = super::quality::measure(c.edges.iter().map(|&id| &board.routes[id]));
        let new = super::quality::measure(trial.routes.iter());
        if !(if flexible {
            new.clearer_than(old)
        } else {
            new.improves(old)
        }) {
            continue;
        }
        for (&id, card) in c.nodes.iter().zip(trial.cards) {
            board.cards[id] = card;
        }
        for (&id, route) in c.edges.iter().zip(trial.routes) {
            board.routes[id].points = route.points;
        }
        size = new_size;
        spaced = flexible;
    }
    Ok(if spaced {
        size
    } else {
        shortest::separate(c, board, size)
    })
}

fn place(
    topology: &Topology,
    edges: &[LayoutEdge],
    cards: &mut [WorldRect],
    budget: &mut usize,
    cancelled: &impl Fn() -> bool,
    flexible: bool,
    balanced: bool,
) -> Result<bool, LayoutError> {
    let mut neighbors = vec![Vec::<(usize, bool)>::new(); cards.len()];
    for e in edges {
        neighbors[e.source].push((e.target, true));
        neighbors[e.target].push((e.source, false));
    }
    let max_ports = (0..cards.len())
        .map(|n| topology.incoming[n].len().max(topology.outgoing[n].len()))
        .max()
        .unwrap_or(0);
    // В канале нужно резервировать дорожки под веер: центральному хабу
    // требуется больше свободной ширины, чем короткой периферийной цепочке.
    let pitch = CARD_WIDTH + (max_ports.clamp(4, 16) as i32 + 1) * STEP;
    let style = Placement {
        pitch,
        gap: if flexible {
            CARD_GAP + PORT_PITCH
        } else {
            CARD_GAP
        },
        flexible,
        balanced,
        flow: balanced && cards.len() <= 12,
    };
    let mut placed = vec![false; cards.len()];
    let mut order = Vec::with_capacity(cards.len());
    for _ in 0..cards.len() {
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
        let n = (0..cards.len())
            .filter(|&n| !placed[n])
            .min_by_key(|&n| {
                (
                    Reverse(neighbors[n].iter().filter(|(k, _)| placed[*k]).count()),
                    Reverse(neighbors[n].len()),
                    n,
                )
            })
            .unwrap();
        if !choose_slot(n, &mut placed, cards, &neighbors, style, budget) {
            return Ok(false);
        }
        order.push(n);
    }
    order.sort_unstable_by_key(|&n| (Reverse(neighbors[n].len()), n));
    for _ in 0..3 {
        for &n in &order {
            if cancelled() {
                return Err(LayoutError::Cancelled);
            }
            if !choose_slot(n, &mut placed, cards, &neighbors, style, budget) {
                return Ok(false);
            }
        }
        order.reverse();
    }
    let dx = cards.iter().map(|r| r.x).min().unwrap() - MARGIN;
    let dy = cards.iter().map(|r| r.y).min().unwrap() - MARGIN;
    for r in cards {
        r.x -= dx;
        r.y -= dy;
    }
    Ok(true)
}

#[derive(Clone, Copy)]
struct Placement {
    pitch: i32,
    gap: i32,
    flexible: bool,
    balanced: bool,
    flow: bool,
}
fn choose_slot(
    n: usize,
    placed: &mut [bool],
    cards: &mut [WorldRect],
    all_neighbors: &[Vec<(usize, bool)>],
    style: Placement,
    budget: &mut usize,
) -> bool {
    let neighbors = &all_neighbors[n];
    let Placement {
        pitch,
        gap,
        flexible,
        balanced,
        flow,
    } = style;
    let old = placed[n];
    placed[n] = false;
    let adjacent: Vec<_> = neighbors
        .iter()
        .copied()
        .filter(|(k, _)| placed[*k])
        .collect();
    if adjacent.is_empty() {
        cards[n].x = 0;
        cards[n].y = 0;
        placed[n] = true;
        return true;
    }
    let h = cards[n].height;
    let mut cols = BTreeSet::new();
    let mut ys = BTreeSet::new();
    if old {
        cols.insert(cards[n].x);
        ys.insert(cards[n].y);
    }
    for &(k, _) in &adjacent {
        let r = cards[k];
        cols.extend([r.x - pitch, r.x, r.x + pitch]);
        ys.extend([
            r.y,
            r.bottom() + gap,
            r.y - h - gap,
            (r.y + (r.height - h) / 2 + PORT_PITCH / 2).div_euclid(PORT_PITCH) * PORT_PITCH,
        ]);
    }
    let taken: Vec<_> = cards
        .iter()
        .zip(placed.iter())
        .filter_map(|(&r, &p)| p.then_some(r))
        .collect();
    let (xmin, ymin, xmax, ymax) = taken.iter().fold(
        (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
        |(x, y, xx, yy), r| {
            (
                x.min(r.x),
                y.min(r.y),
                xx.max(r.right()),
                yy.max(r.bottom()),
            )
        },
    );
    for r in &taken {
        if cols.contains(&r.x) {
            ys.extend([r.bottom() + gap, r.y - h - gap]);
        }
    }
    let per_slot = taken.len() + adjacent.len() * if balanced { taken.len() + 8 } else { 1 };
    let work = cols.len() * ys.len() * per_slot;
    let Some(left) = budget.checked_sub(work) else {
        *budget = 0;
        return false;
    };
    *budget = left;
    let mut best = None;
    let other_ports: Vec<_> = if balanced {
        adjacent
            .iter()
            .map(|&(k, _)| {
                let mut counts = [0usize; 4];
                for &(m, _) in &all_neighbors[k] {
                    if placed[m] && m != n {
                        counts[preferred_side(cards[k], cards[m])] += 1;
                    }
                }
                counts
            })
            .collect()
    } else {
        Vec::new()
    };

    for &x in &cols {
        for &y in &ys {
            if taken
                .iter()
                .any(|r| r.x == x && y < r.bottom() + gap && y + h + gap > r.y)
            {
                continue;
            }
            let r = WorldRect::new(x, y, CARD_WIDTH, h);
            let distance: i64 = adjacent
                .iter()
                .map(|&(k, out)| {
                    let (s, t) = if out { (r, cards[k]) } else { (cards[k], r) };
                    let vertical = (s.y + PORT_PITCH - (t.bottom() - PORT_PITCH))
                        .max(t.y + PORT_PITCH - (s.bottom() - PORT_PITCH))
                        .max(0);
                    let reverse = if s.x >= t.x {
                        2 * (STEP + PORT_PITCH)
                    } else {
                        0
                    };
                    if flexible {
                        let hx = (s.x - t.right()).max(t.x - s.right()).max(0);
                        let vy = (s.y - t.bottom()).max(t.y - s.bottom()).max(0);
                        // Расстояние между прямоугольниками, а не навязанными сторонами.
                        if balanced {
                            let mut cost = hx + vy;
                            // В небольших цепочках направление чтения обычно
                            // слева направо/сверху вниз, но это не жёсткий запрет.
                            let side = preferred_side(s, t);
                            if flow && (side == 0 || side == 2) {
                                cost += 2 * PORT_PITCH;
                            }
                            let (horizontal, lo, hi, x0, x1) = if hx > 0 {
                                (
                                    true,
                                    s.y.max(t.y) + 8,
                                    s.bottom().min(t.bottom()) - 8,
                                    s.right().min(t.right()),
                                    s.x.max(t.x),
                                )
                            } else {
                                (
                                    false,
                                    s.x.max(t.x) + 8,
                                    s.right().min(t.right()) - 8,
                                    s.bottom().min(t.bottom()),
                                    s.y.max(t.y),
                                )
                            };
                            // Три доступных точки показывают, есть ли хотя бы
                            // вероятный прямой канал. Это оценка расстановки;
                            // реальная трассировка и валидатор обязательны.
                            let clear = lo <= hi
                                && [lo, (lo + hi) / 2, hi].into_iter().any(|v| {
                                    !taken.iter().any(|r| {
                                        let (fixed0, fixed1, perp0, perp1) = if horizontal {
                                            (r.y, r.bottom(), r.x, r.right())
                                        } else {
                                            (r.x, r.right(), r.y, r.bottom())
                                        };
                                        fixed0 - 3 < v && v < fixed1 + 3 && x0 < perp1 && perp0 < x1
                                    })
                                });
                            if !clear {
                                cost += if flow { 2 * PORT_PITCH } else { 4 * PORT_PITCH };
                            }
                            i64::from(cost)
                        } else {
                            i64::from(hx + vy + if s.x == t.x { 2 * STEP } else { 0 })
                        }
                    } else {
                        i64::from((s.right() - t.x).abs() + vertical + reverse)
                    }
                })
                .sum();
            let distance = if balanced {
                let mut counts = [0usize; 4];
                let mut overlaps = 0usize;
                for (i, &(k, _)) in adjacent.iter().enumerate() {
                    let side = preferred_side(r, cards[k]);
                    overlaps += counts[side] + other_ports[i][preferred_side(cards[k], r)];
                    counts[side] += 1;
                }
                distance
                    + i64::from(if flow { 2 * PORT_PITCH } else { 4 * PORT_PITCH })
                        * overlaps as i64
            } else {
                distance
            };
            let span = xmax.max(r.right()) - xmin.min(x) + ymax.max(r.bottom()) - ymin.min(y);
            // Длина связей приоритетна, размер доски — слабое притяжение к центру.
            let key = (
                100 * distance + 6 * i64::from(span),
                span,
                x.abs(),
                y.abs(),
                x,
                y,
            );
            if best.is_none_or(|b| key < b) {
                best = Some(key);
            }
        }
    }
    let Some((_, _, _, _, x, y)) = best else {
        return false;
    };
    cards[n].x = x;
    cards[n].y = y;
    placed[n] = true;
    true
}

fn preferred_side(r: WorldRect, t: WorldRect) -> usize {
    let x = r.x + r.width / 2;
    let y = r.y + r.height / 2;
    let tx = t.x + t.width / 2;
    let ty = t.y + t.height / 2;
    let options = [
        (
            (r.x - tx).abs() + (y - ty).abs() + if tx < x { 0 } else { r.width },
            0usize,
        ),
        (
            (r.right() - tx).abs() + (y - ty).abs() + if tx > x { 0 } else { r.width },
            1,
        ),
        (
            (x - tx).abs() + (r.y - ty).abs() + if ty < y { 0 } else { r.width },
            2,
        ),
        (
            (x - tx).abs() + (r.bottom() - ty).abs() + if ty > y { 0 } else { r.width },
            3,
        ),
    ];
    options.into_iter().min().unwrap().1
}

/// Третья ограниченная расстановка: связанные плагины подключаются по
/// разным сторонам общего узла. Старую схему меняем лишь после точной
/// трассировки, выравнивания портов и сравнения числа поворотов/пересечений.
pub(super) fn balanced_candidate(
    c: &Component,
    edges: &[LayoutEdge],
    board: &mut BoardLayout,
    size: (i32, i32),
    budgets: (
        &mut Budget,
        &mut super::direct::Budget,
        &mut super::alternatives::Budget,
    ),
    cancelled: &impl Fn() -> bool,
) -> Result<(i32, i32), LayoutError> {
    let (budget, direct_budget, alternative_budget) = budgets;
    if !(6..=24).contains(&c.nodes.len()) || c.edges.len() > 128 || budget.placement == 0 {
        return Ok(size);
    }
    let local_edges: Vec<_> = c
        .edges
        .iter()
        .map(|&id| {
            let e = edges[id];
            LayoutEdge {
                source: c.nodes.binary_search(&e.source).unwrap(),
                target: c.nodes.binary_search(&e.target).unwrap(),
            }
        })
        .collect();
    let local = Topology::new(c.nodes.len(), &local_edges);
    let group = &local.components[0];
    if c.nodes.len() != group.nodes.len() {
        return Ok(size);
    }
    // Простой веер не требует альтернативной расстановки.
    if group
        .nodes
        .iter()
        .filter(|&&id| local.incoming[id].len() + local.outgoing[id].len() > 2)
        .take(2)
        .count()
        < 2
    {
        return Ok(size);
    }
    let mut trial = BoardLayout {
        cards: c.nodes.iter().map(|&n| board.cards[n]).collect(),
        routes: (0..local_edges.len())
            .map(|edge| Route {
                edge,
                points: vec![],
            })
            .collect(),
        bounds: WorldRect::default(),
    };
    if !place(
        &local,
        &local_edges,
        &mut trial.cards,
        &mut budget.placement,
        cancelled,
        true,
        true,
    )? {
        return Ok(size);
    }
    let Some(ports) = super::ports::assign(&local_edges, &trial.cards) else {
        return Ok(size);
    };
    let Some(new_size) =
        shortest::flexible(group, &mut trial, &ports, &mut budget.routing, cancelled)?
    else {
        return Ok(size);
    };
    let new_size = shortest::separate(group, &mut trial, new_size);
    trial.bounds = WorldRect::new(0, 0, new_size.0, new_size.1);
    if !trial.validate(c.nodes.len(), &local_edges) {
        return Ok(size);
    }
    super::direct::straighten(
        group,
        &mut trial,
        &local_edges,
        new_size,
        direct_budget,
        cancelled,
    )?;
    if !trial.validate(c.nodes.len(), &local_edges) {
        return Ok(size);
    }
    super::alternatives::improve(&mut trial, &local_edges, alternative_budget, cancelled)?;
    let old = super::quality::measure(c.edges.iter().map(|&id| &board.routes[id]));
    let new = super::quality::measure(trial.routes.iter());
    if !new.more_readable(old) {
        return Ok(size);
    }
    for (&id, card) in c.nodes.iter().zip(trial.cards) {
        board.cards[id] = card;
    }
    for (&id, route) in c.edges.iter().zip(trial.routes) {
        board.routes[id].points = route.points;
    }
    Ok(new_size)
}
