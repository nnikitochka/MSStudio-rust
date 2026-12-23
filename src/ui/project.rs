use eframe::egui::{Align, Align2, Id, Layout, Rect, ScrollArea, Sense, Ui, pos2, vec2};

use crate::{
    presentation::{Action, FileKind, ProjectModel, ProjectRow, TreeItem},
    theme::{Palette, metrics},
    workspace::TreeId,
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
        let hide = Rect::from_center_size(
            header.right_center() - vec2(19., 0.),
            vec2(metrics::TOOLBAR_BUTTON_SIZE, metrics::TOOLBAR_BUTTON_SIZE),
        );
        let heading = interactive(ui, "project-header", header.with_max_x(hide.left()), title);
        if heading.double_clicked() {
            actions.push(panel.maximize_action);
        } else if heading.clicked() {
            actions.push(panel.focus_action);
        }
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
        // Состояние прокрутки принадлежит UI. Сравнение только с последней отрисованной
        // строкой позволяет прокрутить к новому выделению, не мешая обычному скроллу.
        let selection = panel.rows.iter().find(|row| row.selected).map(|row| row.id);
        let scroll_to = ui.ctx().data_mut(|data| {
            let id = Id::unique("project-last-rendered-selection");
            let previous = data.get_temp::<Option<TreeId>>(id).flatten();
            data.insert_temp(id, selection);
            if previous != selection {
                selection
            } else {
                None
            }
        });
        let mut child = section(ui, "project-tree", body, Layout::top_down(Align::Min));
        ScrollArea::both()
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                for row in &panel.rows {
                    self.tree_row(ui, row, panel.active, scroll_to == Some(row.id), actions);
                }
            });
    }

    fn tree_row(
        &self,
        ui: &mut Ui,
        model: &ProjectRow,
        active: bool,
        scroll_to: bool,
        actions: &mut Vec<Action>,
    ) {
        let indent = 5. + model.depth as f32 * 13.;
        let label = model.label;
        let width = ui
            .available_width()
            .max(indent + 47. + text_width(ui.painter(), label, metrics::BODY_SIZE));
        let (row, _) =
            ui.allocate_exact_size(vec2(width, metrics::TREE_ROW_HEIGHT), Sense::hover());
        let origin = row.left_center() + vec2(indent, 0.);
        let disclosure = model.disclosure_action.map(|action| {
            let rect = Rect::from_center_size(origin + vec2(6.5, 0.), vec2(16.0, row.height()));
            (
                action,
                rect,
                interactive(
                    ui,
                    ("tree-disclosure", model.id),
                    rect,
                    self.localization.text(model.context.label),
                ),
            )
        });
        // Нажатие стрелки и нажатие строки — непересекающиеся области ввода.
        let select_rect = disclosure
            .as_ref()
            .map_or(row, |(_, rect, _)| row.with_min_x(rect.right()));
        let response = interactive(ui, ("tree-row", model.id), select_rect, label);
        let hovered =
            response.hovered() || disclosure.as_ref().is_some_and(|(_, _, r)| r.hovered());
        if model.selected || hovered {
            ui.painter().rect_filled(
                row,
                metrics::CONTROL_RADIUS,
                color(if model.selected {
                    if active {
                        self.palette.selection
                    } else {
                        self.palette.inactive_selection
                    }
                } else {
                    self.palette.row_hover
                }),
            );
        }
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
        if scroll_to {
            ui.scroll_to_rect(row, None);
        }

        if let Some((action, _, response)) = disclosure
            && response.clicked()
        {
            actions.push(action);
        } else if response.double_clicked() {
            actions.push(model.activate_action);
        } else if response.clicked() || response.secondary_clicked() {
            actions.push(model.select_action);
        }
        response.context_menu(|ui| {
            if ui
                .add_enabled(
                    model.context.enabled,
                    eframe::egui::Button::new(self.localization.text(model.context.label)),
                )
                .clicked()
            {
                actions.push(model.context.action);
                ui.close();
            }
        });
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
