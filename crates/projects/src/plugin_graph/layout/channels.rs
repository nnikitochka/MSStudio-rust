//! Упаковка уже проложенных вертикальных участков между соседними колонками.

use super::layers::Component;
use super::{BoardLayout, WorldPoint};

const PITCH: i32 = 8;
const MARGIN: i32 = 12;
const CLEARANCE: i32 = super::BRIDGE_TRIM * 2;

#[derive(Clone, Copy)]
struct Segment {
    x: i32,
    low: i32,
    high: i32,
    route: usize,
    point: usize,
    track: usize,
}

struct Channel {
    left: i32,
    right: i32,
    segments: Vec<Segment>,
    shift: i32,
    saved: i32,
}

/// Сохранить порядок только тех дорожек, которые могут соприкоснуться
/// по высоте. Непересекающиеся отрезки разных стрелок могут занимать одну
/// дорожку: в пустом месте не нужен отдельный вертикальный коридор.
pub(super) fn tighten(
    component: &Component,
    board: &mut BoardLayout,
    size: (i32, i32),
) -> (i32, i32) {
    let mut columns: Vec<_> = component
        .nodes
        .iter()
        .map(|&id| board.cards[id].x)
        .collect();
    columns.sort_unstable();
    columns.dedup();
    let mut channels: Vec<_> = columns
        .windows(2)
        .map(|p| Channel {
            left: p[0] + super::router::CARD_WIDTH,
            right: p[1],
            segments: Vec::new(),
            shift: 0,
            saved: 0,
        })
        .collect();
    if channels.is_empty() {
        return size;
    }
    for &route in &component.edges {
        let path = &board.routes[route].points;
        for point in (1..path.len() - 1).step_by(2) {
            let WorldPoint { x, y } = path[point];
            let idx = channels.partition_point(|g| g.right <= x);
            let Some(g) = channels.get_mut(idx) else {
                continue;
            };
            if x <= g.left {
                continue;
            }
            let y1 = path[point + 1].y;
            g.segments.push(Segment {
                x,
                low: y.min(y1),
                high: y.max(y1),
                route,
                point,
                track: 0,
            });
        }
    }
    let mut total = 0;
    for g in &mut channels {
        g.shift = total;
        let width = g.compact();
        g.saved = (g.right - g.left - width).max(0);
        total += g.saved;
    }
    if total == 0 {
        return size;
    }
    let translate = |x: i32| {
        let idx = channels.partition_point(|g| g.right <= x);
        x - channels.get(idx).map_or(total, |g| g.shift)
    };
    for &id in &component.nodes {
        board.cards[id].x = translate(board.cards[id].x);
    }
    for &id in &component.edges {
        for p in &mut board.routes[id].points {
            p.x = translate(p.x);
        }
    }
    for g in &channels {
        if g.saved == 0 {
            continue;
        }
        for seg in &g.segments {
            let x = g.left - g.shift + MARGIN + seg.track as i32 * PITCH;
            let path = &mut board.routes[seg.route].points;
            path[seg.point].x = x;
            path[seg.point + 1].x = x;
        }
    }
    (size.0 - total, size.1)
}

impl Channel {
    fn compact(&mut self) -> i32 {
        if self.segments.is_empty() {
            return 2 * MARGIN;
        }
        self.segments
            .sort_unstable_by_key(|s| (s.x, s.low, s.route));
        let mut ys: Vec<_> = self.segments.iter().flat_map(|s| [s.low, s.high]).collect();
        ys.sort_unstable();
        ys.dedup();
        let mut tree = MaxTree::new(ys.len());
        let mut count = 0;
        // Участки на одной исходной оси не упорядочены между собой.
        let mut begin = 0;
        while begin < self.segments.len() {
            let end =
                begin + self.segments[begin..].partition_point(|s| s.x == self.segments[begin].x);
            for s in &mut self.segments[begin..end] {
                let low = ys.partition_point(|&y| y <= s.low - CLEARANCE);
                let high = ys.partition_point(|&y| y < s.high + CLEARANCE);
                s.track = tree.max(low, high);
                count = count.max(s.track + 1);
            }
            for s in &self.segments[begin..end] {
                let low = ys.partition_point(|&y| y < s.low);
                let high = ys.partition_point(|&y| y <= s.high);
                tree.raise(low, high, s.track + 1);
            }
            begin = end;
        }
        2 * MARGIN + (count as i32 - 1) * PITCH
    }
}

// Максимум по интервалу с монотонным обновлением. Два значения в вершине:
// максимум полного покрытия и максимум всего поддерева. O(log n) на участок.
struct MaxTree {
    base: usize,
    full: Vec<usize>,
    any: Vec<usize>,
}
impl MaxTree {
    fn new(count: usize) -> Self {
        let base = count.next_power_of_two();
        Self {
            base,
            full: vec![0; 2 * base],
            any: vec![0; 2 * base],
        }
    }
    fn max(&self, lo: usize, hi: usize) -> usize {
        let (mut l, mut r) = (lo + self.base, hi + self.base);
        let mut result = 0;
        let (mut a, mut b) = (l, r - 1);
        while a > 0 {
            result = result.max(self.full[a]).max(self.full[b]);
            a /= 2;
            b /= 2;
        }
        while l < r {
            if l % 2 != 0 {
                result = result.max(self.any[l]);
                l += 1;
            }
            if r % 2 != 0 {
                r -= 1;
                result = result.max(self.any[r]);
            }
            l /= 2;
            r /= 2;
        }
        result
    }
    fn raise(&mut self, lo: usize, hi: usize, v: usize) {
        let (mut l, mut r) = (lo + self.base, hi + self.base);
        let (mut a, mut b) = (l, r - 1);
        while a > 0 {
            self.any[a] = self.any[a].max(v);
            self.any[b] = self.any[b].max(v);
            a /= 2;
            b /= 2;
        }
        while l < r {
            if l % 2 != 0 {
                self.full[l] = self.full[l].max(v);
                self.any[l] = self.any[l].max(v);
                l += 1;
            }
            if r % 2 != 0 {
                r -= 1;
                self.full[r] = self.full[r].max(v);
                self.any[r] = self.any[r].max(v);
            }
            l /= 2;
            r /= 2;
        }
    }
}
