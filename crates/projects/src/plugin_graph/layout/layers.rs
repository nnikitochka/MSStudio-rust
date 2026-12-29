use std::collections::{BTreeMap, VecDeque};

use super::LayoutEdge;

pub(super) struct Component {
    pub nodes: Vec<usize>,
    pub edges: Vec<usize>,
}

pub(super) struct Topology {
    pub components: Vec<Component>,
    pub rank: Vec<usize>,
    pub incoming: Vec<Vec<usize>>,
    pub outgoing: Vec<Vec<usize>>,
}

impl Topology {
    pub fn new(node_count: usize, edges: &[LayoutEdge]) -> Self {
        let mut incoming = vec![Vec::new(); node_count];
        let mut outgoing = vec![Vec::new(); node_count];
        let mut weak_parent: Vec<_> = (0..node_count).collect();
        for (index, edge) in edges.iter().enumerate() {
            incoming[edge.target].push(index);
            outgoing[edge.source].push(index);
            let source = weak_root(&mut weak_parent, edge.source);
            let target = weak_root(&mut weak_parent, edge.target);
            weak_parent[source.max(target)] = source.min(target);
        }

        let (strong, strong_count) = strong_components(edges, &incoming, &outgoing);
        let rank = assign_ranks(edges, &strong, strong_count);
        let mut weak = BTreeMap::<usize, Component>::new();
        for node in 0..node_count {
            weak.entry(weak_root(&mut weak_parent, node))
                .or_insert_with(|| Component {
                    nodes: Vec::new(),
                    edges: Vec::new(),
                })
                .nodes
                .push(node);
        }
        for (index, edge) in edges.iter().enumerate() {
            weak.get_mut(&weak_root(&mut weak_parent, edge.source))
                .expect("ребро относится к известной компоненте")
                .edges
                .push(index);
        }
        Self {
            components: weak.into_values().collect(),
            rank,
            incoming,
            outgoing,
        }
    }

    pub fn columns(&self, component: &Component, edges: &[LayoutEdge]) -> Vec<Vec<usize>> {
        let columns = component.nodes.iter().map(|&node| self.rank[node]).max();
        let mut columns = vec![Vec::new(); columns.map_or(0, |rank| rank + 1)];
        for &node in &component.nodes {
            columns[self.rank[node]].push(node);
        }
        if columns.len() < 2 {
            return columns;
        }

        // Относительный порядок во всех связанных колонках, в том числе дальних.
        // Число проходов фиксировано: это эвристика уменьшения пересечений, не поиск оптимума.
        let mut order = vec![0; self.rank.len()];
        for column in &columns {
            update_order(column, &mut order);
        }
        for _ in 0..2 {
            for (rank, column) in columns.iter_mut().enumerate().skip(1) {
                column.sort_by_cached_key(|&node| {
                    let adjacent = self.incoming[node]
                        .iter()
                        .map(|&edge| edges[edge].source)
                        .filter(|&source| self.rank[source] < rank);
                    (barycenter(adjacent, &order, order[node]), order[node], node)
                });
                update_order(column, &mut order);
            }
            for (rank, column) in columns.iter_mut().enumerate().rev().skip(1) {
                column.sort_by_cached_key(|&node| {
                    let adjacent = self.outgoing[node]
                        .iter()
                        .map(|&edge| edges[edge].target)
                        .filter(|&target| self.rank[target] > rank);
                    (barycenter(adjacent, &order, order[node]), order[node], node)
                });
                update_order(column, &mut order);
            }
        }
        columns
    }
}

fn weak_root(parent: &mut [usize], mut node: usize) -> usize {
    while parent[node] != node {
        parent[node] = parent[parent[node]];
        node = parent[node];
    }
    node
}

fn strong_components(
    edges: &[LayoutEdge],
    incoming: &[Vec<usize>],
    outgoing: &[Vec<usize>],
) -> (Vec<usize>, usize) {
    // Два прохода без рекурсии: длинная цепочка не расходует стек вызовов.
    let mut visited = vec![false; outgoing.len()];
    let mut finished = Vec::with_capacity(outgoing.len());
    let mut dfs = Vec::<(usize, usize)>::new();
    for root in 0..outgoing.len() {
        if visited[root] {
            continue;
        }
        visited[root] = true;
        dfs.push((root, 0));
        while let Some((node, next)) = dfs.last_mut() {
            if let Some(&edge) = outgoing[*node].get(*next) {
                *next += 1;
                let target = edges[edge].target;
                if !visited[target] {
                    visited[target] = true;
                    dfs.push((target, 0));
                }
            } else {
                finished.push(*node);
                dfs.pop();
            }
        }
    }
    let mut component = vec![usize::MAX; outgoing.len()];
    let mut count = 0;
    let mut dfs = Vec::new();
    for root in finished.into_iter().rev() {
        if component[root] != usize::MAX {
            continue;
        }
        component[root] = count;
        dfs.push(root);
        while let Some(node) = dfs.pop() {
            for &edge in &incoming[node] {
                let source = edges[edge].source;
                if component[source] == usize::MAX {
                    component[source] = count;
                    dfs.push(source);
                }
            }
        }
        count += 1;
    }
    (component, count)
}

fn assign_ranks(edges: &[LayoutEdge], strong: &[usize], count: usize) -> Vec<usize> {
    let mut adjacency = vec![Vec::new(); count];
    let mut indegree = vec![0; count];
    for edge in edges {
        let source = strong[edge.source];
        let target = strong[edge.target];
        if source != target {
            adjacency[source].push(target);
            indegree[target] += 1;
        }
    }
    let degree_in = indegree.clone();
    let mut sorted = Vec::with_capacity(count);
    let mut ready: VecDeque<_> = (0..count).filter(|&id| indegree[id] == 0).collect();
    let mut rank = vec![0; count];
    while let Some(source) = ready.pop_front() {
        sorted.push(source);
        for &target in &adjacency[source] {
            rank[target] = rank[target].max(rank[source] + 1);
            indegree[target] -= 1;
            if indegree[target] == 0 {
                ready.push_back(target);
            }
        }
    }
    // Источники не обязаны быть в самой левой колонке. Сдвиг всей сильной
    // компоненты вправо на один ранг укорачивает все её исходящие связи
    // и удлиняет входящие: двигаем только при строгом выигрыше, пока
    // сохраняется направление всех внешних связей.
    for &source in sorted.iter().rev() {
        if adjacency[source].len() > degree_in[source] {
            rank[source] = adjacency[source]
                .iter()
                .map(|&dst| rank[dst] - 1)
                .min()
                .unwrap_or(rank[source]);
        }
    }
    strong.iter().map(|&id| rank[id]).collect()
}

fn update_order(column: &[usize], order: &mut [usize]) {
    for (row, &node) in column.iter().enumerate() {
        order[node] = (row + 1) * 1024 / (column.len() + 1);
    }
}

fn barycenter(adjacent: impl Iterator<Item = usize>, order: &[usize], default: usize) -> usize {
    let (sum, count) = adjacent.fold((0, 0), |(sum, count), node| (sum + order[node], count + 1));
    if count == 0 { default } else { sum / count }
}
