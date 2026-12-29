//! Подсветка исходящих установленных зависимостей без добавления рёбер на карту.

use super::{
    DependencyGraph, GraphError, GraphRelation, RelationKind, Strength,
    projection::InstalledVisibility, reduction::Components,
};

#[derive(Debug)]
pub struct DependencyTrace {
    // Только этот массив живёт до смены выделения. Отрицательный уровень
    // означает узел вне пути; ноль и единица — полноценные значения.
    levels: Box<[f32]>,
}

impl DependencyTrace {
    pub fn new(graph: &DependencyGraph, root: usize) -> Option<Self> {
        Self::with_cancel(graph, root, &|| false).ok()
    }

    pub(super) fn with_cancel(
        graph: &DependencyGraph,
        root: usize,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, GraphError> {
        if root >= graph.nodes.len() {
            return Err(GraphError::InvalidInput);
        }
        if cancelled() {
            return Err(GraphError::Cancelled);
        }
        let visible = InstalledVisibility::new(graph);
        let mut root_visible = graph.nodes[root].jar.is_some();
        let mut edges = Vec::new();
        for (i, r) in graph.relations.iter().enumerate() {
            Self::check(i, cancelled)?;
            if visible.relation(i, r) {
                root_visible |= r.source == root || r.target == root;
                edges.push((r.source, r.target));
            }
        }
        if !root_visible {
            return Err(GraphError::InvalidInput);
        }
        Self::from_edges(graph.nodes.len(), root, &edges, cancelled)
    }

    fn is_dependency(r: &GraphRelation) -> bool {
        r.kind == RelationKind::Dependency && r.strength != Strength::OrderOnly
    }

    fn check(i: usize, cancelled: &impl Fn() -> bool) -> Result<(), GraphError> {
        if i.is_multiple_of(256) && cancelled() {
            Err(GraphError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn from_edges(
        nodes: usize,
        root: usize,
        edges: &[(usize, usize)],
        cancelled: &impl Fn() -> bool,
    ) -> Result<Self, GraphError> {
        if root >= nodes || edges.iter().any(|&(a, b)| a >= nodes || b >= nodes) {
            return Err(GraphError::InvalidInput);
        }
        let groups = Components::new(nodes, edges, cancelled)?;
        let n = groups.count();
        let mut next = vec![Vec::new(); n];
        for (i, &(from, to)) in edges.iter().enumerate() {
            Self::check(i, cancelled)?;
            let (a, b) = (groups.id(from), groups.id(to));
            if a != b {
                next[a].push(b);
            }
        }

        // Сжатие реальных (а не только нарисованных) зависимостей в DAG
        // позволяет пройти циклы без рекурсии и без перебора всех путей.
        let mut depth = vec![None; n];
        let first = groups.id(root);
        depth[first] = Some(0u32);
        for a in first..n {
            Self::check(a, cancelled)?;
            if let Some(d) = depth[a] {
                for &b in &next[a] {
                    depth[b] = Some(depth[b].unwrap_or(0).max(d + 1));
                }
            }
        }

        let mut remaining = vec![0u32; n];
        // Внутренние ссылки концевого цикла не являются конечной зависимостью.
        for node in 0..nodes {
            Self::check(node, cancelled)?;
            let id = groups.id(node);
            if depth[id].is_some() && next[id].is_empty() && groups.cyclic(node) {
                remaining[id] = 1;
            }
        }
        for a in (first..n).rev() {
            Self::check(a, cancelled)?;
            if depth[a].is_some() {
                for &b in &next[a] {
                    remaining[a] = remaining[a].max(remaining[b] + 1);
                }
            }
        }

        let levels = (0..nodes)
            .map(|v| {
                let id = groups.id(v);
                depth[id].map_or(-1., |d| d as f32 / (d + remaining[id]).max(1) as f32)
            })
            .collect();
        Ok(Self { levels })
    }

    /// Доля пути от выбранного плагина (0) до конечной установленной зависимости (1).
    /// Ветви разной длины достигают конечного цвета независимо.
    pub fn level(&self, node: usize) -> Option<f32> {
        self.levels.get(node).copied().filter(|&t| t >= 0.)
    }

    /// Вызывается для связи, допущенной проекцией карты.
    /// Оба узла могут входить в путь и при чистом loadbefore между ними:
    /// такое ребро всё равно не обозначает зависимость.
    pub fn edge_levels(&self, relation: &GraphRelation) -> Option<(f32, f32)> {
        if !Self::is_dependency(relation) {
            return None;
        }
        Some((self.level(relation.source)?, self.level(relation.target)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_graph::{GraphNode, NodeStatus};

    fn trace(n: usize, root: usize, edges: &[(usize, usize)]) -> DependencyTrace {
        DependencyTrace::from_edges(n, root, edges, &|| false).unwrap()
    }

    #[test]
    fn diamonds_and_unequal_branches_progress_to_each_terminal() {
        // 0→1→3→4 и 0→2→3→4, короткий лист 5; лишняя декларация 0→4
        // не должна превращать конечный узел в промежуточный.
        let edges = [
            (0, 1),
            (0, 2),
            (1, 3),
            (2, 3),
            (3, 4),
            (0, 5),
            (0, 4),
            (6, 0),
        ];
        let t = trace(8, 0, &edges);
        assert_eq!(t.level(0), Some(0.));
        assert_eq!(t.level(1), Some(1. / 3.));
        assert_eq!(t.level(2), Some(1. / 3.));
        assert_eq!(t.level(3), Some(2. / 3.));
        assert_eq!(t.level(4), Some(1.));
        assert_eq!(t.level(5), Some(1.));
        assert!(t.level(6).is_none());
        assert!(t.level(7).is_none());
        assert!(t.level(8).is_none());
        let next = trace(8, 1, &edges);
        assert_eq!(next.level(1), Some(0.));
        assert!(next.level(0).is_none() && next.level(2).is_none());
        assert_eq!(trace(1, 0, &[]).level(0), Some(0.));
    }

    #[test]
    fn cycles_do_not_create_false_leaves_or_require_recursive_traversal() {
        let c = trace(
            6,
            0,
            &[(0, 1), (1, 2), (2, 1), (2, 3), (0, 4), (4, 4), (5, 0)],
        );
        assert_eq!(c.level(1), c.level(2));
        assert_eq!(c.level(1), Some(0.5));
        assert_eq!(c.level(3), Some(1.));
        assert_eq!(c.level(4), Some(0.5));
        assert!(c.level(5).is_none());
        let sink = trace(4, 0, &[(0, 1), (1, 2), (2, 3), (3, 1)]);
        assert!((1..4).all(|i| sink.level(i) == Some(0.5)));
        let cycle_root = trace(3, 1, &[(1, 2), (2, 1), (1, 0)]);
        assert_eq!(cycle_root.level(1), Some(0.));
        assert_eq!(cycle_root.level(2), Some(0.));
        assert_eq!(cycle_root.level(0), Some(1.));
    }

    fn relation(a: usize, b: usize, strength: Strength) -> GraphRelation {
        GraphRelation {
            source: a,
            target: b,
            strength,
            kind: if strength == Strength::OrderOnly {
                RelationKind::LoadBefore
            } else {
                RelationKind::Dependency
            },
            declarations: vec![],
            cyclic: false,
            cycle_phases: vec![],
            optional_order_cycle_phases: vec![],
            hard_presence_cycle: false,
            reciprocal: None,
        }
    }

    #[test]
    fn traces_installed_hard_and_soft_edges_but_not_absent_optional_or_order_only() {
        let graph = DependencyGraph {
            self_provided: Default::default(),
            nodes: [
                NodeStatus::Present,
                NodeStatus::Present,
                NodeStatus::Present,
                NodeStatus::Present,
                NodeStatus::Missing,
                NodeStatus::Missing,
            ]
            .into_iter()
            .enumerate()
            .map(|(i, status)| GraphNode {
                name: i.to_string(),
                version: None,
                status,
                aliases: vec![],
                jar: (status == NodeStatus::Present).then(|| format!("{i}.jar").into()),
                platforms: vec![],
                candidates: vec![],
                bootstrapper: false,
            })
            .collect(),
            relations: vec![
                relation(0, 1, Strength::Hard),
                relation(1, 2, Strength::Soft),
                relation(0, 2, Strength::OrderOnly),
                relation(0, 3, Strength::OrderOnly),
                relation(3, 0, Strength::Soft),
                relation(1, 4, Strength::Soft),
                relation(1, 5, Strength::Hard),
            ],
            displayed: vec![0, 1, 4, 5, 6],
            complete: true,
            runtime_known: true,
            paper_loader: false,
            legacy_paper: false,
        };
        let t = DependencyTrace::new(&graph, 0).unwrap();
        assert_eq!(t.edge_levels(&graph.relations[0]), Some((0., 0.5)));
        assert_eq!(t.edge_levels(&graph.relations[1]), Some((0.5, 1.)));
        assert!(
            graph.relations[2..6]
                .iter()
                .all(|r| t.edge_levels(r).is_none())
        );
        assert!(t.level(3).is_none());
        assert!(t.level(4).is_none());
        assert_eq!(t.level(5), Some(1.));
        assert!(DependencyTrace::new(&graph, 4).is_none());
        assert!(DependencyTrace::new(&graph, 6).is_none());
        assert!(matches!(
            DependencyTrace::with_cancel(&graph, 0, &|| true),
            Err(GraphError::Cancelled)
        ));
    }

    #[test]
    fn maximum_length_chain_is_iterative_and_retains_one_number_per_node() {
        let n = 32_768;
        let edges: Vec<_> = (1..n).map(|i| (i - 1, i)).collect();
        let t = trace(n, 0, &edges);
        assert_eq!(t.level(0), Some(0.));
        assert_eq!(t.level(n - 1), Some(1.));
        assert_eq!(
            std::mem::size_of_val(&*t.levels),
            n * std::mem::size_of::<f32>()
        );
    }
}
