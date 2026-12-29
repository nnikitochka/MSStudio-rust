//! Независимая от модальных Ui прокрутка видимых панелей.
use std::{fmt::Debug, hash::Hash, ops::Range, sync::Arc};

use eframe::egui::{
    Color32, CornerRadius, Id, IdSalt, Layout, Rect, ScrollArea, Style, Ui, UiBuilder, Vec2,
    scroll_area::{ScrollAreaOutput, State},
};

use crate::theme::{ISLAND_DARK, metrics};

pub(super) mod hover;
pub(super) mod tabs;

/// ScrollArea берёт цвета из общего набора виджетов. Меняем их только на
/// время отрисовки его полосы, не затрагивая содержимое, соседние элементы и id.
fn with_bar_style<R>(ui: &mut Ui, reserved: f32, show: impl FnOnce(&mut Ui, Arc<Style>) -> R) -> R {
    let content_style = ui.style().clone();
    let style = ui.style_mut();
    let bar = &mut style.spacing.scroll;
    bar.floating = true;
    bar.floating_allocated_width = reserved;
    bar.foreground_color = false;
    bar.bar_width = metrics::SCROLLBAR_WIDTH;
    bar.floating_width = metrics::SCROLLBAR_WIDTH;
    bar.bar_outer_margin = metrics::SCROLLBAR_EDGE_INSET;
    bar.dormant_handle_opacity = 1.;
    bar.active_handle_opacity = 1.;
    bar.interact_handle_opacity = 1.;
    bar.dormant_background_opacity = 0.;
    bar.active_background_opacity = 0.;
    bar.interact_background_opacity = 1.;

    let palette = &ISLAND_DARK;
    let idle = palette.scroll_thumb;
    let hover = palette.scroll_thumb_hover;
    let rgba = |value: u32| {
        let [r, g, b, a] = value.to_be_bytes();
        Color32::from_rgba_unmultiplied(r, g, b, a)
    };
    style.visuals.extreme_bg_color = rgba(palette.scroll_track_hover);
    let widgets = &mut style.visuals.widgets;
    for (widget, fill) in [
        (&mut widgets.inactive, idle),
        (&mut widgets.hovered, hover),
        (&mut widgets.active, hover),
    ] {
        widget.bg_fill = rgba(fill);
        widget.corner_radius = CornerRadius::same(4);
    }

    let result = show(ui, content_style.clone());
    ui.set_style(content_style);
    result
}

/// Real scroll extent after the last editor row. Match IDEA's default
/// five visual line heights; retain at least one visible base row in a
/// particularly short docked viewport.
pub(super) fn editor_bottom_inset(viewport_height: f32) -> i8 {
    f32::from(metrics::EDITOR_BOTTOM_INSET)
        .min((viewport_height - metrics::EDITOR_LINE_HEIGHT).max(0.))
        .floor() as i8
}

/// IDEA Tree preferred size: border plus one additional row, bounded by
/// the viewport. This is empty extent, not an item or a drop target of its own.
pub(super) fn tree_bottom_inset(viewport_height: f32, row_height: f32) -> f32 {
    (metrics::TREE_VERTICAL_INSET + row_height).min((viewport_height - row_height).max(0.))
}

/// Generic data lists use a compact gap above the overlay scrollbar.
pub(super) fn panel_bottom_margin() -> eframe::egui::Margin {
    eframe::egui::Margin {
        bottom: metrics::PANEL_BOTTOM_INSET,
        ..eframe::egui::Margin::ZERO
    }
}

pub(super) trait IslandScrollArea {
    fn show_island<R>(
        self,
        ui: &mut Ui,
        contents: impl FnOnce(&mut Ui) -> R,
    ) -> ScrollAreaOutput<R>;

    /// Тот же бегунок/стиль, но неперекрываемая колонка бережёт место
    /// интерактивных элементов справа от содержимого (например, отмены).
    fn show_island_reserved<R>(
        self,
        ui: &mut Ui,
        width: f32,
        contents: impl FnOnce(&mut Ui) -> R,
    ) -> ScrollAreaOutput<R>;

    fn show_island_viewport<R>(
        self,
        ui: &mut Ui,
        contents: impl FnOnce(&mut Ui, Rect) -> R,
    ) -> ScrollAreaOutput<R>;

    fn show_island_rows<R>(
        self,
        ui: &mut Ui,
        height: f32,
        count: usize,
        contents: impl FnOnce(&mut Ui, Range<usize>) -> R,
    ) -> ScrollAreaOutput<R>;
}

impl IslandScrollArea for ScrollArea {
    fn show_island<R>(
        self,
        ui: &mut Ui,
        contents: impl FnOnce(&mut Ui) -> R,
    ) -> ScrollAreaOutput<R> {
        self.show_island_viewport(ui, |ui, _| contents(ui))
    }

    fn show_island_reserved<R>(
        self,
        ui: &mut Ui,
        width: f32,
        contents: impl FnOnce(&mut Ui) -> R,
    ) -> ScrollAreaOutput<R> {
        with_bar_style(ui, width, |ui, style| {
            self.show(ui, |ui| {
                ui.set_style(style);
                contents(ui)
            })
        })
    }

    fn show_island_viewport<R>(
        self,
        ui: &mut Ui,
        contents: impl FnOnce(&mut Ui, Rect) -> R,
    ) -> ScrollAreaOutput<R> {
        with_bar_style(ui, 0., |ui, style| {
            self.show_viewport(ui, |ui, viewport| {
                ui.set_style(style);
                contents(ui, viewport)
            })
        })
    }

    fn show_island_rows<R>(
        self,
        ui: &mut Ui,
        height: f32,
        count: usize,
        contents: impl FnOnce(&mut Ui, Range<usize>) -> R,
    ) -> ScrollAreaOutput<R> {
        with_bar_style(ui, 0., |ui, style| {
            self.show_rows(ui, height, count, |ui, rows| {
                ui.set_style(style);
                contents(ui, rows)
            })
        })
    }
}

fn scope(role: &'static str, owner: impl Hash + Debug) -> Id {
    Id::unique((role, owner))
}

fn viewport_id(scope: Id) -> Id {
    scope.with(IdSalt::new("viewport"))
}

pub(super) fn state_id(role: &'static str, owner: impl Hash + Debug) -> Id {
    viewport_id(scope(role, owner))
}

fn frozen_scope(role: &'static str) -> Id {
    Id::unique((role, "frozen-scroll"))
}

/// Модальный слой меняет иерархию Ui, но не координаты текущего viewport.
/// Для неактивного фона копируем лишь смещение, не скорость/анимацию; один
/// неинтерактивный viewport на роль панели не удерживает состояние вкладок.
pub(super) fn section(
    ui: &mut Ui,
    role: &'static str,
    owner: impl Hash + Debug,
    rect: Rect,
    layout: Layout,
    area: ScrollArea,
    fallback: Option<Vec2>,
) -> (Ui, ScrollArea) {
    let normal = scope(role, owner);
    let enabled = ui.is_enabled();
    let id = if enabled { normal } else { frozen_scope(role) };
    let mut child = ui.new_child(UiBuilder::new().scope_id(id).max_rect(rect).layout(layout));
    child.set_clip_rect(ui.clip_rect().intersect(rect));
    let mut area = area.id_salt("viewport");
    if !enabled {
        let offset = State::load(ui.ctx(), viewport_id(normal))
            .map(|state| state.clamped_offset())
            .or(fallback)
            .unwrap_or(Vec2::ZERO);
        area = area.scroll_offset(offset);
    }
    (child, area)
}

#[cfg(test)]
pub(super) fn frozen_state_id(role: &'static str) -> Id {
    viewport_id(frozen_scope(role))
}

#[cfg(test)]
mod tests;
