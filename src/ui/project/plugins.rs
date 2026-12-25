//! Представление панели плагинов поверх общей геометрии строк дерева.
use super::{
    IslandScrollArea, RowGeometry, Studio, bold_label, color, control_action, glyph,
    header_divider, interactive, layout_label, metrics, pos2, text, vec2,
};
use crate::{
    localization::Key,
    presentation::{Action, Icon, PanelId, PluginRow, PluginsModel},
};
use eframe::egui::{
    Align, Align2, Id, IdSalt, Layout, Rect, ScrollArea, Stroke, Ui, UiBuilder, scroll_area::State,
};
use std::sync::Arc;

#[derive(Clone, PartialEq)]
struct MeasureRow {
    label: Arc<str>,
    version: Option<Arc<str>>,
    depth: usize,
    bold: bool,
}

#[derive(Clone)]
struct WidthCache {
    rows: Arc<[MeasureRow]>,
    scale: u32,
    epoch: u64,
    width: f32,
}

fn measure_row(row: &PluginRow) -> Option<MeasureRow> {
    match row {
        PluginRow::Tree { row, version } => Some(MeasureRow {
            label: row.label.clone(),
            version: version.clone(),
            depth: row.depth,
            bold: bold_label(row),
        }),
        PluginRow::Name(name) => Some(MeasureRow {
            label: name.clone(),
            version: None,
            depth: 0,
            bold: false,
        }),
        PluginRow::Separator => None,
    }
}

pub(in crate::ui) fn release_width(context: &eframe::egui::Context, epoch: u64, visible: bool) {
    let id = Id::unique("plugins-tree-width");
    context.data_mut(|data| {
        if !visible
            || data
                .get_temp::<WidthCache>(id)
                .is_some_and(|cache| cache.epoch != epoch)
        {
            data.remove::<WidthCache>(id);
        }
    });
}

fn content_width(studio: &Studio, ui: &Ui, panel: &PluginsModel) -> f32 {
    let id = Id::unique("plugins-tree-width");
    let scale = ui.pixels_per_point().to_bits();
    if let Some(cache) = ui.ctx().data(|data| data.get_temp::<WidthCache>(id))
        && cache.epoch == panel.epoch
        && cache.scale == scale
        && panel
            .rows
            .iter()
            .filter_map(measure_row)
            .eq(cache.rows.iter().cloned())
    {
        return cache.width;
    }
    let rows: Arc<[MeasureRow]> = panel.rows.iter().filter_map(measure_row).collect();
    let width = rows
        .iter()
        .map(|row| {
            let label = layout_label(
                ui.painter(),
                &row.label,
                row.bold,
                color(studio.palette.primary),
            );
            let suffix = row.version.as_ref().map_or(0., |version| {
                layout_label(
                    ui.painter(),
                    &format!(" ({version})"),
                    false,
                    color(studio.palette.muted),
                )
                .size()
                .x
            });
            RowGeometry::width(row.depth, label.size().x + suffix)
        })
        .fold(0., f32::max);
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            id,
            WidthCache {
                rows,
                scale,
                epoch: panel.epoch,
                width,
            },
        )
    });
    width
}

impl Studio {
    pub(crate) fn plugins_panel(
        &self,
        ui: &mut Ui,
        rect: Rect,
        panel: &PluginsModel,
        actions: &mut Vec<Action>,
    ) {
        let header = rect.with_max_y(rect.top() + metrics::PANE_HEADER_HEIGHT);
        let title = self.localization.text(Key::PluginsTitle);
        text(
            &ui.painter().with_clip_rect(header),
            header.left_center() + vec2(metrics::PROJECT_HEADER_LABEL_INSET, 0.),
            Align2::LEFT_CENTER,
            title,
            metrics::BODY_SIZE,
            self.palette.primary,
        );
        let size = metrics::PROJECT_HEADER_BUTTON_SIZE;
        let hide = Rect::from_center_size(
            header.right_center() - vec2(metrics::PROJECT_HEADER_TOOLBAR_INSET + size / 2., 0.),
            vec2(size, size),
        );
        let refresh = hide.translate(vec2(-size, 0.));
        let heading = interactive(
            ui,
            "plugins-header",
            header.with_max_x(refresh.left()),
            title,
        );
        if heading.double_clicked() {
            actions.push(Action::TogglePanelMaximized(PanelId::Plugins));
        } else if heading.clicked() {
            actions.push(Action::FocusPanel(PanelId::Plugins));
        }
        actions.extend(control_action(
            ui,
            "hide-plugins",
            hide,
            panel.hide,
            self.localization,
            self.palette,
            metrics::TREE_ICON_SIZE,
        ));
        if let Some(control) = panel.refresh {
            actions.extend(control_action(
                ui,
                "refresh-plugins",
                refresh,
                control,
                self.localization,
                self.palette,
                metrics::TREE_ICON_SIZE,
            ));
        }
        header_divider(ui, header.intersect(rect), self.palette);
        let mut body = rect.with_min_y(header.bottom());
        if panel.incomplete {
            let notice = body.with_max_y(body.top() + metrics::TREE_ROW_HEIGHT);
            text(
                &ui.painter().with_clip_rect(notice),
                notice.left_center() + vec2(8., 0.),
                Align2::LEFT_CENTER,
                self.localization.text(Key::PluginsIncomplete),
                metrics::SMALL_SIZE,
                self.palette.muted,
            );
            body.min.y = notice.bottom();
        }
        if panel.rows.is_empty() {
            text(
                &ui.painter().with_clip_rect(body),
                body.center(),
                Align2::CENTER_CENTER,
                self.localization.text(Key::PluginsEmpty),
                metrics::BODY_SIZE,
                self.palette.muted,
            );
            return;
        }

        let enabled = ui.is_enabled();
        let scope = Id::unique(("plugins-tree", panel.epoch, panel.root));
        let normal_id = scope.with(IdSalt::new("tree-viewport"));
        let mut child = ui.new_child(
            UiBuilder::new()
                .scope_id(if enabled { scope } else { scope.with("frozen") })
                .max_rect(body)
                .layout(Layout::top_down(Align::Min)),
        );
        child.set_clip_rect(ui.clip_rect().intersect(body));
        let mut scroll = ScrollArea::both()
            .id_salt("tree-viewport")
            .auto_shrink([false, false]);
        if !enabled && let Some(state) = State::load(ui.ctx(), normal_id) {
            scroll = scroll.scroll_offset(state.clamped_offset());
        }
        let width = content_width(self, ui, panel);
        let padding = metrics::TREE_VERTICAL_INSET;
        let row_height = metrics::TREE_ROW_HEIGHT;
        let separator_height = metrics::PLUGINS_GROUP_SEPARATOR_HEIGHT;
        let height = |row: &PluginRow| {
            if matches!(row, PluginRow::Separator) {
                separator_height
            } else {
                row_height
            }
        };
        let bottom_inset = crate::ui::scroll::tree_bottom_inset(body.height(), row_height);
        let total = padding + bottom_inset + panel.rows.iter().map(height).sum::<f32>();
        let selection = panel.rows.iter().find_map(|r| match r {
            PluginRow::Tree { row, .. } if row.selected => Some(row.id),
            _ => None,
        });
        let reveal = enabled
            && ui.ctx().data_mut(|data| {
                let id = scope.with("selection");
                let previous = data
                    .get_temp::<Option<crate::workspace::TreeId>>(id)
                    .flatten();
                data.insert_temp(id, selection);
                selection.is_some() && selection != previous
            });
        scroll.show_island_viewport(&mut child, |ui, viewport| {
            let origin = ui.max_rect().top();
            ui.set_min_width(width);
            ui.set_height(total);
            let visible_top = viewport.min.y.min((total - viewport.height()).max(0.));
            let visible_bottom = visible_top + viewport.height();
            let mut y = padding;
            for entry in &panel.rows {
                let h = height(entry);
                let top = origin + y;
                let row_rect = ui.max_rect().with_min_y(top).with_max_y(top + h);
                if reveal && matches!(entry, PluginRow::Tree {row, ..} if Some(row.id) == selection)
                {
                    let clearance = if width > body.width() + 0.5 {
                        f32::from(metrics::PANEL_BOTTOM_INSET).min(bottom_inset)
                    } else {
                        0.
                    };
                    ui.scroll_to_rect(
                        row_rect
                            .with_min_x(ui.clip_rect().left())
                            .with_max_x(ui.clip_rect().right())
                            .with_max_y(row_rect.bottom() + clearance),
                        None,
                    );
                }
                if y + h >= visible_top && y <= visible_bottom {
                    match entry {
                        PluginRow::Separator => {
                            // Короткий внутренний разделитель групп, не граница заголовка.
                            let left = body.left() + metrics::TREE_HORIZONTAL_INSET;
                            let right = body.right() - metrics::TREE_HORIZONTAL_INSET;
                            if right > left {
                                ui.painter().line_segment(
                                    [pos2(left, top + h / 2.), pos2(right, top + h / 2.)],
                                    Stroke::new(1., color(self.palette.outline)),
                                );
                            }
                        }
                        PluginRow::Tree { row, version } => {
                            let mut row_ui = ui.new_child(
                                UiBuilder::new()
                                    .scope_id(scope.with(row.id))
                                    .max_rect(row_rect)
                                    .layout(Layout::top_down(Align::Min)),
                            );
                            row_ui.set_clip_rect(ui.clip_rect().intersect(body));
                            self.tree_row(
                                &mut row_ui,
                                body,
                                row,
                                panel.active,
                                (version.as_deref(), false),
                                actions,
                            );
                        }
                        PluginRow::Name(name) => {
                            let geometry = RowGeometry::new(row_rect, body, 0, false, 0.);
                            glyph(
                                ui.painter(),
                                Icon::Plugin,
                                geometry.icon.center(),
                                metrics::TREE_ICON_SIZE,
                                self.palette.muted,
                            );
                            text(
                                ui.painter(),
                                geometry.label,
                                Align2::LEFT_CENTER,
                                name,
                                metrics::BODY_SIZE,
                                self.palette.primary,
                            );
                        }
                    }
                }
                y += h;
            }
        });
    }
}
