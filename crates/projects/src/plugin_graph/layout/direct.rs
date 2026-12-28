//! Устраняем ненужные повороты между обращёнными друг к другу карточками.
//! Подходы к портам можно выровнять в свободной общей полосе без изменения
//! положения карточек или соседних стрелок.

use std::{cmp::Reverse, mem};

use super::{
    BoardLayout, LayoutEdge, LayoutError, Route, WorldPoint, WorldRect, layers::Component, quality,
};

const MAX_NODES: usize = 96;
const MAX_EDGES: usize = 192;
const MAX_LANES: usize = 4096;
const MAX_ATTEMPTS: usize = 16;
const MAX_WORK: usize = 1_000_000;
const PORT_MARGIN: i32 = 8;
const SEPARATION: i32 = 8;

pub(super) struct Budget {
    left: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self { left: MAX_WORK }
    }
}

impl Budget {
    fn spend(&mut self, work: usize) -> bool {
        if let Some(left) = self.left.checked_sub(work) {
            self.left = left;
            true
        } else {
            self.left = 0;
            false
        }
    }
}

/// Координаты вдоль прямой и поперёк неё; одинаковая логика для всех четырёх сторон.
#[derive(Clone, Copy)]
struct Corridor {
    horizontal: bool,
    start: i32,
    end: i32,
    low: i32,
    high: i32,
}

impl Corridor {
    fn between(a: WorldRect, b: WorldRect) -> Option<Self> {
        for horizontal in [true, false] {
            let (a0, a1, al, ah, b0, b1, bl, bh) = if horizontal {
                (
                    a.x,
                    a.right(),
                    a.y,
                    a.bottom(),
                    b.x,
                    b.right(),
                    b.y,
                    b.bottom(),
                )
            } else {
                (
                    a.y,
                    a.bottom(),
                    a.x,
                    a.right(),
                    b.y,
                    b.bottom(),
                    b.x,
                    b.right(),
                )
            };
            let (start, end) = if a1 + PORT_MARGIN <= b0 {
                (a1, b0)
            } else if b1 + PORT_MARGIN <= a0 {
                (a0, b1)
            } else {
                continue;
            };
            let low = al.max(bl) + PORT_MARGIN;
            let high = ah.min(bh) - PORT_MARGIN;
            if low <= high {
                return Some(Self {
                    horizontal,
                    start,
                    end,
                    low,
                    high,
                });
            }
        }
        None
    }

    fn along(self, p: WorldPoint) -> i32 {
        if self.horizontal { p.x } else { p.y }
    }

    fn lane(self, p: WorldPoint) -> i32 {
        if self.horizontal { p.y } else { p.x }
    }

    fn path(self, lane: i32) -> Vec<WorldPoint> {
        [self.start, self.end]
            .into_iter()
            .map(|x| {
                if self.horizontal {
                    WorldPoint::new(x, lane)
                } else {
                    WorldPoint::new(lane, x)
                }
            })
            .collect()
    }

    fn length(self) -> u32 {
        self.start.abs_diff(self.end)
    }

    fn candidates(
        self,
        board: &BoardLayout,
        edges: &[LayoutEdge],
        id: usize,
        segments: usize,
        budget: &mut Budget,
    ) -> Vec<i32> {
        let n = (self.high - self.low + 1) as usize;
        if n > MAX_LANES || !budget.spend(n + segments * 4 + board.cards.len()) {
            return vec![];
        }
        // Разностные массивы исключают недопустимые полосы и считают реальные
        // пересечения за один проход по рёбрам, а не для каждого координатного шага.
        let mut blocked = vec![0_i32; n + 1];
        let mut crossings = vec![0_i32; n + 1];
        let mark = |v: &mut [i32], lo: i32, hi: i32| {
            let lo = lo.max(self.low);
            let hi = hi.min(self.high);
            if lo <= hi {
                v[(lo - self.low) as usize] += 1;
                v[(hi - self.low + 1) as usize] -= 1;
            }
        };
        let (run_low, run_high) = (self.start.min(self.end), self.start.max(self.end));
        let overlap = |lo: i32, hi: i32| lo < run_high && run_low < hi;
        for (i, &rect) in board.cards.iter().enumerate() {
            if i == edges[id].source || i == edges[id].target {
                continue;
            }
            let p = WorldPoint::new(rect.x, rect.y);
            let q = WorldPoint::new(rect.right(), rect.bottom());
            if overlap(
                self.along(p) - super::BRIDGE_TRIM,
                self.along(q) + super::BRIDGE_TRIM,
            ) {
                mark(
                    &mut blocked,
                    self.lane(p) - super::BRIDGE_TRIM + 1,
                    self.lane(q) + super::BRIDGE_TRIM - 1,
                );
            }
        }
        for r in &board.routes {
            if r.edge == id {
                continue;
            }
            for p in r.points.windows(2) {
                let (a, b) = (p[0], p[1]);
                if self.lane(a) == self.lane(b) {
                    if overlap(
                        self.along(a).min(self.along(b)),
                        self.along(a).max(self.along(b)),
                    ) {
                        // Нельзя «выпрямить» стрелку ценой двух почти
                        // совпадающих полос или тесных портов общей стороны.
                        let lane = self.lane(a);
                        mark(&mut blocked, lane - SEPARATION + 1, lane + SEPARATION - 1);
                    }
                } else {
                    let fixed = self.along(a);
                    let low = self.lane(a).min(self.lane(b));
                    let high = self.lane(a).max(self.lane(b));
                    if run_low < fixed && fixed < run_high {
                        mark(&mut crossings, low + 1, high - 1);
                    }
                    // Просвет пересечения не должен задевать порт или
                    // поворот. Те же пределы затем проверяет общий валидатор.
                    let end_margin = if self.horizontal {
                        super::BRIDGE_TRIM
                    } else {
                        super::BRIDGE_HALF_HEIGHT
                    };
                    let bend_margin = if self.horizontal {
                        super::BRIDGE_HALF_HEIGHT
                    } else {
                        super::BRIDGE_TRIM
                    };
                    if fixed.abs_diff(run_low) <= end_margin as u32
                        || fixed.abs_diff(run_high) <= end_margin as u32
                    {
                        mark(&mut blocked, low, high);
                    }
                    if run_low <= fixed && fixed <= run_high {
                        mark(&mut blocked, low - bend_margin, low + bend_margin);
                        mark(&mut blocked, high - bend_margin, high + bend_margin);
                    }
                }
            }
        }

        let old = &board.routes[id].points;
        let old_first = self.lane(old[0]);
        let old_last = self.lane(old[old.len() - 1]);
        let mut occupied = 0;
        let mut count = 0;
        let mut candidates = Vec::new();
        for i in 0..n {
            occupied += blocked[i];
            count += crossings[i];
            if occupied == 0 {
                let lane = self.low + i as i32;
                // При равном числе пересечений сначала сохраняем
                // положение прежних портов, избегая ненужного визуального сдвига.
                let drift = lane.abs_diff(old_first) + lane.abs_diff(old_last);
                let center = lane.abs_diff(self.low + (self.high - self.low) / 2);
                candidates.push((count, drift, center, lane));
            }
        }
        candidates.sort_unstable();
        candidates.truncate(MAX_ATTEMPTS);
        candidates.into_iter().map(|(_, _, _, lane)| lane).collect()
    }
}

fn length(points: &[WorldPoint]) -> u32 {
    points
        .windows(2)
        .map(|p| p[0].x.abs_diff(p[1].x) + p[0].y.abs_diff(p[1].y))
        .sum()
}

/// Работаем с одной ещё не упакованной компонентой: соседние компоненты
/// пока используют те же координаты и не являются препятствиями.
pub(super) fn straighten(
    component: &Component,
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    size: (i32, i32),
    budget: &mut Budget,
    cancelled: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    if component.nodes.len() > MAX_NODES
        || component.edges.len() > MAX_EDGES
        || component.edges.is_empty()
        || budget.left == 0
    {
        return Ok(());
    }
    let local_edges: Vec<_> = component
        .edges
        .iter()
        .map(|&id| {
            let e = edges[id];
            LayoutEdge {
                source: component
                    .nodes
                    .binary_search(&e.source)
                    .expect("known node"),
                target: component
                    .nodes
                    .binary_search(&e.target)
                    .expect("known node"),
            }
        })
        .collect();
    let mut local = BoardLayout {
        cards: component.nodes.iter().map(|&id| board.cards[id]).collect(),
        routes: component
            .edges
            .iter()
            .enumerate()
            .map(|(edge, &id)| Route {
                edge,
                points: board.routes[id].points.clone(),
            })
            .collect(),
        bounds: WorldRect::new(0, 0, size.0, size.1),
    };
    let mut order = Vec::new();
    for (id, e) in local_edges.iter().enumerate() {
        let points = &local.routes[id].points;
        if points.len() <= 2 {
            continue;
        }
        if let Some(c) = Corridor::between(local.cards[e.source], local.cards[e.target]) {
            if let Some(saved) = length(points)
                .checked_sub(c.length())
                .filter(|&saved| saved > 0)
            {
                order.push((Reverse(saved), id, c));
            }
        }
    }
    if order.is_empty() {
        return Ok(());
    }
    order.sort_unstable_by_key(|&(saved, id, _)| (saved, id));
    let segment_count = |b: &BoardLayout| {
        b.routes
            .iter()
            .map(|r| r.points.len().saturating_sub(1))
            .sum::<usize>()
    };
    let validation_cost = |b: &BoardLayout| segment_count(b) * 8 + b.cards.len() * b.cards.len();
    if !budget.spend(validation_cost(&local)) || !local.validate(local.cards.len(), &local_edges) {
        return Ok(());
    }
    for (_, id, c) in order {
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
        let candidates = c.candidates(&local, &local_edges, id, segment_count(&local), budget);
        if candidates.is_empty() {
            continue;
        }
        let before = quality::measure(local.routes.iter());
        for lane in candidates {
            if cancelled() {
                return Err(LayoutError::Cancelled);
            }
            if !budget.spend(validation_cost(&local)) {
                return Ok(());
            }
            let old = mem::replace(&mut local.routes[id].points, c.path(lane));
            if local.validate(local.cards.len(), &local_edges) {
                let after = quality::measure(local.routes.iter());
                if after.improves(before) {
                    board.routes[component.edges[id]].points = local.routes[id].points.clone();
                } else {
                    local.routes[id].points = old;
                }
                // Другие полосы имеют не меньше реальных пересечений.
                break;
            }
            local.routes[id].points = old;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect(x: i32, y: i32, height: i32) -> WorldRect {
        WorldRect::new(x, y, 208, height)
    }
    fn board(cards: Vec<WorldRect>, paths: &[&[(i32, i32)]]) -> BoardLayout {
        BoardLayout {
            cards,
            routes: paths
                .iter()
                .enumerate()
                .map(|(edge, p)| Route {
                    edge,
                    points: p.iter().map(|&(x, y)| WorldPoint::new(x, y)).collect(),
                })
                .collect(),
            bounds: WorldRect::new(0, 0, 800, 400),
        }
    }
    fn edge(source: usize, target: usize) -> LayoutEdge {
        LayoutEdge { source, target }
    }
    fn apply(b: &mut BoardLayout, edges: &[LayoutEdge]) {
        assert!(b.validate(b.cards.len(), edges), "invalid fixture");
        let component = Component {
            nodes: (0..b.cards.len()).collect(),
            edges: (0..edges.len()).collect(),
        };
        let size = (b.bounds.width, b.bounds.height);
        straighten(&component, b, edges, size, &mut Budget::default(), &|| {
            false
        })
        .unwrap();
        assert!(b.validate(b.cards.len(), edges));
    }

    #[test]
    fn exact_two_card_horizontal_dogleg_and_vertical_dogleg_are_straightened() {
        let mut b = board(
            vec![rect(16, 16, 60), rect(256, 16, 60)],
            &[&[(224, 46), (240, 46), (240, 40), (256, 40)]],
        );
        apply(&mut b, &[edge(0, 1)]);
        assert_eq!(b.routes[0].points.len(), 2);
        assert_eq!(length(&b.routes[0].points), 32);
        let mut v = board(
            vec![rect(320, 16, 60), rect(320, 156, 60)],
            &[&[(416, 76), (416, 108), (424, 108), (424, 156)]],
        );
        apply(&mut v, &[edge(0, 1)]);
        assert_eq!(v.routes[0].points.len(), 2);
        assert_eq!(length(&v.routes[0].points), 80);
    }

    #[test]
    fn card_blocks_horizontal_shortcut() {
        let mut b = board(
            vec![rect(16, 16, 60), rect(256, 16, 60), rect(496, 16, 60)],
            &[&[
                (224, 46),
                (240, 46),
                (240, 6),
                (480, 6),
                (480, 46),
                (496, 46),
            ]],
        );
        let old = b.clone();
        apply(&mut b, &[edge(0, 2)]);
        assert_eq!(b, old);
    }

    #[test]
    fn reserved_reverse_route_keeps_other_arrow_on_separate_lane() {
        let mut b = board(
            vec![rect(16, 30, 24), rect(256, 30, 24)],
            &[
                &[(120, 30), (120, 8), (360, 8), (360, 30)],
                &[(256, 42), (224, 42)],
            ],
        );
        let old = b.clone();
        apply(&mut b, &[edge(0, 1), edge(1, 0)]);
        // В общей полосе недостаточно места для двух визуально разных линий.
        assert_eq!(b, old);
    }

    #[test]
    fn avoids_creating_new_crossing_for_a_shorter_straight_line() {
        let mut b = board(
            vec![
                rect(16, 100, 60),
                rect(376, 100, 60),
                rect(244, 16, 60),
                rect(244, 196, 60),
            ],
            &[
                &[(120, 100), (120, 6), (480, 6), (480, 100)],
                &[(320, 76), (320, 196)],
            ],
        );
        let old = b.clone();
        apply(&mut b, &[edge(0, 1), edge(2, 3)]);
        assert_eq!(b, old);
    }

    #[test]
    fn does_not_convert_a_self_loop_into_a_shortcut() {
        let mut b = board(
            vec![rect(16, 16, 60)],
            &[&[(120, 16), (120, 6), (240, 6), (240, 40), (224, 40)]],
        );
        let old = b.clone();
        apply(&mut b, &[edge(0, 0)]);
        assert_eq!(b, old);
    }
}
