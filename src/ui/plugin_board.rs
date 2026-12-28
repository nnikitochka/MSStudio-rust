//! Нативная доска зависимостей в обычной вкладке редактора.

mod canvas;
mod details;

use super::{
    Studio,
    widgets::{color, section},
};
use crate::{
    localization::{Key, Localization},
    presentation::{Action, PluginBoardAction, PluginBoardModel},
    theme::{Palette, metrics},
};
use canvas::{Camera, Pick, Scene};
use eframe::egui::{
    Align, Button, ComboBox, Label, Layout, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit,
    TextWrapMode, Ui, Vec2, vec2,
};
use msstudio::projects::ServerRootId;
use msstudio_projects::plugin_graph::{DependencyGraph, GraphSignature, OverviewMode};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ViewScope {
    Overview(OverviewMode),
    Chain(usize),
}

#[derive(Default)]
pub(super) struct View {
    signature: Option<GraphSignature>,
    scope: Option<ViewScope>,
    overview_camera: Option<(OverviewMode, Camera)>,
    camera: Camera,
    filter: String,
    matches: Vec<usize>,
    selected: Option<usize>,
    incident: Vec<usize>,
    details_open: bool,
}

impl View {
    pub fn clear(&mut self) {
        if self.signature.is_some() {
            *self = Self::default();
        }
    }

    pub(super) fn suspend(&mut self) {
        // Камера, выбор режима и исходная геометрия принадлежат вкладке.
        // Невидимому инспектору не нужен массив связей выбранного узла.
        self.selected = None;
        self.incident.clear();
    }

    fn set_graph(&mut self, model: &PluginBoardModel) {
        let Some(board) = &model.board else {
            return;
        };
        let scope = model
            .selected
            .filter(|_| model.chain_active)
            .map_or(ViewScope::Overview(model.overview_mode), ViewScope::Chain);
        let changed = self.signature != Some(board.signature);
        if changed {
            self.signature = Some(board.signature);
            self.scope = Some(scope);
            self.overview_camera = None;
            self.camera = Camera::default();
            self.filter.clear();
            self.details_open = false;
            self.filter_graph(&board.graph);
        } else if self.scope != Some(scope) {
            if let Some(ViewScope::Overview(mode)) = self.scope {
                self.overview_camera = Some((mode, self.camera));
            }
            self.camera = match scope {
                ViewScope::Overview(mode) => self
                    .overview_camera
                    .take()
                    .filter(|(previous, _)| *previous == mode)
                    .map_or_else(Camera::default, |(_, camera)| camera),
                ViewScope::Chain(_) => Camera::default(),
            };
            self.scope = Some(scope);
            self.details_open = false;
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
    if model.chain_active {
        let focus = model.focused.as_ref()?.as_ref().ok()?;
        return Some(Scene {
            graph: &board.graph,
            layout: &focus.layout,
            nodes: Some(&focus.nodes),
            relations: &focus.relations,
        });
    }
    if model.overview_mode == OverviewMode::All {
        return Some(Scene {
            graph: &board.graph,
            layout: board.layout.as_ref().ok()?,
            nodes: None,
            relations: &board.graph.displayed,
        });
    }
    let overview = model.overview.as_ref()?.as_ref().ok()?;
    Some(Scene {
        graph: &board.graph,
        layout: &overview.layout,
        nodes: Some(&overview.nodes),
        relations: &overview.relations,
    })
}

struct BodyRects {
    scope: Rect,
    toolbar: Rect,
    status: Rect,
    canvas: Option<Rect>,
    inspector: Option<Rect>,
}

/// Карта занимает всю рабочую область. Инспектор появляется только по
/// явной команде; в узком редакторе заменяет карту вместо её сжатия.
fn body_rects(body: Rect, compact: bool, details: bool) -> BodyRects {
    let toolbar_height = metrics::DIALOG_CONTROL_HEIGHT.min(body.height() / 5.);
    let status_height = (if compact { 18. } else { 22_f32 }).min(body.height() / 5.);
    let row = body.with_max_y(body.top() + toolbar_height);
    let (scope, toolbar) = if body.width() >= 540. {
        let scope = row.with_max_x(row.left() + 230.);
        let toolbar = row.with_min_x(scope.right() + 8.);
        (scope, toolbar)
    } else {
        let toolbar = body
            .with_min_y(row.bottom())
            .with_max_y(row.bottom() + toolbar_height);
        (row, toolbar)
    };
    let status = body
        .with_min_y(toolbar.bottom())
        .with_max_y(toolbar.bottom() + status_height);
    let main = body.with_min_y(status.bottom());
    if compact || !details {
        return BodyRects {
            scope,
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
        scope,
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
                ui.set_min_width(180.);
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

fn mode_key(mode: OverviewMode) -> Key {
    match mode {
        OverviewMode::Required => Key::PluginBoardModeRequired,
        OverviewMode::Installed => Key::PluginBoardModeInstalled,
        OverviewMode::All => Key::PluginBoardModeAll,
    }
}

fn mode_hint(mode: OverviewMode) -> Key {
    match mode {
        OverviewMode::Required => Key::PluginBoardModeRequiredHint,
        OverviewMode::Installed => Key::PluginBoardModeInstalledHint,
        OverviewMode::All => Key::PluginBoardModeAllHint,
    }
}

fn scope_toolbar(
    ui: &mut Ui,
    rect: Rect,
    model: &PluginBoardModel,
    t: Localization,
    actions: &mut Vec<PluginBoardAction>,
) {
    if !rect.is_positive() {
        return;
    }
    let back_width: f32 = if model.chain_active {
        if rect.width() < 220. { 30. } else { 100. }
    } else {
        0.
    };
    let back_width = back_width.min(rect.width() / 3.);
    let back_rect = rect.with_min_x(rect.right() - back_width);
    let mode_rect = rect
        .with_max_x((back_rect.left() - if back_width > 0. { 6. } else { 0. }).max(rect.left()));
    let mut mode = section(
        ui,
        "plugin-board-mode",
        mode_rect,
        Layout::left_to_right(Align::Center),
    );
    let label = t.text(if model.chain_active {
        Key::PluginBoardModeChain
    } else {
        mode_key(model.overview_mode)
    });
    let enabled = model.board.is_some() && !model.updating && model.failure.is_none();
    mode.add_enabled_ui(enabled, |ui| {
        ComboBox::from_id_salt("dependency-overview-mode")
            .selected_text(label)
            .width(ui.available_width().min(190.))
            .wrap_mode(TextWrapMode::Truncate)
            .show_ui(ui, |ui| {
                ui.set_min_width(170.);
                for choice in [
                    OverviewMode::Required,
                    OverviewMode::Installed,
                    OverviewMode::All,
                ] {
                    if ui
                        .selectable_label(
                            !model.chain_active && model.overview_mode == choice,
                            t.text(mode_key(choice)),
                        )
                        .on_hover_text(t.text(mode_hint(choice)))
                        .clicked()
                    {
                        actions.push(PluginBoardAction::SetOverviewMode(choice));
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text(t.text(if model.chain_active {
                Key::PluginBoardChainHint
            } else {
                mode_hint(model.overview_mode)
            }));
    });
    if back_width > 0. {
        let mut back = section(
            ui,
            "plugin-board-back",
            back_rect,
            Layout::right_to_left(Align::Center),
        );
        let title = t.text(Key::PluginBoardBackOverview);
        if back
            .add(
                Button::new(if back_width < 70. { "←" } else { title })
                    .truncate()
                    .min_size(vec2(back_width, rect.height().min(24.))),
            )
            .on_hover_text(title)
            .clicked()
        {
            actions.push(PluginBoardAction::BackToOverview);
        }
    }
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
    let narrow = show_zoom && rect.width() < 260.;
    let controls_width = if show_zoom {
        rect.width().min(if narrow {
            30.
        } else if rect.width() < 365. {
            170.
        } else {
            200.
        })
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
            model.selected.filter(|_| model.chain_active),
            !model.updating && model.failure.is_none(),
            t,
        )
    {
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
    if narrow {
        // В узкой рабочей области поиск остаётся самостоятельным полем,
        // а все кнопки масштаба доступны без обрезания в одном меню.
        let active = scene.is_some();
        let center = rect.center();
        buttons
            .menu_button("⋯", |ui| {
                ui.set_min_width(170.);
                if pick.width() <= 36.
                    && let Some(board) = &model.board
                    && let Some(choice) = picker(
                        ui,
                        view,
                        &board.graph,
                        model.selected.filter(|_| model.chain_active),
                        !model.updating && model.failure.is_none(),
                        t,
                    )
                {
                    actions.push(PluginBoardAction::Select(choice));
                }
                if ui
                    .add_enabled(active, Button::new(t.text(Key::PluginBoardFit)))
                    .clicked()
                {
                    view.camera.fit();
                    ui.close();
                }
                if ui
                    .add_enabled(active, Button::new(t.text(Key::PluginBoardZoomIn)))
                    .clicked()
                {
                    view.camera
                        .zoom_at(Rect::from_center_size(center, Vec2::ZERO), center, 1.25);
                    ui.close();
                }
                if ui
                    .add_enabled(active, Button::new(t.text(Key::PluginBoardZoomOut)))
                    .clicked()
                {
                    view.camera
                        .zoom_at(Rect::from_center_size(center, Vec2::ZERO), center, 0.8);
                    ui.close();
                }
                if ui
                    .add_enabled(active, Button::new(t.text(Key::PluginBoardOriginal)))
                    .clicked()
                {
                    view.camera.original();
                    ui.close();
                }
            })
            .response
            .on_hover_text(t.text(Key::PluginBoardCanvasHint));
        return;
    }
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

fn status_text(
    model: &PluginBoardModel,
    scene: Option<Scene<'_>>,
    compact: bool,
    t: Localization,
) -> String {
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
    let Some(board) = &model.board else {
        return String::new();
    };
    let Some(scene) = scene else {
        let failed = if model.chain_active {
            model.focused.as_ref().is_some_and(Result::is_err)
        } else if model.overview_mode == OverviewMode::All {
            board.layout.is_err()
        } else {
            model.overview.as_ref().is_some_and(Result::is_err)
        };
        return t
            .text(if failed {
                if model.chain_active {
                    Key::PluginBoardFocusFailed
                } else {
                    Key::PluginBoardTooLarge
                }
            } else {
                Key::PluginBoardLoading
            })
            .to_owned();
    };
    let cards = scene.layout.cards.len();
    let links = scene.relations.len();
    let total_cards = board.graph.nodes.len();
    let total_links = board.graph.displayed.len();
    let counts = if compact {
        format!("{cards}/{total_cards} · {links}/{total_links}")
    } else {
        t.text(Key::PluginBoardVisibleCount)
            .replace("{plugins}", &cards.to_string())
            .replace("{total_plugins}", &total_cards.to_string())
            .replace("{edges}", &links.to_string())
            .replace("{total_edges}", &total_links.to_string())
    };
    let mut message = if model.chain_active && !compact {
        let name = model
            .selected
            .and_then(|selected| board.graph.nodes.get(selected))
            .map_or("", |node| node.name.as_str());
        format!(
            "{} · {counts}",
            t.text(Key::PluginBoardChainTitle).replace("{plugin}", name)
        )
    } else {
        counts
    };
    if model.chain_active
        && model
            .focused
            .as_ref()
            .is_some_and(|focus| focus.as_ref().is_ok_and(|f| f.direct_only))
    {
        message.push_str(" · ");
        message.push_str(t.text(Key::PluginBoardDirectOnly));
    }
    if !board.graph.complete || !board.graph.runtime_known {
        message.push_str(" · ");
        message.push_str(t.text(Key::PluginBoardIncomplete));
    }
    if let Some(issues) = model.issues.as_ref().filter(|issues| issues.count() > 0) {
        message.push_str(" · ");
        message.push_str(
            &t.text(Key::PluginBoardIssueCount)
                .replace("{count}", &issues.count().to_string()),
        );
    }
    message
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
    pub(super) fn plugin_board_editor(
        &self,
        ui: &mut Ui,
        rect: Rect,
        root: ServerRootId,
        model: &PluginBoardModel,
        actions: &mut Vec<Action>,
    ) {
        if !rect.is_positive() {
            return;
        }
        let t = self.localization;
        let palette = self.palette;
        let mut view = self.plugin_board_view.borrow_mut();
        view.set_graph(model);
        let empty_marks = details::Marks::default();
        let marks = model.issues.as_deref().unwrap_or(&empty_marks);
        let outer = rect.shrink2(vec2(8., 4.).min(rect.size() / 8.));
        let compact = outer.width() < 650. || outer.height() < 260.;
        let footer_height = 30_f32.min(outer.height() / 5.);
        let footer_rect = outer.with_min_y(outer.bottom() - footer_height);
        let body = body_rects(
            outer.with_max_y(footer_rect.top()),
            compact,
            view.details_open,
        );
        let scene = scene(model);
        if let (Some(scene), Some(canvas)) = (scene, body.canvas) {
            view.camera.prepare_scene(canvas, scene.layout, || {
                scene.anchor(model.selected.filter(|_| model.chain_active))
            });
        }
        let mut board_actions = Vec::new();
        scope_toolbar(ui, body.scope, model, t, &mut board_actions);
        toolbar(
            ui,
            body.toolbar,
            &mut view,
            model,
            scene,
            body.canvas.is_some(),
            t,
            &mut board_actions,
        );
        let mut status = section(
            ui,
            "plugin-board-status",
            body.status,
            Layout::left_to_right(Align::Center),
        );
        let narrow_status = body.status.width() < 290.;
        let mut message = status_text(model, scene, narrow_status, t);
        let full_status = status_text(model, scene, false, t);
        if body.canvas.is_some()
            && scene.is_some_and(|scene| !scene.layout.cards.is_empty())
            && view.camera.zoom < 0.42
            && !model.updating
            && model.failure.is_none()
        {
            message.push_str(" · ");
            message.push_str(t.text(Key::PluginBoardOverview));
        }
        let selected = model.board.as_ref().and_then(|board| {
            let edge = model.selected_edge?;
            Some((&board.graph, edge, board.graph.relations.get(edge)?))
        });
        if let Some((graph, _, relation)) = selected {
            message = format!("{} · {message}", details::label(graph, relation));
        }
        let ink = if model.failure.is_some() {
            palette.danger
        } else if selected.is_some() {
            palette.success
        } else if model
            .issues
            .as_ref()
            .is_some_and(|issues| issues.count() > 0)
        {
            palette.warning
        } else {
            palette.muted
        };
        let response = status.add(Label::new(RichText::new(&message).color(color(ink))).truncate());
        if let Some((graph, edge, _)) = selected {
            response.on_hover_ui(|ui| {
                details::edge_tip(ui, graph, edge, marks, t, palette);
                ui.weak(&full_status);
                ui.weak(t.text(Key::PluginBoardCanvasHint));
            });
        } else {
            response.on_hover_text(format!(
                "{} · {}
{}",
                model.root_name,
                full_status,
                t.text(Key::PluginBoardCanvasHint)
            ));
        }
        if let Some(canvas_rect) = body.canvas {
            if let Some(scene) = scene {
                let camera = &mut view.camera;
                let visible_trace = model
                    .focused
                    .as_ref()
                    .and_then(|result| result.as_ref().ok())
                    .map(|focus| &focus.trace)
                    .filter(|_| model.chain_active);
                if scene.layout.cards.is_empty() {
                    info(ui, canvas_rect, t.text(Key::PluginBoardNoPlugins), palette);
                } else if let Some(picked) = canvas::show(
                    ui,
                    canvas_rect,
                    scene,
                    camera,
                    palette,
                    t,
                    model.selected.filter(|_| model.chain_active),
                    model.selected_edge,
                    visible_trace.filter(|_| model.selected_edge.is_none()),
                    marks,
                    !model.updating && model.failure.is_none(),
                ) {
                    board_actions.push(match picked {
                        Pick::Node(node) => PluginBoardAction::Select(Some(node)),
                        Pick::Edge(edge) => PluginBoardAction::SelectEdge(Some(edge)),
                        Pick::Empty => PluginBoardAction::ClearSelection,
                    });
                    actions.push(Action::FocusEditor);
                }
            } else {
                let message = if let Some(key) = model.failure {
                    key
                } else if model.chain_active && model.focused.as_ref().is_some_and(Result::is_err) {
                    Key::PluginBoardFocusFailed
                } else if !model.chain_active
                    && (model.overview.as_ref().is_some_and(Result::is_err)
                        || (model.overview_mode == OverviewMode::All
                            && model
                                .board
                                .as_ref()
                                .is_some_and(|board| board.layout.is_err())))
                {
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
            if let (Some(board), Some(edge)) = (&model.board, model.selected_edge) {
                ScrollArea::vertical()
                    .id_salt("dependency-edge-details")
                    .show(&mut inspector, |ui| {
                        details::edge_tip(ui, &board.graph, edge, marks, t, palette);
                    });
            } else if let (Some(board), Some(selected)) = (&model.board, model.selected) {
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
                    Label::new(RichText::new(t.text(Key::PluginBoardFocusPrompt)).weak()).wrap(),
                );
            }
        }
        let switch_width = (footer_rect.width() - 28.)
            .max(40.)
            .min(if compact { 78. } else { 104. })
            .min(footer_rect.width());
        let mut footer = section(
            ui,
            "plugin-board-footer",
            footer_rect.with_min_x(footer_rect.right() - switch_width),
            Layout::right_to_left(Align::Center),
        );
        let switch = t.text(if view.details_open {
            Key::PluginBoardMapShort
        } else {
            Key::PluginBoardRelationsShort
        });
        if footer
            .add_enabled(
                view.details_open || model.selected.is_some() || model.selected_edge.is_some(),
                Button::new(switch).truncate().min_size(vec2(
                    64_f32.min(switch_width),
                    footer_rect.height().min(24.),
                )),
            )
            .clicked()
        {
            view.details_open = !view.details_open;
            ui.ctx().request_repaint();
        }
        let mut symbols = section(
            ui,
            "plugin-board-legend",
            footer_rect
                .with_max_x((footer_rect.right() - switch_width - 8.).max(footer_rect.left())),
            Layout::left_to_right(Align::Center),
        );
        symbols.spacing_mut().item_spacing = vec2(5., 3.);
        legend(&mut symbols, t, palette, compact);
        actions.extend(
            board_actions
                .into_iter()
                .map(|action| Action::PluginBoard(root, action)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scope_restores_overview_camera_and_never_uses_wrong_geometry() {
        use msstudio_projects::plugin_graph::{GraphBoard, GraphNode, NodeStatus, layout};
        use std::sync::Arc;
        let graph = DependencyGraph {
            nodes: ["Alpha", "Beta"]
                .into_iter()
                .map(|name| GraphNode {
                    name: name.into(),
                    version: None,
                    status: NodeStatus::Present,
                    aliases: Vec::new(),
                    jar: None,
                    platforms: Vec::new(),
                    candidates: Vec::new(),
                    bootstrapper: false,
                })
                .collect(),
            relations: Vec::new(),
            displayed: Vec::new(),
            complete: true,
            runtime_known: true,
            paper_loader: false,
            legacy_paper: false,
        };
        let board = Arc::new(GraphBoard {
            signature: GraphSignature([1; 32]),
            graph,
            layout: layout::layout(2, &[], || false),
            cache_hit: false,
        });
        let mut model = PluginBoardModel {
            root_name: String::new(),
            board: Some(board),
            issues: None,
            updating: false,
            failure: None,
            selected: Some(0),
            selected_edge: None,
            focused: None,
            focus_pending: false,
            overview_mode: OverviewMode::All,
            overview: None,
            chain_active: false,
        };
        let mut view = View::default();
        view.set_graph(&model);
        assert!(scene(&model).is_some());
        view.camera.zoom = 1.7;
        model.chain_active = true;
        view.set_graph(&model);
        assert_eq!(view.camera.zoom, 1.);
        assert!(scene(&model).is_none());
        let board = model.board.as_ref().unwrap();
        model.focused = Some(board.dependency_chain(0, || false).map(Arc::new));
        assert_eq!(scene(&model).unwrap().layout.cards.len(), 1);
        view.suspend();
        view.set_graph(&model);
        assert_eq!(view.scope, Some(ViewScope::Chain(0)));
        model.selected = Some(1);
        model.focused = None;
        view.set_graph(&model);
        assert!(scene(&model).is_none());
        assert_eq!(view.scope, Some(ViewScope::Chain(1)));
        model.chain_active = false;
        view.set_graph(&model);
        assert_eq!(view.camera.zoom, 1.7);
        assert!(scene(&model).is_some());
        model.overview_mode = OverviewMode::Required;
        view.set_graph(&model);
        assert_eq!(view.camera.zoom, 1.);
        assert!(scene(&model).is_none());
        let board = model.board.as_ref().unwrap();
        model.overview = Some(
            board
                .overview(OverviewMode::Required, || false)
                .map(Arc::new),
        );
        assert_eq!(scene(&model).unwrap().layout.cards.len(), 0);
        let t = Localization::russian();
        assert_eq!(status_text(&model, scene(&model), true, t), "0/2 · 0/0");
        assert!(status_text(&model, scene(&model), false, t).contains("Карточки: 0/2"));
        view.clear();
        assert!(view.signature.is_none());
    }

    #[test]
    fn board_regions_do_not_overlap_on_compact_or_full_editor() {
        for size in [
            vec2(400., 135.),
            vec2(980., 535.),
            vec2(290., 90.),
            vec2(141., 90.),
        ] {
            let outer = Rect::from_min_size(eframe::egui::Pos2::ZERO, size);
            for compact in [false, true] {
                for details in [false, true] {
                    let r = body_rects(outer, compact, details);
                    let regions = [
                        Some(r.scope),
                        Some(r.toolbar),
                        Some(r.status),
                        r.canvas,
                        r.inspector,
                    ]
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
