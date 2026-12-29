//! Простую циклическую компоненту можно уложить по периметру, не растягивая
//! её вдоль топологических слоёв. Обе дорожки выравниваем по крайним карточкам.
use super::{
    BoardLayout, LayoutEdge, LayoutError, Route, WorldPoint, WorldRect,
    layers::{Component, Topology},
    quality,
    router::CARD_GAP,
};

fn cycle_order(
    component: &Component,
    topology: &Topology,
    edges: &[LayoutEdge],
) -> Option<Vec<usize>> {
    let n = component.nodes.len();
    if !(4..=12).contains(&n) || component.edges.len() != n {
        return None;
    }
    let mut neighbors = vec![Vec::<usize>::new(); n];
    for &id in &component.edges {
        let e = edges[id];
        let a = component.nodes.binary_search(&e.source).ok()?;
        let b = component.nodes.binary_search(&e.target).ok()?;
        if a == b || neighbors[a].contains(&b) {
            return None;
        }
        neighbors[a].push(b);
        neighbors[b].push(a);
    }
    if neighbors.iter().any(|n| n.len() != 2) {
        return None;
    }
    for l in &mut neighbors {
        l.sort_unstable_by_key(|&u| (topology.rank[component.nodes[u]], u));
    }
    let start = (0..n).min_by_key(|&u| (topology.rank[component.nodes[u]], u))?;
    let mut order = vec![start];
    let mut prev = start;
    let mut cur = neighbors[start][0];
    while cur != start {
        if order.contains(&cur) {
            return None;
        }
        order.push(cur);
        let next = neighbors[cur].iter().copied().find(|&v| v != prev)?;
        prev = cur;
        cur = next;
    }
    (order.len() == n).then_some(order)
}

#[derive(Clone, Copy)]
enum Axis {
    Horizontal,
    Vertical,
}
impl Axis {
    fn extent(self, r: WorldRect) -> i32 {
        match self {
            Self::Horizontal => r.width,
            Self::Vertical => r.height,
        }
    }
    fn cross(self) -> Self {
        match self {
            Self::Horizontal => Self::Vertical,
            Self::Vertical => Self::Horizontal,
        }
    }
    fn place(self, r: &mut WorldRect, along: i32, across: i32) {
        match self {
            Self::Horizontal => {
                r.x = along;
                r.y = across
            }
            Self::Vertical => {
                r.y = along;
                r.x = across
            }
        }
    }
}
/// Длина между центрами крайних карточек при минимальном расстоянии между гранями.
fn span(row: &[usize], cards: &[WorldRect], axis: Axis) -> i32 {
    row.windows(2)
        .map(|p| axis.extent(cards[p[0]]) / 2 + CARD_GAP + axis.extent(cards[p[1]]) / 2)
        .sum()
}
fn arrange(cards: &mut [WorldRect], cycle: &[usize], axis: Axis) {
    // Первая дорожка — снизу или слева: начинаем от исходного плагина.
    let split = cycle.len().div_ceil(2);
    let first = &cycle[..split];
    let mut rev = cycle[split..].to_vec();
    rev.reverse();
    let second = rev.as_slice();
    let tracks = [first, second];
    let span0 = span(first, cards, axis);
    let span1 = span(second, cards, axis);
    let total = span0.max(span1);
    let start = tracks
        .iter()
        .map(|t| axis.extent(cards[t[0]]) / 2)
        .max()
        .unwrap_or(0);
    let width: Vec<i32> = tracks
        .iter()
        .map(|row| {
            row.iter()
                .map(|&id| axis.cross().extent(cards[id]))
                .max()
                .unwrap_or(0)
        })
        .collect();
    for (index, row) in tracks.into_iter().enumerate() {
        let transverse = match (axis, index) {
            (Axis::Horizontal, 0) => width[1] + CARD_GAP,
            (Axis::Horizontal, _) => 0,
            (Axis::Vertical, 0) => 0,
            (Axis::Vertical, _) => width[0] + CARD_GAP,
        };
        let row_extra = total - span(row, cards, axis);
        let mut center = start;
        for (i, &id) in row.iter().enumerate() {
            let size = axis.extent(cards[id]);
            let across = transverse + (width[index] - axis.cross().extent(cards[id])) / 2;
            axis.place(&mut cards[id], center - size / 2, across);
            if let Some(&next) = row.get(i + 1) {
                let gaps = (row.len() - 1) as i32;
                let distributed = (i as i32 + 1) * row_extra / gaps - i as i32 * row_extra / gaps;
                center += size / 2 + CARD_GAP + axis.extent(cards[next]) / 2 + distributed;
            }
        }
    }
}

fn direct(a: WorldRect, b: WorldRect) -> Option<Vec<WorldPoint>> {
    let overlap = |a0: i32, a1: i32, b0: i32, b1: i32| {
        let lo = a0.max(b0) + 8;
        let hi = a1.min(b1) - 8;
        (lo <= hi).then_some(lo + (hi - lo) / 2)
    };
    if let Some(y) = overlap(a.y, a.bottom(), b.y, b.bottom()) {
        if a.right() + CARD_GAP <= b.x {
            return Some(vec![WorldPoint::new(a.right(), y), WorldPoint::new(b.x, y)]);
        }
        if b.right() + CARD_GAP <= a.x {
            return Some(vec![WorldPoint::new(a.x, y), WorldPoint::new(b.right(), y)]);
        }
    }
    if let Some(x) = overlap(a.x, a.right(), b.x, b.right()) {
        if a.bottom() + CARD_GAP <= b.y {
            return Some(vec![
                WorldPoint::new(x, a.bottom()),
                WorldPoint::new(x, b.y),
            ]);
        }
        if b.bottom() + CARD_GAP <= a.y {
            return Some(vec![
                WorldPoint::new(x, a.y),
                WorldPoint::new(x, b.bottom()),
            ]);
        }
    }
    None
}

pub(super) fn try_component(
    component: &Component,
    topology: &Topology,
    edges: &[LayoutEdge],
    board: &mut BoardLayout,
    size: (i32, i32),
    cancelled: &impl Fn() -> bool,
) -> Result<(i32, i32), LayoutError> {
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    let Some(cycle) = cycle_order(component, topology, edges) else {
        return Ok(size);
    };
    let local_edges: Vec<_> = component
        .edges
        .iter()
        .map(|&id| {
            let e = edges[id];
            LayoutEdge {
                source: component
                    .nodes
                    .binary_search(&e.source)
                    .expect("известная карточка"),
                target: component
                    .nodes
                    .binary_search(&e.target)
                    .expect("известная карточка"),
            }
        })
        .collect();
    let old_quality = quality::measure(component.edges.iter().map(|&id| &board.routes[id]));
    let old_area = i64::from(size.0) * i64::from(size.1);
    let mut best: Option<(BoardLayout, quality::Quality)> = None;
    for axis in [Axis::Horizontal, Axis::Vertical] {
        let mut cards: Vec<_> = component.nodes.iter().map(|&id| board.cards[id]).collect();
        arrange(&mut cards, &cycle, axis);
        let width = cards.iter().map(|r| r.right()).max().unwrap_or(0);
        let height = cards.iter().map(|r| r.bottom()).max().unwrap_or(0);
        if i64::from(width) * i64::from(height) * 5 > old_area * 6
            || width.max(height) > size.0.max(size.1)
        {
            continue;
        }
        let Some(routes) = local_edges
            .iter()
            .enumerate()
            .map(|(edge, e)| {
                Some(Route {
                    edge,
                    points: direct(cards[e.source], cards[e.target])?,
                })
            })
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let candidate = BoardLayout {
            cards,
            routes,
            bounds: WorldRect::new(0, 0, width, height),
        };
        if !candidate.validate(component.nodes.len(), &local_edges) {
            continue;
        }
        let q = quality::measure(candidate.routes.iter());
        if !q.improves_ref(&old_quality) {
            continue;
        }
        if best.as_ref().is_none_or(|(b, bq)| {
            q.preferred_free(bq)
                || q == *bq && width.max(height) < b.bounds.width.max(b.bounds.height)
        }) {
            best = Some((candidate, q));
        }
    }
    let Some((candidate, _)) = best else {
        return Ok(size);
    };
    let new = (candidate.bounds.width, candidate.bounds.height);
    for (&id, card) in component.nodes.iter().zip(candidate.cards) {
        board.cards[id] = card
    }
    for (&id, route) in component.edges.iter().zip(candidate.routes) {
        board.routes[id].points = route.points
    }
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn edge(source: usize, target: usize) -> LayoutEdge {
        LayoutEdge { source, target }
    }
    fn length(r: &Route) -> u32 {
        r.points
            .windows(2)
            .map(|p| p[0].x.abs_diff(p[1].x) + p[0].y.abs_diff(p[1].y))
            .sum()
    }
    #[test]
    fn directed_path_with_shortcut_becomes_square_with_four_direct_edges() {
        let edges = [edge(0, 1), edge(1, 2), edge(2, 3), edge(0, 3)];
        let board = super::super::layout(4, &edges, || false).unwrap();
        assert!(board.validate(4, &edges));
        assert_eq!(board.cards[0].y, board.cards[1].y);
        assert!(board.cards[0].x < board.cards[1].x);
        assert_eq!(board.cards[3].x, board.cards[0].x);
        assert_eq!(board.cards[2].x, board.cards[1].x);
        assert_eq!(board.cards[3].y, board.cards[2].y);
        assert!(board.cards[3].y < board.cards[0].y);
        assert!(
            board
                .routes
                .iter()
                .all(|r| r.points.len() == 2 && length(r) == CARD_GAP as u32)
        );
        assert_eq!(board, super::super::layout(4, &edges, || false).unwrap());
    }
    #[test]
    fn rings_of_different_sizes_and_orders_keep_all_edges() {
        for n in 4..=12 {
            for shift in [0, 1] {
                let v = |id: usize| (id + shift) % n;
                let mut edges: Vec<_> = (0..n - 1).map(|i| edge(v(i), v(i + 1))).collect();
                edges.push(edge(v(0), v(n - 1)));
                edges.reverse();
                let board = super::super::layout(n, &edges, || false).unwrap();
                assert!(board.validate(n, &edges));
                assert_eq!(board.cards.len(), n);
                assert!(board.routes.iter().all(|r| r.points.len() == 2), "{n}");
            }
        }
    }
    #[test]
    fn paths_and_cycles_with_chord_are_not_mistaken_for_simple_rings() {
        for edges in [
            vec![edge(0, 1), edge(1, 2), edge(2, 3)],
            vec![edge(0, 1), edge(0, 2), edge(1, 2), edge(2, 3), edge(3, 0)],
            vec![edge(0, 1), edge(1, 0), edge(1, 2), edge(2, 3)],
        ] {
            let topology = Topology::new(4, &edges);
            assert!(cycle_order(&topology.components[0], &topology, &edges).is_none());
        }
    }
}
