use eframe::egui::{Align, Button, Frame, Id, Layout, Modal, Rect, Ui};

use super::{
    Studio,
    editor::find,
    logs::ReadOnlyPage,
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
                ui.spacing_mut().item_spacing.y = 8.;
                let t = self.localization;
                ui.heading(t.text(Key::LargeTextTitle));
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
                ui.horizontal(|ui| {
                    if ui.button(t.text(Key::ProjectImportCancel)).clicked() {
                        action = Some(model.cancel);
                    }
                    if primary.button(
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
    ) {
        let t = self.localization;
        let mut child = section(ui, "large-text-viewer", rect, Layout::top_down(Align::Min));
        child.horizontal_wrapped(|ui| {
            ui.weak(t.text(Key::LargeTextReadOnly));
            let full = !model.loading
                && model.error.is_none()
                && model.size <= msstudio::projects::MAX_FULL_EDIT_BYTES as u64;
            let response = ui
                .add_enabled(full, Button::new(t.text(Key::LargeTextFull)))
                .on_disabled_hover_text(t.text(Key::LargeTextFullLimit));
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
        if model.loading {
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
            return;
        };
        child.horizontal_wrapped(|ui| {
            let ready = !model.loading && model.error.is_none();
            for (key, action, enabled) in [
                (Key::LargeTextFirst, LargePageAction::First, page.offset > 0),
                (
                    Key::LogsPrevious,
                    LargePageAction::Previous,
                    page.offset > 0,
                ),
                (Key::LogsNext, LargePageAction::Next, page.end < page.total),
                (
                    Key::LargeTextLast,
                    LargePageAction::Last,
                    page.end < page.total,
                ),
            ] {
                if ui
                    .add_enabled(ready && enabled, Button::new(t.text(key)))
                    .clicked()
                {
                    actions.push(Action::PageLargeFile(model.id, action));
                }
            }
            ui.weak(format!(
                "{}–{} / {} {}",
                page.offset,
                page.end,
                page.total,
                t.text(Key::LogsBytes)
            ));
            // Store only one current target, independent of the number of pages.
            let input_id = Id::unique("large-file-offset");
            let owner = (epoch, model.id, page.offset);
            let mut target = ui
                .ctx()
                .data(|data| data.get_temp::<((u64, crate::workspace::FileId, u64), u64)>(input_id))
                .filter(|(old, _)| *old == owner)
                .map_or(page.offset, |(_, value)| value);
            ui.weak(t.text(Key::LargeTextOffset));
            ui.add_enabled(
                ready,
                eframe::egui::DragValue::new(&mut target)
                    .range(0..=page.total.saturating_sub(1))
                    .speed(1.),
            );
            ui.ctx()
                .data_mut(|data| data.insert_temp(input_id, (owner, target)));
            if ui
                .add_enabled(ready, Button::new(t.text(Key::LargeTextGo)))
                .clicked()
            {
                actions.push(Action::PageLargeFile(model.id, LargePageAction::At(target)));
            }
        });
        self.read_only_page(
            &mut child,
            ReadOnlyPage {
                widget: find::large_widget(epoch, model.id),
                offset: page.offset,
                visible: &page.text,
                styles: None,
                editor_active: active,
                busy: model.loading,
                seed: None,
            },
            actions,
        );
    }
}
