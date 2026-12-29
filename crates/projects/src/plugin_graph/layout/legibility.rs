//! Сравниваем целые варианты карты, а не только красивый маршрут внутри варианта.
//! Решатель не имеет права укоротить сумму ценой одной длинной бывшей перемычки.
use super::{
    BoardLayout, LayoutEdge, LayoutError, Route, clearance, elastic, pocket, quality, stations,
    tension,
};

pub(super) fn length(route: &Route) -> u32 {
    route
        .points
        .windows(2)
        .map(|p| p[0].x.abs_diff(p[1].x) + p[0].y.abs_diff(p[1].y))
        .sum()
}

fn limited_routes(old: &BoardLayout, new: &BoardLayout) -> bool {
    old.routes.len() == new.routes.len()
        && old.routes.iter().zip(&new.routes).all(|(a, b)| {
            let before = length(a);
            // Для коротких связей оставляем небольшой абсолютный запас, а не
            // умножаем расстояние в разы. Дальние связи тоже имеют верхний предел.
            let allowance = (2 * super::ARROW_TIP_LENGTH as u32 + before / 5).min(64);
            a.edge == b.edge
                && length(b) <= before + allowance
                && !(a.points.len() == 2
                    && before <= 2 * super::COMPONENT_GAP as u32
                    && b.points.len() > 2)
        })
}

/// Площадь только занятого прямоугольника. Временный запас решателя по краям
/// не должен влиять ни на отбор, ни на кнопку подгонки масштаба.
fn used(b: &BoardLayout) -> Option<(i32, i32, i32, i32)> {
    let c = b.cards.first()?;
    let (mut x, mut y, mut u, mut v) = (c.x, c.y, c.right(), c.bottom());
    for r in &b.cards {
        x = x.min(r.x);
        y = y.min(r.y);
        u = u.max(r.right());
        v = v.max(r.bottom());
    }
    for p in b.routes.iter().flat_map(|r| &r.points) {
        x = x.min(p.x);
        y = y.min(p.y);
        u = u.max(p.x);
        v = v.max(p.y);
    }
    Some((x, y, u, v))
}
pub(super) fn area(b: &BoardLayout) -> i64 {
    used(b).map_or(0, |(x, y, u, v)| {
        i64::from(u - x + 2 * super::SHELF_PADDING) * i64::from(v - y + 2 * super::SHELF_PADDING)
    })
}
pub(super) fn frame(b: &mut BoardLayout) {
    if let Some((x, y, u, v)) = used(b) {
        let pad = super::SHELF_PADDING;
        let (dx, dy) = (pad - x, pad - y);
        for c in &mut b.cards {
            c.x += dx;
            c.y += dy;
        }
        for p in b.routes.iter_mut().flat_map(|r| &mut r.points) {
            p.x += dx;
            p.y += dy;
        }
        b.bounds = super::WorldRect::new(0, 0, u - x + 2 * pad, v - y + 2 * pad);
    }
}

struct Reference<'a> {
    board: &'a BoardLayout,
    quality: quality::Quality,
    white: clearance::Whitespace,
    stations: stations::StationScore,
    gap: u32,
    heads: Vec<(usize, bool, usize)>,
}

type Rank = (usize, (u32, u32, u32), u64, u32);
impl Reference<'_> {
    fn rank(
        &self,
        b: &BoardLayout,
        edges: &[LayoutEdge],
        cancelled: &impl Fn() -> bool,
    ) -> Result<Option<Rank>, LayoutError> {
        if !limited_routes(self.board, b)
            || area(b) * 100 > area(self.board) * 110
            || !b.validate(self.board.cards.len(), edges)
            || !pocket::align_does_not_add_short_legs(b, self.board)
        {
            return Ok(None);
        }
        let q = quality::measure(b.routes.iter());
        let Some(s) = stations::measure(b, cancelled)? else {
            return Ok(None);
        };
        let crossings_decrease = q.crossings() < self.quality.crossings();
        if q.crossings() > self.quality.crossings()
            || !s.no_worse(self.stations)
            || (!crossings_decrease
                && (s.key() >= self.stations.key()
                    || s.critical == self.stations.critical
                        && s.penalty.saturating_mul(10) > self.stations.penalty.saturating_mul(9)))
            || q.length() * 100 > self.quality.length() * if crossings_decrease { 105 } else { 102 }
            || u64::from(q.longest()) * 100
                > u64::from(self.quality.longest()) * if crossings_decrease { 110 } else { 104 }
            || u64::from(q.tail()) * 100
                > u64::from(self.quality.tail()) * if crossings_decrease { 110 } else { 104 }
            || u64::from(elastic::neighbour_sum(b, edges)) * 100
                > u64::from(self.gap) * if crossings_decrease { 107 } else { 104 }
            || !clearance::measure(b, edges).0.no_worse(self.white)
        {
            return Ok(None);
        }
        if (self.white.body != 0 || self.white.source_body != 0)
            && clearance::touched_heads(b, edges)
                .iter()
                .any(|id| self.heads.binary_search(id).is_err())
        {
            return Ok(None);
        }
        Ok(Some((q.crossings(), s.key(), q.length(), q.longest())))
    }
}
/// Открываем временные проходы лишь между конфликтующими линиями или
/// линиями и карточками. Если ни одно реальное пересечение не исчезло,
/// временные перемещения сразу отбрасываются.
fn detour(
    reference: &Reference<'_>,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<Option<BoardLayout>, LayoutError> {
    let b = reference.board;
    let profile = tension::StationRelaxProfile {
        tail_weight: 2,
        all_bends: true,
        routing_slack: 8,
        segment_slack: 100,
        read_weight: 4,
        ..tension::StationRelaxProfile::new(reference.quality.longest(), reference.quality.tail())
    };
    let Some(mut expanded) = tension::station_candidate(b, edges, false, profile, cancelled)?
    else {
        return Ok(None);
    };
    if !super::repair::reroute_crossings(&mut expanded, edges, b, cancelled)?
        || quality::measure(expanded.routes.iter()).crossings() >= reference.quality.crossings()
    {
        return Ok(None);
    }
    let normal = tension::StationRelaxProfile {
        routing_slack: 0,
        segment_slack: 64,
        read_weight: 8,
        terminal_weight: 6,
        ..profile
    };
    let credit = tension::StationCredit::new(b);
    tension::station_candidate_with_credit(
        &expanded,
        edges,
        false,
        normal,
        Some(&credit),
        cancelled,
    )
}
pub(super) fn improve(
    b: &mut BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    if !(24..=72).contains(&b.cards.len())
        || !(16..=128).contains(&edges.len())
        || b.routes
            .iter()
            .map(|r| r.points.len().saturating_sub(1))
            .sum::<usize>()
            > 320
    {
        return Ok(());
    }
    let quality = quality::measure(b.routes.iter());
    if !(8..=256).contains(&quality.crossings()) {
        return Ok(());
    }
    let Some(stations) = stations::measure(b, cancelled)? else {
        return Ok(());
    };
    let mut profile = tension::StationRelaxProfile::new(quality.longest(), quality.tail());
    profile.terminal_weight = 8;
    // При жёстком бюджете каждой стрелки достаточно обычного веса длинного хвоста.
    profile.tail_weight = 1;
    profile.route_growth = Some(tension::StationRouteGrowth {
        preserve_direct: true,
        balanced: true,
        ..Default::default()
    });
    let white = clearance::measure(b, edges).0;
    let heads = if white.body != 0 || white.source_body != 0 {
        clearance::touched_heads(b, edges)
    } else {
        Vec::new()
    };
    let refer = Reference {
        board: b,
        white,
        heads,
        gap: elastic::neighbour_sum(b, edges),
        quality,
        stations,
    };
    if let Some(mut alternate) = detour(&refer, edges, cancelled)?
        && refer.rank(&alternate, edges, cancelled)?.is_some()
    {
        frame(&mut alternate);
        if alternate.validate(b.cards.len(), edges) {
            *b = alternate;
            return Ok(());
        }
    }
    let mut best: Option<(Rank, BoardLayout)> = None;
    for vertical in [false, true] {
        let Some(candidate) = tension::station_candidate(b, edges, vertical, profile, cancelled)?
        else {
            continue;
        };
        if let Some(rank) = refer.rank(&candidate, edges, cancelled)?
            && best.as_ref().is_none_or(|(old, _)| rank < *old)
        {
            best = Some((rank, candidate))
        }
    }
    if let Some((_, mut chosen)) = best {
        frame(&mut chosen);
        if chosen.validate(b.cards.len(), edges) {
            *b = chosen;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{WorldPoint as P, WorldRect as R};
    use super::*;
    fn line(n: i32) -> BoardLayout {
        BoardLayout {
            cards: vec![R::new(510, 20, 208, 60), R::new(720 + n, 20, 208, 60)],
            routes: vec![Route {
                edge: 0,
                points: vec![P::new(718, 48), P::new(718 + n, 48)],
            }],
            bounds: R::new(0, 0, 5000, 6000),
        }
    }
    #[test]
    fn no_individual_edge_pays_for_another() {
        assert!(!limited_routes(&line(32), &line(380)));
        assert!(limited_routes(&line(32), &line(34)));
    }
    #[test]
    fn fit_bounds_follow_used_geometry_and_not_solver_workspace() {
        let mut b = line(32);
        let a = area(&b);
        let old = length(&b.routes[0]);
        frame(&mut b);
        assert_eq!(a, area(&b));
        assert_eq!(b.cards[0].x, 16);
        assert_eq!(b.cards[0].y, 16);
        assert_eq!(b.bounds.height, 92);
        assert_eq!(old, length(&b.routes[0]));
    }
}
