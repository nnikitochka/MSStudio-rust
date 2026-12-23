use eframe::egui::{Align2, Area, Id, Order, Rect, Sense, Ui, pos2, vec2};

use crate::{
    presentation::{Action, SwitcherEntry, SwitcherLabel, SwitcherModel},
    theme::metrics,
};

use super::{
    Studio,
    project::file_icon,
    widgets::{color, interactive, island, text},
};

impl Studio {
    pub(super) fn switcher_popup(
        &self,
        ui: &mut Ui,
        window: Rect,
        model: &SwitcherModel,
        actions: &mut Vec<Action>,
    ) {
        let palette = self.palette;
        let width = 488.;
        let rows = model.files.len().max(model.tools.len()) as f32;
        let height = 68. + rows * metrics::TREE_ROW_HEIGHT;
        let position = window.center() - vec2(width, height) * 0.5;
        let popup = Area::new(Id::unique("editor-switcher"))
            .fixed_pos(position)
            .order(Order::Foreground)
            .show(ui.ctx(), |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
                island(ui, rect, palette);
                ui.painter().rect_stroke(
                    rect,
                    metrics::ISLAND_RADIUS,
                    eframe::egui::Stroke::new(1., color(palette.outline)),
                    eframe::egui::StrokeKind::Inside,
                );
                text(
                    ui.painter(),
                    rect.left_top() + vec2(12., 13.),
                    Align2::LEFT_TOP,
                    self.localization.text(model.title),
                    15.,
                    palette.primary,
                );
                let tools = Rect::from_min_max(
                    rect.left_top() + vec2(8., 37.),
                    pos2(rect.left() + 170., rect.bottom() - 8.),
                );
                let files = Rect::from_min_max(
                    pos2(tools.right() + 8., tools.top()),
                    rect.right_bottom() - vec2(8., 8.),
                );
                for (column, title, entries) in [
                    (tools, model.tool_windows_title, model.tools.as_slice()),
                    (files, model.recent_files_title, model.files.as_slice()),
                ] {
                    text(
                        ui.painter(),
                        column.left_top() + vec2(6., 2.),
                        Align2::LEFT_TOP,
                        self.localization.text(title),
                        metrics::SMALL_SIZE,
                        palette.muted,
                    );
                    for (index, item) in entries.iter().enumerate() {
                        let row = Rect::from_min_size(
                            column.left_top()
                                + vec2(0., 25. + index as f32 * metrics::TREE_ROW_HEIGHT),
                            vec2(column.width(), metrics::TREE_ROW_HEIGHT),
                        );
                        self.switcher_row(ui, row, item, actions);
                    }
                }
            });
        if ui.input(|input| {
            input.pointer.any_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|position| !popup.response.rect.contains(position))
        }) {
            actions.push(Action::Escape);
        }
    }

    fn switcher_row(
        &self,
        ui: &mut Ui,
        rect: Rect,
        item: &SwitcherEntry,
        actions: &mut Vec<Action>,
    ) {
        let palette = self.palette;
        let (name, kind) = match &item.label {
            SwitcherLabel::Text(key) => (self.localization.text(*key), None),
            SwitcherLabel::File(name, kind) => (name.as_ref(), Some(*kind)),
        };
        let response = interactive(ui, ("switcher-entry", item.target), rect, name);
        if item.selected || response.hovered() {
            ui.painter().rect_filled(
                rect,
                metrics::CONTROL_RADIUS,
                color(if item.selected {
                    palette.selection
                } else {
                    palette.row_hover
                }),
            );
        }
        let offset = if let Some(kind) = kind {
            file_icon(
                ui.painter(),
                kind,
                rect.left_center() + vec2(13., 0.),
                palette,
            );
            26.
        } else {
            6.
        };
        text(
            ui.painter(),
            rect.left_center() + vec2(offset, 0.),
            Align2::LEFT_CENTER,
            name,
            metrics::BODY_SIZE,
            palette.primary,
        );
        if response.clicked() {
            actions.push(item.action);
        }
    }
}
