//! Ограниченная карта выбранного плагина для графов, не поместившихся целиком.
use super::{
    DependencyTrace, GraphBoard, GraphError,
    layout::{self, BoardLayout, LayoutEdge, LayoutError},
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
        if cancelled() {
            return Err(LayoutError::Cancelled);
        }
        let trace =
            DependencyTrace::with_cancel(&self.graph, center, &cancelled).map_err(|error| {
                match error {
                    GraphError::Cancelled => LayoutError::Cancelled,
                    GraphError::TooLarge => LayoutError::TooLarge,
                    GraphError::InvalidInput | GraphError::StaleScope => LayoutError::InvalidInput,
                }
            })?;
        let incident = |index: usize| {
            let relation = &self.graph.relations[index];
            relation.source == center || relation.target == center
        };
        let mut relations: Vec<_> = self
            .graph
            .displayed
            .iter()
            .copied()
            .filter(|&index| {
                let relation = &self.graph.relations[index];
                incident(index) || trace.edge_levels(relation).is_some()
            })
            .collect();
        let mut direct_only = false;
        let (nodes, layout) = match self.focus_layout(center, &relations, &cancelled) {
            Err(LayoutError::TooLarge) if relations.iter().any(|&index| !incident(index)) => {
                // На огромном графе оставляем прежнюю гарантию: соседей можно
                // посмотреть отдельно, а неполноту вида явно обозначаем в UI.
                direct_only = true;
                relations.retain(|&index| incident(index));
                self.focus_layout(center, &relations, &cancelled)?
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
        let edges: Vec<_> = relations
            .iter()
            .map(|&index| {
                let relation = &self.graph.relations[index];
                LayoutEdge {
                    source: nodes.binary_search(&relation.source).expect("known node"),
                    target: nodes.binary_search(&relation.target).expect("known node"),
                }
            })
            .collect();
        let layout = layout::layout(nodes.len(), &edges, cancelled)?;
        Ok((nodes, layout))
    }
}
