//! Представления одной карты с неизменными индексами исходного графа.

use super::{
    DependencyGraph, GraphBoard, Strength,
    layout::{self, BoardLayout, LayoutEdge, LayoutError},
};

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum OverviewMode {
    #[default]
    Required,
    Installed,
    All,
}

pub struct GraphProjection {
    /// Индексы карточек исходного графа в порядке возрастания.
    pub nodes: Vec<usize>,
    /// Индексы отображаемых связей исходного графа.
    pub relations: Vec<usize>,
    pub layout: BoardLayout,
}

impl GraphBoard {
    /// Представление не меняет исходные декларации, сокращение связей или диагностику.
    pub fn overview<F: Fn() -> bool>(
        &self,
        mode: OverviewMode,
        cancelled: F,
    ) -> Result<GraphProjection, LayoutError> {
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
        let (nodes, relations) = self.graph.overview_indices(mode, &cancelled)?;
        // Если фильтр ничего не скрыл, используем уже готовую полную геометрию.
        let layout = if nodes.len() == self.graph.nodes.len() && relations == self.graph.displayed {
            self.layout.as_ref().map_err(|error| *error)?.clone()
        } else {
            project_layout(&self.graph, &nodes, &relations, &cancelled)?
        };
        Ok(GraphProjection {
            nodes,
            relations,
            layout,
        })
    }
}

impl DependencyGraph {
    fn overview_indices(
        &self,
        mode: OverviewMode,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(Vec<usize>, Vec<usize>), LayoutError> {
        if mode == OverviewMode::All {
            return Ok(((0..self.nodes.len()).collect(), self.displayed.clone()));
        }
        let installed: Vec<_> = self.nodes.iter().map(|node| node.jar.is_some()).collect();
        let mut keep_nodes = installed.clone();
        let problem = self.diagnostic_relations();
        let mut relations = Vec::new();
        for &index in &self.displayed {
            if cancelled() {
                return Err(LayoutError::Cancelled);
            }
            let relation = &self.relations[index];
            if relation.strength == Strength::Hard
                || problem[index]
                || (mode == OverviewMode::Installed
                    && installed[relation.source]
                    && installed[relation.target])
            {
                relations.push(index);
                keep_nodes[relation.source] = true;
                keep_nodes[relation.target] = true;
            }
        }
        let nodes = keep_nodes
            .into_iter()
            .enumerate()
            .filter_map(|(i, keep)| keep.then_some(i))
            .collect();
        Ok((nodes, relations))
    }
}

/// Проецируем неизменные глобальные индексы на компактный массив для раскладки.
/// Одна и та же карточка/связь сохраняет доменную идентичность во всех режимах.
pub(super) fn project_layout(
    graph: &DependencyGraph,
    nodes: &[usize],
    relations: &[usize],
    cancelled: &impl Fn() -> bool,
) -> Result<BoardLayout, LayoutError> {
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    let edges: Vec<_> = relations
        .iter()
        .map(|&index| {
            let relation = &graph.relations[index];
            LayoutEdge {
                source: nodes.binary_search(&relation.source).expect("known node"),
                target: nodes.binary_search(&relation.target).expect("known node"),
            }
        })
        .collect();
    layout::layout(nodes.len(), &edges, cancelled)
}
