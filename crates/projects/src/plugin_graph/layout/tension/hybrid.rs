//! Гибридное размещение: прежние короткие соседи притягиваются друг к другу,
//! но уже удачное взаимное расположение карточек не ломается произвольно.
use super::super::{BoardLayout, LayoutEdge, LayoutError, WorldRect};
use super::{
    Axis, Builder, CARD_GAP, MAX_FLOW_CALLS, MAX_STEPS, MAX_SWEEPS, Solve, Stop, Term, Work,
    solve_axis,
};
use std::collections::VecDeque;

// Тридцать единиц оставляют свободный проход после округления к сетке.
// Радиус ограничивает смещение каждой начальной карточки; большую часть
// графа двигаем не более половины радиуса. Это локальная адаптация, а не
// повторный неограниченный поиск расстановки.
const RADIUS: i32 = 300;
const GAP: i32 = 30;
const INERTIA: i32 = 1;
const HOT: i32 = 3;

fn hybrid_gap(a: WorldRect, b: WorldRect) -> u32 {
    (a.x - b.right()).max(b.x - a.right()).max(0) as u32
        + (a.y - b.bottom()).max(b.y - a.bottom()).max(0) as u32
}
fn hybrid_length(r: &super::super::Route) -> u32 {
    r.points
        .windows(2)
        .map(|p| p[0].x.abs_diff(p[1].x) + p[0].y.abs_diff(p[1].y))
        .sum()
}
fn hybrid_axis_gap(axis: Axis, a: WorldRect, b: WorldRect) -> i32 {
    let (x, w, _, _) = axis.rect(a);
    let (y, h, _, _) = axis.rect(b);
    (x - y - h).max(y - x - w).max(0)
}
fn hybrid_soft(b: &mut Builder, a: Term, z: Term, gap: i32, weight: i32) -> Solve<()> {
    if a.var == z.var || weight == 0 {
        return Ok(());
    }
    let h = b.variable((b.pos(a) + gap).max(b.pos(z)))?;
    b.gt(a, h, gap)?;
    b.gt(z, h, 0)?;
    b.cost[h.var] += weight;
    b.cost[z.var] -= weight;
    Ok(())
}
fn hybrid_axis(
    cards: &mut [WorldRect],
    original: &BoardLayout,
    old: &BoardLayout,
    edges: &[LayoutEdge],
    axis: Axis,
    guides: &[(i32, i32, i32)],
    work: &mut Work<'_>,
) -> Solve<usize> {
    let step = match axis {
        Axis::X => 8,
        Axis::Y => 6,
    };
    let axis_i = match axis {
        Axis::X => 0,
        Axis::Y => 1,
    };
    let mut b = Builder::new(true);
    let anchor = Term { var: 0, offset: 0 };
    let mut terms = vec![];
    let (_, extent, _, _) = axis.rect(original.bounds);
    let radius = RADIUS / step;
    for (i, &r) in cards.iter().enumerate() {
        let (x, w, _, _) = axis.rect(r);
        let (ref_x, _, _, _) = axis.rect(original.cards[i]);
        let p = b.variable((x + step / 2).div_euclid(step))?;
        let q = p.plus(w / step);
        terms.push((p, q));
        let intensity = guides[i].2;
        let permitted = if intensity > 0 { radius } else { radius / 2 };
        let r = (ref_x + step / 2).div_euclid(step);
        b.gt(anchor, p, (r - permitted).max(8 / step))?;
        b.gt(q, anchor.plus((extent + RADIUS) / step), 0)?;
        b.gt(p, anchor.plus(r + permitted), 0)?;
        let desired = r;
        let now = b.pos(p);
        if now < desired {
            b.prefer(anchor, p, desired, INERTIA)?
        } else if now > desired {
            b.prefer(p, anchor, -desired, INERTIA)?
        }
        if intensity > 0 {
            let d = if axis_i == 0 {
                guides[i].0
            } else {
                guides[i].1
            };
            let target = (ref_x + d + step / 2)
                .div_euclid(step)
                .clamp((r - permitted).max(8 / step), r + permitted);
            if b.pos(p) < target {
                b.prefer(anchor, p, target, 2)?
            } else if b.pos(p) > target {
                b.prefer(p, anchor, -target, 2)?
            }
        }
    }
    for i in 0..cards.len() {
        work.check()?;
        work.spend(i)?;
        for j in 0..i {
            let a = cards[i];
            let z = cards[j];
            let x = hybrid_axis_gap(Axis::X, a, z);
            let y = hybrid_axis_gap(Axis::Y, a, z);
            // Сохраняем один существующий разделяющий порядок карточек, иначе
            // независимые сдвиги по осям могли бы наложить их друг на друга.
            let separating_axis = if x < CARD_GAP && y >= CARD_GAP {
                1
            } else if y < CARD_GAP && x >= CARD_GAP {
                0
            } else {
                usize::from(y >= x)
            };
            if separating_axis != axis_i {
                continue;
            }
            let (a0, aw, _, _) = axis.rect(a);
            let (z0, zw, _, _) = axis.rect(z);
            let (lo, hi) = if a0 + aw <= z0 {
                (terms[i].1, terms[j].0)
            } else if z0 + zw <= a0 {
                (terms[j].1, terms[i].0)
            } else {
                return Err(Stop::Invalid);
            };
            b.gt(lo, hi, (GAP + step - 1) / step)?;
        }
    }
    for (id, e) in edges.iter().enumerate() {
        if e.source == e.target {
            continue;
        }
        let a = e.source;
        let z = e.target;
        let old_len = hybrid_length(&old.routes[id]);
        let new_len = hybrid_length(&original.routes[id]);
        let increase = new_len.saturating_sub(old_len);
        let short = old_len.min(new_len);
        let weight = 1 + (increase / 32).min(8) as i32 * if old_len <= 128 { HOT } else { 1 };
        let sep_a = terms[a];
        let sep_z = terms[z];
        // Точная выпуклая цена расстояния между проекциями карточек, без
        // запрета изменить знак или пересечь проекции при переносе блока.
        hybrid_soft(&mut b, sep_z.0, sep_a.1, 0, weight)?;
        hybrid_soft(&mut b, sep_a.0, sep_z.1, 0, weight)?;
        if short <= 128 {
            let old_gap = hybrid_axis_gap(axis, old.cards[a], old.cards[z]);
            let now_gap = hybrid_axis_gap(axis, original.cards[a], original.cards[z]);
            let allowed = (old_gap.min(now_gap) + 12 + step - 1) / step;
            // Дополнительная цена именно за ранее короткую связь. Это мягкая
            // оценка, а не неразрешимый жёсткий запрет на временный перенос.
            let weight = weight.min(16) * 2;
            hybrid_soft(&mut b, sep_z.0, sep_a.1, -allowed, weight)?;
            hybrid_soft(&mut b, sep_a.0, sep_z.1, -allowed, weight)?;
        }
    }
    let moves = solve_axis(&mut b, work)?;
    for (r, (p, _)) in cards.iter_mut().zip(terms) {
        axis.move_card(r, b.pos(p) * step)
    }
    Ok(moves)
}
/// Используем существующий ограниченный решатель. При исчерпании бюджета
/// или несовместимых ограничениях пробу можно целиком отбросить.
pub(in super::super) fn positions(
    original: &BoardLayout,
    old: &BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<Option<Vec<WorldRect>>, LayoutError> {
    match positions_inner(original, old, edges, cancelled) {
        Ok(cards) => Ok(Some(cards)),
        Err(Stop::Cancelled) => Err(LayoutError::Cancelled),
        Err(Stop::Limit | Stop::Invalid) => Ok(None),
    }
}
fn positions_inner(
    original: &BoardLayout,
    old: &BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Solve<Vec<WorldRect>> {
    if cancelled() {
        return Err(Stop::Cancelled);
    }
    if !(24..=72).contains(&original.cards.len())
        || edges.len() > 128
        || !original.validate(original.cards.len(), edges)
        || !old.validate(original.cards.len(), edges)
    {
        return Err(Stop::Invalid);
    }
    let n = original.cards.len();
    let mut guides = vec![(0_i32, 0_i32, 0_i32); n];
    let mut adj = vec![vec![]; n];
    let mut deg = vec![0_i32; n];
    for (id, e) in edges.iter().enumerate() {
        adj[e.source].push((e.target, id));
        adj[e.target].push((e.source, id));
        deg[e.source] += 1;
        deg[e.target] += 1;
    }
    let mut signals = vec![];
    for (id, e) in edges.iter().enumerate() {
        if cancelled() {
            return Err(Stop::Cancelled);
        }
        let prior = hybrid_length(&old.routes[id]);
        let current = hybrid_length(&original.routes[id]);
        if prior > 160 || current < prior + 64 {
            continue;
        }
        let a = original.cards[e.source];
        let z = original.cards[e.target];
        let gap = hybrid_gap(a, z);
        if gap <= prior + 24 {
            continue;
        }
        let dx = (z.x + z.width / 2) - (a.x + a.width / 2);
        let dy = (z.y + z.height / 2) - (a.y + a.height / 2);
        let scale = (gap - prior - 24).min(RADIUS as u32 * 2) as i32;
        let mag = (dx.abs() + dy.abs()).max(1);
        let x = dx * scale / mag;
        let y = dy * scale / mag;
        let d = (deg[e.source] + deg[e.target]).max(1);
        signals.push((e.source, x * deg[e.target] / d, y * deg[e.target] / d, 4));
        signals.push((e.target, -x * deg[e.source] / d, -y * deg[e.source] / d, 4));
    }
    for (start, x, y, w) in signals {
        if cancelled() {
            return Err(Stop::Cancelled);
        }
        let mut seen = vec![false; n];
        let mut queue = VecDeque::from([(start, 0)]);
        seen[start] = true;
        while let Some((u, d)) = queue.pop_front() {
            let w = (w >> d).max(1);
            guides[u].0 += x * w;
            guides[u].1 += y * w;
            guides[u].2 += w;
            if d >= 2 {
                continue;
            }
            for &(v, i) in &adj[u] {
                if seen[v] || hybrid_length(&original.routes[i]) > 112 {
                    continue;
                }
                seen[v] = true;
                queue.push_back((v, d + 1));
            }
        }
    }
    for (x, y, w) in &mut guides {
        if *w > 0 {
            *x /= *w;
            *y /= *w;
        }
    }
    let mut cards = original.cards.clone();
    let mut work = Work {
        remaining: MAX_STEPS,
        flows: MAX_FLOW_CALLS,
        cancelled,
    };
    for _ in 0..MAX_SWEEPS {
        work.check()?;
        let a = hybrid_axis(
            &mut cards,
            original,
            old,
            edges,
            Axis::X,
            &guides,
            &mut work,
        )?;
        let b = hybrid_axis(
            &mut cards,
            original,
            old,
            edges,
            Axis::Y,
            &guides,
            &mut work,
        )?;
        if a + b == 0 {
            break;
        }
    }
    if !cards.iter().enumerate().all(|(i, a)| {
        cards[..i].iter().all(|b| {
            (a.x - b.right())
                .max(b.x - a.right())
                .max(a.y - b.bottom())
                .max(b.y - a.bottom())
                >= CARD_GAP
        })
    }) {
        return Err(Stop::Invalid);
    }
    Ok(cards)
}

#[cfg(test)]
mod tests {
    use super::super::super::{Route, WorldPoint, router::CARD_WIDTH};
    use super::*;

    fn fixture(gap: i32) -> (BoardLayout, [LayoutEdge; 1]) {
        let mut cards = vec![
            WorldRect::new(24, 24, CARD_WIDTH, 60),
            WorldRect::new(24 + CARD_WIDTH + gap, 24, CARD_WIDTH, 60),
        ];
        for i in 0..22 {
            cards.push(WorldRect::new(
                24 + (i % 6) * 264,
                144 + (i / 6) * 120,
                CARD_WIDTH,
                60,
            ));
        }
        let routes = vec![Route {
            edge: 0,
            points: vec![
                WorldPoint::new(cards[0].right(), 54),
                WorldPoint::new(cards[1].x, 54),
            ],
        }];
        (
            BoardLayout {
                cards,
                routes,
                bounds: WorldRect::new(0, 0, 1800, 680),
            },
            [LayoutEdge {
                source: 0,
                target: 1,
            }],
        )
    }

    #[test]
    fn previously_short_neighbour_gets_closer_without_card_collisions() {
        let (original, edges) = fixture(176);
        let (old, _) = fixture(40);
        assert!(original.validate(24, &edges) && old.validate(24, &edges));
        let out = positions(&original, &old, &edges, &|| false)
            .unwrap()
            .unwrap();
        assert!(hybrid_gap(out[0], out[1]) < hybrid_gap(original.cards[0], original.cards[1]));
        for (i, c) in out.iter().enumerate() {
            assert_eq!(
                (c.width, c.height),
                (original.cards[i].width, original.cards[i].height)
            );
            assert!(
                out[..i]
                    .iter()
                    .all(|b| hybrid_axis_gap(Axis::X, *c, *b).max(hybrid_axis_gap(
                        Axis::Y,
                        *c,
                        *b
                    )) >= CARD_GAP)
            );
        }
        assert_eq!(
            positions(&original, &old, &edges, &|| false).unwrap(),
            Some(out)
        );
    }
    #[test]
    fn hybrid_solver_propagates_cancel_and_invalid_reference() {
        let (original, edges) = fixture(176);
        let (mut old, _) = fixture(40);
        let calls = std::cell::Cell::new(0);
        assert_eq!(
            positions(&original, &old, &edges, &|| {
                let c = calls.get() + 1;
                calls.set(c);
                c >= 4
            }),
            Err(LayoutError::Cancelled)
        );
        old.routes.clear();
        assert_eq!(positions(&original, &old, &edges, &|| false).unwrap(), None);
    }
}
