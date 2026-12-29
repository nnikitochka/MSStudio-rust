//! Карта полной исходящей цепочки выбранного плагина.
use super::{
    DependencyTrace, GraphBoard, GraphError,
    layout::{BoardLayout, LayoutError},
    projection::project_layout,
};

pub struct FocusedBoard {
    pub nodes: Vec<usize>,
    pub relations: Vec<usize>,
    pub layout: BoardLayout,
    pub trace: DependencyTrace,
    pub direct_only: bool,
}

impl GraphBoard {
    /// Готовый путь используется отрисовкой без повторного обхода в UI.
    pub fn focus<F: Fn() -> bool>(
        &self,
        center: usize,
        cancelled: F,
    ) -> Result<FocusedBoard, LayoutError> {
        self.focus_impl(center, true, &cancelled)
    }

    /// Цепочка установленных исходящих зависимостей, включая обязательные ошибки.
    /// Уровни учитывают все допустимые декларации, а не только нарисованные связи.
    pub fn dependency_chain<F: Fn() -> bool>(
        &self,
        center: usize,
        cancelled: F,
    ) -> Result<FocusedBoard, LayoutError> {
        self.focus_impl(center, false, &cancelled)
    }

    fn focus_impl(
        &self,
        center: usize,
        include_incoming: bool,
        cancelled: &impl Fn() -> bool,
    ) -> Result<FocusedBoard, LayoutError> {
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
        if self.overview.nodes.binary_search(&center).is_err() {
            return Err(LayoutError::InvalidInput);
        }
        let trace =
            DependencyTrace::with_cancel(&self.graph, center, cancelled).map_err(|error| {
                match error {
                    GraphError::Cancelled => LayoutError::Cancelled,
                    GraphError::TooLarge => LayoutError::TooLarge,
                    GraphError::InvalidInput | GraphError::StaleScope => LayoutError::InvalidInput,
                }
            })?;
        let incident = |index: usize| {
            let relation = &self.graph.relations[index];
            relation.source == center
                || (relation.target == center
                    && (include_incoming || relation.reciprocal.is_some()))
        };
        let mut relations: Vec<_> = self
            .overview
            .relations
            .iter()
            .copied()
            .filter(|&index| {
                let relation = &self.graph.relations[index];
                incident(index) || trace.edge_levels(relation).is_some()
            })
            .collect();
        let mut direct_only = false;
        let (nodes, layout) = match self.focus_layout(center, &relations, cancelled) {
            Err(LayoutError::TooLarge) if relations.iter().any(|&index| !incident(index)) => {
                // На огромном графе оставляем прежнюю гарантию: соседей можно
                // посмотреть отдельно, а неполноту вида явно обозначаем в UI.
                direct_only = true;
                relations.retain(|&index| incident(index));
                self.focus_layout(center, &relations, cancelled)?
            }
            result => result?,
        };
        Ok(FocusedBoard {
            nodes,
            relations,
            layout,
            trace,
            direct_only,
        })
    }

    fn focus_layout(
        &self,
        center: usize,
        relations: &[usize],
        cancelled: &impl Fn() -> bool,
    ) -> Result<(Vec<usize>, BoardLayout), LayoutError> {
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
        let mut nodes = vec![center];
        for &index in relations {
            let relation = &self.graph.relations[index];
            nodes.extend([relation.source, relation.target]);
        }
        nodes.sort_unstable();
        nodes.dedup();
        let layout = project_layout(&self.graph, &nodes, relations, cancelled)?;
        Ok((nodes, layout))
    }
}
