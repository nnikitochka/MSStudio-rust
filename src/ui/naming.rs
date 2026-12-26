//! Форма имени над замороженным рабочим экраном.
use super::{
    Studio,
    modal_action::{self, Fields},
    scroll::IslandScrollArea,
};
use crate::{
    localization::Key,
    presentation::{NameAction, NameModel},
};
use eframe::egui::{
    Context, Frame, Id, Modal, ScrollArea, TextEdit, Ui,
    text::{CCursor, CCursorRange},
};

const FOCUSED: &str = "project-name-initial-focus";
pub(super) fn clear_name_focus(ctx: &Context) {
    ctx.data_mut(|data| data.remove::<bool>(Id::unique(FOCUSED)));
}
impl Studio {
    pub(super) fn name_modal(&self, ui: &mut Ui, model: NameModel<'_>) -> Vec<NameAction> {
        let mut actions = Vec::new();
        let id = Id::unique("project-entry-name");
        let stage = match &model {
            NameModel::Editing {
                title,
                context,
                original,
                ..
            } => Some(id.with(("editing", *title as u32, context, original))),
            NameModel::Uncertain(_) => Some(id.with("uncertain")),
            NameModel::Progress(_) => None,
        };
        let response = modal_action::show(
            Modal::new(id).frame(Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            stage,
            Fields::SubmitSingleLine,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 450.));
                modal_action::dialog_style(ui);
                let t = self.localization;
                match model {
                    NameModel::Progress(key) => {
                        clear_name_focus(ui.ctx());
                        ui.label(t.text(key));
                    }
                    NameModel::Editing {
                        title,
                        context,
                        name,
                        select_end,
                        enabled,
                        error,
                        folder_barrier,
                        original,
                    } => {
                        modal_action::title(ui, t.text(title));
                        ui.weak(context);
                        if folder_barrier {
                            ui.weak(t.text(Key::ProjectNameFolderBarrierExplain));
                        }
                        let mut value = name.to_owned();
                        let mut output = TextEdit::singleline(&mut value)
                            .id_salt("entry-name")
                            .desired_width(ui.available_width())
                            .hint_text(t.text(Key::ProjectEntryNameHint))
                            .char_limit(256)
                            .show(ui);
                        if !ui.is_sizing_pass()
                            && !ui.ctx().data(|data| {
                                data.get_temp::<bool>(Id::unique(FOCUSED)).unwrap_or(false)
                            })
                        {
                            output.response.request_focus();
                            output.state.cursor.set_char_range(Some(CCursorRange::two(
                                CCursor::new(0),
                                CCursor::new(select_end),
                            )));
                            output.state.store(ui.ctx(), output.response.id);
                            ui.ctx()
                                .data_mut(|data| data.insert_temp(Id::unique(FOCUSED), true));
                            ui.ctx().request_repaint();
                        }
                        let changed = output.response.changed();
                        let can_submit = if changed {
                            msstudio::projects::valid_entry_name(&value)
                                && original != Some(value.as_str())
                        } else {
                            enabled
                        };
                        if changed {
                            actions.push(NameAction::Edit(value));
                        }
                        if let Some(error) = error {
                            ui.label(t.text(error));
                        }
                        modal_action::footer(ui, |ui| {
                            if ui
                                .add(modal_action::dialog_button(
                                    t.text(Key::ProjectImportCancel),
                                ))
                                .clicked()
                            {
                                actions.push(NameAction::Cancel);
                            }
                            if primary.footer_button(ui, t.text(Key::ProjectNameApply), can_submit)
                            {
                                actions.push(NameAction::Submit);
                            }
                        });
                    }
                    NameModel::Uncertain(paths) => {
                        modal_action::title(ui, t.text(Key::ProjectNameUncertainTitle));
                        ui.label(t.text(Key::ProjectNameUncertainBody));
                        ScrollArea::vertical()
                            .max_height(240.)
                            .show_island(ui, |ui| {
                                for path in paths {
                                    ui.label(path);
                                }
                            });
                        modal_action::footer(ui, |ui| {
                            if primary.footer_button(ui, t.text(Key::ProjectsClose), true) {
                                actions.push(NameAction::Cancel);
                            }
                        });
                    }
                }
            },
        );
        if response.should_close() {
            actions.clear();
            actions.push(NameAction::Cancel);
        }
        actions
    }
}
