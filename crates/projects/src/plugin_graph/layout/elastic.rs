//! Подтягивание карточек вдоль существующих ортогональных связей.
//! Соседние карточки не сдвигаются, средняя часть ломаной не перестраивается.

use std::cmp::Reverse;

use super::{BoardLayout, LayoutEdge, LayoutError, Route, WorldPoint, WorldRect, quality};

const CARD_GAP: i32 = 24;
const PORT_GAP: i32 = 8;
const TRACK_GAP: u32 = 6;
const MAX_CHECKS: usize = 512;
const MAX_SEGMENTS: usize = 512;

fn length(path: &[WorldPoint]) -> u32 {
    path.windows(2)
        .map(|p| p[0].x.abs_diff(p[1].x) + p[0].y.abs_diff(p[1].y))
        .sum()
}

fn cards_too_close(a: WorldRect, b: WorldRect) -> bool {
    a.x < b.right() + CARD_GAP
        && b.x < a.right() + CARD_GAP
        && a.y < b.bottom() + CARD_GAP
        && b.y < a.bottom() + CARD_GAP
}

/// Нормаль к стороне перемещается вместе с карточкой. Касательная либо
/// сохраняет старую координату до края свободной стороны, либо следует за
/// карточкой. Первый поворот следует только по касательной.
pub(super) fn move_port(
    path: &mut [WorldPoint],
    end: bool,
    old: WorldRect,
    new: WorldRect,
    follow: bool,
) {
    let len = path.len();
    let (a, b) = if end { (len - 1, len - 2) } else { (0, 1) };
    let p = path[a];
    if path[b].y == p.y {
        let y = if follow {
            p.y + new.y - old.y
        } else {
            p.y.clamp(new.y + PORT_GAP, new.bottom() - PORT_GAP)
        };
        path[a] = WorldPoint::new(p.x + new.x - old.x, y);
        path[b].y = y;
    } else {
        let x = if follow {
            p.x + new.x - old.x
        } else {
            p.x.clamp(new.x + PORT_GAP, new.right() - PORT_GAP)
        };
        path[a] = WorldPoint::new(x, p.y + new.y - old.y);
        path[b].x = x;
    }
}

fn tracks_too_close(a: &[WorldPoint], b: &[WorldPoint]) -> bool {
    let horizontal = a[0].y == a[1].y;
    if horizontal != (b[0].y == b[1].y) {
        return false;
    }
    let coords = |p: &[WorldPoint]| {
        if horizontal {
            (p[0].x, p[1].x, p[0].y)
        } else {
            (p[0].y, p[1].y, p[0].x)
        }
    };
    let (a0, a1, af) = coords(a);
    let (b0, b1, bf) = coords(b);
    af.abs_diff(bf) < TRACK_GAP && a0.min(a1) < b0.max(b1) && b0.min(b1) < a0.max(a1)
}

fn endpoints(r: &Route, e: LayoutEdge) -> [(usize, WorldPoint); 2] {
    [
        (e.source, r.points[0]),
        (e.target, r.points[r.points.len() - 1]),
    ]
}

pub(super) fn clear_spacing(board: &BoardLayout, edges: &[LayoutEdge], changed: &[usize]) -> bool {
    for &i in changed {
        let route = &board.routes[i];
        for (j, other) in board.routes.iter().enumerate().filter(|(j, _)| *j != i) {
            for (n, p) in endpoints(route, edges[i]) {
                for (m, q) in endpoints(other, edges[j]) {
                    if n == m
                        && ((p.x == q.x && p.y.abs_diff(q.y) < PORT_GAP as u32)
                            || (p.y == q.y && p.x.abs_diff(q.x) < PORT_GAP as u32))
                    {
                        return false;
                    }
                }
            }
            if route
                .points
                .windows(2)
                .any(|p| other.points.windows(2).any(|q| tracks_too_close(p, q)))
            {
                return false;
            }
        }
    }
    true
}

fn install(
    board: &mut BoardLayout,
    node: usize,
    rect: WorldRect,
    ids: &[usize],
    paths: &[Vec<WorldPoint>],
) {
    board.cards[node] = rect;
    for (&id, path) in ids.iter().zip(paths) {
        board.routes[id].points.clone_from(path);
    }
}

struct Motion {
    rect: WorldRect,
    paths: Vec<Vec<WorldPoint>>,
}

pub(super) fn improve(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    let n = board.cards.len();
    if !(24..=96).contains(&n)
        || edges.len() > 192
        || board
            .routes
            .iter()
            .map(|r| r.points.len() - 1)
            .sum::<usize>()
            > MAX_SEGMENTS
    {
        return Ok(());
    }
    let mut quality = quality::measure(board.routes.iter());
    if quality.crossings() < 10 {
        return Ok(());
    }
    let mut incident = vec![Vec::<usize>::new(); n];
    for (i, e) in edges.iter().enumerate() {
        incident[e.source].push(i);
        if e.target != e.source {
            incident[e.target].push(i);
        }
    }
    let mut remaining = MAX_CHECKS;
    for _ in 0..2 {
        let mut order: Vec<_> = (0..n)
            .filter(|&i| !incident[i].is_empty() && incident[i].len() <= 14)
            .collect();
        order.sort_unstable_by_key(|&i| {
            (
                Reverse(
                    incident[i]
                        .iter()
                        .map(|&j| length(&board.routes[j].points))
                        .max()
                        .unwrap_or(0),
                ),
                i,
            )
        });
        for node in order {
            if cancelled() {
                return Err(LayoutError::Cancelled);
            }
            let rect = board.cards[node];
            let ids = &incident[node];
            let old_paths: Vec<_> = ids
                .iter()
                .map(|&j| board.routes[j].points.clone())
                .collect();
            let old_length: u32 = old_paths.iter().map(|p| length(p)).sum();
            let mut best: Option<(quality::Quality, Motion)> = None;
            let mut trial = old_paths.clone();
            for (dx, dy) in [(8, 0), (-8, 0), (0, 6), (0, -6)] {
                for step in [1, 2, 4, 8, 12, 16, 24, 32] {
                    let r = WorldRect::new(
                        rect.x + dx * step,
                        rect.y + dy * step,
                        rect.width,
                        rect.height,
                    );
                    if r.x < 0
                        || r.y < 0
                        || r.right() > board.bounds.width
                        || r.bottom() > board.bounds.height
                        || board
                            .cards
                            .iter()
                            .enumerate()
                            .any(|(j, &other)| j != node && cards_too_close(r, other))
                    {
                        continue;
                    }
                    for follow in [false, true] {
                        trial.clone_from(&old_paths);
                        for (path, &id) in trial.iter_mut().zip(ids) {
                            if edges[id].source == node {
                                move_port(path, false, rect, r, follow);
                            }
                            if edges[id].target == node {
                                move_port(path, true, rect, r, follow);
                            }
                        }
                        if trial.iter().map(|p| length(p)).sum::<u32>() >= old_length {
                            continue;
                        }
                        if remaining == 0 {
                            break;
                        }
                        remaining -= 1;
                        install(board, node, r, ids, &trial);
                        if !board.validate(n, edges) || !clear_spacing(board, edges, ids) {
                            continue;
                        }
                        let q = quality::measure(board.routes.iter());
                        if q.improves_ref(&quality)
                            && best.as_ref().is_none_or(|(old, _)| q.preferred_free(old))
                        {
                            best = Some((
                                q,
                                Motion {
                                    rect: r,
                                    paths: trial.clone(),
                                },
                            ));
                        }
                    }
                }
            }
            if let Some((q, m)) = best {
                install(board, node, m.rect, ids, &m.paths);
                quality = q;
            } else {
                install(board, node, rect, ids, &old_paths);
            }
            if remaining == 0 {
                return Ok(());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tangent_can_stay_while_the_card_slides_or_follow_it() {
        let old = WorldRect::new(0, 0, 208, 60);
        let new = WorldRect::new(8, 12, 208, 60);
        let mut path = [
            WorldPoint::new(208, 30),
            WorldPoint::new(280, 30),
            WorldPoint::new(280, 80),
        ];
        let mut fixed = path;
        move_port(&mut fixed, false, old, new, false);
        assert_eq!(fixed[0], WorldPoint::new(216, 30));
        assert_eq!(fixed[1], path[1]);
        move_port(&mut path, false, old, new, true);
        assert_eq!(path[0], WorldPoint::new(216, 42));
        assert_eq!(path[1], WorldPoint::new(280, 42));
        assert_eq!(path[2], fixed[2]);
    }
}

mod motion;
pub(super) use motion::{compensate, finish_heads, neighbour_sum, spaced};
