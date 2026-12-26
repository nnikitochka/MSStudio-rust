use eframe::egui::{Align, Button, Frame, Id, Layout, Modal, Rect, Ui};

use super::{
    Studio,
    editor::find,
    modal_action::{self, Fields},
    widgets::{color, section},
};
use crate::{
    localization::{Key, Localization},
    presentation::{Action, EditorLargeText, LargeDialogModel, LargePageAction},
};

fn size_label(t: Localization, size: u64) -> String {
    t.text(Key::LargeTextSize)
        .replace("{mib}", &format!("{:.2}", size as f64 / (1024. * 1024.)))
        .replace("{bytes}", &size.to_string())
}

impl Studio {
    pub(super) fn large_text_modal(&mut self, ui: &mut Ui, model: LargeDialogModel) {
        let id = Id::unique("large-file-confirm");
        let mut action = None;
        let response = modal_action::show(
            Modal::new(id).frame(Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            Some(id.with(model.serial)),
            Fields::Preserve,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                modal_action::dialog_style(ui);
                let t = self.localization;
                modal_action::title(ui, t.text(Key::LargeTextTitle));
                ui.label(&model.path);
                ui.weak(size_label(t, model.size));
                if let Some(limit) = model.full_limit {
                    ui.label(t.text(Key::LargeTextFullConfirm));
                    ui.weak(
                        t.text(Key::LargeTextFullGrowth)
                            .replace("{size}", &size_label(t, limit as u64)),
                    );
                } else {
                    ui.label(t.text(Key::LargeTextConfirm));
                }
                modal_action::footer(ui, |ui| {
                    if ui
                        .add(modal_action::dialog_button(
                            t.text(Key::ProjectImportCancel),
                        ))
                        .clicked()
                    {
                        action = Some(model.cancel);
                    }
                    if primary.footer_button(
                        ui,
                        t.text(if model.full_limit.is_some() {
                            Key::LargeTextFull
                        } else {
                            Key::LargeTextOpen
                        }),
                        true,
                    ) {
                        action = Some(model.confirm);
                    }
                });
            },
        );
        if response.should_close() {
            action = Some(model.cancel);
        }
        if let Some(action) = action {
            let effect = self.presentation.dispatch(action);
            self.apply_effect(ui.ctx(), effect);
        }
    }

    pub(super) fn large_text_viewer(
        &self,
        ui: &mut Ui,
        rect: Rect,
        epoch: u64,
        model: &EditorLargeText,
        active: bool,
        actions: &mut Vec<Action>,
    ) -> bool {
        let t = self.localization;
        let mut child = section(ui, "large-text-viewer", rect, Layout::top_down(Align::Min));
        child.horizontal_wrapped(|ui| {
            let full = msstudio::projects::FULL_EDIT_SUPPORTED
                && !model.loading
                && model.error.is_none()
                && model.size <= msstudio::projects::MAX_FULL_EDIT_BYTES as u64;
            let unavailable = if msstudio::projects::FULL_EDIT_SUPPORTED {
                Key::LargeTextFullLimit
            } else {
                Key::LargeTextFullUnavailable
            };
            let response = ui
                .add_enabled(full, Button::new(t.text(Key::LargeTextFull)))
                .on_disabled_hover_text(t.text(unavailable));
            if response.clicked() {
                actions.push(Action::PageLargeFile(model.id, LargePageAction::Full));
            }
        });
        if let Some(error) = model.full_error {
            child.colored_label(color(self.palette.danger), t.text(error));
        }
        if let Some(error) = model.error {
            child.colored_label(color(self.palette.danger), t.text(error));
            if child.button(t.text(Key::EditorRetry)).clicked() {
                actions.push(Action::PageLargeFile(model.id, LargePageAction::Reload));
            }
        }
        if model.loading && model.page.is_none() {
            child.horizontal(|ui| {
                ui.spinner();
                ui.weak(t.text(Key::ProjectReadingFile));
            });
        }
        let Some(page) = &model.page else {
            child.weak(size_label(t, model.size));
            if !model.loading
                && model.error.is_none()
                && child.button(t.text(Key::LargeTextOpen)).clicked()
            {
                actions.push(Action::PageLargeFile(model.id, LargePageAction::Resume));
            }
            return false;
        };
        let body = child.available_rect_before_wrap();
        super::continuous_text::show(
            self,
            &mut child,
            body,
            super::continuous_text::View {
                owner: find::large_widget(epoch, model.id),
                target: super::continuous_text::Target::Large(model.id),
                generation: model.stream_generation,
                page: page.into(),
                active,
                loading: model.loading,
                failed: model.error.is_some(),
                seed: None,
            },
            actions,
        )
    }
}
