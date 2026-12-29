//! Ограниченная маршрутизация по свободным ортогональным каналам.
//! Исходные безопасные маршруты остаются зарезервированными: перед поиском
//! снимаем только собственную линию, при исчерпании бюджета возвращаем её.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::layers::Component;
use super::{BoardLayout, LayoutError, MAX_ROUTE_POINTS, WorldPoint};

// Рабочая память и число извлечений из очереди ограничены на всю доску.
const MAX_CELLS: usize = 65_536;
const MAX_STEPS: usize = 1_500_000;
const MAX_QUEUE: usize = MAX_CELLS * 4;
const CROSSING_COST: u32 = 24;
const BEND_COST: u32 = 12;
const H: usize = 0;
const V: usize = 1;

pub(super) struct Budget {
    left: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self { left: MAX_STEPS }
    }
}

#[derive(Clone, Copy, Default)]
struct Cell {
    open_h: bool,
    open_v: bool,
    block_h: u16,
    block_v: u16,
    line_h: u16,
    line_v: u16,
    end: u16,
}

struct Grid {
    xs: Vec<i32>,
    ys: Vec<i32>,
    cells: Vec<Cell>,
}

impl Grid {
    fn new(component: &Component, board: &BoardLayout, height: i32) -> Option<Self> {
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        for &id in &component.nodes {
            let card = board.cards[id];
            xs.extend([card.x, card.right()]);
            ys.extend(
                [
                    card.y - 6,
                    card.y - 12,
                    card.y - 18,
                    card.bottom() + 6,
                    card.bottom() + 12,
                    card.bottom() + 18,
                ]
                .into_iter()
                .filter(|&y| y >= 0 && y <= height + 12),
            );
        }
        for &id in &component.edges {
            for p in &board.routes[id].points {
                xs.push(p.x);
                ys.push(p.y);
            }
        }
        xs.sort_unstable();
        xs.dedup();
        ys.sort_unstable();
        ys.dedup();
        let mut grid = Self::from_axes(component, board, xs, ys)?;
        for &id in &component.edges {
            grid.reserve(&board.routes[id].points, true);
        }
        Some(grid)
    }

    fn from_axes(
        component: &Component,
        board: &BoardLayout,
        xs: Vec<i32>,
        ys: Vec<i32>,
    ) -> Option<Self> {
        let size = xs.len().checked_mul(ys.len())?;
        if size > MAX_CELLS || size == 0 {
            return None;
        }
        // Все оси исходных дорожек разделены не менее чем на шесть единиц:
        // любой мост имеет запас до соседнего поворота/порта.
        if xs.windows(2).any(|p| p[1] - p[0] <= 6) || ys.windows(2).any(|p| p[1] - p[0] < 6) {
            return None;
        }
        let mut grid = Self {
            xs,
            ys,
            cells: vec![Cell::default(); size],
        };
        let w = grid.xs.len();
        let h = grid.ys.len();
        for row in 0..h {
            for col in 0..w {
                let cell = &mut grid.cells[row * w + col];
                cell.open_h = col + 1 < w;
                cell.open_v = row + 1 < h;
            }
        }
        // Заблокировать только ячейки, пересекающие расширенную карточку.
        // В отличие от проверки всех карточек на каждом шаге, это один
        // короткий проход по затронутым прямоугольникам.
        for &id in &component.nodes {
            let card = board.cards[id];
            let xmin = card.x - 3;
            let xmax = card.right() + 3;
            let ymin = card.y - 3;
            let ymax = card.bottom() + 3;
            let x0 = grid.xs.partition_point(|&x| x <= xmin);
            let x1 = grid.xs.partition_point(|&x| x < xmax);
            let y0 = grid.ys.partition_point(|&y| y <= ymin);
            let y1 = grid.ys.partition_point(|&y| y < ymax);
            for row in y0..y1 {
                for col in x0.saturating_sub(1)..x1.min(w - 1) {
                    grid.cells[row * w + col].open_h = false;
                }
            }
            for row in y0.saturating_sub(1)..y1.min(h - 1) {
                for col in x0..x1 {
                    grid.cells[row * w + col].open_v = false;
                }
            }
        }
        Some(grid)
    }

    fn index(&self, point: WorldPoint) -> usize {
        self.ys.binary_search(&point.y).expect("известная ось Y") * self.xs.len()
            + self.xs.binary_search(&point.x).expect("известная ось X")
    }

    fn point(&self, index: usize) -> WorldPoint {
        WorldPoint::new(
            self.xs[index % self.xs.len()],
            self.ys[index / self.xs.len()],
        )
    }

    fn reserve(&mut self, points: &[WorldPoint], add: bool) {
        fn count(value: &mut u16, add: bool) {
            if add {
                *value += 1;
            } else {
                *value -= 1;
            }
        }
        let w = self.xs.len();
        for &p in points {
            let i = self.index(p);
            count(&mut self.cells[i].end, add);
        }
        for pair in points.windows(2) {
            let a = self.index(pair[0]);
            let b = self.index(pair[1]);
            let (low, high) = (a.min(b), a.max(b));
            if pair[0].y == pair[1].y {
                for i in low..=high {
                    count(&mut self.cells[i].line_h, add);
                }
                // Общая точка на одной оси тоже склеила бы линии.
                let start = if low % w == 0 { low } else { low - 1 };
                let end = if high % w == w - 1 { high - 1 } else { high };
                for i in start..=end {
                    count(&mut self.cells[i].block_h, add);
                }
            } else {
                for i in (low..=high).step_by(w) {
                    count(&mut self.cells[i].line_v, add);
                }
                let start = low.checked_sub(w).unwrap_or(low);
                let end = if high + w < self.cells.len() {
                    high
                } else {
                    high - w
                };
                for i in (start..=end).step_by(w) {
                    count(&mut self.cells[i].block_v, add);
                }
            }
        }
    }

    fn score(&self, points: &[WorldPoint]) -> u32 {
        let w = self.xs.len();
        let mut score = (points.len().saturating_sub(2) as u32) * BEND_COST;
        for pair in points.windows(2) {
            score += distance(pair[0], pair[1]);
            let a = self.index(pair[0]);
            let b = self.index(pair[1]);
            let (low, high) = (a.min(b), a.max(b));
            if pair[0].y == pair[1].y {
                score += ((low + 1..high)
                    .map(|i| u32::from(self.cells[i].line_v))
                    .sum::<u32>())
                    * CROSSING_COST;
            } else {
                score += ((low + w..high)
                    .step_by(w)
                    .map(|i| u32::from(self.cells[i].line_h))
                    .sum::<u32>())
                    * CROSSING_COST;
            }
        }
        score
    }

    fn find(
        &self,
        start: WorldPoint,
        goal: WorldPoint,
        upper: u32,
        budget: &mut Budget,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Option<Vec<WorldPoint>>, LayoutError> {
        self.find_ports(
            (start, goal),
            ((H, true), (H, true)),
            upper,
            budget,
            cancelled,
        )
    }

    fn find_ports(
        &self,
        ends: (WorldPoint, WorldPoint),
        directions: ((usize, bool), (usize, bool)),
        upper: u32,
        budget: &mut Budget,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Option<Vec<WorldPoint>>, LayoutError> {
        let (start, goal) = ends;
        let (source_dir, target_dir) = directions;
        let start = self.index(start);
        let goal_i = self.index(goal);
        let w = self.xs.len();
        let n = self.cells.len();
        let start_state = start * 2 + source_dir.0;
        let goal_state = goal_i * 2 + target_dir.0;
        let mut dist = vec![u32::MAX; n * 2];
        let mut parent = vec![usize::MAX; n * 2];
        let mut queue = BinaryHeap::new();
        dist[start_state] = 0;
        queue.push(Reverse((
            distance(self.point(start), goal),
            0_u32,
            start_state,
        )));
        while let Some(Reverse((estimate, cost, state))) = queue.pop() {
            if estimate >= upper || budget.left == 0 || queue.len() >= MAX_QUEUE {
                break;
            }
            budget.left -= 1;
            if budget.left % 512 == 0 && cancelled() {
                return Err(LayoutError::Cancelled);
            }
            if cost != dist[state] {
                continue;
            }
            if state == goal_state {
                let mut path = Vec::new();
                let mut at = state;
                loop {
                    let p = self.point(at / 2);
                    // Объединяем только последовательные коллинеарные части.
                    if path.len() >= 2 {
                        let last: WorldPoint = path[path.len() - 1];
                        let before: WorldPoint = path[path.len() - 2];
                        if (before.x == last.x && last.x == p.x)
                            || (before.y == last.y && last.y == p.y)
                        {
                            path.pop();
                        }
                    }
                    path.push(p);
                    if at == start_state {
                        break;
                    }
                    at = parent[at];
                }
                path.reverse();
                return Ok((path.len() <= MAX_ROUTE_POINTS).then_some(path));
            }
            let at = state / 2;
            let axis = state % 2;
            let cell = self.cells[at];
            let col = at % w;
            let neighbors = [
                (if col + 1 < w { Some(at + 1) } else { None }, H, true),
                (if col > 0 { Some(at - 1) } else { None }, H, false),
                (if at + w < n { Some(at + w) } else { None }, V, true),
                (at.checked_sub(w), V, false),
            ];
            for (next, movement, positive) in neighbors {
                let Some(next) = next else { continue };
                if next == start
                    || (at == start && (movement, positive) != source_dir)
                    || (next == goal_i && (movement, positive) != target_dir)
                {
                    continue;
                }
                let turn = axis != movement;
                if turn
                    && ((source_dir.0 == V && distance(self.point(at), self.point(start)) < 8)
                        || (target_dir.0 == V && distance(self.point(at), goal) < 8))
                {
                    continue;
                }
                if turn && (cell.line_h != 0 || cell.line_v != 0) {
                    continue;
                }
                if self.cells[next].end != 0 {
                    continue;
                }
                let edge = self.cells[at.min(next)];
                let (open, blocked, crossings) = if movement == H {
                    (edge.open_h, edge.block_h, self.cells[next].line_v)
                } else {
                    (edge.open_v, edge.block_v, self.cells[next].line_h)
                };
                // Только внешняя ножка своего порта может
                // касаться границы карточки. Направление обеих ножек проверено выше.
                let port = at == start || next == goal_i;
                if (!open && !port) || blocked != 0 {
                    continue;
                }
                let p = self.point(next);
                let candidate = cost
                    + distance(self.point(at), p)
                    + u32::from(crossings) * CROSSING_COST
                    + if turn { BEND_COST } else { 0 };
                let estimate = candidate + distance(p, goal);
                let next_state = next * 2 + movement;
                if estimate < upper && candidate < dist[next_state] {
                    dist[next_state] = candidate;
                    parent[next_state] = state;
                    queue.push(Reverse((estimate, candidate, next_state)));
                }
            }
        }
        Ok(None)
    }
}

fn distance(a: WorldPoint, b: WorldPoint) -> u32 {
    a.x.abs_diff(b.x) + a.y.abs_diff(b.y)
}

fn length(points: &[WorldPoint]) -> u32 {
    points.windows(2).map(|p| distance(p[0], p[1])).sum()
}

pub(super) fn improve(
    component: &Component,
    board: &mut BoardLayout,
    size: (i32, i32),
    budget: &mut Budget,
    cancelled: &impl Fn() -> bool,
) -> Result<(i32, i32), LayoutError> {
    if component.edges.is_empty() || budget.left == 0 {
        return Ok(size);
    }
    // Не тратим поиск на уже кратчайшие простые веера и цепочки.
    let has_detour = component.edges.iter().any(|&id| {
        let p = &board.routes[id].points;
        length(p) > distance(p[0], p[p.len() - 1])
    });
    if !has_detour {
        return Ok(size);
    }
    let Some(mut grid) = Grid::new(component, board, size.1) else {
        return Ok(size);
    };
    let mut order = component.edges.clone();
    for _ in 0..2 {
        order.sort_unstable_by_key(|&id| {
            let p = &board.routes[id].points;
            (Reverse(length(p) - distance(p[0], p[p.len() - 1])), id)
        });
        let mut changed = false;
        for &id in &order {
            if budget.left == 0 {
                break;
            }
            if cancelled() {
                return Err(LayoutError::Cancelled);
            }
            let old = &board.routes[id].points;
            let start = old[0];
            let end = old[old.len() - 1];
            grid.reserve(old, false);
            let score = grid.score(old);
            // Учитываем геометрический минимум и два необходимых поворота.
            if score > distance(start, end) + BEND_COST * 2 {
                if let Some(new) = grid.find(start, end, score, budget, cancelled)? {
                    if new.len() >= 4 && length(&new) <= length(old) && grid.score(&new) < score {
                        board.routes[id].points = new;
                        changed = true;
                    }
                }
            }
            grid.reserve(&board.routes[id].points, true);
        }
        if !changed {
            break;
        }
    }
    // Удаляем глобально пустые полосы после сокращения путей. Интервалы
    // внутри любой карточки не изменяются; небольшие зазоры не сжимаем.
    Ok(compact(component, board))
}

fn compact(component: &Component, board: &mut BoardLayout) -> (i32, i32) {
    compact_with_gap(component, board, [16, 24])
}

fn compact_with_gap(component: &Component, board: &mut BoardLayout, gaps: [i32; 2]) -> (i32, i32) {
    for axis in [H, V] {
        let mut coordinates = vec![0];
        let mut spans = Vec::new();
        for &id in &component.nodes {
            let card = board.cards[id];
            let span = if axis == H {
                (card.x, card.right())
            } else {
                (card.y, card.bottom())
            };
            coordinates.extend([span.0, span.1]);
            spans.push(span);
        }
        for &id in &component.edges {
            for point in &board.routes[id].points {
                coordinates.push(if axis == H { point.x } else { point.y });
            }
        }
        coordinates.sort_unstable();
        coordinates.dedup();
        let mut compacted = Vec::with_capacity(coordinates.len());
        compacted.push(0);
        for pair in coordinates.windows(2) {
            let gap = pair[1] - pair[0];
            let inside_card = spans
                .iter()
                .any(|&(low, high)| low < pair[1] && high > pair[0]);
            let keep = if inside_card {
                gap
            } else {
                gap.min(gaps[axis])
            };
            compacted.push(compacted.last().copied().unwrap_or(0) + keep);
        }
        let convert = |value| {
            compacted[coordinates
                .binary_search(&value)
                .expect("известная координата")]
        };
        for &id in &component.nodes {
            let card = &mut board.cards[id];
            if axis == H {
                card.x = convert(card.x);
            } else {
                card.y = convert(card.y);
            }
        }
        for &id in &component.edges {
            for point in &mut board.routes[id].points {
                if axis == H {
                    point.x = convert(point.x);
                } else {
                    point.y = convert(point.y);
                }
            }
        }
    }
    let mut width = 0;
    let mut height = 0;
    for &id in &component.nodes {
        let card = board.cards[id];
        width = width.max(card.right());
        height = height.max(card.bottom());
    }
    for &id in &component.edges {
        for p in &board.routes[id].points {
            width = width.max(p.x);
            height = height.max(p.y);
        }
    }
    (width, height)
}

/// Строим все маршруты свободной расстановки, начиная с коротких.
/// Каждый будущий порт резервируется заранее. Если хотя бы одной стрелке
/// не досталось безопасного пути, кандидат отвергается целиком.
pub(super) fn fresh(
    component: &Component,
    board: &mut BoardLayout,
    ends: &[(WorldPoint, WorldPoint)],
    budget: &mut Budget,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<(i32, i32)>, LayoutError> {
    const X_STEP: i32 = 8;
    const Y_STEP: i32 = 6;
    let width = component
        .nodes
        .iter()
        .map(|&n| board.cards[n].right())
        .max()
        .unwrap_or(0)
        + super::hub::MARGIN;
    let height = component
        .nodes
        .iter()
        .map(|&n| board.cards[n].bottom())
        .max()
        .unwrap_or(0)
        + super::hub::MARGIN;
    if budget.left == 0
        || (width as usize / X_STEP as usize + 1)
            .saturating_mul(height as usize / Y_STEP as usize + 1)
            > MAX_CELLS
    {
        return Ok(None);
    }
    let xs = (0..=width).step_by(X_STEP as usize).collect();
    let ys = (0..=height).step_by(Y_STEP as usize).collect();
    let Some(mut grid) = Grid::from_axes(component, board, xs, ys) else {
        return Ok(None);
    };
    let stubs = |(s, t): (WorldPoint, WorldPoint)| {
        [
            [s, WorldPoint::new(s.x + X_STEP, s.y)],
            [WorldPoint::new(t.x - X_STEP, t.y), t],
        ]
    };
    for &ports in ends {
        for p in stubs(ports) {
            grid.reserve(&p, true);
        }
    }
    let mut order: Vec<_> = (0..ends.len()).collect();
    order.sort_unstable_by_key(|&e| (distance(ends[e].0, ends[e].1), e));
    for e in order {
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
        let (s, t) = ends[e];
        for p in stubs((s, t)) {
            grid.reserve(&p, false);
        }
        let Some(p) = grid.find(s, t, u32::MAX, budget, cancelled)? else {
            return Ok(None);
        };
        grid.reserve(&p, true);
        board.routes[component.edges[e]].points = p;
    }
    // Следующий проход использует собственную сетку по реальным поворотам.
    drop(grid);
    improve(component, board, (width, height), budget, cancelled).map(Some)
}

/// Свободные порты: резервируем все будущие подходы и строим маршруты
/// по фактическим направлениям, а не по жёсткой оси слева направо.
pub(super) fn flexible(
    group: &Component,
    board: &mut BoardLayout,
    ends: &[(super::ports::Port, super::ports::Port)],
    budget: &mut Budget,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<(i32, i32)>, LayoutError> {
    flexible_with_axes(group, board, ends, budget, cancelled, false)
}

pub(super) fn flexible_free(
    group: &Component,
    board: &mut BoardLayout,
    ends: &[(super::ports::Port, super::ports::Port)],
    budget: &mut Budget,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<(i32, i32)>, LayoutError> {
    flexible_with_axes(group, board, ends, budget, cancelled, true)
}

fn flexible_with_axes(
    group: &Component,
    board: &mut BoardLayout,
    ends: &[(super::ports::Port, super::ports::Port)],
    budget: &mut Budget,
    cancelled: &impl Fn() -> bool,
    free: bool,
) -> Result<Option<(i32, i32)>, LayoutError> {
    const MARGIN: i32 = super::hub::MARGIN;
    const X_STEP: usize = 8;
    const Y_STEP: usize = 6;
    if budget.left == 0 {
        return Ok(None);
    }
    let width = group
        .nodes
        .iter()
        .map(|&n| board.cards[n].right())
        .max()
        .unwrap()
        + MARGIN;
    let height = group
        .nodes
        .iter()
        .map(|&n| board.cards[n].bottom())
        .max()
        .unwrap()
        + MARGIN;
    if width > super::MAX_COORDINATE || height > super::MAX_COORDINATE {
        return Ok(None);
    }
    let (xs, ys) = if free {
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        for &id in &group.nodes {
            let r = board.cards[id];
            xs.extend([r.x, r.right()]);
            ys.extend([r.y, r.bottom()]);
        }
        for &(a, b) in ends {
            for p in [a.point, b.point, a.stub()[1], b.stub()[1]] {
                xs.push(p.x);
                ys.push(p.y);
            }
        }
        xs.sort_unstable();
        xs.dedup();
        ys.sort_unstable();
        ys.dedup();
        let full_x = width as usize / 8 + 1;
        let full_y = height as usize / 6 + 1;
        if full_x
            .checked_mul(full_y)
            .is_some_and(|cells| cells <= MAX_CELLS)
        {
            xs = (0..=width).step_by(8).collect();
            ys = (0..=height).step_by(6).collect();
        } else {
            let mut extra_x = vec![0, width.div_euclid(8) * 8];
            let mut extra_y = vec![0, height.div_euclid(6) * 6];
            for &id in &group.nodes {
                let r = board.cards[id];
                extra_x.extend([
                    r.x - 8,
                    r.x - 16,
                    r.x - 24,
                    r.right() + 8,
                    r.right() + 16,
                    r.right() + 24,
                ]);
                extra_y.extend([
                    r.y - 6,
                    r.y - 12,
                    r.y - 18,
                    r.bottom() + 6,
                    r.bottom() + 12,
                    r.bottom() + 18,
                ]);
            }
            for x in extra_x.into_iter().filter(|&x| x >= 0 && x <= width) {
                if (xs.len() + 1) * ys.len() > MAX_CELLS {
                    break;
                }
                if let Err(i) = xs.binary_search(&x) {
                    xs.insert(i, x);
                }
            }
            for y in extra_y.into_iter().filter(|&y| y >= 0 && y <= height) {
                if xs.len() * (ys.len() + 1) > MAX_CELLS {
                    break;
                }
                if let Err(i) = ys.binary_search(&y) {
                    ys.insert(i, y);
                }
            }
        }
        (xs, ys)
    } else {
        // Вертикальные линии не могут проходить внутри карточек одной колонки.
        // Держим лишь реально необходимые оси портов и свободные дорожки.
        let mut port_x: Vec<_> = ends
            .iter()
            .flat_map(|(a, b)| [a.point.x, b.point.x])
            .collect();
        port_x.sort_unstable();
        port_x.dedup();
        let xs: Vec<_> = (0..=width)
            .step_by(X_STEP)
            .filter(|x| {
                port_x.binary_search(x).is_ok()
                    || !group
                        .nodes
                        .iter()
                        .any(|&n| board.cards[n].x < *x && board.cards[n].right() > *x)
            })
            .collect();
        let ys: Vec<_> = (0..=height).step_by(Y_STEP).collect();
        (xs, ys)
    };
    // У свободной расстановки координаты выходов могут находиться
    // внутри проекции любой чужой карточки. Проверяем обязательные оси
    // каждой ножки до резервирования, даже на разреженной сетке.
    if free
        && ends
            .iter()
            .flat_map(|(a, b)| a.stub().into_iter().chain(b.stub()))
            .any(|p| xs.binary_search(&p.x).is_err() || ys.binary_search(&p.y).is_err())
    {
        return Ok(None);
    }
    let Some(mut grid) = Grid::from_axes(group, board, xs, ys) else {
        return Ok(None);
    };
    for &(a, b) in ends {
        grid.reserve(&a.stub(), true);
        grid.reserve(&b.stub(), true);
    }
    let mut order: Vec<_> = (0..ends.len()).collect();
    order.sort_unstable_by_key(|&e| (distance(ends[e].0.point, ends[e].1.point), e));
    for e in order.iter().copied() {
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
        let (a, b) = ends[e];
        grid.reserve(&a.stub(), false);
        grid.reserve(&b.stub(), false);
        let Some(p) = grid.find_ports(
            (a.point, b.point),
            (a.side.direction(true), b.side.direction(false)),
            u32::MAX,
            budget,
            cancelled,
        )?
        else {
            return Ok(None);
        };
        grid.reserve(&p, true);
        board.routes[group.edges[e]].points = p;
    }
    // Два прохода разгружают пересечения: длинную заблокированную стрелку
    // можно перестроить только если выигрыш перевешивает добавочный путь.
    for _ in 0..2 {
        order.sort_unstable_by_key(|&i| {
            (Reverse(grid.score(&board.routes[group.edges[i]].points)), i)
        });
        for e in order.iter().copied() {
            if budget.left == 0 {
                break;
            }
            if cancelled() {
                return Err(LayoutError::Cancelled);
            }
            let (a, b) = ends[e];
            let id = group.edges[e];
            let old = &board.routes[id].points;
            grid.reserve(old, false);
            let upper = grid.score(old);
            if let Some(p) = grid.find_ports(
                (a.point, b.point),
                (a.side.direction(true), b.side.direction(false)),
                upper,
                budget,
                cancelled,
            )? && grid.score(&p) < upper
            {
                board.routes[id].points = p;
            }
            grid.reserve(&board.routes[id].points, true);
        }
    }
    drop(grid);
    Ok(Some(compact_with_gap(group, board, [24, 36])))
}

/// Раздвигаем только свободные участки осей: карточки и места подключения
/// остаются прежнего размера, пересечения путей не изменяются.
pub(super) fn separate(
    component: &Component,
    board: &mut BoardLayout,
    size: (i32, i32),
) -> (i32, i32) {
    let mut dimensions = [size.0, size.1];
    // Не тратим дополнительный проход на заведомо огромные схемы.
    if component.nodes.len() > 96 || component.edges.len() > 192 || component.edges.is_empty() {
        return size;
    }
    let old_lengths: Vec<_> = component
        .edges
        .iter()
        .map(|&id| length(&board.routes[id].points))
        .collect();
    let mut current_lengths = old_lengths.clone();
    for axis in [H, V] {
        let mut coordinates = vec![0];
        let mut occupied = Vec::new();
        for &id in &component.nodes {
            let r = board.cards[id];
            let (a, b) = if axis == H {
                (r.x, r.right())
            } else {
                (r.y, r.bottom())
            };
            coordinates.extend([a, b]);
            occupied.push((a, b));
        }
        for &id in &component.edges {
            coordinates.extend(
                board.routes[id]
                    .points
                    .iter()
                    .map(|p| if axis == H { p.x } else { p.y }),
            );
        }
        coordinates.sort_unstable();
        coordinates.dedup();
        occupied.sort_unstable();
        let mut merged = Vec::<(i32, i32)>::with_capacity(occupied.len());
        for (lo, hi) in occupied {
            if let Some(last) = merged.last_mut()
                && lo <= last.1
            {
                last.1 = last.1.max(hi);
            } else {
                merged.push((lo, hi));
            }
        }
        let mut expanded = vec![0];
        let mut i = 0;
        for pair in coordinates.windows(2) {
            while i < merged.len() && merged[i].1 <= pair[0] {
                i += 1;
            }
            let covered = i < merged.len() && merged[i].0 < pair[1];
            let gap = pair[1] - pair[0];
            expanded.push(
                expanded.last().copied().unwrap_or(0) + if covered { gap } else { gap.max(16) },
            );
        }
        let increase = expanded.last().unwrap_or(&0) - coordinates.last().unwrap_or(&0);
        if dimensions[axis] + increase > super::MAX_COORDINATE {
            continue;
        }
        let convert = |v| expanded[coordinates.binary_search(&v).unwrap()];
        let additions: Vec<_> = component
            .edges
            .iter()
            .map(|&id| {
                board.routes[id]
                    .points
                    .windows(2)
                    .map(|p| {
                        let a = if axis == H { p[0].x } else { p[0].y };
                        let b = if axis == H { p[1].x } else { p[1].y };
                        convert(a).abs_diff(convert(b)) - a.abs_diff(b)
                    })
                    .sum::<u32>()
            })
            .collect();
        let old_total: u64 = old_lengths.iter().map(|&v| u64::from(v)).sum();
        let new_total: u64 = current_lengths
            .iter()
            .zip(&additions)
            .map(|(&v, &d)| u64::from(v) + u64::from(d))
            .sum();
        let old_max = old_lengths.iter().copied().max().unwrap_or(0);
        let new_max = current_lengths
            .iter()
            .zip(&additions)
            .map(|(&v, &d)| v + d)
            .max()
            .unwrap_or(0);
        // Ограничиваем цену разрежения по длине всех стрелок и самого дальнего
        // пути. Короткий прямой подход может прибавить несколько пикселей,
        // но карта не должна распухнуть в несколько раз.
        if new_total * 2 > old_total * 3 || new_max > old_max + 32.max(old_max / 2) {
            continue;
        }
        for (len, d) in current_lengths.iter_mut().zip(additions) {
            *len += d;
        }

        for &id in &component.nodes {
            let r = &mut board.cards[id];
            if axis == H {
                r.x = convert(r.x);
            } else {
                r.y = convert(r.y);
            }
        }
        for &id in &component.edges {
            for p in &mut board.routes[id].points {
                if axis == H {
                    p.x = convert(p.x);
                } else {
                    p.y = convert(p.y);
                }
            }
        }
        dimensions[axis] += increase;
    }
    (dimensions[0], dimensions[1])
}
