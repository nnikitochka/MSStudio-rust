//! Независимая от модальных Ui прокрутка видимых панелей.
use std::{fmt::Debug, hash::Hash};

use eframe::egui::{Id, IdSalt, Layout, Rect, ScrollArea, Ui, UiBuilder, Vec2, scroll_area::State};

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
