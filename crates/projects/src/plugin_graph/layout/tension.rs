//! Уплотнение уже уложенного ортогонального графа методом минимального разреза.
//! Прямоугольники сохраняют размеры, порты и повороты связаны ограничениями
//! разностей. Двигаем целые группы координат до первой новой границы.
mod hybrid;
pub(super) use hybrid::positions as hybrid_positions;

use std::collections::{BTreeMap, VecDeque};

use super::{
    BoardLayout, LayoutEdge, LayoutError, WorldPoint, WorldRect, quality, router::CARD_GAP,
};

const MAX_VARIABLES: usize = 512;
const MAX_STATION_VARIABLES: usize = 768;
const MAX_STATIONS: usize = 4096;
// Дополнительные переменные станции не являются координатами карты.
// Их также ограничиваем, чтобы любое сложение в решателе оставалось безопасным.
const STATION_COORDINATE_LIMIT: i32 = 4 * super::MAX_COORDINATE + 256;
const STATION_TERMINAL_LEAD: i32 = 14;
const STATION_TIP_WEIGHT: i32 = 60;

/// Верхний предел удлинения одной связи относительно входной карты.
/// Допуск = min(absolute_cap, max(minimum, length / divisor)).
#[derive(Clone, Copy, Debug)]
pub(super) struct StationRouteGrowth {
    pub absolute_cap: u32,
    pub minimum: u32,
    pub divisor: u32,
    /// Прямую связь можно сделать короче, но нельзя удлинять.
    pub preserve_direct: bool,
    /// Дать коротким участкам общий резерв, а остальной запас распределить
    /// пропорционально (полностью пропорциональное распределение при false).
    pub balanced: bool,
}
impl Default for StationRouteGrowth {
    fn default() -> Self {
        Self {
            absolute_cap: 24,
            minimum: 8,
            divisor: 8,
            preserve_direct: false,
            balanced: true,
        }
    }
}
impl StationRouteGrowth {
    fn valid(self) -> bool {
        self.absolute_cap <= 128
            && self.minimum <= self.absolute_cap
            && (1..=64).contains(&self.divisor)
    }
    fn allowance(self, length: u32, direct: bool) -> u32 {
        if direct && self.preserve_direct {
            0
        } else {
            self.absolute_cap
                .min(self.minimum.max(length / self.divisor))
        }
    }
}

/// Абсолютные длины участков, рассчитанные один раз до первого сдвига.
/// Благодаря этому посегментный допуск не накапливается на следующих осях
/// и проходах: суммарный предел каждой исходной стрелки соблюдается всегда.
struct RouteLimits(Vec<Vec<i32>>);
impl RouteLimits {
    fn new(board: &BoardLayout, growth: StationRouteGrowth, terminal_weight: i32) -> Solve<Self> {
        let cap = board
            .routes
            .iter()
            .map(|route| {
                let lengths: Vec<u32> = route
                    .points
                    .windows(2)
                    .map(|pair| {
                        pair[0]
                            .x
                            .abs_diff(pair[1].x)
                            .checked_add(pair[0].y.abs_diff(pair[1].y))
                            .ok_or(Stop::Limit)
                    })
                    .collect::<Solve<_>>()?;
                // Геометрия уже независимо проверена. Дополнительная проверка
                // не позволяет дробить бюджет пустой или вырожденной стрелки.
                let total = lengths.iter().try_fold(0_u32, |sum, &length| {
                    sum.checked_add(length).ok_or(Stop::Limit)
                })?;
                let last = lengths.len().checked_sub(1).ok_or(Stop::Invalid)?;
                let last_length = lengths[last];
                if total == 0 {
                    return Err(Stop::Invalid);
                }
                let mut budget = growth.allowance(total, lengths.len() == 1);
                let terminal_reserve = if lengths.len() > 1 && terminal_weight > 0 {
                    budget.min((STATION_TERMINAL_LEAD as u32).saturating_sub(last_length))
                } else {
                    0
                };
                budget -= terminal_reserve;
                let shared = if growth.balanced { budget / 2 } else { 0 };
                let proportional = budget - shared;
                let count = u32::try_from(lengths.len()).map_err(|_| Stop::Limit)?;
                let mut prefix = 0_u32;
                let mut allocated = 0_u32;
                lengths
                    .into_iter()
                    .enumerate()
                    .map(|(i, length)| {
                        // Часть запаса даём даже коротким участкам; остальное
                        // распределяем пропорционально длинам. Разность накопленных
                        // долей точно сохраняет общий целочисленный бюджет.
                        prefix = prefix.checked_add(length).ok_or(Stop::Limit)?;
                        let cumulative = (u64::from(prefix) * u64::from(proportional)
                            / u64::from(total)) as u32
                            + (i as u32 + 1) * shared / count;
                        let share = cumulative.checked_sub(allocated).ok_or(Stop::Invalid)?;
                        allocated = cumulative;
                        let reserved = if i == last { terminal_reserve } else { 0 };
                        let max_length = length
                            .checked_add(share)
                            .and_then(|v| v.checked_add(reserved))
                            .ok_or(Stop::Limit)?;
                        i32::try_from(max_length).map_err(|_| Stop::Limit)
                    })
                    .collect::<Solve<Vec<_>>>()
            })
            .collect::<Solve<Vec<_>>>()?;
        Ok(Self(cap))
    }
    fn permits(&self, board: &BoardLayout) -> bool {
        self.0.len() == board.routes.len()
            && self.0.iter().zip(&board.routes).all(|(limits, route)| {
                limits.len() + 1 == route.points.len()
                    && limits
                        .iter()
                        .zip(route.points.windows(2))
                        .all(|(&limit, pair)| {
                            pair[0].x.abs_diff(pair[1].x) + pair[0].y.abs_diff(pair[1].y)
                                <= limit as u32
                        })
            })
    }
}

/// Дополнительный профиль: можно оплачивать небольшое удлинение отдельных
/// участков общим уплотнением и сохранением просвета вокруг пересечений.
/// Лимиты хвоста — веса оптимизации, а не разрешение публиковать результат.
#[derive(Clone, Copy, Debug)]
pub(super) struct StationRelaxProfile {
    pub max_guard: u32,
    pub tail_guard: u32,
    pub segment_slack: i32,
    pub tail_weight: i32,
    pub read_weight: i32,
    pub crossing_pad: i32,
    pub tip_pad: i32,
    /// Нулевой вес оставляет существующую посадку наконечника без ухудшения;
    /// ненулевой дополнительно предпочитает свободную ножку до 14 единиц.
    pub terminal_weight: i32,
    /// Для улучшения просветов существующей карты. Отсутствие предела
    /// оставляет прежний режим с перераспределением общей длины.
    pub route_growth: Option<StationRouteGrowth>,
    /// Временный запас для обхода стрелок, не раздвигает пару карточек сам по себе.
    pub routing_slack: i32,
    /// Для пробной карты предпочитаем свободные участки всей ломаной,
    /// а не только её последний участок.
    pub all_bends: bool,
    /// Развести противоположные порты разных связей, не меняя маршрут.
    /// В обычном режиме дополнительная цена отсутствует.
    pub separate_opposed: bool,
}
impl StationRelaxProfile {
    pub(super) fn new(max_guard: u32, tail_guard: u32) -> Self {
        Self {
            max_guard,
            tail_guard,
            segment_slack: 64,
            tail_weight: 8,
            read_weight: 8,
            crossing_pad: 12,
            tip_pad: 12,
            terminal_weight: 0,
            route_growth: None,
            routing_slack: 0,
            all_bends: false,
            separate_opposed: false,
        }
    }
    fn valid(self) -> bool {
        self.tail_guard > 0
            && self.max_guard >= self.tail_guard
            && (0..=128).contains(&self.segment_slack)
            && (1..=16).contains(&self.tail_weight)
            && (0..=16).contains(&self.read_weight)
            && (8..=24).contains(&self.crossing_pad)
            && (8..=24).contains(&self.tip_pad)
            && (0..=80).contains(&self.terminal_weight)
            && self.route_growth.is_none_or(StationRouteGrowth::valid)
            && (0..=8).contains(&self.routing_slack)
    }
    fn length_weight(self, length: u32) -> i32 {
        if length >= self.max_guard {
            self.tail_weight
        } else if length >= self.tail_guard {
            2
        } else {
            1
        }
    }
}
const MAX_SHAPES: usize = 384;
const MAX_CONSTRAINTS: usize = 12_000;
const MAX_STEPS: usize = 5_000_000;
const MAX_FLOW_CALLS: usize = 256;
const MAX_ZONE_MOVES: usize = 96;
const MAX_SWEEPS: usize = 3;
const CLEARANCE: i32 = super::WIRE_CLEARANCE;
const PORT_MARGIN: i32 = 8;
const NONE: usize = usize::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stop {
    Cancelled,
    Limit,
    Invalid,
}
type Solve<T> = Result<T, Stop>;

struct Work<'a> {
    remaining: usize,
    flows: usize,
    cancelled: &'a dyn Fn() -> bool,
}
impl Work<'_> {
    fn spend(&mut self, work: usize) -> Solve<()> {
        self.remaining = self.remaining.checked_sub(work).ok_or(Stop::Limit)?;
        Ok(())
    }
    fn check(&self) -> Solve<()> {
        if (self.cancelled)() {
            Err(Stop::Cancelled)
        } else {
            Ok(())
        }
    }
}

#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
}
impl Axis {
    fn point(self, p: WorldPoint) -> i32 {
        match self {
            Self::X => p.x,
            Self::Y => p.y,
        }
    }
    fn cross_point(self, p: WorldPoint) -> i32 {
        match self {
            Self::X => p.y,
            Self::Y => p.x,
        }
    }
    fn rect(self, r: WorldRect) -> (i32, i32, i32, i32) {
        match self {
            Self::X => (r.x, r.width, r.y, r.height),
            Self::Y => (r.y, r.height, r.x, r.width),
        }
    }
    fn move_card(self, r: &mut WorldRect, x: i32) {
        match self {
            Self::X => r.x = x,
            Self::Y => r.y = x,
        }
    }
    fn move_point(self, p: &mut WorldPoint, x: i32) {
        match self {
            Self::X => p.x = x,
            Self::Y => p.y = x,
        }
    }
}

#[derive(Clone, Copy)]
struct Term {
    var: usize,
    offset: i32,
}
impl Term {
    fn plus(self, offset: i32) -> Self {
        Self {
            var: self.var,
            offset: self.offset + offset,
        }
    }
}

#[derive(Clone, Copy)]
struct Constraint {
    a: usize,
    b: usize,
    gap: i32,
}
impl Constraint {
    fn slack(self, positions: &[i32]) -> i32 {
        positions[self.b] - positions[self.a] - self.gap
    }
    fn directed(self, direction: i32) -> (usize, usize) {
        if direction == 1 {
            (self.a, self.b)
        } else {
            (self.b, self.a)
        }
    }
}

struct Builder {
    positions: Vec<i32>,
    cost: Vec<i32>,
    constraints: BTreeMap<(usize, usize), i32>,
    station: bool,
}
impl Builder {
    fn new(station: bool) -> Self {
        Self {
            positions: vec![0],
            cost: vec![0],
            constraints: BTreeMap::new(),
            station,
        }
    }
    fn variable(&mut self, x: i32) -> Solve<Term> {
        let limit = if self.station {
            MAX_STATION_VARIABLES
        } else {
            MAX_VARIABLES
        };
        if self.positions.len() >= limit {
            return Err(Stop::Limit);
        }
        let term = Term {
            var: self.positions.len(),
            offset: 0,
        };
        self.positions.push(x);
        self.cost.push(0);
        Ok(term)
    }
    fn pos(&self, t: Term) -> i32 {
        self.positions[t.var] + t.offset
    }
    // b − a ≥ gap. Для общей координаты условие либо уже выполняется,
    // либо указывает на недопустимое исходное вложение.
    fn gt(&mut self, a: Term, b: Term, gap: i32) -> Solve<()> {
        if (!self.station || a.var == b.var) && self.pos(b) - self.pos(a) < gap {
            return Err(Stop::Invalid);
        }
        if a.var != b.var {
            let weight = gap + a.offset - b.offset;
            self.constraints
                .entry((a.var, b.var))
                .and_modify(|w| *w = (*w).max(weight))
                .or_insert(weight);
            if self.constraints.len() > MAX_CONSTRAINTS {
                return Err(Stop::Limit);
            }
        }
        Ok(())
    }
    /// Если просвет уже достаточен, не позволяем его испортить. Иначе
    /// вспомогательная координата h >= max(a + gap, z) вводит линейную
    /// цену h-z за недостающий просвет без превращения его в жёсткий запрет.
    fn prefer(&mut self, a: Term, z: Term, gap: i32, weight: i32) -> Solve<()> {
        if !self.station || a.var == z.var || gap == 0 || weight == 0 {
            return Ok(());
        }
        if self.pos(z) - self.pos(a) >= gap {
            return self.gt(a, z, gap);
        }
        let preferred = self.pos(a).checked_add(gap).ok_or(Stop::Limit)?;
        let h = self.variable(preferred)?;
        self.gt(a, h, gap)?;
        self.gt(z, h, 0)?;
        self.cost[h.var] = self.cost[h.var].checked_add(weight).ok_or(Stop::Limit)?;
        self.cost[z.var] = self.cost[z.var].checked_sub(weight).ok_or(Stop::Limit)?;
        Ok(())
    }
    fn eq(&mut self, a: Term, b: Term) -> Solve<()> {
        self.gt(a, b, 0)?;
        self.gt(b, a, 0)
    }
    fn inside(&mut self, lo: Term, point: Term, hi: Term, margin: i32) -> Solve<()> {
        self.gt(lo, point, (self.pos(point) - self.pos(lo)).min(margin))?;
        self.gt(point, hi, (self.pos(hi) - self.pos(point)).min(margin))
    }
}

#[derive(Clone, Copy)]
struct Shape {
    lo: Term,
    hi: Term,
    cross_lo: i32,
    cross_hi: i32,
    route: Option<usize>,
}
impl Shape {
    fn separation(self, other: Self) -> i32 {
        (self.cross_lo - other.cross_hi)
            .max(other.cross_lo - self.cross_hi)
            .max(0)
    }
}

fn preserve_shapes(
    b: &mut Builder,
    shapes: &[Shape],
    station: Option<StationRelaxProfile>,
    work: &mut Work<'_>,
) -> Solve<()> {
    // В обычном режиме не выделяем память под дополнительные станции.
    let mut stations = station.map(|_| vec![Vec::<Term>::new(); shapes.len()]);
    let mut station_count = 0;
    for (i, &a) in shapes.iter().enumerate() {
        work.check()?;
        work.spend(i)?;
        for (j, &c) in shapes[..i].iter().enumerate() {
            let clearance = if a.route.is_none() && c.route.is_none() {
                CARD_GAP
            } else {
                CLEARANCE
            };
            if a.separation(c) >= clearance {
                continue;
            }
            let (lo, hi, l, h) = (b.pos(a.lo), b.pos(a.hi), b.pos(c.lo), b.pos(c.hi));
            if let Some(profile) = station
                && a.route != c.route
                && a.route.is_some()
                && c.route.is_some()
                && hi == lo
                && h == l
                && lo != l
                && a.cross_lo < c.cross_hi
                && c.cross_lo < a.cross_hi
            {
                let (u, v) = if lo < l { (a.lo, c.lo) } else { (c.lo, a.lo) };
                b.prefer(u, v, PORT_MARGIN, profile.read_weight * 3)?;
            }
            if hi < l {
                let minimum = (l - hi).min(clearance);
                b.gt(a.hi, c.lo, minimum)?;
                if let Some(profile) = station
                    && profile.routing_slack > 0
                    && (a.route.is_some() || c.route.is_some())
                {
                    b.prefer(
                        a.hi,
                        c.lo,
                        minimum + profile.routing_slack,
                        profile.read_weight * 3,
                    )?;
                }
                continue;
            }
            if h < lo {
                let minimum = (lo - h).min(clearance);
                b.gt(c.hi, a.lo, minimum)?;
                if let Some(profile) = station
                    && profile.routing_slack > 0
                    && (a.route.is_some() || c.route.is_some())
                {
                    b.prefer(
                        c.hi,
                        a.lo,
                        minimum + profile.routing_slack,
                        profile.read_weight * 3,
                    )?;
                }
                continue;
            }
            if hi == l {
                b.gt(a.hi, c.lo, 0)?;
            }
            if h == lo {
                b.gt(c.hi, a.lo, 0)?;
            }
            // Пересечение двух разных дуг остаётся между их поворотами.
            // Не подводим его ближе к концу, чем было, пока есть запас 8.
            if let (Some(a_route), Some(c_route)) = (a.route, c.route)
                && a_route != c_route
            {
                if a.cross_lo == a.cross_hi
                    && c.cross_lo < a.cross_lo
                    && a.cross_lo < c.cross_hi
                    && l == h
                    && lo < l
                    && l < hi
                {
                    b.inside(a.lo, c.lo, a.hi, PORT_MARGIN)?;
                    if let (Some(profile), Some(stations)) = (station, stations.as_mut()) {
                        b.prefer(a.lo, c.lo, profile.crossing_pad, profile.read_weight)?;
                        b.prefer(c.lo, a.hi, profile.crossing_pad, profile.read_weight)?;
                        station_count += 1;
                        if station_count > MAX_STATIONS {
                            return Err(Stop::Limit);
                        }
                        stations[i].push(c.lo);
                    }
                }
                if c.cross_lo == c.cross_hi
                    && a.cross_lo < c.cross_lo
                    && c.cross_lo < a.cross_hi
                    && lo == hi
                    && l < lo
                    && lo < h
                {
                    b.inside(c.lo, a.lo, c.hi, PORT_MARGIN)?;
                    if let (Some(profile), Some(stations)) = (station, stations.as_mut()) {
                        b.prefer(c.lo, a.lo, profile.crossing_pad, profile.read_weight)?;
                        b.prefer(a.lo, c.hi, profile.crossing_pad, profile.read_weight)?;
                        station_count += 1;
                        if station_count > MAX_STATIONS {
                            return Err(Stop::Limit);
                        }
                        stations[j].push(a.lo);
                    }
                }
            }
        }
    }
    // Для нескольких мостиков на одной прямой предпочитаем раздельные
    // позиции, не позволяя уже достаточным промежуткам снова схлопнуться.
    if let (Some(profile), Some(mut stations)) = (station, stations) {
        for row in &mut stations {
            work.check()?;
            work.spend(row.len().saturating_mul(8))?;
            row.sort_by_key(|&t| b.pos(t));
            for pair in row.windows(2) {
                b.prefer(
                    pair[0],
                    pair[1],
                    profile.crossing_pad,
                    profile.read_weight * 2,
                )?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Arc {
    to: usize,
    next: usize,
    capacity: i32,
}
/// Плоские списки смежности: обратное ребро находится по индексу xor 1.
/// Рабочая память ограничена числом активных ограничений.
struct Flow {
    head: Vec<usize>,
    arcs: Vec<Arc>,
    level: Vec<i32>,
    current: Vec<usize>,
    queue: Vec<usize>,
}
impl Flow {
    fn new(vertices: usize) -> Self {
        Self {
            head: vec![NONE; vertices],
            arcs: Vec::with_capacity(vertices * 4),
            level: vec![-1; vertices],
            current: vec![NONE; vertices],
            queue: Vec::with_capacity(vertices),
        }
    }
    fn add(&mut self, a: usize, b: usize, capacity: i32) {
        let forward = self.arcs.len();
        self.arcs.push(Arc {
            to: b,
            next: self.head[a],
            capacity,
        });
        self.arcs.push(Arc {
            to: a,
            next: self.head[b],
            capacity: 0,
        });
        self.head[a] = forward;
        self.head[b] = forward + 1;
    }
    fn bfs(&mut self, source: usize, work: &mut Work<'_>) -> Solve<()> {
        work.check()?;
        self.level.fill(-1);
        self.queue.clear();
        self.level[source] = 0;
        self.queue.push(source);
        let mut i = 0;
        while i < self.queue.len() {
            let v = self.queue[i];
            i += 1;
            let mut k = self.head[v];
            while k != NONE {
                work.spend(1)?;
                let edge = self.arcs[k];
                if edge.capacity > 0 && self.level[edge.to] < 0 {
                    self.level[edge.to] = self.level[v] + 1;
                    self.queue.push(edge.to);
                }
                k = edge.next;
            }
        }
        Ok(())
    }
    // Рекурсия идёт по строго возрастающим уровням и ограничена MAX_VARIABLES.
    fn push(&mut self, v: usize, sink: usize, capacity: i32, work: &mut Work<'_>) -> Solve<i32> {
        if v == sink {
            return Ok(capacity);
        }
        while self.current[v] != NONE {
            work.spend(1)?;
            let id = self.current[v];
            let e = self.arcs[id];
            if e.capacity > 0 && self.level[e.to] == self.level[v] + 1 {
                let sent = self.push(e.to, sink, capacity.min(e.capacity), work)?;
                if sent > 0 {
                    self.arcs[id].capacity -= sent;
                    self.arcs[id ^ 1].capacity += sent;
                    return Ok(sent);
                }
            }
            self.current[v] = e.next;
        }
        Ok(0)
    }
    fn reachable(
        mut self,
        source: usize,
        sink: usize,
        capacity: i32,
        work: &mut Work<'_>,
    ) -> Solve<Vec<bool>> {
        loop {
            self.bfs(source, work)?;
            if self.level[sink] < 0 {
                return Ok(self.level.into_iter().map(|d| d >= 0).collect());
            }
            self.current.copy_from_slice(&self.head);
            loop {
                work.check()?;
                if self.push(source, sink, capacity, work)? == 0 {
                    break;
                }
            }
        }
    }
}

/// Максимально выгодное замкнутое множество переменных. Если тесное
/// ограничение i→j не позволяет сдвинуть i без j, разрез не должен разделять их.
fn closure(
    positions: &[i32],
    constraints: &[Constraint],
    gain: &[i32],
    direction: i32,
    work: &mut Work<'_>,
) -> Solve<(Vec<bool>, i32)> {
    work.flows = work.flows.checked_sub(1).ok_or(Stop::Limit)?;
    work.spend(positions.len() + constraints.len())?;
    let n = gain.len();
    let source = n;
    let sink = n + 1;
    // Цена разрыва импликации строго больше всей возможной выгоды сдвига.
    let infinite = 1 + gain.iter().map(|&g| g.max(0)).sum::<i32>();
    let mut flow = Flow::new(n + 2);
    for (i, &g) in gain.iter().enumerate() {
        if g > 0 {
            flow.add(source, i, g);
        } else if g < 0 {
            flow.add(i, sink, -g);
        }
    }
    for &c in constraints {
        let slack = c.slack(positions);
        if slack < 0 {
            return Err(Stop::Invalid);
        }
        if slack == 0 {
            let (a, b) = c.directed(direction);
            flow.add(a, b, infinite);
        }
    }
    flow.add(0, sink, infinite);
    let mut selected = flow.reachable(source, sink, infinite, work)?;
    selected.truncate(n);
    if selected[0] {
        return Err(Stop::Invalid);
    }
    let profit = selected
        .iter()
        .zip(gain)
        .filter_map(|(&yes, &g)| yes.then_some(g))
        .sum();
    Ok((selected, profit))
}

/// Находим допустимое начальное вложение ограничений разностей. Двигаем
/// только нарушенные правые части. Стоимость каждой релаксации списывается
/// из общего бюджета; положительный цикл или выход из безопасного диапазона
/// означает отказ от всей альтернативы. Обычный монотонный режим в эту
/// функцию не заходит.
fn restore_feasibility(
    positions: &mut [i32],
    constraints: &[Constraint],
    work: &mut Work<'_>,
) -> Solve<()> {
    work.check()?;
    work.spend(constraints.len())?;
    if constraints.iter().all(|c| c.slack(positions) >= 0) {
        return Ok(());
    }
    let n = positions.len();
    let mut outgoing = vec![Vec::<(usize, i32)>::new(); n];
    for &c in constraints {
        outgoing[c.a].push((c.b, c.gap));
    }
    let mut queue: VecDeque<_> = (0..n).collect();
    let mut pending = vec![true; n];
    let mut depth = vec![0_usize; n];
    while let Some(a) = queue.pop_front() {
        work.check()?;
        work.spend(1 + outgoing[a].len())?;
        pending[a] = false;
        for &(z, gap) in &outgoing[a] {
            let next = positions[a].checked_add(gap).ok_or(Stop::Limit)?;
            if next <= positions[z] {
                continue;
            }
            if next.unsigned_abs() > STATION_COORDINATE_LIMIT as u32 {
                return Err(Stop::Limit);
            }
            depth[z] = depth[a] + 1;
            if depth[z] >= n {
                return Err(Stop::Invalid);
            }
            positions[z] = next;
            if !pending[z] {
                pending[z] = true;
                queue.push_back(z);
            }
        }
    }
    let shift = positions[0];
    for p in positions.iter_mut() {
        *p = p.checked_sub(shift).ok_or(Stop::Limit)?;
        if p.unsigned_abs() > STATION_COORDINATE_LIMIT as u32 {
            return Err(Stop::Limit);
        }
    }
    work.spend(constraints.len())?;
    if constraints.iter().any(|c| c.slack(positions) < 0) {
        return Err(Stop::Invalid);
    }
    Ok(())
}

fn solve_axis(builder: &mut Builder, work: &mut Work<'_>) -> Solve<usize> {
    let constraints: Vec<_> = std::mem::take(&mut builder.constraints)
        .into_iter()
        .map(|((a, b), gap)| Constraint { a, b, gap })
        .collect();
    if builder.station {
        restore_feasibility(&mut builder.positions, &constraints, work)?;
    }
    let mut total_moves = 0;
    for _ in 0..10 {
        let mut moved = false;
        for direction in [-1, 1] {
            let gain: Vec<_> = builder.cost.iter().map(|&c| -direction * c).collect();
            for _ in 0..MAX_ZONE_MOVES {
                work.check()?;
                let (selected, profit) =
                    closure(&builder.positions, &constraints, &gain, direction, work)?;
                if profit <= 0 {
                    break;
                }
                work.spend(constraints.len() + selected.len())?;
                let delta = constraints
                    .iter()
                    .filter_map(|&c| {
                        let (a, b) = c.directed(direction);
                        (selected[a] && !selected[b]).then_some(c.slack(&builder.positions))
                    })
                    .min()
                    .ok_or(Stop::Invalid)?;
                if delta <= 0 {
                    return Err(Stop::Invalid);
                }
                for (i, x) in builder.positions.iter_mut().enumerate() {
                    if selected[i] {
                        *x = x.checked_add(direction * delta).ok_or(Stop::Limit)?;
                        if builder.station && x.unsigned_abs() > STATION_COORDINATE_LIMIT as u32 {
                            return Err(Stop::Limit);
                        }
                    }
                }
                total_moves += 1;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    work.spend(constraints.len())?;
    if constraints.iter().any(|c| c.slack(&builder.positions) < 0) {
        return Err(Stop::Invalid);
    }
    Ok(total_moves)
}

/// Длины до временного раскрытия коридоров; задаём линейную цену
/// за чрезмерное удлинение отдельной связи, не жёсткий запрет промежуточного шага.
pub(super) struct StationCredit {
    lengths: Vec<u32>,
}
impl StationCredit {
    pub(super) fn new(board: &BoardLayout) -> Self {
        // Невалидная исходная геометрия не может выдать кредит оптимизатору.
        // Ошибка представляется пустым набором: внешний режим не принимает
        // его при несовпадении числа рёбер.
        if board.routes.len() > 128 {
            return Self {
                lengths: Vec::new(),
            };
        }
        let lengths = board
            .routes
            .iter()
            .enumerate()
            .map(|(i, route)| {
                if route.edge != i || !(2..=super::MAX_ROUTE_POINTS).contains(&route.points.len()) {
                    return None;
                }
                route.points.windows(2).try_fold(0_u32, |total, p| {
                    let length = p[0]
                        .x
                        .abs_diff(p[1].x)
                        .checked_add(p[0].y.abs_diff(p[1].y))?;
                    if length == 0 || length > super::MAX_COORDINATE as u32 {
                        return None;
                    }
                    total.checked_add(length)
                })
            })
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default();
        Self { lengths }
    }
}

fn squeeze(
    board: &mut BoardLayout,
    edges: &[LayoutEdge],
    axis: Axis,
    station: Option<StationRelaxProfile>,
    route_limits: Option<&RouteLimits>,
    credit: Option<&StationCredit>,
    work: &mut Work<'_>,
) -> Solve<usize> {
    work.check()?;
    let mut b = Builder::new(station.is_some());
    let mut shapes = Vec::new();
    let mut cards = Vec::<(Term, Term)>::new();
    let mut points = Vec::<Vec<Term>>::new();
    let anchor = Term { var: 0, offset: 0 };
    let (_, extent, _, _) = axis.rect(board.bounds);
    for &r in &board.cards {
        let (x, size, y, height) = axis.rect(r);
        let lo = b.variable(x)?;
        let hi = lo.plus(size);
        b.gt(anchor, lo, 0)?;
        b.gt(hi, anchor.plus(extent), 0)?;
        cards.push((lo, hi));
        shapes.push(Shape {
            lo,
            hi,
            cross_lo: y,
            cross_hi: y + height,
            route: None,
        });
    }
    let mut ports = vec![Vec::<(Term, i32, usize)>::new(); cards.len()];
    for (i, route) in board.routes.iter().enumerate() {
        work.check()?;
        let e = edges[i];
        let route_length = if station.is_some() {
            route
                .points
                .windows(2)
                .map(|pair| pair[0].x.abs_diff(pair[1].x) + pair[0].y.abs_diff(pair[1].y))
                .sum::<u32>()
        } else {
            0
        };
        let length_weight = station.map_or(1, |profile| profile.length_weight(route_length));
        let terms: Vec<_> = route
            .points
            .iter()
            .map(|&p| b.variable(axis.point(p)))
            .collect::<Solve<_>>()?;
        for &t in &terms {
            b.gt(anchor, t, 0)?;
            b.gt(t, anchor.plus(extent), 0)?;
        }
        for (j, pair) in route.points.windows(2).enumerate() {
            let (mut lo, mut hi) = (terms[j], terms[j + 1]);
            if axis.point(pair[0]) != axis.point(pair[1]) {
                if b.pos(lo) > b.pos(hi) {
                    std::mem::swap(&mut lo, &mut hi);
                }
                b.cost[lo.var] = b.cost[lo.var]
                    .checked_sub(length_weight)
                    .ok_or(Stop::Limit)?;
                b.cost[hi.var] = b.cost[hi.var]
                    .checked_add(length_weight)
                    .ok_or(Stop::Limit)?;
                let length = b.pos(hi) - b.pos(lo);
                let bent_terminal = station.is_some() && terms.len() > 2 && j + 2 == terms.len();
                // При разведении портов не создаём микроскопические колена
                // и входные/выходные ножки, даже если длина маршрута не растёт.
                let min_leg = if terms.len() > 2 && station.is_some_and(|p| p.separate_opposed)
                    || bent_terminal && station.is_some_and(|p| !p.all_bends)
                {
                    STATION_TERMINAL_LEAD
                } else {
                    PORT_MARGIN
                };
                b.gt(lo, hi, length.min(min_leg))?;
                if let Some(credit) = credit {
                    let before = credit.lengths[i].checked_add(12).ok_or(Stop::Limit)?;
                    let allocated = i32::try_from(
                        i64::from(length) * i64::from(before) / i64::from(route_length.max(1)),
                    )
                    .map_err(|_| Stop::Limit)?;
                    b.prefer(hi, lo, -allocated, 8)?;
                }
                if let Some(profile) = station
                    && (bent_terminal || profile.all_bends && terms.len() > 2)
                {
                    b.prefer(lo, hi, STATION_TERMINAL_LEAD, profile.terminal_weight)?;
                }
                // В монотонном режиме ни один участок не удлиняется. Новый
                // профиль разрешает ограниченное изменение ради просвета;
                // итоговую длину и хвост проверяет внешний отбор.
                let allowance = station.map_or(0, |profile| profile.segment_slack);
                let max_length = length.checked_add(allowance).ok_or(Stop::Limit)?;
                let max_length =
                    route_limits.map_or(max_length, |limits| max_length.min(limits.0[i][j]));
                b.gt(hi, lo, -max_length)?;
            } else {
                b.eq(lo, hi)?;
            }
            let a = axis.cross_point(pair[0]);
            let z = axis.cross_point(pair[1]);
            shapes.push(Shape {
                lo,
                hi,
                cross_lo: a.min(z),
                cross_hi: a.max(z),
                route: Some(i),
            });
        }
        for (j, node) in [(0, e.source), (terms.len() - 1, e.target)] {
            let (a, z) = cards[node];
            let point = terms[j];
            if b.pos(point) == b.pos(a) {
                b.eq(a, point)?;
            } else if b.pos(point) == b.pos(z) {
                b.eq(z, point)?;
            } else {
                b.inside(a, point, z, PORT_MARGIN)?;
            }
            ports[node].push((point, axis.cross_point(route.points[j]), i));
        }
        points.push(terms);
    }
    if shapes.len() > MAX_SHAPES {
        return Err(Stop::Limit);
    }
    preserve_shapes(&mut b, &shapes, station, work)?;
    for (i, ends) in ports.iter().enumerate() {
        work.check()?;
        let (_, _, cross, height) = axis.rect(board.cards[i]);
        let on_face = |v| v == cross || v == cross + height;
        for (j, &(a, y, ar)) in ends.iter().enumerate() {
            work.spend(j)?;
            for &(z, v, zr) in &ends[..j] {
                // Совпавшие порты на разных гранях двух разных связей
                // выглядят как одна проходящая сквозь карточку стрелка.
                // Для уже различимых сохраняем порядок; при совпадении
                // выбираем его независимо от имён и индексов плагинов.
                if station.is_some_and(|profile| profile.separate_opposed)
                    && ar != zr
                    && y != v
                    && on_face(y)
                    && on_face(v)
                {
                    let (lo, hi) = if b.pos(a) < b.pos(z) || b.pos(a) == b.pos(z) && y > v {
                        (a, z)
                    } else {
                        (z, a)
                    };
                    b.prefer(lo, hi, CLEARANCE, 24)?;
                }
                if b.pos(a) == b.pos(z) || !(y == v || on_face(y) && on_face(v)) {
                    continue;
                }
                let (lo, hi) = if b.pos(a) < b.pos(z) { (a, z) } else { (z, a) };
                b.gt(lo, hi, (b.pos(hi) - b.pos(lo)).min(CLEARANCE))?;
            }
        }
    }
    // Наконечник заканчивается на грани карточки; чужая поперечная линия
    // не должна занимать его подход. Ближним пересечениям задаём мягкий
    // просвет, уже свободным — не позволяем потерять его.
    if let Some(profile) = station {
        for (i, route) in board.routes.iter().enumerate() {
            work.check()?;
            let end = route.points.len() - 1;
            let p = route.points[end];
            let q = route.points[end - 1];
            let u = axis.point(p);
            let v = axis.point(q);
            if u == v {
                continue;
            }
            let sign = (v - u).signum();
            let fixed = axis.cross_point(p);
            for (j, other) in board.routes.iter().enumerate() {
                if i == j {
                    continue;
                }
                work.spend(other.points.len() - 1)?;
                for (k, pair) in other.points.windows(2).enumerate() {
                    if axis.point(pair[0]) != axis.point(pair[1]) {
                        continue;
                    }
                    let along = (axis.point(pair[0]) - u) * sign;
                    let a = axis.cross_point(pair[0]);
                    let z = axis.cross_point(pair[1]);
                    if !(0..=24).contains(&along) || fixed < a.min(z) - 3 || fixed > a.max(z) + 3 {
                        continue;
                    }
                    let (lo, hi) = if sign > 0 {
                        (points[i][end], points[j][k])
                    } else {
                        (points[j][k], points[i][end])
                    };
                    b.prefer(lo, hi, profile.tip_pad, STATION_TIP_WEIGHT)?;
                }
            }
        }
    }
    drop(shapes);
    drop(ports);
    let moved = solve_axis(&mut b, work)?;
    for (r, (x, _)) in board.cards.iter_mut().zip(cards) {
        axis.move_card(r, b.pos(x));
    }
    for (r, terms) in board.routes.iter_mut().zip(points) {
        for (p, t) in r.points.iter_mut().zip(terms) {
            axis.move_point(p, b.pos(t));
        }
    }
    Ok(moved)
}

fn segments_not_longer(old: &BoardLayout, new: &BoardLayout) -> bool {
    old.routes.iter().zip(&new.routes).all(|(a, b)| {
        a.points.len() == b.points.len()
            && a.points.windows(2).zip(b.points.windows(2)).all(|(p, q)| {
                let length = |s: &[WorldPoint]| s[0].x.abs_diff(s[1].x) + s[0].y.abs_diff(s[1].y);
                length(q) <= length(p)
            })
    })
}

pub(super) fn card_gaps(board: &BoardLayout) -> bool {
    board.cards.iter().enumerate().all(|(i, a)| {
        board.cards[..i].iter().all(|b| {
            (a.x - b.right())
                .max(b.x - a.right())
                .max(a.y - b.bottom())
                .max(b.y - a.bottom())
                >= CARD_GAP
        })
    })
}

/// Возвращаем альтернативу, не трогая исходную доску при исчерпании бюджета,
/// недопустимой геометрии, ухудшении качества или отмене.
pub(super) fn candidate(
    board: &BoardLayout,
    edges: &[LayoutEdge],
    vertical_first: bool,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<BoardLayout>, LayoutError> {
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    if !(16..=96).contains(&board.cards.len())
        || !(16..=192).contains(&edges.len())
        || board.cards.len() + board.routes.iter().map(|r| r.points.len()).sum::<usize>() + 1
            > MAX_VARIABLES
        || !board.validate(board.cards.len(), edges)
    {
        return Ok(None);
    }
    let reference = quality::measure(board.routes.iter());
    let mut trial = board.clone();
    let mut work = Work {
        remaining: MAX_STEPS,
        flows: MAX_FLOW_CALLS,
        cancelled,
    };
    let axes = if vertical_first {
        [Axis::Y, Axis::X]
    } else {
        [Axis::X, Axis::Y]
    };
    let result = (|| {
        for _ in 0..MAX_SWEEPS {
            let first = squeeze(&mut trial, edges, axes[0], None, None, None, &mut work)?;
            let second = squeeze(&mut trial, edges, axes[1], None, None, None, &mut work)?;
            if !card_gaps(&trial)
                || !trial.validate(board.cards.len(), edges)
                || !segments_not_longer(board, &trial)
            {
                return Err(Stop::Invalid);
            }
            if first + second == 0 {
                break;
            }
        }
        work.check()?;
        Ok(())
    })();
    match result {
        Err(Stop::Cancelled) => return Err(LayoutError::Cancelled),
        Err(Stop::Limit | Stop::Invalid) => return Ok(None),
        Ok(()) => {}
    }
    // Стрелка может временно удлиниться на одной оси, поэтому проверяем
    // длину, P90 и максимум только после завершения полного X/Y-прохода.
    Ok(quality::measure(trial.routes.iter())
        .improves_ref(&reference)
        .then_some(trial))
}

/// Более свободный вариант для уже готовой карты. Геометрия подтверждается
/// после каждой пары осей; старый вариант остаётся нетронутым. Решение о
/// публикации (пересечения, просветы, длина и хвост) принимает внешний отбор.
pub(super) fn station_candidate(
    board: &BoardLayout,
    edges: &[LayoutEdge],
    vertical_first: bool,
    profile: StationRelaxProfile,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<BoardLayout>, LayoutError> {
    station_candidate_with_credit(board, edges, vertical_first, profile, None, cancelled)
}

pub(super) fn station_candidate_with_credit(
    board: &BoardLayout,
    edges: &[LayoutEdge],
    vertical_first: bool,
    profile: StationRelaxProfile,
    credit: Option<&StationCredit>,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<BoardLayout>, LayoutError> {
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    if credit.is_some_and(|credit| credit.lengths.len() != edges.len())
        || !profile.valid()
        || !(16..=72).contains(&board.cards.len())
        || !(16..=128).contains(&edges.len())
        || board.cards.len() + board.routes.iter().map(|r| r.points.len()).sum::<usize>() + 1
            > MAX_VARIABLES
        || !board.validate(board.cards.len(), edges)
    {
        return Ok(None);
    }
    let route_limits = match profile.route_growth {
        Some(growth) => match RouteLimits::new(board, growth, profile.terminal_weight) {
            Ok(limits) => Some(limits),
            Err(_) => return Ok(None),
        },
        None => None,
    };
    let mut trial = board.clone();
    let mut work = Work {
        remaining: MAX_STEPS,
        flows: MAX_FLOW_CALLS,
        cancelled,
    };
    let axes = if vertical_first {
        [Axis::Y, Axis::X]
    } else {
        [Axis::X, Axis::Y]
    };
    let result = (|| {
        for _ in 0..MAX_SWEEPS {
            if profile.routing_slack > 0 {
                // Запас разрешён только внутри альтернативы: перед выбором
                // геометрия обрезается по реально используемым координатам.
                let extra = 256;
                trial.bounds.width = trial
                    .bounds
                    .width
                    .checked_add(extra)
                    .filter(|&x| x <= super::MAX_COORDINATE)
                    .ok_or(Stop::Limit)?;
                trial.bounds.height = trial
                    .bounds
                    .height
                    .checked_add(extra)
                    .filter(|&x| x <= super::MAX_COORDINATE)
                    .ok_or(Stop::Limit)?;
            }
            let first = squeeze(
                &mut trial,
                edges,
                axes[0],
                Some(profile),
                route_limits.as_ref(),
                credit,
                &mut work,
            )?;
            let second = squeeze(
                &mut trial,
                edges,
                axes[1],
                Some(profile),
                route_limits.as_ref(),
                credit,
                &mut work,
            )?;
            if !card_gaps(&trial)
                || !trial.validate(board.cards.len(), edges)
                || route_limits
                    .as_ref()
                    .is_some_and(|limits| !limits.permits(&trial))
            {
                return Err(Stop::Invalid);
            }
            if first + second == 0 {
                break;
            }
        }
        work.check()?;
        Ok(())
    })();
    match result {
        Err(Stop::Cancelled) => Err(LayoutError::Cancelled),
        Err(Stop::Limit | Stop::Invalid) => Ok(None),
        Ok(()) => Ok(Some(trial)),
    }
}

#[cfg(test)]
mod tests {
    use super::super::Route;
    use super::*;
    fn work<'a>(cancelled: &'a dyn Fn() -> bool) -> Work<'a> {
        Work {
            remaining: MAX_STEPS,
            flows: MAX_FLOW_CALLS,
            cancelled,
        }
    }
    #[test]
    fn min_cut_moves_profitable_group_without_unpinning_anchor() {
        // Отдельно перемещать 1 выгодно, но тесное ограничение заставляет
        // переместить также 2. Вместе группа сохраняет положительный выигрыш.
        let constraints = [
            Constraint { a: 1, b: 2, gap: 5 },
            Constraint { a: 0, b: 1, gap: 0 },
            Constraint {
                a: 2,
                b: 0,
                gap: -20,
            },
        ];
        let mut budget = work(&|| false);
        let (selected, profit) =
            closure(&[0, 10, 15], &constraints, &[0, 4, -2], 1, &mut budget).unwrap();
        assert_eq!(selected, vec![false, true, true]);
        assert_eq!(profit, 2);
        // Когда 2 достигает закреплённой границы, выгодный сдвиг исчезает.
        let (selected, profit) =
            closure(&[0, 15, 20], &constraints, &[0, 4, -2], 1, &mut budget).unwrap();
        assert_eq!(selected, vec![false, false, false]);
        assert_eq!(profit, 0);
    }
    fn chain() -> (BoardLayout, Vec<LayoutEdge>) {
        let n = 17;
        let cards: Vec<_> = (0..n)
            .map(|i| WorldRect::new(16 + i as i32 * 320, 16, 208, 60))
            .collect();
        let routes = (0..n - 1)
            .map(|i| Route {
                edge: i,
                points: vec![
                    WorldPoint::new(cards[i].right(), 46),
                    WorldPoint::new(cards[i + 1].x, 46),
                ],
            })
            .collect();
        let edges = (0..n - 1)
            .map(|i| LayoutEdge {
                source: i,
                target: i + 1,
            })
            .collect();
        let bounds = WorldRect::new(0, 0, cards[n - 1].right() + 16, 92);
        (
            BoardLayout {
                cards,
                routes,
                bounds,
            },
            edges,
        )
    }
    #[test]
    fn compact_chain_preserves_cards_routes_ports_and_determinism() {
        let (board, edges) = chain();
        assert!(board.validate(17, &edges));
        for vertical_first in [false, true] {
            let result = candidate(&board, &edges, vertical_first, &|| false)
                .unwrap()
                .unwrap();
            assert!(result.validate(17, &edges));
            assert!(card_gaps(&result));
            assert_eq!(result.routes.len(), edges.len());
            assert!(
                result
                    .cards
                    .iter()
                    .zip(&board.cards)
                    .all(|(a, b)| a.width == b.width && a.height == b.height)
            );
            assert!(result.routes.iter().all(|r| r.points.len() == 2
                && r.points[0].x.abs_diff(r.points[1].x) == 24
                && r.points[0].y == r.points[1].y));
            assert_eq!(
                result,
                candidate(&board, &edges, vertical_first, &|| false)
                    .unwrap()
                    .unwrap()
            );
        }
    }
    #[test]
    fn individual_segments_never_pay_for_shorter_neighbouring_routes() {
        let (mut board, mut edges) = chain();
        let a = board.cards[0];
        let b = board.cards[3];
        let from = a.x + a.width / 2;
        let to = b.x + b.width / 2;
        edges.push(LayoutEdge {
            source: 0,
            target: 3,
        });
        board.routes.push(Route {
            edge: board.routes.len(),
            points: vec![
                WorldPoint::new(from, a.y),
                WorldPoint::new(from, 4),
                WorldPoint::new(to, 4),
                WorldPoint::new(to, b.y),
            ],
        });
        assert!(board.validate(17, &edges));
        for vertical_first in [false, true] {
            let trial = candidate(&board, &edges, vertical_first, &|| false)
                .unwrap()
                .unwrap();
            assert!(trial.validate(17, &edges));
            assert!(segments_not_longer(&board, &trial));
            let original = &board.routes[16].points;
            let compact = &trial.routes[16].points;
            assert!(original[0].x.abs_diff(original[3].x) > compact[0].x.abs_diff(compact[3].x));
        }
    }

    #[test]
    fn small_graphs_budget_exhaustion_and_cancellation_do_not_publish() {
        use std::cell::Cell;
        let (board, edges) = chain();
        let original = board.clone();
        let calls = Cell::new(0);
        let cancelled = || {
            calls.set(calls.get() + 1);
            calls.get() > 4
        };
        assert_eq!(
            candidate(&board, &edges, false, &cancelled),
            Err(LayoutError::Cancelled)
        );
        assert_eq!(board, original);
        let mut budget = Work {
            remaining: 1,
            flows: 1,
            cancelled: &|| false,
        };
        assert_eq!(
            closure(&[0, 10], &[], &[0, 1], 1, &mut budget),
            Err(Stop::Limit)
        );
        let small = BoardLayout {
            cards: vec![WorldRect::new(16, 16, 208, 60)],
            routes: vec![],
            bounds: WorldRect::new(0, 0, 240, 92),
        };
        assert_eq!(candidate(&small, &[], false, &|| false).unwrap(), None);
    }

    #[test]
    fn station_soft_clearance_pays_only_for_missing_space() {
        let mut builder = Builder::new(true);
        let anchor = Term { var: 0, offset: 0 };
        let a = builder.variable(0).unwrap();
        let b = builder.variable(8).unwrap();
        builder.eq(anchor, a).unwrap();
        builder.gt(anchor, b, 0).unwrap();
        builder.gt(b, anchor.plus(40), 0).unwrap();
        builder.cost[b.var] = 1;
        // В начальной геометрии не хватает четырёх единиц просвета.
        builder.prefer(a, b, 12, 8).unwrap();
        solve_axis(&mut builder, &mut work(&|| false)).unwrap();
        assert_eq!(builder.pos(b) - builder.pos(a), 12);
    }

    #[test]
    fn station_feasibility_is_bounded_and_rejects_positive_cycles() {
        let one = [
            Constraint {
                a: 0,
                b: 1,
                gap: 12,
            },
            Constraint { a: 1, b: 2, gap: 5 },
        ];
        let mut pos = [0, 0, 0];
        restore_feasibility(&mut pos, &one, &mut work(&|| false)).unwrap();
        assert_eq!(pos, [0, 12, 17]);
        let cycle = [
            Constraint { a: 0, b: 1, gap: 1 },
            Constraint { a: 1, b: 0, gap: 1 },
        ];
        assert_eq!(
            restore_feasibility(&mut [0, 0], &cycle, &mut work(&|| false)),
            Err(Stop::Invalid)
        );
        let mut no_work = Work {
            remaining: 0,
            flows: 1,
            cancelled: &|| false,
        };
        assert_eq!(
            restore_feasibility(&mut [0, 0], &cycle, &mut no_work),
            Err(Stop::Limit)
        );
        assert_eq!(
            restore_feasibility(&mut [0, 0], &cycle, &mut work(&|| true)),
            Err(Stop::Cancelled)
        );
    }

    #[test]
    fn station_relax_preserves_directed_geometry_and_is_deterministic() {
        let (mut original, mut edges) = chain();
        let a = original.cards[0];
        let z = original.cards[3];
        let from = a.x + a.width / 2;
        let to = z.x + z.width / 2;
        edges.push(LayoutEdge {
            source: 0,
            target: 3,
        });
        original.routes.push(Route {
            edge: 16,
            points: vec![
                WorldPoint::new(from, a.y),
                WorldPoint::new(from, 4),
                WorldPoint::new(to, 4),
                WorldPoint::new(to, z.y),
            ],
        });
        assert!(original.validate(17, &edges));
        let profile = StationRelaxProfile {
            terminal_weight: 8,
            ..StationRelaxProfile::new(900, 200)
        };
        for vertical in [false, true] {
            let compact = station_candidate(&original, &edges, vertical, profile, &|| false)
                .unwrap()
                .unwrap();
            assert!(compact.validate(17, &edges));
            assert!(card_gaps(&compact));
            assert_eq!(compact.routes.len(), edges.len());
            assert!(
                compact
                    .cards
                    .iter()
                    .zip(&original.cards)
                    .all(|(a, z)| a.width == z.width && a.height == z.height)
            );
            assert_eq!(
                compact,
                station_candidate(&original, &edges, vertical, profile, &|| false)
                    .unwrap()
                    .unwrap()
            );
            let route = &compact.routes[16].points;
            let penultimate = route[route.len() - 2];
            let last = route[route.len() - 1];
            assert!(penultimate.x.abs_diff(last.x) + penultimate.y.abs_diff(last.y) >= 14);
        }
        let cancelled = std::cell::Cell::new(0);
        assert_eq!(
            station_candidate(&original, &edges, false, profile, &|| {
                cancelled.set(cancelled.get() + 1);
                cancelled.get() > 6
            }),
            Err(LayoutError::Cancelled)
        );
        let invalid = StationRelaxProfile {
            segment_slack: i32::MAX,
            ..profile
        };
        assert!(
            station_candidate(&original, &edges, false, invalid, &|| false)
                .unwrap()
                .is_none()
        );
        let invalid = StationRelaxProfile {
            read_weight: -1,
            ..profile
        };
        assert!(
            station_candidate(&original, &edges, false, invalid, &|| false)
                .unwrap()
                .is_none()
        );
        assert!(original.validate(17, &edges));
    }

    #[test]
    fn original_route_budget_is_distributed_once_including_terminal_reserve() {
        let (mut original, mut edges) = chain();
        let a = original.cards[0];
        let z = original.cards[3];
        let from = a.x + a.width / 2;
        let to = z.x + z.width / 2;
        edges.push(LayoutEdge {
            source: 0,
            target: 3,
        });
        original.routes.push(Route {
            edge: 16,
            points: vec![
                WorldPoint::new(from, a.y),
                WorldPoint::new(from, 4),
                WorldPoint::new(to, 4),
                WorldPoint::new(to, z.y),
            ],
        });
        assert!(original.validate(17, &edges));
        let direct = 112;
        let bent = 12 + 960 + 12;
        for balanced in [false, true] {
            for preserve_direct in [false, true] {
                let growth = StationRouteGrowth {
                    balanced,
                    preserve_direct,
                    ..Default::default()
                };
                let limits = RouteLimits::new(&original, growth, 8).unwrap();
                assert_eq!(
                    limits.0[0][0],
                    direct + if preserve_direct { 0 } else { 14 }
                );
                assert_eq!(limits.0[16].iter().sum::<i32>(), bent + 24);
                assert!(limits.0[16][2] >= 14);
                assert!(limits.permits(&original));
                let mut extended = original.clone();
                extended.routes[0].points[1].x += 25;
                assert!(!limits.permits(&extended));
                let profile = StationRelaxProfile {
                    terminal_weight: 8,
                    route_growth: Some(growth),
                    ..StationRelaxProfile::new(900, 200)
                };
                for vertical in [false, true] {
                    let compact =
                        station_candidate(&original, &edges, vertical, profile, &|| false)
                            .unwrap()
                            .unwrap();
                    assert!(compact.validate(17, &edges));
                    assert!(limits.permits(&compact));
                    for (o, n) in original.routes.iter().zip(&compact.routes) {
                        let len = |route: &Route| {
                            route
                                .points
                                .windows(2)
                                .map(|p| p[0].x.abs_diff(p[1].x) + p[0].y.abs_diff(p[1].y))
                                .sum::<u32>()
                        };
                        assert!(len(n) <= len(o) + growth.allowance(len(o), o.points.len() == 2));
                    }
                }
            }
        }
        assert!(
            StationRouteGrowth {
                preserve_direct: true,
                ..Default::default()
            }
            .valid()
        );
        assert!(
            !StationRouteGrowth {
                divisor: 0,
                ..Default::default()
            }
            .valid()
        );
        assert!(
            !StationRouteGrowth {
                absolute_cap: 129,
                ..Default::default()
            }
            .valid()
        );
    }

    #[test]
    fn credit_only_accepts_bounded_source_geometry_and_keeps_input() {
        let (original, edges) = chain();
        let credit = StationCredit::new(&original);
        assert_eq!(credit.lengths.len(), edges.len());
        assert!(credit.lengths.iter().all(|&n| n == 112));
        let snapshot = original.clone();
        let mut profile = StationRelaxProfile::new(900, 200);
        profile.routing_slack = 8;
        profile.all_bends = true;
        let expanded =
            station_candidate_with_credit(&original, &edges, false, profile, None, &|| false)
                .unwrap()
                .unwrap();
        assert!(expanded.validate(17, &edges));
        assert_eq!(original, snapshot);
        profile.routing_slack = 0;
        let compact = station_candidate_with_credit(
            &expanded,
            &edges,
            false,
            profile,
            Some(&credit),
            &|| false,
        )
        .unwrap()
        .unwrap();
        assert!(compact.validate(17, &edges));
        let mut broken = original.clone();
        broken.routes[0].points.clear();
        let bad_credit = StationCredit::new(&broken);
        assert!(
            station_candidate_with_credit(
                &original,
                &edges,
                false,
                profile,
                Some(&bad_credit),
                &|| false
            )
            .unwrap()
            .is_none()
        );
        profile.routing_slack = 9;
        assert!(
            station_candidate_with_credit(
                &original,
                &edges,
                false,
                profile,
                Some(&credit),
                &|| false
            )
            .unwrap()
            .is_none()
        );
    }
    #[test]
    fn optional_opposed_ports_separate_without_length_growth() {
        let width = super::super::router::CARD_WIDTH;
        let cards: Vec<_> = (0..17)
            .map(|i| WorldRect::new(24, 24 + i * 84, width, 60))
            .collect();
        let edges: Vec<_> = (0..16)
            .map(|i| LayoutEdge {
                source: i,
                target: i + 1,
            })
            .collect();
        let routes: Vec<_> = edges
            .iter()
            .enumerate()
            .map(|(i, e)| Route {
                edge: i,
                points: vec![
                    WorldPoint::new(24 + width / 2, cards[e.source].bottom()),
                    WorldPoint::new(24 + width / 2, cards[e.target].y),
                ],
            })
            .collect();
        let board = BoardLayout {
            cards,
            routes,
            bounds: WorldRect::new(0, 0, width + 48, 24 + 16 * 84 + 60 + 24),
        };
        assert!(board.validate(17, &edges));
        let profile = StationRelaxProfile::new(24, 24);
        assert!(!profile.separate_opposed);
        let count = |b: &BoardLayout| {
            b.routes
                .windows(2)
                .filter(|r| r[0].points.last().unwrap().x == r[1].points[0].x)
                .count()
        };
        let before = station_candidate(&board, &edges, true, profile, &|| false)
            .unwrap()
            .unwrap();
        assert_eq!(count(&before), 15);
        let separate = StationRelaxProfile {
            separate_opposed: true,
            ..profile
        };
        let after = station_candidate(&board, &edges, true, separate, &|| false)
            .unwrap()
            .unwrap();
        assert_eq!(count(&after), 0);
        assert!(after.validate(17, &edges));
        assert!(segments_not_longer(&board, &after));
        assert_eq!(quality::measure(after.routes.iter()).crossings(), 0);
        assert_eq!(
            station_candidate(&board, &edges, true, separate, &|| false).unwrap(),
            Some(after)
        );
    }
}
