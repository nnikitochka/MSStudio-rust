//! Читаемость пересечений: расстояние до портов, поворотов и соседних мостиков.
//! Проверку геометрии, наконечников и проходов мимо карточек выполняют другие модули.
use super::{BoardLayout, LayoutError, WorldPoint};

const MAX_SEGMENTS: usize = 320;
const MAX_STATIONS: usize = 256;
const CRITICAL_DISTANCE: u32 = 8;
const PREFERRED_DISTANCE: u32 = super::WIRE_CLEARANCE as u32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct StationDeficit {
    pub(super) critical: u32,
    pub(super) penalty: u32,
    pub(super) count: u32,
}

impl StationDeficit {
    fn add(&mut self, distance: u32) {
        if distance < PREFERRED_DISTANCE {
            self.critical += u32::from(distance < CRITICAL_DISTANCE);
            self.penalty += (PREFERRED_DISTANCE - distance).pow(2);
            self.count += 1;
        }
    }

    pub(super) fn key(self) -> (u32, u32, u32) {
        (self.critical, self.penalty, self.count)
    }
}

/// Одно событие на место пересечения и одно на каждую пару близких мест.
/// Для события считаем минимальное расстояние до четырёх концов двух отрезков.
/// Две категории храним отдельно: у улучшения одной не должны теряться данные о другой.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct StationScore {
    pub(super) crossings: u32,
    pub(super) critical: u32,
    pub(super) penalty: u32,
    pub(super) count: u32,
    pub(super) ends: StationDeficit,
    pub(super) neighbours: StationDeficit,
}

impl StationScore {
    /// Число пересечений сравнивается отдельно от читаемости их окрестностей.
    pub(super) fn key(self) -> (u32, u32, u32) {
        (self.critical, self.penalty, self.count)
    }

    pub(super) fn no_worse(self, old: Self) -> bool {
        self.key() <= old.key()
            && self.ends.key() <= old.ends.key()
            && self.neighbours.key() <= old.neighbours.key()
    }
}

#[derive(Clone, Copy)]
struct Segment {
    edge: usize,
    horizontal: bool,
    fixed: i32,
    lo: i32,
    hi: i32,
}

impl Segment {
    fn new(edge: usize, a: WorldPoint, b: WorldPoint) -> Option<Self> {
        let horizontal = a.y == b.y;
        if (a.x == b.x) == horizontal {
            return None;
        }
        let (fixed, lo, hi) = if horizontal {
            (a.y, a.x.min(b.x), a.x.max(b.x))
        } else {
            (a.x, a.y.min(b.y), a.y.max(b.y))
        };
        Some(Self {
            edge,
            horizontal,
            fixed,
            lo,
            hi,
        })
    }

    fn crossing(self, other: Self) -> Option<(WorldPoint, u32)> {
        if self.edge == other.edge || self.horizontal == other.horizontal {
            return None;
        }
        let (h, v) = if self.horizontal {
            (self, other)
        } else {
            (other, self)
        };
        if !(h.lo < v.fixed && v.fixed < h.hi && v.lo < h.fixed && h.fixed < v.hi) {
            return None;
        }
        let distance = v
            .fixed
            .abs_diff(h.lo)
            .min(v.fixed.abs_diff(h.hi))
            .min(h.fixed.abs_diff(v.lo))
            .min(h.fixed.abs_diff(v.hi));
        Some((WorldPoint::new(v.fixed, h.fixed), distance))
    }
}

/// `None` означает, что доска за пределами бюджета или геометрия некорректна.
/// На такой доске остаётся прежняя оценка качества. Отмена не маскируется отказом.
/// Оба квадратичных прохода ограничены константами, пересечения сверх капа не копим.
pub(super) fn measure(
    board: &BoardLayout,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<StationScore>, LayoutError> {
    let check = || {
        if cancelled() {
            Err(LayoutError::Cancelled)
        } else {
            Ok(())
        }
    };
    check()?;
    if board.routes.len() > MAX_SEGMENTS {
        return Ok(None);
    }
    let mut segments = Vec::new();
    for route in &board.routes {
        check()?;
        for p in route.points.windows(2) {
            if segments.len() == MAX_SEGMENTS {
                return Ok(None);
            }
            let Some(segment) = Segment::new(route.edge, p[0], p[1]) else {
                return Ok(None);
            };
            segments.push(segment);
        }
    }
    let mut points = Vec::new();
    let mut score = StationScore::default();
    for (i, &segment) in segments.iter().enumerate() {
        check()?;
        for &other in &segments[..i] {
            if let Some((point, distance)) = segment.crossing(other) {
                if points.len() == MAX_STATIONS {
                    return Ok(None);
                }
                points.push(point);
                score.ends.add(distance);
            }
        }
    }
    for (i, point) in points.iter().enumerate() {
        check()?;
        for other in &points[..i] {
            let distance = point.x.abs_diff(other.x).max(point.y.abs_diff(other.y));
            score.neighbours.add(distance);
        }
    }
    check()?;
    score.crossings = points.len() as u32;
    score.critical = score.ends.critical + score.neighbours.critical;
    score.penalty = score.ends.penalty + score.neighbours.penalty;
    score.count = score.ends.count + score.neighbours.count;
    Ok(Some(score))
}

#[cfg(test)]
mod tests {
    use super::super::{Route, WorldRect};
    use super::*;
    use std::cell::Cell;

    fn route(edge: usize, points: &[(i32, i32)]) -> Route {
        Route {
            edge,
            points: points.iter().map(|&(x, y)| WorldPoint::new(x, y)).collect(),
        }
    }

    fn board(routes: Vec<Route>) -> BoardLayout {
        BoardLayout {
            cards: Vec::new(),
            routes,
            bounds: WorldRect::default(),
        }
    }

    #[test]
    fn counts_only_proper_crossings_of_different_routes() {
        let b = board(vec![
            route(0, &[(0, 20), (40, 20)]),
            route(1, &[(20, 40), (20, 0)]),
            route(2, &[(40, 10), (40, 30)]),
            route(0, &[(12, 0), (12, 40)]),
        ]);
        // Дополнительная вертикаль принадлежит той же стрелке, что горизонталь.
        let s = measure(&b, &|| false).unwrap().unwrap();
        assert_eq!(s.crossings, 1);
        assert_eq!(s.key(), (0, 0, 0));
    }

    #[test]
    fn separates_near_ends_and_adjacent_crossings() {
        let b = board(vec![
            route(0, &[(0, 20), (40, 20)]),
            route(1, &[(5, 0), (5, 40)]),
            route(2, &[(10, 40), (10, 0)]),
        ]);
        let s = measure(&b, &|| false).unwrap().unwrap();
        assert_eq!(s.crossings, 2);
        assert_eq!(s.ends.key(), (1, 53, 2));
        assert_eq!(s.neighbours.key(), (1, 49, 1));
        assert_eq!(s.key(), (2, 102, 3));
    }

    #[test]
    fn respects_work_caps_and_cancellation() {
        let too_many_segments = board(
            (0..=MAX_SEGMENTS)
                .map(|i| route(i, &[(0, i as i32), (100, i as i32)]))
                .collect(),
        );
        assert_eq!(measure(&too_many_segments, &|| false), Ok(None));
        let dense = board(
            (0..34)
                .map(|i| {
                    if i < 17 {
                        route(i, &[(0, i as i32 + 1), (20, i as i32 + 1)])
                    } else {
                        let x = i as i32 - 16;
                        route(i, &[(x, 0), (x, 20)])
                    }
                })
                .collect(),
        );
        assert_eq!(measure(&dense, &|| false), Ok(None));
        let calls = Cell::new(0);
        assert_eq!(
            measure(&dense, &|| {
                calls.set(calls.get() + 1);
                calls.get() > 5
            }),
            Err(LayoutError::Cancelled)
        );
    }
}
