use eframe::egui::{Align, Align2, Layout, Rect, ScrollArea, Sense, Ui, pos2, vec2};

use crate::{
    presentation::{Action, FileKind, ProjectModel, ProjectRow, TreeItem},
    theme::{Palette, metrics},
};

use super::{
    Studio,
    icons::{Icon, glyph},
    widgets::{color, control_action, interactive, section, text, text_width},
};

impl Studio {
    pub(super) fn project_panel(
        &self,
        ui: &mut Ui,
        rect: Rect,
        panel: &ProjectModel,
        actions: &mut Vec<Action>,
    ) {
        let header = rect.with_max_y(rect.top() + metrics::PANE_HEADER_HEIGHT);
        let painter = ui.painter().with_clip_rect(header);
        let title = self.localization.text(panel.title);
        text(
            &painter,
            header.left_center() + vec2(12., 0.),
            Align2::LEFT_CENTER,
            title,
            metrics::BODY_SIZE,
            self.palette.primary,
        );
        let title_width = text_width(&painter, title, metrics::BODY_SIZE);
        glyph(
            &painter,
            Icon::ChevronDown,
            header.left_center() + vec2(26. + title_width, 0.),
            14.,
            self.palette.secondary,
        );
        let hide = Rect::from_center_size(
            header.right_center() - vec2(19., 0.),
            vec2(metrics::TOOLBAR_BUTTON_SIZE, metrics::TOOLBAR_BUTTON_SIZE),
        );
        actions.extend(control_action(
            ui,
            "hide-project",
            hide,
            panel.hide,
            self.localization,
            self.palette,
            18.,
        ));
        let body = Rect::from_min_max(
            pos2(rect.left() + 5., header.bottom() + 4.),
            pos2(rect.right() - 5., rect.bottom() - 4.),
        );
        let mut child = section(ui, "project-tree", body, Layout::top_down(Align::Min));
        ScrollArea::both()
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                for row in &panel.rows {
                    if let Some(action) = self.tree_row(ui, row) {
                        actions.push(action);
                    }
                }
            });
    }

    fn tree_row(&self, ui: &mut Ui, model: &ProjectRow) -> Option<Action> {
        let indent = 5. + model.depth as f32 * 13.;
        let label = model.label;
        let width = ui
            .available_width()
            .max(indent + 47. + text_width(ui.painter(), label, metrics::BODY_SIZE));
        let (row, _) =
            ui.allocate_exact_size(vec2(width, metrics::TREE_ROW_HEIGHT), Sense::hover());
        let response = interactive(ui, ("tree-row", model.action), row, label);
        if model.selected || response.hovered() {
            ui.painter().rect_filled(
                row,
                metrics::CONTROL_RADIUS,
                color(if model.selected {
                    self.palette.selection
                } else {
                    self.palette.hover
                }),
            );
        }
        let origin = row.left_center() + vec2(indent, 0.);
        let painter = ui.painter();
        match model.item {
            TreeItem::Folder { expanded } => {
                glyph(
                    painter,
                    if expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    origin + vec2(6.5, 0.),
                    13.,
                    self.palette.muted,
                );
                glyph(
                    painter,
                    Icon::Folder,
                    origin + vec2(27., 0.),
                    17.,
                    self.palette.icon,
                );
            }
            TreeItem::File(kind) => file_icon(painter, kind, origin + vec2(27., 0.), self.palette),
        }
        text(
            painter,
            origin + vec2(41., 0.),
            Align2::LEFT_CENTER,
            label,
            metrics::BODY_SIZE,
            self.palette.primary,
        );
        response.clicked().then_some(model.action)
    }
}

pub(super) fn file_icon(
    painter: &eframe::egui::Painter,
    kind: FileKind,
    position: eframe::egui::Pos2,
    palette: &Palette,
) {
    let (icon, rgb) = match kind {
        FileKind::Source => (Icon::File, palette.language),
        FileKind::Configuration => (Icon::File, palette.warning),
        FileKind::BuildScript => (Icon::Package, palette.success),
        FileKind::Text => (Icon::File, palette.muted),
    };
    glyph(painter, icon, position, 16., rgb);
}
