//! Семантические подписи, сведения о заявленных (в том числе скрытых) связях.

use super::super::widgets::color;
use crate::localization::{Key, Localization};
use crate::theme::Palette;
use eframe::egui::{Color32, Label, RichText, ScrollArea, Ui};
use msstudio_projects::{
    plugin_graph::{DependencyGraph, GraphNode, GraphRelation, NodeStatus, RelationKind, Strength},
    projects::{PluginLoadOrder, PluginLoadPhase},
};

pub(super) fn status(node: &GraphNode) -> Key {
    match node.status {
        NodeStatus::Present => Key::PluginBoardPresent,
        NodeStatus::Disabled => Key::PluginBoardDisabled,
        NodeStatus::Missing => Key::PluginBoardMissing,
        NodeStatus::Unknown => Key::PluginBoardUnknown,
        NodeStatus::Ambiguous => Key::PluginBoardAmbiguous,
    }
}

pub(super) fn strength(relation: &GraphRelation) -> Key {
    match relation.strength {
        Strength::Hard => Key::PluginBoardHard,
        Strength::Soft => Key::PluginBoardSoft,
        Strength::OrderOnly => Key::PluginBoardOrder,
    }
}

pub(super) use crate::presentation::PluginBoardIssues as Marks;

pub(super) fn node_color(
    graph: &DependencyGraph,
    index: usize,
    required: bool,
    palette: &Palette,
) -> Color32 {
    let node = &graph.nodes[index];
    match node.status {
        NodeStatus::Present => color(palette.primary),
        NodeStatus::Unknown => color(palette.muted),
        NodeStatus::Ambiguous => color(palette.warning),
        NodeStatus::Missing | NodeStatus::Disabled => {
            if graph.runtime_known && required {
                color(palette.danger)
            } else {
                color(palette.warning)
            }
        }
    }
}

pub(super) fn label(graph: &DependencyGraph, relation: &GraphRelation) -> String {
    let arrow = if relation.reciprocal.is_some() {
        "↔"
    } else {
        "→"
    };
    format!(
        "{} {arrow} {}",
        graph.nodes[relation.source].name, graph.nodes[relation.target].name
    )
}

fn declaration(ui: &mut Ui, graph: &DependencyGraph, relation: &GraphRelation, t: Localization) {
    for entry in &relation.declarations {
        let d = &entry.dependency;
        let mut line = format!("{:?} · {}", entry.platform, d.name);
        if let Some(phase) = d.phase {
            line.push_str(" · ");
            line.push_str(t.text(match phase {
                PluginLoadPhase::Bootstrap => Key::PluginBoardPhaseBootstrap,
                PluginLoadPhase::Server => Key::PluginBoardPhaseServer,
            }));
        }
        if let Some(load) = d.load {
            line.push_str(" · ");
            line.push_str(match load {
                PluginLoadOrder::Before => "BEFORE",
                PluginLoadOrder::After => "AFTER",
                PluginLoadOrder::Omit => "OMIT",
            });
        }
        ui.weak(line);
    }
    if let Some(reverse) = relation.reciprocal.and_then(|idx| graph.relations.get(idx)) {
        // Обе реальные декларации остаются в доменной модели; одна линия
        // отображает взаимоотношение, а не вытесняет обратное ребро.
        ui.label(format!(
            "{} → {}",
            graph.nodes[reverse.source].name, graph.nodes[reverse.target].name
        ));
        for entry in &reverse.declarations {
            ui.weak(format!("{:?} · {}", entry.platform, entry.dependency.name));
        }
    }
}

pub(super) fn edge_tip(
    ui: &mut Ui,
    graph: &DependencyGraph,
    index: usize,
    marks: &Marks,
    t: Localization,
    palette: &Palette,
) {
    let relation = &graph.relations[index];
    ui.set_max_width(360.);
    ui.strong(label(graph, relation));
    ui.label(t.text(strength(relation)));
    if let Some(message) = marks.problem(index) {
        let rgb = if marks.red(index) {
            palette.danger
        } else {
            palette.warning
        };
        ui.colored_label(color(rgb), t.text(message));
    }
    declaration(ui, graph, relation, t);
}

pub(super) fn node_tip(ui: &mut Ui, node: &GraphNode, t: Localization) {
    ui.set_max_width(360.);
    ui.strong(&node.name);
    if let Some(version) = &node.version {
        ui.label(version);
    }
    ui.weak(t.text(status(node)));
    if let Some(path) = &node.jar {
        ui.label(path.to_string_lossy());
    }
    if !node.aliases.is_empty() {
        let mut aliases = node
            .aliases
            .iter()
            .take(6)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        if node.aliases.len() > 6 {
            aliases.push_str(&format!(" … (+{})", node.aliases.len() - 6));
        }
        ui.weak(aliases);
    }
}

pub(super) fn inspector(
    ui: &mut Ui,
    graph: &DependencyGraph,
    selected: usize,
    incident: &[usize],
    visible: &[usize],
    marks: &Marks,
    t: Localization,
    palette: &Palette,
) {
    let Some(node) = graph.nodes.get(selected) else {
        return;
    };
    let self_provided = graph
        .self_provided
        .get(&selected)
        .map_or(&[][..], Vec::as_slice);
    let rows_count = incident.len() + self_provided.len();
    if ui.available_height() > 60. {
        let title = format!(
            "{} · {} ({})",
            node.name,
            t.text(Key::PluginBoardRelations),
            rows_count
        );
        ui.add(Label::new(RichText::new(&title).strong()).truncate())
            .on_hover_text(title);
    }
    if rows_count == 0 {
        ui.weak(t.text(Key::PluginBoardNoRelations));
        return;
    }
    ScrollArea::vertical()
        .id_salt("plugin-board-relation-list")
        .auto_shrink([false, false])
        .show_rows(ui, 24., rows_count, |ui, rows| {
            for row in rows {
                let Some(&index) = incident.get(row) else {
                    let declaration = &self_provided[row - incident.len()];
                    let line = format!(
                        "{} · {}",
                        declaration.dependency.name,
                        t.text(Key::PluginBoardProvidedHere)
                    );
                    ui.add(Label::new(RichText::new(&line).weak()).truncate())
                        .on_hover_text(line);
                    continue;
                };
                let relation = &graph.relations[index];
                let shown = graph.displayed.binary_search(&index).is_ok()
                    || relation
                        .reciprocal
                        .is_some_and(|reverse| graph.displayed.binary_search(&reverse).is_ok());
                let visible_on_map = visible.binary_search(&index).is_ok()
                    || relation
                        .reciprocal
                        .is_some_and(|reverse| visible.binary_search(&reverse).is_ok());
                let hidden = relation.kind == RelationKind::Dependency && !visible_on_map;
                let marker = if hidden { " · …" } else { "" };
                let label = format!(
                    "{} · {}{marker}",
                    label(graph, relation),
                    t.text(strength(relation))
                );
                let rgb = if marks.red(index) {
                    palette.danger
                } else if marks.problem(index).is_some() {
                    palette.warning
                } else {
                    palette.primary
                };
                ui.add(Label::new(RichText::new(label).color(color(rgb))).truncate())
                    .on_hover_ui(|ui| {
                        edge_tip(ui, graph, index, marks, t, palette);
                        if hidden {
                            ui.weak(t.text(if shown {
                                Key::PluginBoardNotInstalled
                            } else {
                                Key::PluginBoardIndirect
                            }));
                        }
                    });
            }
        });
}
