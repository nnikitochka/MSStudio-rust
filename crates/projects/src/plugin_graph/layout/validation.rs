use std::collections::{BTreeMap, BTreeSet};

use super::router::CARD_WIDTH;
use super::{
    BRIDGE_HALF_HEIGHT, BRIDGE_TRIM, BoardLayout, LayoutEdge, LayoutError, MAX_COORDINATE,
    MAX_EDGES, MAX_NODES, MAX_ROUTE_POINTS, WorldPoint, WorldRect,
};

pub(super) fn check_input(node_count: usize, edges: &[LayoutEdge]) -> Result<(), LayoutError> {
    if node_count > MAX_NODES || edges.len() > MAX_EDGES {
        return Err(LayoutError::TooLarge);
    }
    let mut pairs = BTreeSet::new();
    if edges.iter().any(|edge| {
        edge.source >= node_count
            || edge.target >= node_count
            || !pairs.insert((edge.source, edge.target))
    }) {
        return Err(LayoutError::InvalidInput);
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Segment {
    fixed: i32,
    low: i32,
    high: i32,
    route: usize,
}

impl Segment {
    fn intersects(self, perpendicular: Self) -> bool {
        self.low <= perpendicular.fixed
            && perpendicular.fixed <= self.high
            && perpendicular.low <= self.fixed
            && self.fixed <= perpendicular.high
    }

    fn key(self) -> (i32, i32) {
        (self.fixed, self.low)
    }
}

pub(super) fn validate(board: &BoardLayout, node_count: usize, edges: &[LayoutEdge]) -> bool {
    if check_input(node_count, edges).is_err()
        || board.cards.len() != node_count
        || board.routes.len() != edges.len()
    {
        return false;
    }
    if node_count == 0 {
        return board.bounds == WorldRect::default();
    }
    if !valid_bounds(board) {
        return false;
    }
    let cards_by_x = CardIndex::new(&board.cards);
    let mut horizontal = Vec::new();
    let mut vertical = Vec::new();
    for (index, route) in board.routes.iter().enumerate() {
        let edge = edges[index];
        let source = board.cards[edge.source];
        let target = board.cards[edge.target];
        if route.edge != index || !valid_ports(&route.points, source, target) {
            return false;
        }
        let mut path = [None::<Segment>; MAX_ROUTE_POINTS - 1];
        for (i, pair) in route.points.windows(2).enumerate() {
            let from = pair[0];
            let to = pair[1];
            if !inside(board.bounds, from)
                || !inside(board.bounds, to)
                || cards_by_x.collision(from, to, edge, i == 0, i + 2 == route.points.len())
            {
                return false;
            }
            let segment = if from.y == to.y {
                if from.y != to.y || (to.x - from.x).abs() <= BRIDGE_TRIM * 2 {
                    return false;
                }
                let span = Segment {
                    fixed: from.y,
                    low: from.x.min(to.x),
                    high: from.x.max(to.x),
                    route: index,
                };
                horizontal.push(span);
                span
            } else {
                if from.x != to.x || (to.y - from.y).abs() < BRIDGE_HALF_HEIGHT * 2 {
                    return false;
                }
                let span = Segment {
                    fixed: from.x,
                    low: from.y.min(to.y),
                    high: from.y.max(to.y),
                    route: index,
                };
                vertical.push(span);
                span
            };
            // Пересечения собственного ломаного пути допустимы только в соседних поворотах.
            for (previous, span) in path[..i.saturating_sub(1)].iter().enumerate() {
                if (route.points[previous].y == route.points[previous + 1].y) != (from.y == to.y)
                    && span.is_some_and(|span| segment.intersects(span))
                {
                    return false;
                }
            }
            path[i] = Some(segment);
        }
    }

    horizontal.sort_unstable_by_key(|s| s.key());
    vertical.sort_unstable_by_key(|s| s.key());
    disjoint_tracks(&horizontal)
        && disjoint_tracks(&vertical)
        && clear_bends(&horizontal, &vertical, BRIDGE_TRIM)
        && clear_bends(&vertical, &horizontal, BRIDGE_HALF_HEIGHT)
}

fn valid_bounds(board: &BoardLayout) -> bool {
    let bounds = board.bounds;
    if bounds.x != 0
        || bounds.y != 0
        || !(1..=MAX_COORDINATE).contains(&bounds.width)
        || !(1..=MAX_COORDINATE).contains(&bounds.height)
    {
        return false;
    }
    for (index, &card) in board.cards.iter().enumerate() {
        if card.width != CARD_WIDTH
            || !(1..=bounds.height).contains(&card.height)
            || !inside(bounds, WorldPoint::new(card.x, card.y))
            || !inside(bounds, WorldPoint::new(card.right(), card.bottom()))
        {
            return false;
        }
        if board.cards[..index].iter().any(|&other| {
            card.x < other.right()
                && card.right() > other.x
                && card.y < other.bottom()
                && card.bottom() > other.y
        }) {
            return false;
        }
    }
    true
}

fn valid_ports(path: &[WorldPoint], source: WorldRect, target: WorldRect) -> bool {
    if !(2..=MAX_ROUTE_POINTS).contains(&path.len()) {
        return false;
    }
    if !path
        .windows(3)
        .all(|p| (p[0].y == p[1].y) != (p[1].y == p[2].y))
    {
        return false;
    }
    fn outward(p: WorldPoint, q: WorldPoint, r: WorldRect) -> bool {
        // Наконечник имеет ненулевую длину и запас от угла карточки.
        let m = 8;
        ((p.x == r.x && q.x <= p.x - m) || (p.x == r.right() && q.x >= p.x + m))
            && p.y == q.y
            && p.y >= r.y + m
            && p.y <= r.bottom() - m
            || ((p.y == r.y && q.y <= p.y - m) || (p.y == r.bottom() && q.y >= p.y + m))
                && p.x == q.x
                && p.x >= r.x + m
                && p.x <= r.right() - m
    }
    outward(path[0], path[1], source) && outward(path[path.len() - 1], path[path.len() - 2], target)
}

fn inside(rect: WorldRect, point: WorldPoint) -> bool {
    point.x >= rect.x && point.x <= rect.right() && point.y >= rect.y && point.y <= rect.bottom()
}

fn disjoint_tracks(sorted: &[Segment]) -> bool {
    sorted
        .windows(2)
        .all(|pair| pair[0].fixed != pair[1].fixed || pair[0].high + BRIDGE_TRIM * 2 <= pair[1].low)
}

fn clear_bends(lines: &[Segment], perpendicular: &[Segment], margin: i32) -> bool {
    // Только узкая окрестность концов, а не перечисление всех пересечений графа.
    lines.iter().all(|line| {
        [line.low, line.high].into_iter().all(|end| {
            (end - margin..=end + margin).all(|fixed| {
                let index = perpendicular.partition_point(|s| s.key() <= (fixed, line.fixed));
                if index == 0 {
                    return true;
                }
                let other = perpendicular[index - 1];
                other.route == line.route || other.fixed != fixed || other.high < line.fixed
            })
        })
    })
}

struct CardIndex {
    columns: BTreeMap<i32, Vec<(usize, WorldRect)>>,
}

impl CardIndex {
    fn new(cards: &[WorldRect]) -> Self {
        let mut columns = BTreeMap::<i32, Vec<(usize, WorldRect)>>::new();
        for (id, &card) in cards.iter().enumerate() {
            columns.entry(card.x).or_default().push((id, card));
        }
        for column in columns.values_mut() {
            column.sort_unstable_by_key(|(_, card)| card.y);
        }
        Self { columns }
    }

    fn collision(
        &self,
        from: WorldPoint,
        to: WorldPoint,
        edge: LayoutEdge,
        starts: bool,
        ends: bool,
    ) -> bool {
        let min_x = from.x.min(to.x);
        let max_x = from.x.max(to.x);
        let min_y = from.y.min(to.y);
        let max_y = from.y.max(to.y);
        let margin = BRIDGE_TRIM;
        self.columns
            .range((min_x - CARD_WIDTH - margin)..=(max_x + margin))
            .any(|(_, column)| {
                let start = column.partition_point(|(_, card)| card.bottom() + margin <= min_y);
                column[start..]
                    .iter()
                    .take_while(|(_, card)| card.y - margin < max_y)
                    .any(|&(id, card)| {
                        let m = if (id == edge.source && starts) || (id == edge.target && ends) {
                            0
                        } else {
                            margin
                        };
                        min_x < card.right() + m
                            && max_x > card.x - m
                            && min_y < card.bottom() + m
                            && max_y > card.y - m
                    })
            })
    }
}
