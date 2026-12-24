use eframe::egui::{
    Align, Align2, Area, Id, Layout, Order, Rect, ScrollArea, Sense, Ui, pos2, vec2,
};

use crate::{
    presentation::{Action, SwitchTarget, SwitcherEntry, SwitcherLabel, SwitcherModel},
    theme::metrics,
};

use super::{
    Studio,
    project::file_icon,
    scroll::{self, IslandScrollArea},
    widgets::{color, interactive, island, text},
};

const WIDTH: f32 = 488.;
const SAFE_AREA: f32 = 12.;
const HEADER: f32 = 37.;
const COLUMN_HEADER: f32 = 25.;
const INSET: f32 = 8.;
const TOOL_WIDTH: f32 = 162.;
const SCROLL_ROLE: &str = "switcher-column";

fn popup_rect(window: Rect, rows: usize) -> Rect {
    let width = WIDTH.min((window.width() - 2. * SAFE_AREA).max(0.));
    let height = (HEADER + COLUMN_HEADER + INSET + rows.max(1) as f32 * metrics::TREE_ROW_HEIGHT)
        .min((window.height() - 2. * SAFE_AREA).max(0.));
    Rect::from_center_size(window.center(), vec2(width, height))
}

fn columns(rect: Rect) -> [Rect; 2] {
    let width = TOOL_WIDTH.min((rect.width() - 3. * INSET).max(0.) * 0.35);
    let tools = Rect::from_min_max(
        rect.left_top() + vec2(INSET, HEADER),
        pos2(rect.left() + INSET + width, rect.bottom() - INSET),
    );
    let files = Rect::from_min_max(
        pos2(tools.right() + INSET, tools.top()),
        rect.right_bottom() - vec2(INSET, INSET),
    );
    [tools, files]
}

impl Studio {
    pub(super) fn switcher_popup(
        &self,
        ui: &mut Ui,
        window: Rect,
        model: &SwitcherModel,
        actions: &mut Vec<Action>,
    ) {
        let palette = self.palette;
        let bounds = popup_rect(window, model.files.len().max(model.tools.len()));
        let popup_id = Id::unique("editor-switcher");
        let selection_id = popup_id.with("selection-view");
        let wheel_id = popup_id.with("cancelled-wheel");
        let body_height = (bounds.height() - HEADER - COLUMN_HEADER - INSET).max(0.);
        let selection = [&model.files, &model.tools]
            .into_iter()
            .find_map(|entries| entries.iter().enumerate().find(|(_, entry)| entry.selected))
            .map(|(index, entry)| (entry.target, index, body_height));
        let popup = Area::new(popup_id)
            .fixed_pos(bounds.min)
            .default_size(bounds.size())
            // Геометрия уже ограничена окном. Сохранённый размер Area от
            // предыдущего кадра не должен смещать popup при resize.
            .constrain(false)
            .order(Order::Foreground)
            .show(ui.ctx(), |ui| {
                // Area использует отдельный невидимый sizing-pass при первом
                // показе. Не запоминаем раскрытие до настоящего viewport.
                let follow = !ui.is_sizing_pass()
                    && ui.ctx().data_mut(|data| {
                        let previous = data.get_temp::<(SwitchTarget, usize, f32)>(selection_id);
                        if let Some(selection) = selection {
                            data.insert_temp(selection_id, selection);
                        } else {
                            data.remove::<(SwitchTarget, usize, f32)>(selection_id);
                        }
                        previous != selection
                    });
                if !ui.is_sizing_pass() {
                    // Новая навигация отменяет остаток сглаживания прошлого
                    // вращения колеса, но следующий реальный wheel работает сразу.
                    let fresh_wheel = ui.input(|input| {
                        input
                            .events
                            .iter()
                            .any(|event| matches!(event, eframe::egui::Event::MouseWheel { .. }))
                    });
                    let cancelled = ui.ctx().data_mut(|data| {
                        let cancelled = follow
                            || (!fresh_wheel && data.get_temp::<bool>(wheel_id).unwrap_or(false));
                        data.insert_temp(wheel_id, cancelled);
                        cancelled
                    });
                    if cancelled {
                        ui.input_mut(|input| input.smooth_scroll_delta = eframe::egui::Vec2::ZERO);
                    }
                }
                let (rect, _) = ui.allocate_exact_size(bounds.size(), Sense::hover());
                ui.set_clip_rect(window.intersect(rect));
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
                let [tools, files] = columns(rect);
                for (column, owner, title, entries) in [
                    (
                        tools,
                        "tools",
                        model.tool_windows_title,
                        model.tools.as_slice(),
                    ),
                    (
                        files,
                        "files",
                        model.recent_files_title,
                        model.files.as_slice(),
                    ),
                ] {
                    text(
                        ui.painter(),
                        column.left_top() + vec2(6., 2.),
                        Align2::LEFT_TOP,
                        self.localization.text(title),
                        metrics::SMALL_SIZE,
                        palette.muted,
                    );
                    let rows =
                        column.with_min_y((column.top() + COLUMN_HEADER).min(column.bottom()));
                    self.switcher_column(ui, rows, owner, entries, follow, actions);
                }
                rect
            });
        if ui.input(|input| {
            input.pointer.any_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|position| !popup.inner.contains(position))
        }) {
            actions.push(Action::Escape);
        }
        if actions.iter().any(|action| {
            matches!(
                action,
                Action::Escape | Action::ConfirmSwitcher | Action::ChooseSwitcher(_)
            )
        }) {
            // Новое открытие должно раскрыть текущий пункт даже при том же target.
            ui.ctx().data_mut(|data| {
                data.remove::<(SwitchTarget, usize, f32)>(selection_id);
                data.remove::<bool>(wheel_id);
            });
        }
    }

    fn switcher_column(
        &self,
        ui: &mut Ui,
        bounds: Rect,
        owner: &'static str,
        entries: &[SwitcherEntry],
        follow: bool,
        actions: &mut Vec<Action>,
    ) {
        let area = ScrollArea::vertical()
            .animated(false)
            .auto_shrink([false, false])
            .max_height(bounds.height())
            .min_scrolled_height(0.);
        let (mut child, area) = scroll::section(
            ui,
            SCROLL_ROLE,
            owner,
            bounds,
            Layout::top_down(Align::Min),
            area,
            None,
        );
        let selected = follow
            .then(|| entries.iter().position(|entry| entry.selected))
            .flatten();
        area.show_island_rows(
            &mut child,
            metrics::TREE_ROW_HEIGHT,
            entries.len(),
            |ui, rows| {
                if let Some(index) = selected {
                    // Раскрываем строку после измерения требуемой высоты.
                    // При resize старый предел прокрутки уже недействителен.
                    let height = metrics::TREE_ROW_HEIGHT;
                    let top = ui.max_rect().top() + (index as f32 - rows.start as f32) * height;
                    let clip = ui.clip_rect();
                    ui.scroll_to_rect_animation(
                        Rect::from_min_size(pos2(clip.left(), top), vec2(clip.width(), height)),
                        None,
                        eframe::egui::style::ScrollAnimation::none(),
                    );
                }
                for item in &entries[rows] {
                    let (rect, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), metrics::TREE_ROW_HEIGHT),
                        Sense::hover(),
                    );
                    self.switcher_row(ui, rect, item, actions);
                }
            },
        );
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

#[cfg(test)]
mod tests;
