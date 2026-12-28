//! Ограниченный диалог с прокручиваемым содержимым и доступными действиями.
use eframe::egui::{
    Align, Button, Color32, Context, Frame, Id, Layout, Modal, ModalResponse, Rect, ScrollArea,
    Sense, Separator, TextStyle, Ui, Vec2, pos2, vec2,
};

use super::{Fields, Primary, dialog_style, semantic_button, title};
use crate::{
    theme::{ISLAND_DARK, metrics},
    ui::{scroll::IslandScrollArea, widgets::section},
};

pub(in crate::ui) struct Dialog<'a, A, const N: usize> {
    pub id: Id,
    pub frame: Frame,
    pub width: f32,
    pub title: &'a str,
    // Порядок справа налево; отсутствующее действие не резервирует место.
    pub actions: [Option<(A, &'a str)>; N],
    pub default: Option<usize>,
}

const VIEWPORT_INSET: f32 = 12.;
const DIVIDER_HEIGHT: f32 = 1.;

impl<A: Copy, const N: usize> Dialog<'_, A, N> {
    pub(in crate::ui) fn show(
        self,
        context: &Context,
        stage: Option<Id>,
        body: impl FnOnce(&mut Ui, &mut Primary) -> Option<A>,
    ) -> ModalResponse<Option<A>> {
        let modal = Modal::new(self.id).frame(self.frame);
        super::show(modal, context, stage, Fields::Preserve, |ui, primary| {
            self.contents(ui, primary, body).action
        })
    }

    fn contents(
        &self,
        ui: &mut Ui,
        primary: &mut Primary,
        body: impl FnOnce(&mut Ui, &mut Primary) -> Option<A>,
    ) -> LayoutResult<A> {
        let size = (ui.ctx().content_rect().size()
            - self.frame.total_margin().sum()
            - Vec2::splat(2. * VIEWPORT_INSET))
        .max(Vec2::splat(1.));
        let width = self.width.min(size.x);
        ui.set_width(width);
        dialog_style(ui);
        let origin = ui.cursor().top();
        title(ui, self.title);
        let gap = ui.spacing().item_spacing;
        let (footer_buttons, footer_height) = self.footer_rects(ui, width);
        let height =
            (size.y - (ui.cursor().top() - origin) - footer_height - DIVIDER_HEIGHT - 2. * gap.y)
                .max(1.);
        // Плавающая полоса прокрутки не накрывает символы или кнопки.
        let body_width = (width - metrics::SCROLLBAR_WIDTH - metrics::SCROLLBAR_EDGE_INSET).max(1.);
        let body = ScrollArea::vertical()
            .id_salt(self.id.with("body"))
            .max_height(height)
            .min_scrolled_height(0.)
            .auto_shrink([false, true])
            .show_island(ui, |ui| {
                ui.set_width(body_width);
                body(ui, primary)
            });
        let mut action = body.inner;
        ui.add(Separator::default().spacing(DIVIDER_HEIGHT));
        let (footer, _) = ui.allocate_exact_size(vec2(width, footer_height), Sense::hover());
        for (index, (action_spec, rect)) in self.actions.into_iter().zip(footer_buttons).enumerate()
        {
            let (Some((value, label)), Some(rect)) = (action_spec, rect) else {
                continue;
            };
            let rect = rect.translate(footer.min.to_vec2());
            let mut slot = section(
                ui,
                (self.id, "action", index),
                rect,
                Layout::left_to_right(Align::Center),
            );
            let is_default = self.default == Some(index);
            let button = if is_default {
                semantic_button(label, ui.is_enabled(), ISLAND_DARK.dialog_primary)
            } else {
                Button::new(label)
            }
            .min_size(rect.size())
            .truncate();
            let (response, clicked) = primary.render(&mut slot, label, true, is_default, button);
            response.on_hover_text(label);
            if clicked {
                action = Some(value);
            }
        }
        LayoutResult {
            action,
            #[cfg(test)]
            body: body.inner_rect,
            #[cfg(test)]
            footer,
            #[cfg(test)]
            overflows: body.content_size.y > body.inner_rect.height(),
        }
    }

    fn footer_rects(&self, ui: &Ui, width: f32) -> ([Option<Rect>; N], f32) {
        let gap = ui.spacing().item_spacing;
        let height = metrics::DIALOG_CONTROL_HEIGHT;
        let mut right = width;
        let mut top = 0.;
        let rects = self.actions.map(|action| {
            let (_, label) = action?;
            let label_width = ui
                .painter()
                .layout_no_wrap(
                    label.to_owned(),
                    TextStyle::Button.resolve(ui.style()),
                    Color32::WHITE,
                )
                .size()
                .x;
            let required = (label_width + 2. * ui.spacing().button_padding.x)
                .ceil()
                .max(metrics::DIALOG_BUTTON_WIDTH)
                .min(width);
            if required > right {
                top += height + gap.y;
                right = width;
            }
            let rect = Rect::from_min_size(pos2(right - required, top), vec2(required, height));
            right = rect.left() - gap.x;
            Some(rect)
        });
        (rects, top + height)
    }
}

struct LayoutResult<A> {
    action: Option<A>,
    #[cfg(test)]
    body: Rect,
    #[cfg(test)]
    footer: Rect,
    #[cfg(test)]
    overflows: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        localization::{Key, Localization},
        ui::test_support::HeadlessContextExt,
    };
    use eframe::egui::RawInput;

    #[test]
    fn long_diagnosis_scrolls_between_title_and_visible_actions() {
        let t = Localization::russian();
        for viewport in [vec2(1180., 760.), vec2(453., 280.), vec2(226., 190.)] {
            let ctx = Context::default();
            crate::ui::widgets::configure_theme(&ctx, &ISLAND_DARK);
            let bounds = Rect::from_min_size(pos2(0., 0.), viewport);
            for _ in 0..3 {
                let _ = ctx.run_headless_ui(
                    RawInput {
                        screen_rect: Some(bounds),
                        ..Default::default()
                    },
                    |ui| {
                        let dialog = Dialog {
                            id: Id::unique("diagnosis-test"),
                            frame: Frame::popup(ui.style()),
                            width: 440.,
                            title: t.text(Key::ServerPreflightPossibleTitle),
                            actions: [
                                Some((0, t.text(Key::TerminalCancel))),
                                Some((1, t.text(Key::ServerPreflightContinue))),
                                Some((2, t.text(Key::ServerPreflightRetry))),
                            ],
                            default: Some(2),
                        };
                        let frame = dialog.frame;
                        let response = super::super::show(
                            Modal::new(dialog.id).frame(frame),
                            ui.ctx(),
                            Some(dialog.id),
                            Fields::Preserve,
                            |ui, primary| {
                                let content = dialog.contents(ui, primary, |ui, _| {
                                    ui.label(format!(
                                        "{} {}",
                                        t.text(Key::ServerPreflightWorld),
                                        "длинная-папка/".repeat(200)
                                    ));
                                    None
                                });
                                (content, primary.rects.clone(), ui.is_sizing_pass())
                            },
                        );
                        let (layout, actions, sizing) = response.inner;
                        if sizing {
                            return;
                        }
                        assert!(layout.overflows);
                        assert!(layout.body.bottom() < layout.footer.top());
                        for (i, action) in actions.iter().enumerate() {
                            assert!(layout.footer.expand(1.).contains_rect(*action));
                            assert!(bounds.contains_rect(*action));
                            assert!(
                                actions[i + 1..]
                                    .iter()
                                    .all(|other| !other.intersects(*action))
                            );
                        }
                        assert!(bounds.expand(1.).contains_rect(response.response.rect));
                    },
                );
            }
        }
    }
}
