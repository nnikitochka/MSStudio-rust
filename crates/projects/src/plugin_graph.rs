//! Доска зависимостей подтверждённого снимка плагинов без повторного открытия JAR.
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use crate::projects::{BuildArtifacts, ProjectRepository, WatchScope};

mod cache;
mod focus;
pub use focus::FocusedBoard;
pub mod layout;
mod model;
mod projection;
pub use projection::GraphProjection;
mod reduction;
mod trace;

pub use trace::DependencyTrace;

use layout::{LayoutEdge, LayoutError};
pub use model::{
    Declaration, DependencyGraph, GraphIssue, GraphIssueKind, GraphNode, GraphRelation,
    GraphSignature, LaunchIssue, NodeStatus, PluginIssueReport, RelationKind, Strength,
    build_graph, graph_signature, plugin_launch_issues,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GraphError {
    Cancelled,
    TooLarge,
    InvalidInput,
    StaleScope,
}

pub struct GraphBoard {
    pub signature: GraphSignature,
    pub graph: DependencyGraph,
    pub overview: GraphProjection,
    pub cache_hit: bool,
}

impl DependencyGraph {
    pub fn layout_edges(&self) -> Vec<LayoutEdge> {
        self.displayed
            .iter()
            .map(|&index| {
                let relation = &self.relations[index];
                LayoutEdge {
                    source: relation.source,
                    target: relation.target,
                }
            })
            .collect()
    }
}

impl ProjectRepository {
    pub fn plugin_graph_board(
        &self,
        scope: &WatchScope,
        artifacts: &BuildArtifacts,
        cancel: &AtomicBool,
    ) -> Result<GraphBoard, GraphError> {
        let cancelled = || cancel.load(Ordering::Relaxed);
        let current = || {
            self.open(&scope.project).ok().is_some_and(|project| {
                project
                    .roots()
                    .iter()
                    .any(|root| root.matches_binding(&scope.binding))
            })
        };
        if cancelled() {
            return Err(GraphError::Cancelled);
        }
        if !current() {
            return Err(GraphError::StaleScope);
        }
        let board = prepare_board(self.storage_path(), artifacts, cancelled)?;
        if cancelled() {
            return Err(GraphError::Cancelled);
        }
        if !current() {
            return Err(GraphError::StaleScope);
        }
        if !board.cache_hit && board.overview.layout.is_ok() {
            cache::store(
                self.storage_path(),
                board.signature,
                &board.graph,
                &board.overview,
                cancelled,
            );
        }
        if cancelled() {
            return Err(GraphError::Cancelled);
        }
        Ok(board)
    }
}

fn prepare_board<F: Fn() -> bool>(
    storage: &Path,
    artifacts: &BuildArtifacts,
    cancelled: F,
) -> Result<GraphBoard, GraphError> {
    let signature = graph_signature(artifacts);
    if cancelled() {
        return Err(GraphError::Cancelled);
    }
    if let Some((graph, overview)) = cache::load(storage, signature, &cancelled) {
        return Ok(GraphBoard {
            signature,
            graph,
            overview,
            cache_hit: true,
        });
    }
    let graph = build_graph(artifacts, &cancelled)?;
    let overview = graph
        .installed_projection(&cancelled)
        .map_err(|error| match error {
            LayoutError::Cancelled => GraphError::Cancelled,
            LayoutError::TooLarge => GraphError::TooLarge,
            LayoutError::InvalidInput => GraphError::InvalidInput,
        })?;
    if cancelled() {
        return Err(GraphError::Cancelled);
    }
    Ok(GraphBoard {
        signature,
        graph,
        overview,
        cache_hit: false,
    })
}

#[cfg(test)]
mod tests;
