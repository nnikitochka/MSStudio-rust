//! Циклы и доказуемое транзитивное сокращение отображаемых связей.
//! Все исходные декларации остаются в доменном индексе.
use super::{
    GraphError,
    model::{Declaration, DependencyGraph, NodeStatus, RelationKind, Strength},
};
use crate::projects::{PluginLoadOrder, PluginLoadPhase, PluginPlatform};

const MAX_REDUCTION_STEPS: usize = 4_000_000;

pub(super) struct Components {
    ids: Vec<usize>,
    sizes: Vec<usize>,
    self_loops: Vec<bool>,
}

impl Components {
    pub(super) fn new<F: Fn() -> bool>(
        nodes: usize,
        edges: &[(usize, usize)],
        cancelled: &F,
    ) -> Result<Self, GraphError> {
        let mut outgoing = vec![Vec::new(); nodes];
        let mut incoming = vec![Vec::new(); nodes];
        let mut self_loops = vec![false; nodes];
        for &(from, to) in edges {
            outgoing[from].push(to);
            incoming[to].push(from);
            self_loops[from] |= from == to;
        }
        let mut visited = vec![false; nodes];
        let mut order = Vec::with_capacity(nodes);
        let mut stack = Vec::new();
        for root in 0..nodes {
            if cancelled() {
                return Err(GraphError::Cancelled);
            }
            if visited[root] {
                continue;
            }
            visited[root] = true;
            stack.push((root, 0));
            while let Some((node, next)) = stack.last_mut() {
                if let Some(&child) = outgoing[*node].get(*next) {
                    *next += 1;
                    if !visited[child] {
                        visited[child] = true;
                        stack.push((child, 0));
                    }
                } else {
                    order.push(*node);
                    stack.pop();
                }
            }
        }
        let mut ids = vec![usize::MAX; nodes];
        let mut sizes = Vec::new();
        let mut queue = Vec::new();
        for root in order.into_iter().rev() {
            if cancelled() {
                return Err(GraphError::Cancelled);
            }
            if ids[root] != usize::MAX {
                continue;
            }
            let component = sizes.len();
            ids[root] = component;
            queue.push(root);
            let mut size = 0;
            while let Some(node) = queue.pop() {
                size += 1;
                for &child in &incoming[node] {
                    if ids[child] == usize::MAX {
                        ids[child] = component;
                        queue.push(child);
                    }
                }
            }
            sizes.push(size);
        }
        Ok(Self {
            ids,
            sizes,
            self_loops,
        })
    }
    /// Номера компонент, полученных вторым проходом Косарайю, топологические:
    /// любая дуга между разными компонентами ведёт от меньшего номера к большему.
    pub(super) fn id(&self, node: usize) -> usize {
        self.ids[node]
    }
    pub(super) fn count(&self) -> usize {
        self.sizes.len()
    }
    pub(super) fn cyclic(&self, node: usize) -> bool {
        self.sizes[self.ids[node]] > 1 || self.self_loops[node]
    }
    fn same_cycle(&self, source: usize, target: usize) -> bool {
        self.ids[source] == self.ids[target] && self.cyclic(source)
    }
}

fn present(graph: &DependencyGraph, source: usize, target: usize) -> bool {
    graph.nodes[source].status == NodeStatus::Present
        && graph.nodes[target].status == NodeStatus::Present
}

fn effective_phase(decl: &Declaration) -> PluginLoadPhase {
    decl.dependency.phase.unwrap_or(PluginLoadPhase::Server)
}

fn phase_present(
    graph: &DependencyGraph,
    source: usize,
    target: usize,
    phase: PluginLoadPhase,
) -> bool {
    present(graph, source, target)
        && (phase != PluginLoadPhase::Bootstrap
            || (graph.nodes[source].bootstrapper && graph.nodes[target].bootstrapper))
}

fn order_direction(decl: &Declaration, phase: PluginLoadPhase, legacy_paper: bool) -> Option<bool> {
    if !decl.required_for_loader(legacy_paper) || effective_phase(decl) != phase {
        return None;
    }
    if legacy_paper && phase == PluginLoadPhase::Server {
        return Some(false);
    }
    match (decl.platform, decl.dependency.load) {
        (PluginPlatform::Paper, Some(PluginLoadOrder::Before)) => Some(false),
        (PluginPlatform::Paper, Some(PluginLoadOrder::After)) => Some(true),
        (PluginPlatform::Paper, _) => None,
        (_, _) => Some(false),
    }
}

pub(super) fn cycles<F: Fn() -> bool>(
    graph: &mut DependencyGraph,
    cancelled: &F,
) -> Result<(), GraphError> {
    // Без полного сканирования или точного загрузчика нельзя доказать
    // конфликт выбора провайдера и порядка загрузки.
    if !graph.runtime_known || !graph.complete {
        return Ok(());
    }
    let mut order_bits = vec![0u8; graph.relations.len()];
    let mut hard_bits = vec![0u8; graph.relations.len()];
    let legacy_paper = graph.legacy_paper;
    for (phase_index, phase) in [PluginLoadPhase::Bootstrap, PluginLoadPhase::Server]
        .into_iter()
        .enumerate()
    {
        let mut hard = Vec::new();
        let mut order = Vec::new();
        let mut all_order = Vec::new();
        for (index, r) in graph.relations.iter().enumerate() {
            if !phase_present(graph, r.source, r.target, phase) {
                continue;
            }
            if r.declarations
                .iter()
                .any(|d| d.required_for_loader(legacy_paper) && effective_phase(d) == phase)
            {
                hard.push((r.source, r.target));
                hard_bits[index] |= 1 << phase_index;
            }
            for reverse in r
                .declarations
                .iter()
                .filter_map(|d| order_direction(d, phase, legacy_paper))
            {
                let (from, to) = if reverse {
                    (r.target, r.source)
                } else {
                    (r.source, r.target)
                };
                order.push((from, to, index));
                order_bits[index] |= 1 << (phase_index * 2 + usize::from(reverse));
            }
            // Современный Paper строит порядок и для необязательных BEFORE/
            // AFTER и Bukkit softdepend/loadbefore, но такой цикл не равен
            // отказу обязательной зависимости: загрузчик может убрать дугу.
            if graph.paper_loader && (!legacy_paper || phase == PluginLoadPhase::Bootstrap) {
                for reverse in r.declarations.iter().filter_map(|d| {
                    if effective_phase(d) != phase {
                        return None;
                    }
                    match d.dependency.load {
                        Some(PluginLoadOrder::Before) => Some(false),
                        Some(PluginLoadOrder::After) => Some(true),
                        _ => None,
                    }
                }) {
                    let (from, to) = if reverse {
                        (r.target, r.source)
                    } else {
                        (r.source, r.target)
                    };
                    all_order.push((from, to, index));
                }
            }
        }
        let hard_components = Components::new(graph.nodes.len(), &hard, cancelled)?;
        for r in &mut graph.relations {
            if r.declarations
                .iter()
                .any(|d| d.required_for_loader(legacy_paper) && effective_phase(d) == phase)
                && hard_components.same_cycle(r.source, r.target)
            {
                r.hard_presence_cycle = true;
            }
        }
        let edges: Vec<_> = order.iter().map(|&(from, to, _)| (from, to)).collect();
        let components = Components::new(graph.nodes.len(), &edges, cancelled)?;
        for (source, target, index) in order {
            if components.same_cycle(source, target) {
                let r = &mut graph.relations[index];
                r.cyclic = true;
                if !r.cycle_phases.contains(&phase) {
                    r.cycle_phases.push(phase);
                }
            }
        }
        if !all_order.is_empty() {
            let edges: Vec<_> = all_order.iter().map(|&(from, to, _)| (from, to)).collect();
            let components = Components::new(graph.nodes.len(), &edges, cancelled)?;
            for (source, target, index) in all_order {
                let r = &mut graph.relations[index];
                if components.same_cycle(source, target)
                    && !r.cycle_phases.contains(&phase)
                    && !r.optional_order_cycle_phases.contains(&phase)
                {
                    r.optional_order_cycle_phases.push(phase);
                }
            }
        }
    }
    for i in 0..graph.relations.len() {
        let r = &graph.relations[i];
        if (!r.cyclic && !r.hard_presence_cycle)
            || r.source >= r.target
            || r.kind != RelationKind::Dependency
        {
            continue;
        }
        let Ok(peer) = graph
            .relations
            .binary_search_by_key(&(r.target, r.source), |r| (r.source, r.target))
        else {
            continue;
        };
        if graph.relations[peer].kind == RelationKind::Dependency
            && ((r.cyclic && graph.relations[peer].cyclic && order_bits[i] & order_bits[peer] != 0)
                || (r.hard_presence_cycle
                    && graph.relations[peer].hard_presence_cycle
                    && hard_bits[i] & hard_bits[peer] != 0))
        {
            graph.relations[i].reciprocal = Some(peer);
            graph.relations[peer].reciprocal = Some(i);
        }
    }
    Ok(())
}

fn compatible(direct: &Declaration, other: &Declaration) -> bool {
    direct.platform == other.platform
        && direct.dependency.phase == other.dependency.phase
        && direct.dependency.load == other.dependency.load
        && if direct.platform == PluginPlatform::Paper {
            direct.dependency.join_classpath.unwrap_or(true)
                == other.dependency.join_classpath.unwrap_or(true)
        } else {
            direct.dependency.join_classpath == other.dependency.join_classpath
        }
        && other.strength() >= direct.strength()
        && other.strength() != Strength::OrderOnly
}

struct Search<'a> {
    graph: &'a DependencyGraph,
    outgoing: &'a [Vec<usize>],
    components: &'a Components,
    seen: Vec<u32>,
    queue: Vec<usize>,
    generation: u32,
    budget: usize,
}

impl Search<'_> {
    fn witness(&mut self, exclude: usize, clause: &Declaration) -> bool {
        if self.budget == 0 {
            return false;
        }
        self.generation += 1;
        let direct = &self.graph.relations[exclude];
        self.queue.clear();
        self.queue.push(direct.source);
        self.seen[direct.source] = self.generation;
        while let Some(source) = self.queue.pop() {
            for &index in &self.outgoing[source] {
                if self.budget == 0 {
                    return false;
                }
                self.budget -= 1;
                let r = &self.graph.relations[index];
                if index == exclude
                    || self.seen[r.target] == self.generation
                    || self.components.cyclic(r.target)
                    || !r.declarations.iter().any(|other| compatible(clause, other))
                {
                    continue;
                }
                if r.target == direct.target {
                    return true;
                }
                self.seen[r.target] = self.generation;
                self.queue.push(r.target);
            }
        }
        false
    }
}

pub(super) fn analyse<F: Fn() -> bool>(
    graph: &mut DependencyGraph,
    cancelled: &F,
) -> Result<(), GraphError> {
    cycles(graph, cancelled)?;
    let display = |index: usize| {
        let relation = &graph.relations[index];
        relation.kind == RelationKind::Dependency
            && relation.reciprocal.is_none_or(|peer| index < peer)
    };
    if !graph.complete || !graph.runtime_known {
        graph.displayed = (0..graph.relations.len()).filter(|&i| display(i)).collect();
        return Ok(());
    }
    let mut outgoing = vec![Vec::new(); graph.nodes.len()];
    let mut edges = Vec::new();
    for (index, r) in graph.relations.iter().enumerate() {
        if r.kind == RelationKind::Dependency && present(graph, r.source, r.target) {
            edges.push((r.source, r.target));
            outgoing[r.source].push(index);
        }
    }
    let components = Components::new(graph.nodes.len(), &edges, cancelled)?;
    let mut search = Search {
        graph,
        outgoing: &outgoing,
        components: &components,
        seen: vec![0; graph.nodes.len()],
        queue: Vec::new(),
        generation: 0,
        budget: MAX_REDUCTION_STEPS,
    };
    let diagnostic = graph.diagnostic_relations();
    let mut displayed = Vec::new();
    for (index, r) in graph.relations.iter().enumerate() {
        if cancelled() {
            return Err(GraphError::Cancelled);
        }
        if !display(index) {
            continue;
        }
        if diagnostic[index]
            || !present(graph, r.source, r.target)
            || r.cyclic
            || components.cyclic(r.source)
            || components.cyclic(r.target)
            || !r
                .declarations
                .iter()
                .filter(|d| d.strength() != Strength::OrderOnly)
                .all(|clause| search.witness(index, clause))
        {
            displayed.push(index);
        }
    }
    graph.displayed = displayed;
    Ok(())
}
