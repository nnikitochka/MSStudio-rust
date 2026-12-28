//! Нативная доска зависимостей выбранной сборки в общем перемещаемом диалоге.

mod canvas;
mod details;

use super::{
    Studio,
    dialog_geometry::{DialogResult, Geometry, Preferences, chrome, dialog_id},
    modal_action,
    widgets::{color, section},
};
use crate::{
    localization::{Key, Localization},
    presentation::{PluginBoardAction, PluginBoardModel},
    theme::{Palette, metrics},
};
use canvas::{Camera, Scene};
use eframe::egui::{
    Align, Button, ComboBox, FontFamily, FontId, Frame, Label, Layout, Modal, Rect, RichText,
    ScrollArea, Sense, Stroke, TextEdit, TextWrapMode, Ui, Vec2, vec2,
};
use msstudio::session::DialogWindowKind;
use msstudio_projects::plugin_graph::{DependencyGraph, GraphSignature};

#[derive(Default)]
pub(super) struct View {
    signature: Option<GraphSignature>,
    focused: Option<usize>,
    camera: Camera,
    filter: String,
    matches: Vec<usize>,
    selected: Option<usize>,
    incident: Vec<usize>,
    compact_details: bool,
}

impl View {
    pub fn clear(&mut self) {
        if self.signature.is_some() {
            *self = Self::default();
        }
    }

    fn set_graph(&mut self, model: &PluginBoardModel) {
        let Some(board) = &model.board else {
            return;
        };
        let focused = model
            .focused
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .and(model.selected);
        let changed = self.signature != Some(board.signature);
        if changed {
            self.signature = Some(board.signature);
            self.focused = focused;
            self.camera = Camera::default();
            self.filter.clear();
            self.compact_details = false;
            self.filter_graph(&board.graph);
        } else if self.focused != focused {
            self.focused = focused;
            self.camera = Camera::default();
        }
        if changed || self.selected != model.selected {
            self.selected = model.selected;
            self.incident.clear();
            if let Some(selected) = model.selected {
                self.incident.extend(
                    board
                        .graph
                        .relations
                        .iter()
                        .enumerate()
                        .filter(|(_, r)| r.source == selected || r.target == selected)
                        .map(|(index, _)| index),
                );
            }
        }
    }

    fn filter_graph(&mut self, graph: &DependencyGraph) {
        self.matches.clear();
        let needle = self.filter.to_lowercase();
        self.matches.extend(
            graph
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, node)| needle.is_empty() || node.name.to_lowercase().contains(&needle))
                .map(|(index, _)| index),
        );
    }
}

fn scene(model: &PluginBoardModel) -> Option<Scene<'_>> {
    let board = model.board.as_ref()?;
    if let Ok(layout) = &board.layout {
        return Some(Scene {
            graph: &board.graph,
            layout,
            nodes: None,
            relations: &board.graph.displayed,
        });
    }
    let focus = model.focused.as_ref()?.as_ref().ok()?;
    Some(Scene {
        graph: &board.graph,
        layout: &focus.layout,
        nodes: Some(&focus.nodes),
        relations: &focus.relations,
    })
}

fn title(ui: &mut Ui, title: &str, root: &str, palette: &Palette) {
    let full = format!("{title} · {root}");
    let caption = Label::new(
        RichText::new(&full)
            .font(FontId::new(
                15.,
                FontFamily::Name("inter-reference-bold".into()),
            ))
            .color(color(palette.primary)),
    )
    .truncate();
    ui.add(caption).on_hover_text(full);
}

struct BodyRects {
    toolbar: Rect,
    status: Rect,
    canvas: Option<Rect>,
    inspector: Option<Rect>,
}

/// В просторном окне инспектор расположен рядом с картой или под ней,
/// не меняя размеры при выборе. В тесном окне его открывают отдельной
/// командой: он заменяет рабочую область, а не отнимает половину карты.
fn body_rects(body: Rect, compact: bool, details: bool) -> BodyRects {
    let toolbar_height = metrics::DIALOG_CONTROL_HEIGHT.min(body.height() / 3.);
    let status_height =
        (if compact { 18. } else { 22_f32 }).min((body.height() - toolbar_height).max(0.) / 3.);
    let toolbar = body.with_max_y(body.top() + toolbar_height);
    let status = body
        .with_min_y(toolbar.bottom())
        .with_max_y(toolbar.bottom() + status_height);
    let main = body.with_min_y(status.bottom());
    if compact {
        return BodyRects {
            toolbar,
            status,
            canvas: (!details).then_some(main),
            inspector: details.then_some(main),
        };
    }
    let gap = 8_f32.min(main.height() / 6.).min(main.width() / 6.);
    let (canvas, inspector) = if main.width() >= 700. {
        let split = main.right() - 245.;
        (main.with_max_x(split - gap), main.with_min_x(split))
    } else {
        let split = main.bottom() - (main.height() * 0.30).min(104.);
        (main.with_max_y(split - gap), main.with_min_y(split))
    };
    BodyRects {
        toolbar,
        status,
        canvas: Some(canvas),
        inspector: Some(inspector),
    }
}

fn picker(
    ui: &mut Ui,
    view: &mut View,
    graph: &DependencyGraph,
    selected: Option<usize>,
    enabled: bool,
    t: Localization,
) -> Option<Option<usize>> {
    let label = selected
        .and_then(|index| graph.nodes.get(index))
        .map_or(t.text(Key::PluginBoardLocate), |node| node.name.as_str());
    let result = ui.add_enabled_ui(enabled, |ui| {
        let combo = ComboBox::from_id_salt("dependency-node-picker")
            .selected_text(label)
            .width(ui.available_width())
            .height(260.)
            .close_behavior(eframe::egui::PopupCloseBehavior::CloseOnClickOutside)
            .wrap_mode(TextWrapMode::Truncate)
            .show_ui(ui, |ui| {
                ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
                if ui
                    .add(
                        TextEdit::singleline(&mut view.filter)
                            .hint_text(t.text(Key::PluginBoardSearch))
                            .desired_width(ui.available_width()),
                    )
                    .changed()
                {
                    view.filter_graph(graph);
                }
                if ui
                    .selectable_label(selected.is_none(), t.text(Key::PluginBoardNone))
                    .clicked()
                {
                    ui.close();
                    return Some(None);
                }
                let mut picked = None;
                ScrollArea::vertical()
                    .id_salt("dependency-picker-rows")
                    .max_height(190.)
                    .auto_shrink([false, true])
                    .show_rows(
                        ui,
                        metrics::TREE_ROW_HEIGHT,
                        view.matches.len(),
                        |ui, range| {
                            for i in range {
                                let index = view.matches[i];
                                let node = &graph.nodes[index];
                                let row = ui
                                    .selectable_label(selected == Some(index), &node.name)
                                    .on_hover_text(&node.name);
                                if row.clicked() {
                                    ui.close();
                                    picked = Some(Some(index));
                                }
                            }
                        },
                    );
                picked
            });
        combo.response.on_hover_text(label);
        combo.inner.flatten()
    });
    result.inner
}

fn toolbar(
    ui: &mut Ui,
    rect: Rect,
    view: &mut View,
    model: &PluginBoardModel,
    scene: Option<Scene<'_>>,
    show_zoom: bool,
    t: Localization,
    actions: &mut Vec<PluginBoardAction>,
) {
    if !rect.is_positive() {
        return;
    }
    let controls_width = if show_zoom {
        rect.width()
            .min(if rect.width() < 365. { 170. } else { 200. })
    } else {
        0.
    };
    let controls = rect.with_min_x(rect.right() - controls_width);
    let pick = if show_zoom {
        rect.with_max_x((controls.left() - 6.).max(rect.left()))
    } else {
        rect
    };
    let mut chooser = section(
        ui,
        "plugin-picker",
        pick,
        Layout::left_to_right(Align::Center),
    );
    if pick.width() > 36.
        && let Some(board) = &model.board
        && let Some(choice) = picker(
            &mut chooser,
            view,
            &board.graph,
            model.selected,
            !model.updating && model.failure.is_none(),
            t,
        )
    {
        if let Some(node) = choice
            && let Some(scene) = scene
            && scene.nodes.is_none()
            && let Some(card) = scene.layout.cards.get(node)
        {
            view.camera.center_card(*card);
        }
        actions.push(PluginBoardAction::Select(choice));
    }

    if !show_zoom {
        return;
    }
    let mut buttons = section(
        ui,
        "plugin-zoom",
        controls,
        Layout::right_to_left(Align::Center),
    );
    buttons.spacing_mut().item_spacing.x = 4.;
    buttons.spacing_mut().button_padding = vec2(5., 4.);
    let active = scene.is_some();
    let center = rect.center();
    if buttons
        .add_enabled(active, Button::new(t.text(Key::PluginBoardFit)))
        .clicked()
    {
        view.camera.fit();
    }
    if buttons
        .add_enabled(
            active,
            Button::new("+").min_size(vec2(25., metrics::DIALOG_CONTROL_HEIGHT)),
        )
        .on_hover_text(t.text(Key::PluginBoardZoomIn))
        .clicked()
    {
        view.camera
            .zoom_at(Rect::from_center_size(center, Vec2::ZERO), center, 1.25);
    }
    let percentage = if view.camera.zoom < 0.01 {
        "<1%".into()
    } else {
        format!("{:.0}%", 100. * view.camera.zoom)
    };
    if buttons
        .add_enabled(
            active,
            Button::new(percentage).min_size(vec2(42., metrics::DIALOG_CONTROL_HEIGHT)),
        )
        .on_hover_text(t.text(Key::PluginBoardOriginal))
        .clicked()
    {
        view.camera.original();
    }
    if buttons
        .add_enabled(
            active,
            Button::new("−").min_size(vec2(25., metrics::DIALOG_CONTROL_HEIGHT)),
        )
        .on_hover_text(t.text(Key::PluginBoardZoomOut))
        .clicked()
    {
        view.camera
            .zoom_at(Rect::from_center_size(center, Vec2::ZERO), center, 0.8);
    }
}

fn status_text(model: &PluginBoardModel, t: Localization) -> String {
    if let Some(key) = model.failure {
        return t
            .text(if model.board.is_some() {
                Key::PluginBoardStaleFailed
            } else {
                key
            })
            .to_owned();
    }
    if model.updating {
        return t
            .text(if model.board.is_some() {
                Key::PluginBoardUpdating
            } else {
                Key::PluginBoardLoading
            })
            .to_owned();
    }
    if let Some(board) = &model.board {
        if !board.graph.complete || !board.graph.runtime_known {
            return t.text(Key::PluginBoardIncomplete).to_owned();
        }
        if board.layout.is_err() {
            return t.text(Key::PluginBoardTooLarge).to_owned();
        }
        t.text(Key::PluginBoardCount)
            .replace("{plugins}", &board.graph.nodes.len().to_string())
            .replace("{edges}", &board.graph.displayed.len().to_string())
    } else {
        String::new()
    }
}

fn info(ui: &mut Ui, rect: Rect, message: &str, palette: &Palette) {
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 4., color(palette.island));
    let galley = super::widgets::centered_galley(
        &painter,
        message,
        metrics::BODY_SIZE,
        palette.muted,
        (rect.width() - 20.).max(1.),
    );
    painter.galley(
        rect.center() - galley.rect.center().to_vec2(),
        galley,
        color(palette.muted),
    );
    painter.rect_stroke(
        rect,
        4.,
        Stroke::new(1., color(palette.outline)),
        eframe::egui::StrokeKind::Inside,
    );
}

fn legend(ui: &mut Ui, t: Localization, palette: &Palette, compact: bool) {
    let entries = [
        (
            Key::PluginBoardHard,
            Key::PluginBoardHardShort,
            palette.muted,
            false,
        ),
        (
            Key::PluginBoardSoft,
            Key::PluginBoardSoftShort,
            palette.secondary,
            true,
        ),
        (
            Key::PluginBoardCycle,
            Key::PluginBoardRiskShort,
            palette.danger,
            false,
        ),
    ];
    if compact && ui.available_width() < 88. {
        ui.label("ⓘ").on_hover_ui(|ui| {
            for (key, _, _, _) in entries {
                ui.label(t.text(key));
            }
        });
        return;
    }
    let total_width: f32 = entries
        .iter()
        .map(|(full, short, _, _)| {
            super::widgets::text_width(
                ui.painter(),
                t.text(if compact { *short } else { *full }),
                metrics::BODY_SIZE,
            ) + 32.
        })
        .sum();
    let show_labels = !compact || total_width <= ui.available_width();
    for (full, short, ink, dashed) in entries {
        let label = t.text(if compact { short } else { full });
        let width = if show_labels {
            super::widgets::text_width(ui.painter(), label, metrics::BODY_SIZE) + 27.
        } else {
            26.
        };
        ui.allocate_ui_with_layout(
            vec2(width, 16.),
            Layout::left_to_right(Align::Center),
            |ui| {
                let (rect, response) = ui.allocate_exact_size(vec2(22., 14.), Sense::hover());
                response.on_hover_text(t.text(full));
                let y = rect.center().y;
                if dashed {
                    for i in 0..3 {
                        let x = rect.left() + i as f32 * 7.;
                        ui.painter().line_segment(
                            [eframe::egui::pos2(x, y), eframe::egui::pos2(x + 3., y)],
                            Stroke::new(1.5, color(ink)),
                        );
                    }
                } else {
                    ui.painter().line_segment(
                        [rect.left_center(), rect.right_center()],
                        Stroke::new(1.5, color(ink)),
                    );
                }
                if show_labels {
                    ui.weak(label).on_hover_text(t.text(full));
                }
            },
        );
    }
}

impl Studio {
    pub(super) fn plugin_board_modal(
        &mut self,
        ui: &mut Ui,
        model: PluginBoardModel,
    ) -> DialogResult<PluginBoardAction> {
        let kind = DialogWindowKind::PluginDependencies;
        let id = dialog_id(kind);
        let state = self.presentation.dialog_window_geometry(kind);
        let frame = Frame::popup(ui.style()).inner_margin(0);
        let ctx = ui.ctx();
        let geometry = Geometry::prepare(
            ctx,
            id,
            Preferences {
                size: state.size,
                position: state.position,
                sidebar: None,
            },
            None,
            frame.total_margin().sum(),
        );
        geometry.suppress_confirmation(ctx);
        let mut actions = Vec::new();
        let t = self.localization;
        let palette = self.palette;
        let view = &mut self.plugin_board_view;
        view.set_graph(&model);
        let empty_marks = details::Marks::default();
        let marks = model.issues.as_deref().unwrap_or(&empty_marks);
        let response = modal_action::show(
            Modal::new(id).area(geometry.area(id)).frame(frame),
            ctx,
            None,
            modal_action::Fields::Preserve,
            |ui, primary| {
                let (rect, _) = ui.allocate_exact_size(geometry.size, Sense::hover());
                let outer = frame.outer_rect(rect);
                ui.set_clip_rect(ui.clip_rect().intersect(outer));
                modal_action::dialog_style(ui);
                let compact = geometry.size.x < 700. && geometry.size.y < 360.;
                let layout = chrome(ui, rect, if compact { 36. } else { 48. }, palette);
                let mut header = section(
                    ui,
                    "plugin-board-header",
                    layout.header.shrink2(vec2(16., 0.)),
                    Layout::left_to_right(Align::Center),
                );
                title(
                    &mut header,
                    t.text(Key::PluginBoardTitle),
                    &model.root_name,
                    palette,
                );
                let body = body_rects(
                    layout
                        .body
                        .shrink2(vec2(10., 6.).min(layout.body.size() / 6.)),
                    compact,
                    view.compact_details,
                );
                let scene = scene(&model);
                if let (Some(scene), Some(canvas)) = (scene, body.canvas) {
                    view.camera.prepare(canvas, scene.layout.bounds);
                }
                toolbar(
                    ui,
                    body.toolbar,
                    view,
                    &model,
                    scene,
                    body.canvas.is_some(),
                    t,
                    &mut actions,
                );
                let mut status = section(
                    ui,
                    "plugin-board-status",
                    body.status,
                    Layout::left_to_right(Align::Center),
                );
                let mut text = status_text(&model, t);
                if body.canvas.is_some()
                    && scene.is_some_and(|scene| !scene.graph.nodes.is_empty())
                    && view.camera.zoom < 0.42
                    && !model.updating
                    && model.failure.is_none()
                {
                    text.push_str(" · ");
                    text.push_str(t.text(Key::PluginBoardOverview));
                }
                let ink = if model.failure.is_some() {
                    palette.danger
                } else {
                    palette.muted
                };
                status
                    .add(Label::new(RichText::new(&text).color(color(ink))).truncate())
                    .on_hover_text(format!("{}\n{}", text, t.text(Key::PluginBoardCanvasHint)));
                if let Some(canvas_rect) = body.canvas {
                    if let Some(scene) = scene {
                        if scene.graph.nodes.is_empty() {
                            info(ui, canvas_rect, t.text(Key::PluginBoardNoPlugins), palette);
                        } else if let Some(picked) = canvas::show(
                            ui,
                            canvas_rect,
                            scene,
                            &mut view.camera,
                            palette,
                            t,
                            model.selected,
                            marks,
                            !model.updating && model.failure.is_none(),
                        ) {
                            actions.push(PluginBoardAction::Select(picked));
                        }
                    } else {
                        let message = if let Some(key) = model.failure {
                            key
                        } else if model.focused.as_ref().is_some_and(Result::is_err) {
                            Key::PluginBoardFocusFailed
                        } else if model.board.is_some() && !model.updating && !model.focus_pending {
                            Key::PluginBoardFocusPrompt
                        } else {
                            Key::PluginBoardLoading
                        };
                        info(ui, canvas_rect, t.text(message), palette);
                    }
                }
                if let Some(inspector_rect) = body.inspector {
                    let mut inspector = section(
                        ui,
                        "plugin-board-inspector",
                        inspector_rect.shrink(3.),
                        Layout::top_down(Align::Min),
                    );
                    if let (Some(board), Some(selected)) = (&model.board, model.selected) {
                        details::inspector(
                            &mut inspector,
                            &board.graph,
                            selected,
                            &view.incident,
                            marks,
                            t,
                            palette,
                        );
                    } else {
                        inspector.add(
                            Label::new(RichText::new(t.text(Key::PluginBoardFocusPrompt)).weak())
                                .wrap(),
                        );
                    }
                }

                let footer_rect = layout.footer.shrink2(vec2(12., 0.));
                let close_width = metrics::DIALOG_BUTTON_WIDTH + 4.;
                let switch_width = if compact { 72. } else { 0. };
                let controls_width = close_width + switch_width;
                let mut footer = section(
                    ui,
                    "plugin-board-footer",
                    footer_rect.with_min_x(footer_rect.right() - controls_width),
                    Layout::right_to_left(Align::Center),
                );
                let close = t.text(Key::ProjectsClose);
                let (_, activated) =
                    primary.secondary(&mut footer, close, true, modal_action::dialog_button(close));
                if compact {
                    let switch = t.text(if view.compact_details {
                        Key::PluginBoardMapShort
                    } else {
                        Key::PluginBoardRelationsShort
                    });
                    let enabled = view.compact_details || model.selected.is_some();
                    let (_, clicked) = primary.secondary(
                        &mut footer,
                        switch,
                        enabled,
                        Button::new(switch).min_size(vec2(64., metrics::DIALOG_CONTROL_HEIGHT)),
                    );
                    if clicked {
                        view.compact_details = !view.compact_details;
                        ui.ctx().request_repaint();
                    }
                }
                let mut symbols = section(
                    ui,
                    "plugin-board-legend",
                    footer_rect.with_max_x(
                        (footer_rect.right() - controls_width - 8.).max(footer_rect.left()),
                    ),
                    Layout::left_to_right(Align::Center).with_main_wrap(!compact),
                );
                symbols.spacing_mut().item_spacing = vec2(5., 3.);
                legend(&mut symbols, t, palette, compact);
                let _ = geometry.handles(ui, id, outer, layout.header, None);
                activated
            },
        );
        if response.inner || (!geometry.dragging && response.should_close()) {
            actions.clear();
            actions.push(PluginBoardAction::Close);
        }
        DialogResult {
            actions,
            geometry: geometry.window_commit(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn board_regions_do_not_overlap_on_compact_or_full_dialog() {
        for size in [vec2(400., 135.), vec2(980., 535.), vec2(290., 90.)] {
            let outer = Rect::from_min_size(eframe::egui::Pos2::ZERO, size);
            for compact in [false, true] {
                for details in [false, true] {
                    let r = body_rects(outer, compact, details);
                    let regions = [Some(r.toolbar), Some(r.status), r.canvas, r.inspector]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>();
                    assert!(
                        regions
                            .iter()
                            .all(|r| r.is_positive() && outer.contains_rect(*r))
                    );
                    for (i, a) in regions.iter().enumerate() {
                        for b in &regions[i + 1..] {
                            assert!(!a.intersect(*b).is_positive());
                        }
                    }
                    if compact {
                        assert_ne!(r.canvas.is_some(), r.inspector.is_some());
                        if let Some(canvas) = r.canvas {
                            assert!(canvas.height() >= outer.height() / 3.);
                        }
                    }
                }
            }
        }
    }
}
