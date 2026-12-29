//! Ограниченный перенос карточек для читаемых промежутков у стрелок.
use super::*;
fn neighbour_distance(a: WorldRect, b: WorldRect) -> u32 {
    (a.x - b.right()).max(b.x - a.right()).max(0) as u32
        + (a.y - b.bottom()).max(b.y - a.bottom()).max(0) as u32
}
// Для одной карты и всей операции ограничено число проверок.
const MAX_SPACE_TRIALS: usize = 1600;
const MAX_SPACE_COMPARISONS: usize = 24_000_000;
use super::super::clearance::{self, Whitespace};
pub(in super::super) fn spaced(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    cancel: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    relocate(board, edges, None, cancel)
}
pub(in super::super) fn finish_heads(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    limits: &quality::Quality,
    gap: u32,
    cancel: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    relocate(board, edges, Some((limits, gap)), cancel)
}
#[cfg(test)]
mod whitespace_tests {
    use super::*;
    #[test]
    fn slide_card_without_length_growth_clears_an_incoming_arrowhead() {
        let edges = [
            LayoutEdge {
                source: 0,
                target: 1,
            },
            LayoutEdge {
                source: 2,
                target: 0,
            },
            LayoutEdge {
                source: 4,
                target: 3,
            },
        ];
        let mut cards = vec![
            WorldRect::new(300, 200, 208, 60),
            WorldRect::new(300, 80, 208, 60),
            WorldRect::new(300, 380, 208, 60),
            WorldRect::new(16, 234, 208, 60),
            WorldRect::new(600, 234, 208, 60),
        ];
        for i in 0..19 {
            cards.push(WorldRect::new(
                16 + 232 * (i % 4),
                520 + 84 * (i / 4),
                208,
                60,
            ));
        }
        let mut board = BoardLayout {
            cards,
            routes: vec![
                Route {
                    edge: 0,
                    points: vec![WorldPoint::new(404, 200), WorldPoint::new(404, 140)],
                },
                Route {
                    edge: 1,
                    points: vec![WorldPoint::new(404, 380), WorldPoint::new(404, 260)],
                },
                Route {
                    edge: 2,
                    points: vec![WorldPoint::new(600, 264), WorldPoint::new(224, 264)],
                },
            ],
            bounds: WorldRect::new(0, 0, 1200, 1000),
        };
        assert!(board.validate(24, &edges));
        let old = clearance::measure(&board, &edges).0;
        let q = quality::measure(board.routes.iter());
        spaced(&mut board, &edges, &|| false).unwrap();
        assert!(board.validate(24, &edges));
        let s = clearance::measure(&board, &edges).0;
        assert!(s.improves(old));
        assert!(
            board.routes[1]
                .points
                .last()
                .unwrap()
                .y
                .abs_diff(board.routes[2].points[0].y)
                >= 12
        );
        assert!(quality::measure(board.routes.iter()).no_worse(&q));
    }

    #[test]
    fn clearance_cancellation_does_not_change_the_board() {
        let mut board = BoardLayout {
            cards: vec![],
            routes: vec![],
            bounds: WorldRect::default(),
        };
        let before = board.clone();
        assert_eq!(
            spaced(&mut board, &[], &|| true),
            Err(LayoutError::Cancelled)
        );
        assert_eq!(board, before);
    }
}
pub(in super::super) fn neighbour_sum(board: &BoardLayout, edges: &[LayoutEdge]) -> u32 {
    edges
        .iter()
        .map(|e| neighbour_distance(board.cards[e.source], board.cards[e.target]))
        .sum()
}
fn relocate(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    envelope: Option<(&quality::Quality, u32)>,
    cancel: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    let head_only = envelope.is_some();
    if cancel() {
        return Err(LayoutError::Cancelled);
    }
    let n = board.cards.len();
    if !(3..=72).contains(&n)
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
    let mut incident = vec![vec![]; n];
    for (i, e) in edges.iter().enumerate() {
        incident[e.source].push(i);
        if e.target != e.source {
            incident[e.target].push(i)
        }
    }
    let (mut original, mut pressure) = clearance::measure(board, edges);
    let mut q0 = quality::measure(board.routes.iter());
    let segments = board
        .routes
        .iter()
        .map(|r| r.points.len().saturating_sub(1))
        .sum::<usize>();
    let cost = segments * n
        + segments * segments
        + 4 * segments * edges.len()
        + 4 * edges.len() * edges.len();
    let mut comparisons = MAX_SPACE_COMPARISONS;
    let mut remaining = MAX_SPACE_TRIALS;
    for _ in 0..3 {
        let hot = if head_only {
            clearance::body_pressure(board, edges)
        } else {
            vec![0; n]
        };
        if head_only && original.body == 0 {
            break;
        }
        let mut order: Vec<_> = (0..n)
            .filter(|&i| {
                (!head_only || hot[i] > 0)
                    && pressure[i].count > 0
                    && incident[i].len() <= if head_only { 18 } else { 14 }
                    && !incident[i]
                        .iter()
                        .any(|&j| edges[j].source == edges[j].target)
            })
            .collect();
        order.sort_unstable_by_key(|&i| (Reverse(hot[i]), Reverse(pressure[i]), i));
        let mut changed = false;
        for id in order {
            if cancel() {
                return Err(LayoutError::Cancelled);
            }
            if remaining == 0 || comparisons < cost {
                break;
            }
            let base = board.cards[id];
            let ids = &incident[id];
            let old: Vec<_> = ids
                .iter()
                .map(|&i| board.routes[i].points.clone())
                .collect();
            let oldgap: u32 = ids
                .iter()
                .map(|&i| {
                    neighbour_distance(board.cards[edges[i].source], board.cards[edges[i].target])
                })
                .sum();
            let gap_before = if head_only {
                neighbour_sum(board, edges)
            } else {
                0
            };
            let oldlen: u32 = old.iter().map(|p| length(p)).sum();
            let mut best: Option<(Whitespace, quality::Quality, Motion)> = None;
            for d in [2, 4, 6, 8, 10, 12, 16, 24] {
                for (dx, dy) in [
                    (0, d),
                    (0, -d),
                    (d, 0),
                    (-d, 0),
                    (d, d),
                    (-d, d),
                    (d, -d),
                    (-d, -d),
                ] {
                    let r = WorldRect::new(base.x + dx, base.y + dy, base.width, base.height);
                    if r.x < 0
                        || r.y < 0
                        || r.right() > board.bounds.width
                        || r.bottom() > board.bounds.height
                        || board
                            .cards
                            .iter()
                            .enumerate()
                            .any(|(i, &c)| i != id && cards_too_close(r, c))
                    {
                        continue;
                    }
                    let newgap: u32 = ids
                        .iter()
                        .map(|&i| {
                            let e = edges[i];
                            let peer = if e.source == id { e.target } else { e.source };
                            neighbour_distance(r, board.cards[peer])
                        })
                        .sum();
                    if envelope.map_or(newgap > oldgap, |(_, gap_limit)| {
                        gap_before - oldgap + newgap > gap_limit
                    }) {
                        continue;
                    }
                    for follow in [false, true] {
                        let mut paths = old.clone();
                        for (&i, p) in ids.iter().zip(&mut paths) {
                            if edges[i].source == id {
                                move_port(p, false, base, r, follow)
                            } else {
                                move_port(p, true, base, r, follow)
                            }
                        }
                        if !head_only && paths.iter().map(|p| length(p)).sum::<u32>() > oldlen {
                            continue;
                        }
                        if remaining == 0 || comparisons < cost {
                            break;
                        }
                        remaining -= 1;
                        install(board, id, r, ids, &paths);
                        let q = quality::measure(board.routes.iter());
                        if q.crossings() > q0.crossings()
                            || !q.no_worse(envelope.map_or(&q0, |(limits, _)| limits))
                            || !board.validate(n, edges)
                            || !clear_spacing(board, edges, ids)
                        {
                            continue;
                        }
                        comparisons -= cost;
                        let (s, _) = clearance::measure(board, edges);
                        if (!head_only || s.body < original.body)
                            && s.improves(original)
                            && best
                                .as_ref()
                                .is_none_or(|(b, bq, _)| s < *b || s == *b && q.preferred_free(bq))
                        {
                            best = Some((s, q, Motion { rect: r, paths }));
                        }
                    }
                    if remaining == 0 || comparisons < cost {
                        break;
                    }
                }
                if remaining == 0 || comparisons < cost {
                    break;
                }
            }
            if let Some((s, q, m)) = best {
                install(board, id, m.rect, ids, &m.paths);
                original = s;
                q0 = q;
                changed = true;
            } else {
                install(board, id, base, ids, &old)
            }
        }
        if !changed || remaining == 0 || comparisons < cost {
            break;
        }
        pressure = clearance::measure(board, edges).1;
    }

    if cancel() {
        Err(LayoutError::Cancelled)
    } else {
        Ok(())
    }
}

/// Свободный сдвиг одной конечной карточки и её коннекторов может
/// компенсировать удлинение отдельной стрелки. Проверяем всю операцию целиком,
/// возвращая прежнее состояние, если даже одна из метрик ухудшилась.
pub(in super::super) fn compensate(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    route: usize,
    trial: &[WorldPoint],
    envelope: (&quality::Quality, u32),
    budget: &mut usize,
    cancel: &impl Fn() -> bool,
) -> bool {
    let (limits, gap_limit) = envelope;
    if *budget == 0 || cancel() || edges[route].source == edges[route].target {
        return false;
    }
    let gap_before = neighbour_sum(board, edges);
    let oldq = quality::measure(board.routes.iter());
    let oldspace = clearance::measure(board, edges).0;
    let mut best: Option<(Whitespace, quality::Quality, usize, Vec<usize>, Motion)> = None;
    for node in [edges[route].source, edges[route].target] {
        let ids: Vec<_> = edges
            .iter()
            .enumerate()
            .filter_map(|(i, e)| (e.source == node || e.target == node).then_some(i))
            .collect();
        if ids.len() > 18 || ids.iter().any(|&i| edges[i].source == edges[i].target) {
            continue;
        }
        let base = board.cards[node];
        let old: Vec<_> = ids
            .iter()
            .map(|&i| board.routes[i].points.clone())
            .collect();
        let oldgap: u32 = ids
            .iter()
            .map(|&i| {
                neighbour_distance(board.cards[edges[i].source], board.cards[edges[i].target])
            })
            .sum();
        'positions: for step in [2, 4, 6, 8, 10, 12, 16] {
            for (dx, dy) in [(-step, 0), (step, 0), (0, -step), (0, step)] {
                let r = WorldRect::new(base.x + dx, base.y + dy, base.width, base.height);
                if r.x < 0
                    || r.y < 0
                    || r.right() > board.bounds.width
                    || r.bottom() > board.bounds.height
                    || board
                        .cards
                        .iter()
                        .enumerate()
                        .any(|(i, &c)| i != node && cards_too_close(r, c))
                {
                    continue;
                }
                let newgap: u32 = ids
                    .iter()
                    .map(|&i| {
                        let e = edges[i];
                        let peer = if e.source == node { e.target } else { e.source };
                        neighbour_distance(r, board.cards[peer])
                    })
                    .sum();
                if gap_before - oldgap + newgap > gap_limit {
                    continue;
                }
                for follow in [false, true] {
                    if *budget == 0 || cancel() {
                        break 'positions;
                    }
                    *budget -= 1;
                    let mut paths = old.clone();
                    for (&i, p) in ids.iter().zip(&mut paths) {
                        if i == route {
                            p.clear();
                            p.extend_from_slice(trial);
                        }
                        move_port(p, edges[i].target == node, base, r, follow);
                    }
                    install(board, node, r, &ids, &paths);
                    let q = quality::measure(board.routes.iter());
                    if q.crossings() > oldq.crossings()
                        || !q.no_worse(limits)
                        || !board.validate(board.cards.len(), edges)
                        || !clear_spacing(board, edges, &ids)
                    {
                        continue;
                    }
                    let space = clearance::measure(board, edges).0;
                    if space.improves(oldspace)
                        && best.as_ref().is_none_or(|(s, bq, ..)| {
                            space < *s || space == *s && q.preferred_free(bq)
                        })
                    {
                        best = Some((space, q, node, ids.clone(), Motion { rect: r, paths }));
                    }
                }
            }
        }
        install(board, node, base, &ids, &old);
    }
    if cancel() {
        return false;
    }
    if let Some((_, _, node, ids, m)) = best {
        install(board, node, m.rect, &ids, &m.paths);
        true
    } else {
        false
    }
}
