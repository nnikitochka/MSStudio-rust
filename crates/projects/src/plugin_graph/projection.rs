//! Единственное представление установленной сборки; исходные индексы неизменны.

use super::{
    DependencyGraph, GraphRelation, RelationKind, Strength,
    layout::{self, BoardLayout, LayoutEdge, LayoutError},
};

#[derive(Debug, Eq, PartialEq)]
pub struct GraphProjection {
    /// Индексы карточек исходного графа в порядке возрастания.
    pub nodes: Vec<usize>,
    /// Индексы отображаемых связей исходного графа.
    pub relations: Vec<usize>,
    /// Индексы доступны и при превышении ограничений полной раскладки:
    /// пользователь всё равно может выбрать небольшую цепочку.
    pub layout: Result<BoardLayout, LayoutError>,
}

/// Единая маска для проекции и исходящих цепочек. Статус выключенного
/// установленного JAR остаётся видимым; отсутствующие обязательные и
/// диагностируемые зависимости нельзя скрывать фильтром.
pub(super) struct InstalledVisibility<'a> {
    graph: &'a DependencyGraph,
    diagnostic: Vec<bool>,
}

impl<'a> InstalledVisibility<'a> {
    pub(super) fn new(graph: &'a DependencyGraph) -> Self {
        Self {
            graph,
            diagnostic: graph.diagnostic_relations(),
        }
    }

    pub(super) fn relation(&self, index: usize, r: &GraphRelation) -> bool {
        r.kind == RelationKind::Dependency
            && r.strength != Strength::OrderOnly
            && (r.strength == Strength::Hard
                || self.diagnostic[index]
                || (self.graph.nodes[r.source].jar.is_some()
                    && self.graph.nodes[r.target].jar.is_some()))
    }

    fn indices(
        &self,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(Vec<usize>, Vec<usize>), LayoutError> {
        let graph = self.graph;
        let mut keep_nodes: Vec<_> = graph.nodes.iter().map(|n| n.jar.is_some()).collect();
        let mut relations = Vec::new();
        for &index in &graph.displayed {
            if cancelled() {
                return Err(LayoutError::Cancelled);
            }
            let r = &graph.relations[index];
            if self.relation(index, r) {
                relations.push(index);
                keep_nodes[r.source] = true;
                keep_nodes[r.target] = true;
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

impl DependencyGraph {
    pub(super) fn installed_indices(
        &self,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(Vec<usize>, Vec<usize>), LayoutError> {
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
        InstalledVisibility::new(self).indices(cancelled)
    }

    /// Канонические сведения используются инспектором и проверкой запуска;
    /// геометрия строится только для отображаемых установленных зависимостей.
    pub fn installed_projection(
        &self,
        cancelled: impl Fn() -> bool,
    ) -> Result<GraphProjection, LayoutError> {
        let (nodes, relations) = self.installed_indices(&cancelled)?;
        let layout = project_layout(self, &nodes, &relations, &cancelled);
        if matches!(layout, Err(LayoutError::Cancelled)) || cancelled() {
            return Err(LayoutError::Cancelled);
        }
        Ok(GraphProjection {
            nodes,
            relations,
            layout,
        })
    }
}

/// Проецируем неизменные глобальные индексы на компактный массив для раскладки.
/// Одна и та же карточка/связь сохраняет доменную идентичность во всех представлениях.
pub(super) fn projected_edges(
    graph: &DependencyGraph,
    nodes: &[usize],
    relations: &[usize],
) -> Vec<LayoutEdge> {
    relations
        .iter()
        .map(|&index| {
            let relation = &graph.relations[index];
            LayoutEdge {
                source: nodes
                    .binary_search(&relation.source)
                    .expect("известный узел"),
                target: nodes
                    .binary_search(&relation.target)
                    .expect("известный узел"),
            }
        })
        .collect()
}

pub(super) fn project_layout(
    graph: &DependencyGraph,
    nodes: &[usize],
    relations: &[usize],
    cancelled: &impl Fn() -> bool,
) -> Result<BoardLayout, LayoutError> {
    if cancelled() {
        return Err(LayoutError::Cancelled);
    }
    layout::layout(
        nodes.len(),
        &projected_edges(graph, nodes, relations),
        cancelled,
    )
}
