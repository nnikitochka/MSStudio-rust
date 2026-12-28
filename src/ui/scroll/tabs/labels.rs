//! Общая лента именованных групп боковых инструментов.
use std::{fmt::Debug, hash::Hash};

use eframe::egui::{
    Color32, FontId, PointerButton, Rect, RichText, Role, Sense, TextWrapMode, Ui, WidgetInfo,
    WidgetText, emath::GuiRounding, style::ScrollAnimation, vec2,
};

use super::{card, label_color, paint_card, show};
use crate::theme::{Palette, metrics};

const LABEL_INSET: f32 = metrics::TAB_LABEL_INSET + metrics::TAB_CARD_INSET;

pub(in crate::ui) fn label_header(pane: &Ui, body: Rect) -> Option<Rect> {
    let top = body
        .top()
        .round_to_pixels(pane.pixels_per_point())
        .round_ui();
    let bottom = top + metrics::TAB_HEADER_HEIGHT;
    if bottom > body.bottom() {
        return None;
    }
    Some(
        body.shrink2(vec2(1., 0.))
            .with_min_y(top)
            .with_max_y(bottom),
    )
}

pub(in crate::ui) struct LabelStrip<'a> {
    pub role: &'static str,
    pub header: Rect,
    pub palette: &'a Palette,
    pub active: bool,
    pub reveal: bool,
}

impl LabelStrip<'_> {
    /// Выбор и фокус передаются вызывающему слою как типизированный ключ.
    /// Геометрия, цвета, прокрутка и клавиатурный фокус общие для всех групп.
    pub(in crate::ui) fn show<T: Copy + Hash + Debug>(
        self,
        pane: &mut Ui,
        owner: impl Hash + Debug + Copy,
        rows: impl IntoIterator<Item = (T, &'static str, bool)>,
        mut intent: impl FnMut(T, bool),
    ) {
        let max_width = (self.header.width() - metrics::TAB_FIRST_OFFSET).max(0.);
        show(pane, self.role, owner, self.header, |ui| {
            for (id, label, selected) in rows {
                let natural = ui.painter().layout_no_wrap(
                    label.to_owned(),
                    FontId::proportional(metrics::BODY_SIZE),
                    Color32::PLACEHOLDER,
                );
                let width = (natural.size().x + 2. * LABEL_INSET).min(max_width);
                let (rect, _) =
                    ui.allocate_exact_size(vec2(width, metrics::TAB_LABEL_HEIGHT), Sense::hover());
                let card = card(rect);
                let response = ui.interact(
                    rect.with_min_y(card.top()),
                    ui.make_persistent_id(id),
                    Sense::click(),
                );
                response.widget_info(|| {
                    WidgetInfo::selected(Role::Tab, ui.is_enabled(), selected, label)
                });
                if response.clicked_by(PointerButton::Primary) {
                    response.request_focus();
                }
                let highlighted = response.hovered() || response.has_focus();
                paint_card(ui, self.palette, card, selected, self.active, highlighted);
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
                            label_color(self.palette, selected, self.active, highlighted),
                        );
                }
                if (self.reveal && selected) || response.gained_focus() {
                    ui.scroll_to_rect_animation(card, None, ScrollAnimation::none());
                }
                if response.clicked() {
                    intent(id, true);
                } else if response.has_focus() && !self.active {
                    intent(id, false);
                }
                response.on_hover_text(label);
            }
        });
    }
}
