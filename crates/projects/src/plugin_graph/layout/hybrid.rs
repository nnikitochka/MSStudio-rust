//! Перестраиваем только один дополнительный топологический вариант. Связи,
//! размеры карточек и все требования к маршрутам остаются исходными.
use super::{
    BoardLayout, LayoutEdge, LayoutError, Route, WorldPoint, WorldRect, alternatives,
    clarify_routes, clearance, direct, elastic, finish_neighbours, layers, pocket, port_clarity,
    ports, quality, repair, shortest, tension,
};

// Порт можно перенести на другую грань, когда прежняя заметно хуже
// обращённой к соседу грани. Иначе сохраняем порядок и сторону портов.
fn preserve_ports(
    original: &BoardLayout,
    cards: &[WorldRect],
    edges: &[LayoutEdge],
) -> Option<Vec<(ports::Port, ports::Port)>> {
    use ports::Side;
    let fallback = ports::assign(edges, cards)?;
    let mut groups = vec![
        [
            Vec::<(usize, bool, i32)>::new(),
            Vec::new(),
            Vec::new(),
            Vec::new()
        ];
        cards.len()
    ];
    let sides = [Side::Left, Side::Right, Side::Top, Side::Bottom];
    for (id, e) in edges.iter().enumerate() {
        let path = &original.routes[id].points;
        for (out, n, p) in [
            (true, e.source, path[0]),
            (false, e.target, *path.last().unwrap()),
        ] {
            let r = original.cards[n];
            let (mut s, mut offset) = if p.x == r.x {
                (0, p.y - r.y)
            } else if p.x == r.right() {
                (1, p.y - r.y)
            } else if p.y == r.y {
                (2, p.x - r.x)
            } else if p.y == r.bottom() {
                (3, p.x - r.x)
            } else {
                return None;
            };
            {
                let r = cards[n];
                let q = cards[if out { e.target } else { e.source }];
                let cx = r.x + r.width / 2;
                let cy = r.y + r.height / 2;
                let tx = q.x + q.width / 2;
                let ty = q.y + q.height / 2;
                let fallback = if out { fallback[id].0 } else { fallback[id].1 };
                let face = match fallback.side {
                    Side::Left => 0,
                    Side::Right => 1,
                    Side::Top => 2,
                    Side::Bottom => 3,
                };
                let score = |s| {
                    let (px, py, behind) = match s {
                        0 => (r.x, cy, tx > cx),
                        1 => (r.right(), cy, tx < cx),
                        2 => (cx, r.y, ty > cy),
                        _ => (cx, r.bottom(), ty < cy),
                    };
                    (px - tx).abs() + (py - ty).abs() + if behind { r.width } else { 0 }
                };
                if face != s && score(s) > score(face) + 72 {
                    s = face;
                    offset = if s < 2 {
                        fallback.point.y - r.y
                    } else {
                        fallback.point.x - r.x
                    };
                }
            }
            groups[n][s].push((id, out, offset));
        }
    }
    let empty = ports::Port {
        point: WorldPoint::new(0, 0),
        side: Side::Left,
    };
    let mut result = vec![(empty, empty); edges.len()];
    for (n, g) in groups.iter_mut().enumerate() {
        let r = cards[n];
        for (i, list) in g.iter_mut().enumerate() {
            if list.is_empty() {
                continue;
            }
            let step = if i < 2 { 6 } else { 8 };
            let size = if i < 2 { r.height } else { r.width };
            let lo = (8 + step - 1) / step * step;
            let hi = (size - 8) / step * step;
            let space = (hi - lo) / (list.len().saturating_sub(1).max(1) as i32);
            let pitch = if space >= 2 * step { 2 * step } else { step };
            if lo + (list.len() - 1) as i32 * pitch > hi {
                return None;
            }
            list.sort_by_key(|&(id, out, off)| (off, id, out));
            let mut positions: Vec<_> = list
                .iter()
                .map(|&(_, _, off)| ((off + step / 2) / step * step).clamp(lo, hi))
                .collect();
            for j in 1..positions.len() {
                positions[j] = positions[j].max(positions[j - 1] + pitch)
            }
            if *positions.last().unwrap() > hi {
                let last = positions.len() - 1;
                positions[last] = hi;
                for j in (0..last).rev() {
                    positions[j] = positions[j].min(positions[j + 1] - pitch)
                }
            }
            for (&(id, out, _), offset) in list.iter().zip(positions) {
                let point = match i {
                    0 => WorldPoint::new(r.x, r.y + offset),
                    1 => WorldPoint::new(r.right(), r.y + offset),
                    2 => WorldPoint::new(r.x + offset, r.y),
                    _ => WorldPoint::new(r.x + offset, r.bottom()),
                };
                let port = ports::Port {
                    point,
                    side: sides[i],
                };
                if out {
                    result[id].0 = port
                } else {
                    result[id].1 = port
                }
            }
        }
    }
    Some(result)
}

/// Сравнение и принятие кандидата остаются у вызывающей стороны: этот метод
/// не меняет ни исходную карту, ни ссылку на базовый оптимизированный вариант.
pub(super) fn candidate(
    original: &BoardLayout,
    old: &BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<Option<BoardLayout>, LayoutError> {
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    let n = original.cards.len();
    if !(24..=72).contains(&n)
        || edges.len() > 128
        || [original, old].iter().any(|board| {
            board.routes.len() != edges.len()
                || board
                    .routes
                    .iter()
                    .map(|r| r.points.len().saturating_sub(1))
                    .sum::<usize>()
                    > 320
        })
        || !original.validate(n, edges)
        || !old.validate(n, edges)
    {
        return Ok(None);
    }
    // Не увеличиваем размер карточек. На время новой трассировки раздвигаем
    // их начала на 6%: следом обычное уплотнение вернёт свободные промежутки.
    let Some(mut cards) = tension::hybrid_positions(original, old, edges, cancelled)? else {
        return Ok(None);
    };
    let x0 = cards.iter().map(|r| r.x).min().unwrap_or(0);
    let y0 = cards.iter().map(|r| r.y).min().unwrap_or(0);
    for r in &mut cards {
        r.x = ((r.x - x0) * 106 / 100 + 4) / 8 * 8 + 72;
        r.y = ((r.y - y0) * 106 / 100 + 3) / 6 * 6 + 72;
    }
    let mut trial = BoardLayout {
        cards,
        routes: (0..edges.len())
            .map(|edge| Route {
                edge,
                points: vec![],
            })
            .collect(),
        bounds: WorldRect::default(),
    };
    let group = layers::Component {
        nodes: (0..n).collect(),
        edges: (0..edges.len()).collect(),
    };
    let Some(ports) = preserve_ports(original, &trial.cards, edges) else {
        return Ok(None);
    };
    let Some(size) = shortest::flexible_free(
        &group,
        &mut trial,
        &ports,
        &mut shortest::Budget::default(),
        cancelled,
    )?
    else {
        return Ok(None);
    };
    let size = shortest::separate(&group, &mut trial, size);
    trial.bounds = WorldRect::new(0, 0, size.0, size.1);
    if !trial.validate(n, edges) {
        return Ok(None);
    }
    let mut db = direct::Budget::default();
    direct::straighten(&group, &mut trial, edges, size, &mut db, cancelled)?;
    alternatives::improve(
        &mut trial,
        edges,
        &mut alternatives::Budget::default(),
        cancelled,
    )?;
    direct::straighten(&group, &mut trial, edges, size, &mut db, cancelled)?;
    // Отсекаем плохой промежуточный вариант раньше дорогого уточнения.
    // Допускаем небольшой резерв пересечений, который может убрать repair.
    let limit = quality::measure(original.routes.iter())
        .crossings()
        .max(quality::measure(old.routes.iter()).crossings());
    if quality::measure(trial.routes.iter()).crossings() > limit.saturating_add(limit.div_ceil(8)) {
        return Ok(None);
    }
    pocket::refine(&mut trial, edges, cancelled)?;
    repair::improve(&mut trial, edges, cancelled)?;
    elastic::improve(&mut trial, edges, cancelled)?;
    pocket::pendants(&mut trial, edges, cancelled)?;
    repair::refine(&mut trial, edges, cancelled)?;
    port_clarity::improve(&mut trial, edges, cancelled)?;
    clarify_routes(&mut trial, edges, cancelled)?;
    finish_neighbours(&mut trial, edges, cancelled)?;
    if !trial.validate(n, edges) {
        return Ok(None);
    }
    let refq = quality::measure(old.routes.iter());
    let mut sp = tension::StationRelaxProfile::new(refq.longest(), refq.tail());
    sp.terminal_weight = 8;
    let mut best = trial;
    for vert in [false, true] {
        if let Some(mut out) = tension::station_candidate(&best, edges, vert, sp, cancelled)? {
            port_clarity::improve(&mut out, edges, cancelled)?;
            if out.validate(n, edges)
                && quality::measure(out.routes.iter()).length()
                    <= quality::measure(best.routes.iter()).length() * 103 / 100
                && clearance::measure(&out, edges).0.body <= clearance::measure(&best, edges).0.body
            {
                best = out;
            }
        }
    }
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    Ok(Some(best))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn candidate_does_not_replace_small_or_cancelled_board() {
        let edges = [LayoutEdge {
            source: 0,
            target: 1,
        }];
        let board = super::super::layout(2, &edges, || false).unwrap();
        assert_eq!(candidate(&board, &board, &edges, &|| false).unwrap(), None);
        assert_eq!(
            candidate(&board, &board, &edges, &|| true),
            Err(LayoutError::Cancelled)
        );
    }
}
