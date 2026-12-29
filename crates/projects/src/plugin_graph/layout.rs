//! Детерминированная геометрия доски в целых координатах, без зависимости от UI.

mod alternatives;
mod channels;
mod clearance;
mod crossing_candidate;
mod cycles;
mod direct;
mod elastic;
mod hub;
mod hybrid;
mod layers;
mod legibility;
mod neighbour_alternative;
mod ordering;
mod pocket;
mod port_clarity;
mod ports;
mod quality;
mod repair;
mod router;
mod shortest;
mod stations;
mod tension;
mod twins;
mod validation;

use serde::{Deserialize, Serialize};

const MAX_NODES: usize = 768;
const MAX_EDGES: usize = 4_096;
const MAX_ROUTE_POINTS: usize = 64;
const MAX_COORDINATE: i32 = 1_000_000;
const COMPONENT_GAP: i32 = 24;
const SHELF_PADDING: i32 = 16;
/// Отсекаем концы горизонтальных масок, чтобы маска не закрывала собственный поворот.
pub const BRIDGE_TRIM: i32 = 3;
/// Половина высоты маски над вертикальной стрелкой в месте пересечения.
/// При зазоре шесть между горизонталями соседние маски не сливаются.
pub const BRIDGE_HALF_HEIGHT: i32 = 2;

/// Геометрия конца стрелки в координатах карты. Рендерер и маршрутизатор
/// используют один и тот же треугольник, в том числе при изменении масштаба.
pub const ARROW_TIP_LENGTH: i32 = 7;
pub const ARROW_TIP_HALF: f32 = ARROW_TIP_LENGTH as f32 * 2.0 / 5.0;
/// Запас учитывает наконечник, маску мостика, обводку выбранной связи и сглаживание.
const WIRE_CLEARANCE: i32 = ARROW_TIP_LENGTH + BRIDGE_HALF_HEIGHT + 3;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayoutEdge {
    pub source: usize,
    pub target: usize,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct WorldPoint {
    pub x: i32,
    pub y: i32,
}

impl WorldPoint {
    pub(crate) fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct WorldRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl WorldRect {
    pub(crate) fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Route {
    /// Индекс ребра во входном массиве; направление всегда от зависимого плагина.
    pub edge: usize,
    pub points: Vec<WorldPoint>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BoardLayout {
    /// Индекс карточки совпадает с индексом узла, даже после упаковки компонент.
    pub cards: Vec<WorldRect>,
    /// Маршруты выходят в исходном порядке рёбер.
    pub routes: Vec<Route>,
    pub bounds: WorldRect,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayoutError {
    TooLarge,
    InvalidInput,
    Cancelled,
}

pub fn layout<F: Fn() -> bool>(
    node_count: usize,
    edges: &[LayoutEdge],
    cancelled: F,
) -> Result<BoardLayout, LayoutError> {
    validation::check_input(node_count, edges)?;
    let (mut previous, optimized) = initial_layout(node_count, edges, &cancelled)?;
    if !optimized {
        return Ok(previous);
    }
    if !neighbour_alternative::eligible(&previous, edges) {
        legibility::improve(&mut previous, edges, &cancelled)?;
        return Ok(previous);
    }
    let mut current = previous.clone();
    legibility::improve(&mut current, edges, &cancelled)?;
    // Отказ дополнительного поиска не лишает вкладку исходной безопасной карты.
    if let Err(LayoutError::Cancelled) =
        neighbour_alternative::improve(&mut current, &previous, edges, &cancelled)
    {
        return Err(LayoutError::Cancelled);
    }
    Ok(current)
}

// Общая исходная укладка также используется для единственной альтернативы;
// повторный вход в выбор альтернатив и рекурсивный пересчёт невозможны.
fn initial_layout(
    node_count: usize,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<(BoardLayout, bool), LayoutError> {
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    let topology = layers::Topology::new(node_count, edges);
    let result = build_layout(&topology, node_count, edges, cancelled, true)?;
    if result.validate(node_count, edges) {
        let v11 = crossing_candidate::improve(&topology, edges, result, cancelled)?;
        let mut board = crossing_candidate::improve_free(&topology, edges, v11, cancelled)?;
        // Большую укладку пересчитываем только при заметном переплетении.
        // У небольшого или планарного графа могут совпасть порты на разных
        // сторонах карточки — для него достаточно лёгкой проверки портов.
        if (24..=96).contains(&node_count)
            && edges.len() <= 192
            && quality::measure(board.routes.iter()).crossings() >= 8
        {
            board = crossing_candidate::improve_warm(&topology, edges, board, cancelled)?;
            pocket::refine(&mut board, edges, cancelled)?;
            repair::improve(&mut board, edges, cancelled)?;
            elastic::improve(&mut board, edges, cancelled)?;
            pocket::pendants(&mut board, edges, cancelled)?;
            repair::refine(&mut board, edges, cancelled)?;
        }
        port_clarity::improve(&mut board, edges, cancelled)?;
        clarify_routes(&mut board, edges, cancelled)?;
        finish_neighbours(&mut board, edges, cancelled)?;
        return Ok((board, true));
    }
    // Любое недопустимое сокращение отвергается целиком; исходная
    // безопасная геометрия гарантированно сохраняет все связи.
    build_layout(&topology, node_count, edges, cancelled, false).map(|b| (b, false))
}

/// Сравниваем выравнивание карточек с уже доступным прямым маршрутом:
/// выигрывать у старой ломаной недостаточно, если свободный порт ещё лучше.
fn finish_neighbours(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    if !(24..=72).contains(&board.cards.len())
        || edges.len() > 128
        || board
            .routes
            .iter()
            .map(|r| r.points.len().saturating_sub(1))
            .sum::<usize>()
            > 320
    {
        return repair::straighten_connections(board, edges, cancelled);
    }
    let mut aligned = board.clone();
    pocket::align(&mut aligned, edges, cancelled)?;
    let changed = aligned != *board;
    repair::straighten_connections(board, edges, cancelled)?;
    if changed {
        repair::straighten_connections(&mut aligned, edges, cancelled)?;
        // После переноса два разных порта могут оказаться на одной оси.
        port_clarity::improve(&mut aligned, edges, cancelled)?;
        if quality::measure(aligned.routes.iter()).no_worse(&quality::measure(board.routes.iter()))
            && clearance::measure(&aligned, edges)
                .0
                .no_worse(clearance::measure(board, edges).0)
            && elastic::neighbour_sum(&aligned, edges) <= elastic::neighbour_sum(board, edges)
            && pocket::align_does_not_add_short_legs(&aligned, board)
        {
            *board = aligned;
        }
    }
    Ok(())
}

/// Не меняем ни состав, ни направление рёбер: сначала защищаем уже
/// проложенные стрелки, затем вместе сдвигаем свободные участки их трасс.
fn clarify_routes(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
) -> Result<(), LayoutError> {
    if board.cards.len() < 3
        || board.cards.len() > 72
        || edges.len() < 2
        || edges.len() > 128
        || board
            .routes
            .iter()
            .map(|r| r.points.len().saturating_sub(1))
            .sum::<usize>()
            > 320
    {
        return Ok(());
    }
    let before = quality::measure(board.routes.iter());
    let crowded = board.cards.len() >= 24 && before.crossings() >= 8;
    let original = clearance::measure(board, edges).0;
    if !crowded && original.body == 0 && original.source_body == 0 {
        return Ok(());
    }
    let gap = elastic::neighbour_sum(board, edges);
    elastic::spaced(board, edges, cancelled)?;
    repair::safety_optimize(board, edges, &before, gap, cancelled)?;
    elastic::finish_heads(board, edges, &before, gap, cancelled)?;
    if crowded {
        let safe = clearance::measure(board, edges).0;
        if let Some(compact) = tension::candidate(board, edges, false, cancelled)? {
            let after = clearance::measure(&compact, edges).0;
            if after.body <= safe.body
                && after.source_body <= safe.source_body
                && after.no_worse(original)
                && elastic::neighbour_sum(&compact, edges) <= gap
            {
                *board = compact;
            }
        }
    }
    Ok(())
}
fn build_layout(
    topology: &layers::Topology,
    node_count: usize,
    edges: &[LayoutEdge],
    cancelled: &impl Fn() -> bool,
    shorten: bool,
) -> Result<BoardLayout, LayoutError> {
    let mut result = BoardLayout {
        cards: vec![WorldRect::default(); node_count],
        routes: (0..edges.len())
            .map(|edge| Route {
                edge,
                points: Vec::new(),
            })
            .collect(),
        bounds: WorldRect::default(),
    };
    let mut component_sizes = Vec::with_capacity(topology.components.len());
    let mut budget = shortest::Budget::default();
    let mut hub_budget = hub::Budget::default();
    let mut direct_budget = direct::Budget::default();
    let mut alternative_budget = alternatives::Budget::default();
    for component in &topology.components {
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
        let size = router::place(component, topology, edges, &mut result);
        let size = if shorten {
            let size = shortest::improve(component, &mut result, size, &mut budget, cancelled)?;
            let size = channels::tighten(component, &mut result, size);
            let size = hub::try_component(
                component,
                topology,
                edges,
                &mut result,
                size,
                &mut hub_budget,
                cancelled,
            )?;
            // После окончательного размещения убираем лишние ступеньки, если
            // общий прямой канал свободен и геометрия не становится хуже.
            direct::straighten(
                component,
                &mut result,
                edges,
                size,
                &mut direct_budget,
                cancelled,
            )?;
            hub::balanced_candidate(
                component,
                edges,
                &mut result,
                size,
                (&mut hub_budget, &mut direct_budget, &mut alternative_budget),
                cancelled,
            )?
        } else {
            size
        };
        let size = if shorten {
            cycles::try_component(component, topology, edges, &mut result, size, cancelled)?
        } else {
            size
        };
        component_sizes.push(size);
    }
    pack(&topology.components, &component_sizes, &mut result);
    if shorten && node_count <= 96 && edges.len() <= 192 && result.validate(node_count, edges) {
        alternatives::improve(&mut result, edges, &mut alternative_budget, cancelled)?;
        // После изменения обхода может освободиться ещё одна прямая полоса.
        // В упакованной доске проверяем её уже относительно всех карточек.
        let all = layers::Component {
            nodes: (0..node_count).collect(),
            edges: (0..edges.len()).collect(),
        };
        let size = (result.bounds.width, result.bounds.height);
        direct::straighten(
            &all,
            &mut result,
            edges,
            size,
            &mut direct_budget,
            cancelled,
        )?;
    }
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    Ok(result)
}

impl BoardLayout {
    /// Диск — только подсказка. Порченый кэш не может провести стрелку сквозь карточку
    /// или подменить соответствие между ребром, портами и маршрутом.
    pub fn validate(&self, node_count: usize, edges: &[LayoutEdge]) -> bool {
        validation::validate(self, node_count, edges)
    }
}

fn pack(components: &[layers::Component], sizes: &[(i32, i32)], result: &mut BoardLayout) {
    if components.is_empty() {
        return;
    }
    let mut order: Vec<_> = (0..components.len()).collect();
    order.sort_unstable_by_key(|&index| {
        let (width, height) = sizes[index];
        (std::cmp::Reverse(height), std::cmp::Reverse(width), index)
    });
    let total_area: u64 = sizes
        .iter()
        .map(|&(width, height)| (width + COMPONENT_GAP) as u64 * (height + COMPONENT_GAP) as u64)
        .sum();
    let widest = sizes.iter().map(|size| size.0).max().unwrap_or(0);
    let shelf_width = ((total_area * 3 / 2).isqrt() as i32).max(widest);
    let mut x = SHELF_PADDING;
    let mut y = SHELF_PADDING;
    let mut shelf_height = 0;
    let mut right = 0;
    for index in order {
        let (width, height) = sizes[index];
        if x > SHELF_PADDING && x + width > SHELF_PADDING + shelf_width {
            x = SHELF_PADDING;
            y += shelf_height + COMPONENT_GAP;
            shelf_height = 0;
        }
        for &node in &components[index].nodes {
            result.cards[node].x += x;
            result.cards[node].y += y;
        }
        for &edge in &components[index].edges {
            for point in &mut result.routes[edge].points {
                point.x += x;
                point.y += y;
            }
        }
        right = right.max(x + width);
        x += width + COMPONENT_GAP;
        shelf_height = shelf_height.max(height);
    }
    result.bounds = WorldRect::new(
        0,
        0,
        right + SHELF_PADDING,
        y + shelf_height + SHELF_PADDING,
    );
}

#[cfg(test)]
mod tests;
