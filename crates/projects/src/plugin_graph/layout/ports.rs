//! Порты выбираются по физическому положению соседних карточек.

use super::{LayoutEdge, WorldPoint, WorldRect};
use std::cmp::Reverse;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Side {
    Left,
    Right,
    Top,
    Bottom,
}
impl Side {
    fn index(self) -> usize {
        self as usize
    }
    pub(super) fn horizontal(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
    pub(super) fn positive(self) -> bool {
        matches!(self, Self::Right | Self::Bottom)
    }
    pub(super) fn direction(self, outward: bool) -> (usize, bool) {
        (usize::from(!self.horizontal()), self.positive() == outward)
    }
}
#[derive(Clone, Copy, Debug)]
pub(super) struct Port {
    pub point: WorldPoint,
    pub side: Side,
}
impl Port {
    pub(super) fn stub(self) -> [WorldPoint; 2] {
        let (dx, dy) = match self.side {
            Side::Left => (-8, 0),
            Side::Right => (8, 0),
            Side::Top => (0, -12),
            Side::Bottom => (0, 12),
        };
        [
            self.point,
            WorldPoint::new(self.point.x + dx, self.point.y + dy),
        ]
    }
}

pub(super) fn assign(edges: &[LayoutEdge], cards: &[WorldRect]) -> Option<Vec<(Port, Port)>> {
    let mut groups = vec![[Vec::<(usize, bool, i32)>::new(), vec![], vec![], vec![]]; cards.len()];
    let mut incident: Vec<_> = (0..edges.len())
        .flat_map(|i| [(i, true), (i, false)])
        .collect();
    incident.sort_by_key(|&(i, _)| {
        let e = edges[i];
        let a = cards[e.source];
        let b = cards[e.target];
        Reverse((a.x - b.x).abs() + (a.y + a.height / 2 - b.y - b.height / 2).abs())
    });
    let sides = [Side::Left, Side::Right, Side::Top, Side::Bottom];
    for (i, out) in incident {
        let e = edges[i];
        let (a, b) = if out {
            (e.source, e.target)
        } else {
            (e.target, e.source)
        };
        let (r, t) = (cards[a], cards[b]);
        let tx = t.x + t.width / 2;
        let ty = t.y + t.height / 2;
        let (x, y) = (r.x + r.width / 2, r.y + r.height / 2);
        let mut ordered = sides;
        ordered.sort_by_key(|&side| {
            let (px, py, facing) = match side {
                Side::Left => (r.x, y, tx < x),
                Side::Right => (r.right(), y, tx > x),
                Side::Top => (x, r.y, ty < y),
                Side::Bottom => (x, r.bottom(), ty > y),
            };
            // Поворот поперёк собственной карточки требует обхода,
            // сопоставимого с её шириной. Стороны с прямым подходом предпочтительнее.
            let d = (px - tx).abs() + (py - ty).abs() + if facing { 0 } else { r.width };
            (d, groups[a][side.index()].len(), side.index())
        });
        let side = ordered.into_iter().find(|&side| {
            let capacity = if side.horizontal() {
                (r.height - 24) / 12
            } else {
                (r.width - 32) / 16
            };
            groups[a][side.index()].len() < capacity as usize
        })?;
        let key = if side.horizontal() { ty } else { tx };
        groups[a][side.index()].push((i, out, key));
    }
    let empty = Port {
        point: WorldPoint::new(0, 0),
        side: Side::Left,
    };
    let mut ports = vec![(empty, empty); edges.len()];
    for (n, groups) in groups.iter_mut().enumerate() {
        let r = cards[n];
        for (side, list) in sides.into_iter().zip(groups) {
            list.sort_by_key(|&(i, out, k)| (k, i, out));
            let (step, pitch, size) = if side.horizontal() {
                (6, 12, r.height)
            } else {
                (8, 16, r.width)
            };
            let start = ((size - (list.len() as i32 - 1) * pitch) / 2) / step * step;
            for (slot, &(i, out, _)) in list.iter().enumerate() {
                let pos = start + slot as i32 * pitch;
                let point = match side {
                    Side::Left => WorldPoint::new(r.x, r.y + pos),
                    Side::Right => WorldPoint::new(r.right(), r.y + pos),
                    Side::Top => WorldPoint::new(r.x + pos, r.y),
                    Side::Bottom => WorldPoint::new(r.x + pos, r.bottom()),
                };
                let port = Port { point, side };
                if out {
                    ports[i].0 = port;
                } else {
                    ports[i].1 = port;
                }
            }
        }
    }
    Some(ports)
}
