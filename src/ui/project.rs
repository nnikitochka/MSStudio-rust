use eframe::egui::{
    Align, Align2, FontFamily, FontId, Id, Layout, Pos2, Rect, ScrollArea, Sense, Ui, pos2, vec2,
};

use crate::{
    presentation::{Action, FileKind, ProjectModel, ProjectRow, TreeItem},
    theme::{Palette, metrics},
    workspace::TreeId,
};

use super::{
    Studio,
    icons::{Icon, glyph},
    widgets::{color, control_action, interactive, section, text},
};

mod glyphs;

/// Геометрия одной строки IDEA при обычной плотности. Модель передаёт только
/// глубину: видимый верхний узел соответствует глубине 1 в скрытом корне JTree.
struct RowGeometry {
    selection: Rect,
    disclosure: Rect,
    icon: Rect,
    label: Pos2,
}

impl RowGeometry {
    fn new(row: Rect, viewport: Rect, depth: usize, folder: bool, label_width: f32) -> Self {
        let control_left =
            row.left() + metrics::TREE_HORIZONTAL_INSET + depth as f32 * metrics::TREE_INDENT;
        let renderer_left = control_left + metrics::TREE_INDENT;
        let icon_left = renderer_left + metrics::TREE_RENDERER_PADDING;
        let middle = row.center().y;
        let label_left = icon_left
            + metrics::TREE_ICON_SIZE
            + metrics::TREE_ICON_TEXT_GAP
            + metrics::TREE_RENDERER_TEXT_BORDER;
        // DefaultTreeUI удерживает выделение относительно видимой области при
        // горизонтальном скролле, но позволяет ему покрывать длинное имя.
        let selection_left = (viewport.left() + metrics::TREE_HORIZONTAL_INSET).min(if folder {
            control_left
        } else {
            renderer_left
        });
        let renderer_right = label_left
            + label_width
            + metrics::TREE_RENDERER_PADDING
            + metrics::TREE_RENDERER_TEXT_BORDER;
        let selection_right = (viewport.right() - metrics::TREE_HORIZONTAL_INSET)
            .max(renderer_right + metrics::TREE_SELECTION_TEXT_OVERHANG);
        Self {
            selection: Rect::from_min_max(
                pos2(selection_left, row.top()),
                pos2(selection_right, row.bottom()),
            ),
            disclosure: Rect::from_min_size(
                pos2(control_left, row.top()),
                vec2(metrics::TREE_ICON_SIZE, row.height()),
            ),
            icon: Rect::from_min_size(
                pos2(icon_left, middle - metrics::TREE_ICON_SIZE / 2.),
                vec2(metrics::TREE_ICON_SIZE, metrics::TREE_ICON_SIZE),
            ),
            label: pos2(label_left, middle),
        }
    }

    fn width(depth: usize, text_width: f32) -> f32 {
        // SimpleColoredComponent: внутренний padding 2 и граница 1 с обеих сторон.
        metrics::TREE_HORIZONTAL_INSET * 2.
            + (depth as f32 + 1.) * metrics::TREE_INDENT
            + metrics::TREE_RENDERER_PADDING * 2.
            + metrics::TREE_ICON_SIZE
            + metrics::TREE_ICON_TEXT_GAP
            + metrics::TREE_RENDERER_TEXT_BORDER * 2.
            + text_width
    }
}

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
            header.left_center() + vec2(metrics::PROJECT_HEADER_LABEL_INSET, 0.),
            Align2::LEFT_CENTER,
            title,
            metrics::BODY_SIZE,
            self.palette.primary,
        );
        let hide = Rect::from_center_size(
            header.right_center()
                - vec2(
                    metrics::PROJECT_HEADER_TOOLBAR_INSET
                        + metrics::PROJECT_HEADER_BUTTON_SIZE / 2.,
                    0.,
                ),
            vec2(
                metrics::PROJECT_HEADER_BUTTON_SIZE,
                metrics::PROJECT_HEADER_BUTTON_SIZE,
            ),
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
            metrics::TREE_ICON_SIZE,
        ));
        // Insets относятся к самому дереву, а не к острову или viewport.
        let body = rect.with_min_y(header.bottom());
        // Состояние прокрутки принадлежит UI. Сравнение только с последней отрисованной
        // строкой позволяет прокрутить к новому выделению, не мешая обычному скроллу.
        let selection = panel.rows.iter().find(|row| row.selected).map(|row| row.id);
        let scroll_to = ui.ctx().data_mut(|data| {
            let id = Id::unique(("project-last-rendered-selection", panel.epoch, panel.root));
            let previous = data.get_temp::<Option<TreeId>>(id).flatten();
            data.insert_temp(id, selection);
            if !panel.restore_scroll && previous != selection {
                selection
            } else {
                None
            }
        });
        let mut child = section(
            ui,
            ("project-tree", panel.epoch, panel.root),
            body,
            Layout::top_down(Align::Min),
        );
        let mut scroll = ScrollArea::both().auto_shrink([false, false]);
        if panel.restore_scroll
            && let Some([x, y]) = panel.scroll
        {
            scroll = scroll.scroll_offset(vec2(x as f32, y as f32));
        }
        let output = scroll.show_viewport(&mut child, |ui, viewport| {
            let height = metrics::TREE_ROW_HEIGHT;
            let padding = metrics::TREE_VERTICAL_INSET;
            let origin = ui.max_rect().top();
            ui.set_height(panel.rows.len() as f32 * height + padding * 2.);
            // При навигации с клавиатуры новый выбор может быть за пределами
            // видимой области; прокручиваем к нему без построения всех строк.
            if let Some(selected) = scroll_to
                && let Some(index) = panel.rows.iter().position(|row| row.id == selected)
            {
                let top = origin + padding + index as f32 * height;
                let clip = ui.clip_rect();
                ui.scroll_to_rect(
                    Rect::from_min_size(pos2(clip.left(), top), vec2(clip.width(), height)),
                    None,
                );
            }
            let first = ((viewport.min.y - padding).max(0.) / height).floor() as usize;
            let end = (((viewport.max.y - padding).max(0.) / height).ceil() as usize + 1)
                .min(panel.rows.len());
            let first = first.min(end);
            let top = origin + padding + first as f32 * height;
            let rect = ui
                .max_rect()
                .with_min_y(top)
                .with_max_y(origin + padding + end as f32 * height);
            ui.scope_builder(eframe::egui::UiBuilder::new().max_rect(rect), |ui| {
                for row in &panel.rows[first..end] {
                    self.tree_row(ui, body, row, panel.active, actions);
                }
            });
        });
        let offset = super::scroll_offset(output.state.clamped_offset());
        if panel.epoch != 0 && (panel.restore_scroll || panel.scroll != Some(offset)) {
            actions.push(Action::SetTreeScroll(panel.root, offset[0], offset[1]));
        }
    }

    fn tree_row(
        &self,
        ui: &mut Ui,
        viewport: Rect,
        model: &ProjectRow,
        active: bool,
        actions: &mut Vec<Action>,
    ) {
        let label = model.label.as_ref();
        // По IDEA модуль и Gradle source set выделяются жирным, остальные строки обычные.
        let family = if matches!(model.item, TreeItem::Folder { kind, .. } if kind.emphasized()) {
            FontFamily::Name("inter-reference-bold".into())
        } else {
            FontFamily::Proportional
        };
        let galley = ui.painter().layout_no_wrap(
            label.to_owned(),
            FontId::new(metrics::BODY_SIZE, family),
            color(self.palette.primary),
        );
        let label_width = galley.size().x;
        let width = ui
            .available_width()
            .max(RowGeometry::width(model.depth, label_width));
        let (row, _) =
            ui.allocate_exact_size(vec2(width, metrics::TREE_ROW_HEIGHT), Sense::hover());
        let geometry = RowGeometry::new(
            row,
            viewport,
            model.depth,
            model.disclosure_action.is_some(),
            label_width,
        );
        let disclosure = model.disclosure_action.map(|action| {
            let rect = geometry.disclosure;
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
                geometry.selection,
                metrics::TREE_SELECTION_RADIUS,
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
        if let TreeItem::Folder { expanded, .. } = model.item
            && model.disclosure_action.is_some()
        {
            glyphs::disclosure(
                painter,
                geometry.disclosure.center(),
                expanded,
                self.palette,
            );
        }
        glyphs::tree_icon(painter, model.item, geometry.icon, self.palette);
        painter.galley(
            geometry.label - vec2(0., galley.size().y / 2.),
            galley,
            color(self.palette.primary),
        );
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
        #[cfg(test)]
        FileKind::KotlinClass => (Icon::File, palette.language),
        FileKind::Yaml | FileKind::Properties | FileKind::Configuration => {
            (Icon::File, palette.warning)
        }
        #[cfg(test)]
        FileKind::BuildScript => (Icon::Package, palette.success),
        FileKind::Markdown | FileKind::Text => (Icon::File, palette.muted),
        FileKind::Image => (Icon::Image, palette.muted),
        FileKind::Other => (Icon::Package, palette.muted),
    };
    glyph(painter, icon, position, 16., rgb);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_tree_geometry_matches_reference_at_each_depth() {
        let row = Rect::from_min_size(pos2(0., 4.), vec2(340., metrics::TREE_ROW_HEIGHT));
        for depth in 0..6 {
            let geometry = RowGeometry::new(row, row, depth, true, 100.);
            let step = depth as f32 * 19.;
            assert_eq!(
                geometry.selection,
                Rect::from_min_max(pos2(12., 4.), pos2(328., 28.))
            );
            assert_eq!(geometry.disclosure.left(), 12. + step);
            assert_eq!(geometry.disclosure.center(), pos2(20. + step, 16.));
            assert_eq!(
                geometry.icon,
                Rect::from_min_size(pos2(33. + step, 8.), vec2(16., 16.))
            );
            assert_eq!(geometry.label, pos2(52. + step, 16.));
            assert!(geometry.disclosure.right() < geometry.icon.left());
            let text_width = 100.;
            let minimum = RowGeometry::width(depth, text_width);
            assert_eq!(minimum, geometry.label.x + text_width + 3. + 12.);
        }
    }

    #[test]
    fn row_content_does_not_change_with_selection_or_scroll_translation() {
        let row = Rect::from_min_size(pos2(0., 0.), vec2(280., metrics::TREE_ROW_HEIGHT));
        let offset = vec2(-25., -12.);
        let original = RowGeometry::new(row, row, 3, true, 100.);
        let moved = RowGeometry::new(row.translate(offset), row, 3, true, 100.);
        // X выделения привязан к viewport, Y и содержимое — к самой строке.
        assert_eq!(
            moved.selection,
            original.selection.translate(vec2(0., offset.y))
        );
        assert_eq!(moved.disclosure, original.disclosure.translate(offset));
        assert_eq!(moved.icon, original.icon.translate(offset));
        assert_eq!(moved.label, original.label + offset);
    }

    #[test]
    fn long_label_highlight_reaches_renderer_and_preserves_leaf_alignment() {
        let row = Rect::from_min_size(pos2(0., 0.), vec2(280., metrics::TREE_ROW_HEIGHT));
        let folder = RowGeometry::new(row, row, 5, true, 170.);
        let file = RowGeometry::new(row, row, 5, false, 170.);
        assert_eq!(folder.icon, file.icon);
        assert_eq!(folder.label, file.label);
        assert_eq!(file.selection.right(), file.label.x + 170. + 3. + 4.);
        assert_eq!(file.selection.left(), 12.);
    }
}
