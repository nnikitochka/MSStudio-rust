//! Независимая от модальных Ui прокрутка видимых панелей.
use std::{fmt::Debug, hash::Hash, ops::Range, sync::Arc};

use eframe::egui::{
    Color32, CornerRadius, Id, IdSalt, Layout, Rect, ScrollArea, Style, Ui, UiBuilder, Vec2,
    scroll_area::{ScrollAreaOutput, State},
};

use crate::theme::{ISLAND_DARK, metrics};

#[derive(Clone, Copy)]
enum BarKind {
    Pane,
    Tabs,
}

/// ScrollArea берёт цвета из общего набора виджетов. Меняем их только на
/// время отрисовки его полосы, не затрагивая содержимое, соседние элементы и id.
fn with_bar_style<R>(ui: &mut Ui, kind: BarKind, show: impl FnOnce(&mut Ui, Arc<Style>) -> R) -> R {
    let content_style = ui.style().clone();
    let tabs = matches!(kind, BarKind::Tabs);
    let style = ui.style_mut();
    let bar = &mut style.spacing.scroll;
    bar.floating = true;
    bar.floating_allocated_width = 0.;
    bar.foreground_color = false;
    bar.bar_width = if tabs {
        metrics::TAB_SCROLLBAR_HOVER_WIDTH
    } else {
        metrics::SCROLLBAR_WIDTH
    };
    bar.floating_width = if tabs {
        metrics::TAB_SCROLLBAR_IDLE_WIDTH
    } else {
        metrics::SCROLLBAR_WIDTH
    };
    bar.bar_outer_margin = if tabs {
        0.
    } else {
        metrics::SCROLLBAR_EDGE_INSET
    };
    bar.dormant_handle_opacity = if tabs { 0. } else { 1. };
    bar.active_handle_opacity = 1.;
    bar.interact_handle_opacity = 1.;
    bar.dormant_background_opacity = 0.;
    bar.active_background_opacity = 0.;
    bar.interact_background_opacity = if tabs { 0. } else { 1. };

    let palette = &ISLAND_DARK;
    let (idle, hover, radius) = if tabs {
        (palette.tab_scroll_thumb, palette.tab_scroll_thumb_hover, 3)
    } else {
        (palette.scroll_thumb, palette.scroll_thumb_hover, 4)
    };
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
        widget.corner_radius = CornerRadius::same(radius);
    }

    let result = show(ui, content_style.clone());
    ui.set_style(content_style);
    result
}

pub(super) trait IslandScrollArea {
    fn show_island<R>(
        self,
        ui: &mut Ui,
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

    fn show_file_tabs<R>(
        self,
        ui: &mut Ui,
        contents: impl FnOnce(&mut Ui) -> R,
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

    fn show_island_viewport<R>(
        self,
        ui: &mut Ui,
        contents: impl FnOnce(&mut Ui, Rect) -> R,
    ) -> ScrollAreaOutput<R> {
        with_bar_style(ui, BarKind::Pane, |ui, style| {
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
        with_bar_style(ui, BarKind::Pane, |ui, style| {
            self.show_rows(ui, height, count, |ui, rows| {
                ui.set_style(style);
                contents(ui, rows)
            })
        })
    }

    fn show_file_tabs<R>(
        self,
        ui: &mut Ui,
        contents: impl FnOnce(&mut Ui) -> R,
    ) -> ScrollAreaOutput<R> {
        with_bar_style(ui, BarKind::Tabs, |ui, style| {
            self.show(ui, |ui| {
                ui.set_style(style);
                contents(ui)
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
