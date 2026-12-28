//! Прокручиваемые тематические вкладки над независимой формой настроек.

use eframe::egui::{
    Color32, FontId, Id, PointerButton, Rect, RichText, Role, Sense, TextWrapMode, Ui, WidgetInfo,
    WidgetText, emath::GuiRounding, style::ScrollAnimation, vec2,
};
use msstudio::projects::ServerRootId;

use crate::{
    localization::Localization,
    presentation::{Action, ConfigurationGroup, ConfigurationModel, PanelId},
    theme::{Palette, metrics},
};

use super::super::scroll::tabs;

const ROLE: &str = "configuration-groups";
const LABEL_INSET: f32 = metrics::TAB_LABEL_INSET + metrics::TAB_CARD_INSET;

#[derive(Clone, Copy, PartialEq)]
struct RevealKey {
    root: Option<ServerRootId>,
    selected: Option<ConfigurationGroup>,
    groups: u8,
    physical_width: f32,
    scale: f32,
}

fn reveal_selection(ui: &Ui, model: &ConfigurationModel, rect: Rect) -> bool {
    if !ui.is_enabled() {
        return false;
    }
    let scale = ui.pixels_per_point();
    let key = RevealKey {
        root: model.root,
        selected: model.selected,
        groups: model
            .groups
            .iter()
            .fold(0, |mask, row| mask | (1 << row.group as u8)),
        physical_width: (rect.width() * scale).round(),
        scale,
    };
    ui.ctx().data_mut(|data| {
        let id = Id::unique("configuration-groups-last-selection");
        let previous = data.get_temp::<RevealKey>(id);
        if let Some(previous) = previous.filter(|previous| previous.root != key.root) {
            tabs::clear(data, ROLE, previous.root);
        }
        data.insert_temp(id, key);
        previous != Some(key)
    })
}

pub(super) fn show(
    pane: &mut Ui,
    body: Rect,
    model: &ConfigurationModel,
    localization: Localization,
    palette: &Palette,
    actions: &mut Vec<Action>,
) -> Rect {
    if model.groups.is_empty() {
        return body;
    }
    let top = body
        .top()
        .round_to_pixels(pane.pixels_per_point())
        .round_ui();
    let bottom = top + metrics::TAB_HEADER_HEIGHT;
    if bottom > body.bottom() {
        return body.with_min_y(body.bottom());
    }
    let header = body
        .shrink2(vec2(1., 0.))
        .with_min_y(top)
        .with_max_y(bottom);
    let reveal = reveal_selection(pane, model, header);
    let max_width = (header.width() - metrics::TAB_FIRST_OFFSET).max(0.);
    tabs::show(pane, ROLE, model.root, header, |ui| {
        for row in &model.groups {
            let label = localization.text(row.group.label());
            let natural = ui.painter().layout_no_wrap(
                label.to_owned(),
                FontId::proportional(metrics::BODY_SIZE),
                Color32::PLACEHOLDER,
            );
            let width = (natural.size().x + 2. * LABEL_INSET).min(max_width);
            let (rect, _) =
                ui.allocate_exact_size(vec2(width, metrics::TAB_LABEL_HEIGHT), Sense::hover());
            let card = tabs::card(rect);
            let response = ui.interact(
                rect.with_min_y(card.top()),
                ui.make_persistent_id(row.group),
                Sense::click(),
            );
            response.widget_info(|| {
                WidgetInfo::selected(Role::Tab, ui.is_enabled(), row.selected, label)
            });
            // Типизированное действие фокусирует панель в модели, но
            // пользовательский виджет сам должен принять egui-фокус.
            if response.clicked_by(PointerButton::Primary) {
                response.request_focus();
            }
            let highlighted = response.hovered() || response.has_focus();
            tabs::paint_card(ui, palette, card, row.selected, model.active, highlighted);
            let text_rect = rect.shrink2(vec2(LABEL_INSET, 0.));
            if text_rect.is_positive() && ui.is_rect_visible(text_rect) {
                let fitted = if natural.size().x <= text_rect.width() {
                    natural
                } else {
                    WidgetText::from(RichText::new(label).size(metrics::BODY_SIZE)).into_galley(
                        ui,
                        Some(TextWrapMode::Truncate),
                        text_rect.width(),
                        FontId::proportional(metrics::BODY_SIZE),
                    )
                };
                ui.painter()
                    .with_clip_rect(text_rect.intersect(ui.clip_rect()))
                    .galley(
                        text_rect.left_center() - vec2(0., fitted.size().y * 0.5),
                        fitted,
                        tabs::label_color(palette, row.selected, model.active, highlighted),
                    );
            }
            if (reveal && row.selected) || response.gained_focus() {
                // Раскрытие при смене выбора, фокуса или геометрии, но не
                // каждый кадр: ручное колесо и drag остаются у пользователя.
                ui.scroll_to_rect_animation(card, None, ScrollAnimation::none());
            }
            if response.clicked() {
                actions.push(row.action);
            } else if response.has_focus() && !model.active {
                actions.push(Action::FocusPanel(PanelId::Configuration));
            }
            response.on_hover_text(label);
        }
    });
    body.with_min_y(bottom)
}

#[cfg(test)]
mod tests;
