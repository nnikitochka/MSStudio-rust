//! Представление панели плагинов поверх общей геометрии строк дерева.
use super::{
    IslandScrollArea, RowGeometry, Studio, bold_label, color, control_action, drag, glyph,
    header_divider, interaction::TreeInteraction, interactive, layout_label, layout_version_suffix,
    metrics, paint_tree_label, pos2, text, vec2,
};
use crate::{
    localization::Key,
    presentation::{Action, Icon, PanelId, PluginRow, PluginsModel},
    workspace::TreePanel,
};
use eframe::egui::{
    Align, Align2, Id, IdSalt, Layout, Rect, ScrollArea, Sense, Stroke, Ui, UiBuilder,
    scroll_area::State,
};
use std::sync::Arc;

mod layout;
use layout::RowLayout;

#[derive(Clone, PartialEq)]
struct MeasureRow<T> {
    label: T,
    version: Option<T>,
    depth: usize,
    bold: bool,
}

impl MeasureRow<&Arc<str>> {
    fn owned(&self) -> MeasureRow<Arc<str>> {
        MeasureRow {
            label: self.label.clone(),
            version: self.version.cloned(),
            depth: self.depth,
            bold: self.bold,
        }
    }
}

impl MeasureRow<Arc<str>> {
    fn borrowed(&self) -> MeasureRow<&Arc<str>> {
        MeasureRow {
            label: &self.label,
            version: self.version.as_ref(),
            depth: self.depth,
            bold: self.bold,
        }
    }
}

#[derive(Clone)]
struct WidthCache {
    rows: Arc<[Option<MeasureRow<Arc<str>>>]>,
    layout: RowLayout,
    scale: u32,
    epoch: u64,
    width: f32,
}

fn measure_row(row: &PluginRow) -> Option<MeasureRow<&Arc<str>>> {
    match row {
        PluginRow::Tree { row, version } => Some(MeasureRow {
            label: &row.label,
            version: version.as_ref(),
            depth: row.depth,
            bold: bold_label(row),
        }),
        PluginRow::Name { name, version } => Some(MeasureRow {
            label: name,
            version: version.as_ref(),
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

fn content_layout(studio: &Studio, ui: &Ui, panel: &PluginsModel) -> (f32, RowLayout) {
    let id = Id::unique("plugins-tree-width");
    let scale = ui.pixels_per_point().to_bits();
    if let Some(cache) = ui.ctx().data(|data| data.get_temp::<WidthCache>(id))
        && cache.epoch == panel.epoch
        && cache.scale == scale
        && cache.rows.len() == panel.rows.len()
        && panel.rows.iter().map(measure_row).eq(cache
            .rows
            .iter()
            .map(|row| row.as_ref().map(MeasureRow::borrowed)))
    {
        return (cache.width, cache.layout);
    }
    let rows: Arc<[_]> = panel
        .rows
        .iter()
        .map(|row| measure_row(row).map(|key| key.owned()))
        .collect();
    let layout = RowLayout::new(
        rows.len(),
        rows.iter()
            .enumerate()
            .filter_map(|(i, row)| row.is_none().then_some(i))
            .collect(),
    );
    let width = rows
        .iter()
        .flatten()
        .map(|row| {
            let label = layout_label(
                ui.painter(),
                &row.label,
                row.bold,
                color(studio.palette.primary),
            );
            let suffix =
                layout_version_suffix(ui.painter(), row.version.as_deref(), studio.palette)
                    .map_or(0., |suffix| suffix.size().x);
            RowGeometry::width(row.depth, label.size().x + suffix)
        })
        .fold(0., f32::max);
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            id,
            WidthCache {
                rows,
                layout: layout.clone(),
                scale,
                epoch: panel.epoch,
                width,
            },
        )
    });
    (width, layout)
}

impl Studio {
    pub(crate) fn plugins_panel(
        &self,
        ui: &mut Ui,
        rect: Rect,
        panel: &PluginsModel,
        actions: &mut Vec<Action>,
    ) {
        #[cfg(test)]
        crate::ui::test_support::ui_lab::observe::region(ui, "workbench.plugins", rect);
        let header = rect.with_max_y(rect.top() + metrics::PANE_HEADER_HEIGHT);
        let title = self.localization.text(Key::PluginsTitle);
        let size = metrics::PROJECT_HEADER_BUTTON_SIZE;
        let hide = Rect::from_center_size(
            header.right_center() - vec2(metrics::PROJECT_HEADER_TOOLBAR_INSET + size / 2., 0.),
            vec2(size, size),
        );
        let status = super::header_notice(ui, header, hide, panel.notice, self);
        let dependencies = status.translate(vec2(-size, 0.));
        let title_rect = header.with_max_x(dependencies.left().max(header.left()));
        text(
            &ui.painter().with_clip_rect(title_rect),
            header.left_center() + vec2(metrics::PROJECT_HEADER_LABEL_INSET, 0.),
            Align2::LEFT_CENTER,
            title,
            metrics::BODY_SIZE,
            self.palette.primary,
        );
        if header.contains_rect(dependencies) {
            actions.extend(control_action(
                ui,
                "plugin-dependencies",
                dependencies,
                panel.dependencies,
                self.localization,
                self.palette,
                metrics::TREE_ICON_SIZE,
            ));
        }
        let heading = interactive(ui, "plugins-header", title_rect, title);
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
        header_divider(ui, header.intersect(rect), self.palette);
        let body = rect.with_min_y(header.bottom());
        if panel.rows.is_empty() {
            let painter = ui.painter().with_clip_rect(body);
            let galley = crate::ui::widgets::centered_galley(
                &painter,
                self.localization
                    .text(panel.notice.unwrap_or(Key::PluginsEmpty)),
                metrics::BODY_SIZE,
                self.palette.muted,
                (body.width() - 16.).max(1.),
            );
            painter.galley(
                body.center() - galley.rect.center().to_vec2(),
                galley,
                color(self.palette.muted),
            );
            if !panel.ready {
                drag::cancel(ui.ctx());
                return;
            }
        }

        let enabled = ui.is_enabled();
        let scope = Id::unique(("plugins-tree", panel.epoch, panel.root));
        let normal_id = scope.with(IdSalt::new("tree-viewport"));
        if enabled && panel.restore_scroll.is_some() {
            ui.ctx().data_mut(|data| data.remove::<State>(normal_id));
        }
        let mut child = ui.new_child(
            UiBuilder::new()
                .scope_id(if enabled { scope } else { scope.with("frozen") })
                .max_rect(body)
                .layout(Layout::top_down(Align::Min)),
        );
        child.set_clip_rect(ui.clip_rect().intersect(body));
        let mut scroll = ScrollArea::both()
            .id_salt("tree-viewport")
            .auto_shrink([false, false])
            .min_scrolled_height(body.height().clamp(0., 64.));
        let (width, layout) = content_layout(self, ui, panel);
        let row_height = metrics::TREE_ROW_HEIGHT;
        let bottom_inset = crate::ui::scroll::tree_bottom_inset(body.height(), row_height);
        let content_end = if panel.rows.is_empty() {
            0.
        } else {
            layout.edge(panel.rows.len())
        };
        let total = content_end + bottom_inset;
        let saved_offset = || panel.scroll.map(|[x, y]| vec2(x as f32, y as f32));
        let offset = if panel.restore_scroll.is_some() {
            saved_offset()
        } else if !enabled {
            State::load(ui.ctx(), normal_id)
                .map(|state| state.clamped_offset())
                .or_else(saved_offset)
        } else {
            None
        };
        if let Some(mut offset) = offset {
            offset.y = offset.y.min((total - body.height()).max(0.));
            scroll = scroll.scroll_offset(offset);
        } else if enabled {
            let delta = drag::scroll_delta(ui.ctx(), body);
            if delta != 0.
                && let Some(previous) = State::load(ui.ctx(), normal_id)
            {
                scroll =
                    scroll.vertical_scroll_offset((previous.clamped_offset().y + delta).max(0.));
            }
        }
        let selected = panel
            .rows
            .iter()
            .enumerate()
            .find_map(|(index, entry)| match entry {
                PluginRow::Tree { row, .. } if row.lead => Some((index, row.id)),
                _ => None,
            });
        let selection = selected.map(|(_, id)| id);
        let reveal = enabled
            && ui.ctx().data_mut(|data| {
                let id = scope.with("selection");
                let previous = data
                    .get_temp::<Option<crate::workspace::TreeId>>(id)
                    .flatten();
                data.insert_temp(id, selection);
                panel.restore_scroll.is_none() && selection.is_some() && selection != previous
            });
        let mut interaction = TreeInteraction::new(
            TreePanel::Plugins,
            panel.root,
            panel.root_revision,
            panel.epoch,
            panel.folder.map(Some),
        );
        let output = scroll.show_island_viewport(&mut child, |ui, viewport| {
            let origin = ui.max_rect().top();
            ui.set_min_width(width);
            ui.set_height(total);
            let visible_top = viewport.min.y.min((total - viewport.height()).max(0.));
            let visible_bottom = visible_top + viewport.height();
            let canvas = ui.max_rect();
            let bounds = |index: usize| {
                canvas
                    .with_min_y(origin + layout.edge(index))
                    .with_max_y(origin + layout.edge(index + 1))
            };
            if reveal && let Some((index, _)) = selected {
                let row_rect = bounds(index);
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
            for index in layout.visible(visible_top, visible_bottom) {
                let entry = &panel.rows[index];
                let row_rect = bounds(index);
                match entry {
                    PluginRow::Separator => {
                        // egui ищет ближайшую кликабельную строку при отсутствии
                        // прямого попадания. Разделитель владеет только своим
                        // прямоугольником, не выбирает узел и не получает фокус.
                        ui.interact(
                            row_rect.intersect(ui.clip_rect()),
                            scope.with(("separator", index)),
                            Sense::CLICK,
                        );
                        // Короткий внутренний разделитель групп, не граница заголовка.
                        let left = body.left() + metrics::TREE_HORIZONTAL_INSET;
                        let right = body.right() - metrics::TREE_HORIZONTAL_INSET;
                        if right > left {
                            ui.painter().line_segment(
                                [
                                    pos2(left, row_rect.center().y),
                                    pos2(right, row_rect.center().y),
                                ],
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
                        let (_, bounds, owns_press) = self.tree_row(
                            &mut row_ui,
                            body,
                            row,
                            panel.active,
                            (version.as_deref(), interaction.scope()),
                            actions,
                        );
                        interaction.row(row, bounds.intersect(row_ui.clip_rect()), owns_press);
                    }
                    PluginRow::Name { name, version } => {
                        let response = ui.interact(
                            row_rect.intersect(ui.clip_rect()),
                            scope.with(("name-only", index)),
                            Sense::click(),
                        );
                        if (response.clicked() || response.secondary_clicked())
                            && let Some(root) = panel.root
                        {
                            actions.push(Action::ClearTreeSelection(
                                TreePanel::Plugins,
                                root,
                                panel.epoch,
                            ));
                        }
                        let label =
                            layout_label(ui.painter(), name, false, color(self.palette.primary));
                        let suffix =
                            layout_version_suffix(ui.painter(), version.as_deref(), self.palette);
                        let width =
                            label.size().x + suffix.as_ref().map_or(0., |suffix| suffix.size().x);
                        let geometry = RowGeometry::new(row_rect, body, 0, false, width);
                        glyph(
                            ui.painter(),
                            Icon::Plugin,
                            geometry.icon.center(),
                            metrics::TREE_ICON_SIZE,
                            self.palette.muted,
                        );
                        paint_tree_label(ui.painter(), geometry.label, label, suffix, self.palette);
                    }
                }
            }
        });
        interaction.finish(self, ui, body, &output, content_end, actions);
        let offset = crate::ui::scroll_offset(output.state.clamped_offset());
        if enabled
            && let Some(root) = panel.root
            && (panel.restore_scroll.is_some() || panel.scroll != Some(offset))
        {
            actions.insert(0, Action::SetPluginsScroll(root, offset[0], offset[1]));
        }
    }
}
