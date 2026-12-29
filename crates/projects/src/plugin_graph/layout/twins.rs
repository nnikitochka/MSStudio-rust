//! Переназначение геометрических мест структурно эквивалентных карточек.
//! Сами узлы и связи не меняются: индекс карточки и Route.edge остаются каноническими.
use super::{BoardLayout, LayoutEdge, LayoutError, Route};
use std::collections::BTreeMap;

const MAX_CARDS: usize = 96;
const MAX_EDGES: usize = 256;
const MAX_PASSES: usize = 4;

type EdgeIndex = BTreeMap<(usize, usize), usize>;
type Signature = (i32, i32, Vec<(bool, usize)>);

#[derive(Clone, Copy)]
struct RouteInfo {
    length: u32,
    straight: bool,
}
impl RouteInfo {
    fn new(r: &Route) -> Self {
        let length = r
            .points
            .windows(2)
            .map(|p| p[0].x.abs_diff(p[1].x) + p[0].y.abs_diff(p[1].y))
            .sum();
        Self {
            length,
            straight: r.points.len() == 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Excess {
    short_breaks: u32,
    max: u32,
    sum: u64,
    count: u32,
}
impl Excess {
    fn add(&mut self, reference: RouteInfo, candidate: RouteInfo) {
        let allowance = (2 * super::ARROW_TIP_LENGTH as u32 + reference.length / 5).min(64);
        let excess = candidate
            .length
            .saturating_sub(reference.length.saturating_add(allowance));
        self.max = self.max.max(excess);
        self.sum += u64::from(excess);
        self.count += u32::from(excess != 0);
        self.short_breaks += u32::from(
            reference.straight
                && reference.length <= 2 * super::COMPONENT_GAP as u32
                && !candidate.straight,
        );
    }

    fn improves(self, old: Self) -> bool {
        self != old
            && self.short_breaks <= old.short_breaks
            && self.max <= old.max
            && self.sum <= old.sum
            && self.count <= old.count
    }
}

/// Геометрическое место канонической связи определяется обоими её концами.
fn mapped_edge(edge: LayoutEdge, slots: &[usize], index: &EdgeIndex) -> Option<usize> {
    index
        .get(&(slots[edge.source], slots[edge.target]))
        .copied()
}

struct Scoring<'a> {
    edges: &'a [LayoutEdge],
    incident: &'a [Vec<usize>],
    index: &'a EdgeIndex,
    old: &'a [RouteInfo],
    geometry: &'a [RouteInfo],
}
impl Scoring<'_> {
    fn pair(&self, a: usize, b: usize, slots: &[usize]) -> Option<Excess> {
        let mut score = Excess::default();
        // В группе нет связи между двумя её членами, поэтому повторов здесь нет.
        for &i in self.incident[a].iter().chain(&self.incident[b]) {
            let mapped = mapped_edge(self.edges[i], slots, self.index)?;
            score.add(self.old[i], self.geometry[mapped]);
        }
        Some(score)
    }
}

/// Операция не меняет ни одной координаты; переставляются только геометрические места.
/// Для узлов с петлями, встречными или неоднозначными связями оставляем исходный вариант.
/// Отмена или невалидный результат не затрагивают исходную доску.
pub(super) fn improve(
    board: &mut BoardLayout,
    reference: &BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<bool, LayoutError> {
    let check = || {
        if cancelled() {
            Err(LayoutError::Cancelled)
        } else {
            Ok(())
        }
    };
    check()?;
    let n = board.cards.len();
    if n > MAX_CARDS
        || edges.len() > MAX_EDGES
        || reference.cards.len() != n
        || board.routes.len() != edges.len()
        || reference.routes.len() != edges.len()
        || !board
            .routes
            .iter()
            .zip(&reference.routes)
            .enumerate()
            .all(|(i, (a, b))| a.edge == i && b.edge == i)
    {
        return Ok(false);
    }
    let mut index = EdgeIndex::new();
    let mut incident = vec![Vec::new(); n];
    let mut signature = vec![Vec::new(); n];
    let mut excluded = vec![false; n];
    for (i, &e) in edges.iter().enumerate() {
        check()?;
        if e.source >= n || e.target >= n || index.insert((e.source, e.target), i).is_some() {
            return Ok(false);
        }
        if e.source == e.target {
            excluded[e.source] = true;
        }
        incident[e.source].push(i);
        incident[e.target].push(i);
        signature[e.source].push((false, e.target));
        signature[e.target].push((true, e.source));
    }
    for e in edges {
        if index.contains_key(&(e.target, e.source)) {
            excluded[e.source] = true;
            excluded[e.target] = true;
        }
    }
    let mut groups = BTreeMap::<Signature, Vec<usize>>::new();
    for (i, mut signature) in signature.into_iter().enumerate() {
        if excluded[i] || signature.is_empty() {
            continue;
        }
        signature.sort_unstable();
        let card = board.cards[i];
        groups
            .entry((card.width, card.height, signature))
            .or_default()
            .push(i);
    }
    let groups: Vec<_> = groups.into_values().filter(|g| g.len() > 1).collect();
    if groups.is_empty() {
        return Ok(false);
    }
    let old: Vec<_> = reference.routes.iter().map(RouteInfo::new).collect();
    let geometry: Vec<_> = board.routes.iter().map(RouteInfo::new).collect();
    let scoring = Scoring {
        edges,
        incident: &incident,
        index: &index,
        old: &old,
        geometry: &geometry,
    };
    let mut slots: Vec<_> = (0..n).collect();
    let mut changed = false;
    // Улучшающие обмены не повышают ни один из четырёх показателей превышений.
    // Число проходов ограничено, порядок узлов и пар детерминирован.
    for _ in 0..MAX_PASSES {
        let mut improved = false;
        for g in &groups {
            check()?;
            for (i, &a) in g.iter().enumerate() {
                check()?;
                for &b in &g[..i] {
                    let Some(before) = scoring.pair(a, b, &slots) else {
                        return Ok(false);
                    };
                    slots.swap(a, b);
                    let Some(after) = scoring.pair(a, b, &slots) else {
                        return Ok(false);
                    };
                    if after.improves(before) {
                        changed = true;
                        improved = true;
                    } else {
                        slots.swap(a, b);
                    }
                }
            }
        }
        if !improved {
            break;
        }
    }
    if !changed {
        return Ok(false);
    }
    check()?;
    let mut used = vec![false; edges.len()];
    let mut routes = Vec::with_capacity(edges.len());
    for (i, &e) in edges.iter().enumerate() {
        check()?;
        let Some(j) = mapped_edge(e, &slots, &index) else {
            return Ok(false);
        };
        if std::mem::replace(&mut used[j], true) {
            return Ok(false);
        }
        routes.push(Route {
            edge: i,
            points: board.routes[j].points.clone(),
        });
    }
    let trial = BoardLayout {
        cards: slots.iter().map(|&i| board.cards[i]).collect(),
        routes,
        bounds: board.bounds,
    };
    if !trial.validate(n, edges) {
        return Ok(false);
    }
    check()?;
    *board = trial;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::super::{WorldPoint, WorldRect};
    use super::*;
    use std::cell::Cell;

    const EDGES: [LayoutEdge; 2] = [
        LayoutEdge {
            source: 0,
            target: 2,
        },
        LayoutEdge {
            source: 1,
            target: 2,
        },
    ];
    fn route(edge: usize, points: &[(i32, i32)]) -> Route {
        Route {
            edge,
            points: points.iter().map(|&(x, y)| WorldPoint::new(x, y)).collect(),
        }
    }
    fn reference() -> BoardLayout {
        BoardLayout {
            cards: vec![
                WorldRect::new(248, 16, 208, 60),
                WorldRect::new(16, 100, 208, 60),
                WorldRect::new(480, 16, 208, 144),
            ],
            routes: vec![
                route(0, &[(456, 40), (480, 40)]),
                route(1, &[(224, 124), (480, 124)]),
            ],
            bounds: WorldRect::new(0, 0, 704, 176),
        }
    }
    fn candidate(original: &BoardLayout) -> BoardLayout {
        let mut b = original.clone();
        b.cards.swap(0, 1);
        b.routes.swap(0, 1);
        for (i, r) in b.routes.iter_mut().enumerate() {
            r.edge = i;
        }
        b
    }

    #[test]
    fn assigns_identical_directed_neighbourhood_without_changing_geometry() {
        let old = reference();
        let mut b = candidate(&old);
        assert!(old.validate(3, &EDGES));
        assert!(b.validate(3, &EDGES));
        assert_eq!(improve(&mut b, &old, &EDGES, &|| false), Ok(true));
        assert_eq!(b.cards, old.cards);
        assert!(
            b.routes
                .iter()
                .zip(&old.routes)
                .all(|(a, b)| a.edge == b.edge && a.points == b.points)
        );
        assert!(b.validate(3, &EDGES));
        assert_eq!(improve(&mut b, &old, &EDGES, &|| false), Ok(false));
    }

    #[test]
    fn different_dimensions_or_direction_are_not_twins() {
        let old = reference();
        let mut b = candidate(&old);
        b.cards[0].height = 72;
        assert_eq!(improve(&mut b, &old, &EDGES, &|| false), Ok(false));
        let mut old = reference();
        let mut b = candidate(&old);
        // Разные направления: одна карточка зависит от общей, общей нужна другая.
        let directed = [
            EDGES[0],
            LayoutEdge {
                source: 2,
                target: 1,
            },
        ];
        b.routes[1].points.reverse();
        old.routes[1].points.reverse();
        assert!(b.validate(3, &directed));
        assert_eq!(improve(&mut b, &old, &directed, &|| false), Ok(false));
    }

    #[test]
    fn cancellation_keeps_original_geometry_and_relations() {
        let old = reference();
        let mut b = candidate(&old);
        let snapshot = b.clone();
        let calls = Cell::new(0);
        let result = improve(&mut b, &old, &EDGES, &|| {
            calls.set(calls.get() + 1);
            calls.get() > 4
        });
        assert_eq!(result, Err(LayoutError::Cancelled));
        assert_eq!(b.cards, snapshot.cards);
        assert!(
            b.routes
                .iter()
                .zip(&snapshot.routes)
                .all(|(a, b)| a.edge == b.edge && a.points == b.points)
        );
    }
}
