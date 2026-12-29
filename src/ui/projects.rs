//! Диалог выбора проекта поверх существующего рабочего экрана.

use eframe::egui::{
    Align, Area, Button, FontId, Frame, Id, Layout, Margin, Modal, Order, Rect, Response, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, TextEdit, TextStyle, Ui, pos2, vec2,
};
use msstudio::{projects::ServerRootId, session::DialogWindowKind};

use crate::{
    localization::{Key, Localization},
    presentation::{
        Action, BatchDialogModel, DeleteDialogModel, DeleteUncertainModel, ImportConflictModel,
        MoveDialogModel, MoveUncertainModel, ProjectAction, ProjectManagerModel, RootControls,
        UndoDialogModel, UndoUncertainModel,
    },
    theme::metrics,
};

use super::{
    Studio,
    action_popup::{Entry, Trigger, context_menu},
    dialog_geometry::{DialogResult, Geometry, Preferences, chrome, dialog_id},
    modal_action::{self, Fields},
    scroll::IslandScrollArea,
    widgets::{color, section},
    window::modal_chrome_contains,
};

fn project_field(ui: &mut Ui, edit: TextEdit<'_>, width: f32) -> bool {
    let response = ui.add(
        edit.desired_width(width)
            .margin(Margin::symmetric(8, 4))
            .min_size(vec2(0., metrics::DIALOG_CONTROL_HEIGHT)),
    );
    let visuals = ui.visuals();
    let border = if response.has_focus() {
        Stroke::new(2., color(crate::theme::ISLAND_DARK.accent))
    } else {
        visuals.widgets.inactive.bg_stroke
    };
    ui.painter().rect_stroke(
        response.rect,
        metrics::CONTROL_RADIUS,
        border,
        StrokeKind::Inside,
    );
    response.changed()
}

fn field_width(ui: &Ui) -> f32 {
    (ui.available_width() - metrics::DIALOG_BUTTON_WIDTH - ui.spacing().item_spacing.x).max(0.)
}

/// Сначала упаковываем целые кнопки, затем рисуем их в ограниченных ячейках.
/// Метка не может расширить прокрутку или модальное окно.
fn project_button_rows(ui: &Ui, labels: [&str; 4], width: f32) -> ([Rect; 4], f32) {
    let spacing = ui.spacing().item_spacing;
    let padding = ui.spacing().button_padding;
    let font = TextStyle::Button.resolve(ui.style());
    let height = metrics::DIALOG_CONTROL_HEIGHT;
    let mut x = 0.;
    let mut y = 0.;
    let rects = labels.map(|label| {
        let needed = ui
            .painter()
            .layout_no_wrap(label.to_owned(), font.clone(), eframe::egui::Color32::WHITE)
            .size()
            .x
            + 2. * padding.x;
        let button_width = needed.ceil().max(ui.spacing().interact_size.x).min(width);
        if x > 0. && x + button_width > width {
            x = 0.;
            y += height + spacing.y;
        }
        let rect = Rect::from_min_size(pos2(x, y), vec2(button_width, height));
        x = rect.right() + spacing.x;
        rect
    });
    (rects, y + height)
}

fn root_action_buttons(
    ui: &mut Ui,
    primary: &mut modal_action::Primary,
    localization: Localization,
    root: ServerRootId,
    actions: &mut Vec<ProjectAction>,
) {
    let items = [
        (
            Key::ProjectRootRelink,
            ProjectAction::ManageRoot(root, false),
        ),
        (Key::ProjectRootRetry, ProjectAction::CheckRoot(root)),
        (Key::MaterialsOpen, ProjectAction::Materials(root)),
        (
            Key::ProjectRootRemove,
            ProjectAction::ManageRoot(root, true),
        ),
    ];
    let labels = items.each_ref().map(|(key, _)| localization.text(*key));
    let width = ui.available_width().max(0.);
    let (slots, height) = project_button_rows(ui, labels, width);
    let (rows, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    for (((key, action), label), slot) in items.into_iter().zip(labels).zip(slots) {
        let slot = slot.translate(rows.min.to_vec2());
        let mut cell = section(
            ui,
            (root, key as u32),
            slot,
            Layout::left_to_right(Align::Center),
        );
        let button = Button::new(label).min_size(slot.size()).truncate();
        let (response, clicked) = primary.secondary(&mut cell, label, true, button);
        response.on_hover_text(label);
        if clicked {
            actions.push(action);
        }
    }
}

impl Studio {
    pub(super) fn root_context_menu(
        &self,
        response: &Response,
        controls: RootControls,
        actions: &mut Vec<Action>,
    ) {
        actions.extend(context_menu(
            response,
            Trigger::Widget,
            self.palette,
            || {
                controls
                    .commands
                    .into_iter()
                    .map(|(key, action)| Entry::command(self.localization.text(key), action))
                    .chain([
                        Entry::Separator,
                        Entry::command(
                            self.localization.text(Key::MaterialsOpen),
                            controls.materials,
                        ),
                    ])
                    .collect()
            },
        ));
    }

    pub(super) fn root_repair_buttons(
        &self,
        ui: &mut Ui,
        controls: RootControls,
        actions: &mut Vec<Action>,
    ) {
        for (key, action) in controls.commands {
            if ui.button(self.localization.text(key)).clicked() {
                actions.push(action);
            }
        }
    }

    pub(super) fn undo_modal(&mut self, ui: &mut Ui, model: UndoDialogModel) {
        let mut action = None;
        let id = Id::unique("file-undo-confirm");
        let response = modal_action::show(
            Modal::new(id).frame(Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            model
                .forget
                .is_none()
                .then(|| id.with((&model.root, &model.path, &model.destination))),
            Fields::Preserve,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                modal_action::dialog_style(ui);
                let t = self.localization;
                modal_action::title(ui, t.text(Key::ProjectUndoTitle));
                ui.weak(t.text(Key::ProjectUndoRoot).replace("{root}", &model.root));
                ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 260.).clamp(60., 250.))
                    .show_island(ui, |ui| {
                        ui.label(&model.path);
                        if let Some(destination) = &model.destination {
                            ui.weak(t.text(Key::ProjectMoveDestination));
                            ui.label(destination);
                        }
                    });
                ui.weak(t.text(model.body));
                if let Some(error) = model.error {
                    ui.label(t.text(error));
                }
                modal_action::footer(ui, |ui| {
                    if primary.secondary_button(ui, t.text(Key::ProjectImportCancel), true) {
                        action = Some(model.cancel);
                    }
                    let confirm = if model.forget.is_none() {
                        primary.footer_button(ui, t.text(Key::ProjectUndoConfirm), true)
                    } else {
                        primary.secondary_button(ui, t.text(Key::ProjectUndoConfirm), true)
                    };
                    if confirm {
                        action = Some(model.confirm);
                    }
                    if let Some(forget) = model.forget {
                        let label = t.text(Key::ProjectUndoForget);
                        let (response, clicked) =
                            primary.secondary(ui, label, true, modal_action::dialog_button(label));
                        response.on_hover_text(t.text(Key::ProjectUndoForgetExplain));
                        if clicked {
                            action = Some(forget);
                        }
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

    pub(super) fn undo_uncertain_modal(&mut self, ui: &mut Ui, model: UndoUncertainModel) {
        let response = modal_action::show(
            Modal::new(Id::unique("file-undo-uncertain"))
                .frame(Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            None,
            Fields::Preserve,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                modal_action::dialog_style(ui);
                let t = self.localization;
                modal_action::title(ui, t.text(Key::ProjectUndoUncertainTitle));
                ui.label(t.text(Key::ProjectUndoUncertainBody));
                ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 230.).clamp(60., 250.))
                    .show_island(ui, |ui| {
                        for path in &model.paths {
                            ui.label(path);
                        }
                    });
                let mut close = false;
                modal_action::footer(ui, |ui| {
                    let label = t.text(Key::ProjectsClose);
                    let (_response, activated) =
                        primary.secondary(ui, label, true, modal_action::dialog_button(label));
                    #[cfg(test)]
                    crate::ui::test_support::ui_lab::observe::response(
                        ui,
                        "dialog.close",
                        &_response,
                    );
                    close = activated;
                });
                close
            },
        );
        if response.inner || response.should_close() {
            let effect = self.presentation.dispatch(model.close);
            self.apply_effect(ui.ctx(), effect);
        }
    }

    pub(super) fn batch_modal(&mut self, ui: &mut Ui, model: BatchDialogModel) {
        let id = Id::unique("tree-batch-confirm");
        let mut action = None;
        let response = modal_action::show(
            Modal::new(id).frame(Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            Some(id.with(self.localization.text(model.title))),
            Fields::Preserve,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                modal_action::dialog_style(ui);
                let t = self.localization;
                modal_action::title(ui, t.text(model.title));
                ui.weak(t.text(model.body));
                ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 230.).clamp(80., 290.))
                    .show_island(ui, |ui| {
                        for path in &model.paths {
                            ui.label(path);
                        }
                    });
                modal_action::footer(ui, |ui| {
                    let close = if model.confirm.is_some() {
                        primary.secondary_button(ui, t.text(model.cancel), true)
                    } else {
                        primary.neutral_default_button(ui, t.text(model.cancel), true)
                    };
                    if close {
                        action = Some(Action::ResolveTreeBatch(false));
                    }
                    if let Some(forget) = model.forget
                        && primary.secondary_button(ui, t.text(forget), true)
                    {
                        action = Some(Action::ForgetTreeBatchUndo);
                    }
                    if let Some(confirm) = model.confirm {
                        let clicked = if model.destructive {
                            primary.destructive_button(ui, t.text(confirm), true)
                        } else {
                            primary.footer_button(ui, t.text(confirm), true)
                        };
                        if clicked {
                            action = Some(Action::ResolveTreeBatch(true));
                        }
                    }
                });
            },
        );
        if response.should_close() {
            action = Some(Action::ResolveTreeBatch(false));
        }
        if let Some(action) = action {
            let effect = self.presentation.dispatch(action);
            self.apply_effect(ui.ctx(), effect);
        }
    }

    pub(super) fn move_modal(&mut self, ui: &mut Ui, model: MoveDialogModel) {
        let mut action = None;
        let id = Id::unique("file-move-confirm");
        let response = modal_action::show(
            Modal::new(id).frame(Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            Some(id.with((&model.source, &model.destination))),
            Fields::Preserve,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                modal_action::dialog_style(ui);
                let t = self.localization;
                modal_action::title(ui, t.text(Key::ProjectMoveTitle));
                let path_width = (ui.available_width() - metrics::SCROLLBAR_WIDTH - 5.).max(0.);
                ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 200.).clamp(94., 250.))
                    .auto_shrink([false, true])
                    .show_island(ui, |ui| {
                        ui.set_width(path_width);
                        ui.weak(t.text(Key::ProjectMoveSource));
                        ui.label(&model.source);
                        ui.weak(t.text(Key::ProjectMoveDestination));
                        ui.label(&model.destination);
                    });
                ui.weak(t.text(Key::ProjectMoveExplain));
                modal_action::footer(ui, |ui| {
                    if primary.secondary_button(ui, t.text(Key::ProjectImportCancel), true) {
                        action = Some(model.cancel);
                    }
                    if primary.footer_button(ui, t.text(Key::ProjectMoveConfirm), true) {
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

    pub(super) fn move_uncertain_modal(&mut self, ui: &mut Ui, model: MoveUncertainModel) {
        let response = modal_action::show(
            Modal::new(Id::unique("file-move-uncertain"))
                .frame(Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            None,
            Fields::Preserve,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                modal_action::dialog_style(ui);
                let t = self.localization;
                modal_action::title(ui, t.text(Key::ProjectMoveUncertainTitle));
                ui.label(t.text(Key::ProjectMoveUncertainBody));
                let path_width = (ui.available_width() - metrics::SCROLLBAR_WIDTH - 5.).max(0.);
                ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 200.).clamp(94., 250.))
                    .auto_shrink([false, true])
                    .show_island(ui, |ui| {
                        ui.set_width(path_width);
                        ui.weak(t.text(Key::ProjectMoveSource));
                        ui.label(&model.source);
                        ui.weak(t.text(Key::ProjectMoveDestination));
                        ui.label(&model.destination);
                    });
                let mut close = false;
                modal_action::footer(ui, |ui| {
                    let label = t.text(Key::ProjectsClose);
                    let (_response, activated) =
                        primary.secondary(ui, label, true, modal_action::dialog_button(label));
                    #[cfg(test)]
                    crate::ui::test_support::ui_lab::observe::response(
                        ui,
                        "dialog.close",
                        &_response,
                    );
                    close = activated;
                });
                close
            },
        );
        if response.inner || response.should_close() {
            let effect = self.presentation.dispatch(model.close);
            self.apply_effect(ui.ctx(), effect);
        }
    }

    pub(super) fn delete_modal(&mut self, ui: &mut Ui, model: DeleteDialogModel) {
        let mut action = None;
        let id = Id::unique("file-delete-confirm");
        let response = modal_action::show(
            Modal::new(id).frame(Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            Some(id.with((&model.root, &model.path))),
            Fields::Preserve,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                modal_action::dialog_style(ui);
                let t = self.localization;
                modal_action::title(ui, t.text(Key::ProjectDeleteTitle));
                ui.label(
                    t.text(Key::ProjectDeleteBody)
                        .replace("{root}", &model.root),
                );
                ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 230.).clamp(60., 250.))
                    .show_island(ui, |ui| {
                        ui.label(&model.path);
                    });
                ui.weak(t.text(Key::ProjectDeleteExplain));
                modal_action::footer(ui, |ui| {
                    if primary.secondary_button(ui, t.text(Key::ProjectImportCancel), true) {
                        action = Some(model.cancel);
                    }
                    if primary.destructive_button(ui, t.text(Key::ProjectDeleteConfirm), true) {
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

    pub(super) fn delete_uncertain_modal(&mut self, ui: &mut Ui, model: DeleteUncertainModel) {
        let id = Id::unique("file-delete-uncertain");
        let response = modal_action::show(
            Modal::new(id).frame(Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            Some(id.with((&model.original, &model.trash_path))),
            Fields::Preserve,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                modal_action::dialog_style(ui);
                let t = self.localization;
                modal_action::title(ui, t.text(Key::ProjectDeleteUncertainTitle));
                ui.label(t.text(Key::ProjectDeleteUncertainBody));
                ui.label(t.text(Key::ProjectDeleteOriginal));
                ui.label(&model.original);
                if let Some(path) = &model.trash_path {
                    ui.label(t.text(Key::ProjectDeletePossiblyPreserved));
                    ui.label(path);
                }
                let mut close = false;
                modal_action::footer(ui, |ui| {
                    close = primary.neutral_default_button(ui, t.text(Key::ProjectsClose), true);
                });
                close
            },
        );
        if response.inner || response.should_close() {
            let effect = self.presentation.dispatch(model.close);
            self.apply_effect(ui.ctx(), effect);
        }
    }

    pub(super) fn import_conflict_modal(&mut self, ui: &mut Ui, model: ImportConflictModel) {
        let mut action = None;
        let response = modal_action::show(
            Modal::new(Id::unique("project-import-conflict"))
                .frame(Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            None,
            Fields::Preserve,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                modal_action::dialog_style(ui);
                let localization = self.localization;
                modal_action::title(ui, localization.text(Key::ProjectImportConflictTitle));
                let body = localization
                    .text(Key::ProjectImportConflictBody)
                    .replace("{count}", &model.count.to_string());
                ui.label(body);
                modal_action::footer(ui, |ui| {
                    let label = localization.text(Key::ProjectImportCancel);
                    let (_response, activated) =
                        primary.secondary(ui, label, true, modal_action::dialog_button(label));
                    #[cfg(test)]
                    crate::ui::test_support::ui_lab::observe::response(
                        ui,
                        "dialog.import.cancel",
                        &_response,
                    );
                    if activated {
                        action = Some(model.cancel);
                    }
                    let label = localization.text(Key::ProjectImportRename);
                    let (_response, activated) =
                        primary.secondary(ui, label, true, modal_action::dialog_button(label));
                    #[cfg(test)]
                    crate::ui::test_support::ui_lab::observe::response(
                        ui,
                        "dialog.import.rename",
                        &_response,
                    );
                    if activated {
                        action = Some(model.rename);
                    }
                    let label = localization.text(Key::ProjectImportReplace);
                    let (_response, activated) =
                        primary.secondary(ui, label, true, modal_action::dialog_button(label));
                    #[cfg(test)]
                    crate::ui::test_support::ui_lab::observe::response(
                        ui,
                        "dialog.import.replace",
                        &_response,
                    );
                    if activated {
                        action = Some(model.replace);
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
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn project_manager(
        &self,
        ui: &mut Ui,
        model: ProjectManagerModel<'_>,
    ) -> DialogResult<ProjectAction> {
        if model.root_dialog.is_some() || model.add_root_only {
            return DialogResult {
                actions: self.compact_project_manager(ui, model),
                geometry: None,
            };
        }

        let localization = self.localization;
        let kind = DialogWindowKind::Projects;
        let state = self.presentation.dialog_window_geometry(kind);
        let id = dialog_id(kind);
        let ctx = ui.ctx();
        let frame = Frame::popup(ui.style()).inner_margin(0);
        let geometry = Geometry::prepare(
            ctx,
            id,
            Preferences {
                size: state.size,
                position: state.position,
                sidebar: None,
            },
            None,
            frame.total_margin().sum(),
        );
        geometry.suppress_confirmation(ctx);
        let mut actions = Vec::new();
        // Сохраняем системный заголовок доступным под модальным окном.
        ui.painter().rect_filled(
            ui.max_rect()
                .with_min_y(ui.max_rect().top() + metrics::HEADER_HEIGHT),
            0.,
            eframe::egui::Color32::from_black_alpha(100),
        );
        let response = modal_action::show(
            Modal::new(id)
                .area(geometry.area(id))
                .backdrop_color(eframe::egui::Color32::TRANSPARENT)
                .frame(frame),
            ctx,
            None,
            Fields::Preserve,
            |ui, primary| {
                let (rect, _) = ui.allocate_exact_size(geometry.size, Sense::hover());
                let outer = frame.outer_rect(rect);
                ui.set_clip_rect(ui.clip_rect().intersect(outer));
                #[cfg(test)]
                super::test_support::ui_lab::observe::region(ui, "workbench.projects", rect);
                modal_action::dialog_style(ui);
                ui.visuals_mut().text_cursor.blink = false;
                let layout = chrome(
                    ui,
                    rect,
                    metrics::DIALOG_CONTROL_HEIGHT + 20.,
                    &self.palette,
                );
                let mut header = section(
                    ui,
                    "header",
                    layout.header.shrink2(vec2(16., 0.)),
                    Layout::left_to_right(Align::Center),
                );
                modal_action::title(&mut header, localization.text(Key::ProjectsTitle));

                let body_rect = layout
                    .body
                    .shrink2(vec2(16., 12.).min(layout.body.size() / 4.));
                let mut body_ui = section(ui, "body", body_rect, Layout::top_down(Align::Min));
                let content_width = (body_rect.width() - metrics::SCROLLBAR_WIDTH - 5.).max(0.);
                ScrollArea::vertical()
                    .id_salt("project-manager-body")
                    .max_height(body_rect.height())
                    .min_scrolled_height(0.)
                    .auto_shrink([false, false])
                    .show_island(&mut body_ui, |ui| {
                        ui.set_width(content_width);
                        if let Some(key) = model.busy {
                            ui.colored_label(color(self.palette.muted), localization.text(key));
                        }
                        if let Some(key) = model.notice {
                            ui.label(localization.text(key));
                        }
                        ui.add_enabled_ui(model.busy.is_none(), |ui| {
                            self.full_project_form(
                                ui,
                                &model,
                                primary,
                                &mut actions,
                                body_rect.height(),
                            );
                        });
                    });

                let mut footer = section(
                    ui,
                    "footer",
                    layout.footer.shrink2(vec2(16., 0.)),
                    Layout::right_to_left(Align::Center),
                );
                let close = localization.text(Key::ProjectsClose);
                let (_response, activated) = primary.secondary(
                    &mut footer,
                    close,
                    model.busy.is_none(),
                    modal_action::dialog_button(close),
                );
                #[cfg(test)]
                super::test_support::ui_lab::observe::response(
                    &footer,
                    "project.footer.close",
                    &_response,
                );
                if activated {
                    actions.push(ProjectAction::Close);
                }
                let _ = geometry.handles(ui, id, outer, layout.header, None);
            },
        );
        let chrome_click = response.backdrop_response.clicked()
            && ui
                .input(|input| input.pointer.interact_pos())
                .is_some_and(|position| modal_chrome_contains(ui.ctx(), ui.max_rect(), position));
        if model.busy.is_none() && !geometry.dragging && response.should_close() && !chrome_click {
            actions.push(ProjectAction::Close);
        }
        DialogResult {
            actions,
            geometry: geometry.window_commit(),
        }
    }

    fn full_project_form(
        &self,
        ui: &mut Ui,
        model: &ProjectManagerModel<'_>,
        primary: &mut modal_action::Primary,
        actions: &mut Vec<ProjectAction>,
        body_height: f32,
    ) {
        let localization = self.localization;
        // В большом окне списки показывают больше элементов, а в маленьком
        // оставляют место соседним полям без перекрытия разделов.
        let list_height = (body_height / 2.).max(2. * metrics::DIALOG_CONTROL_HEIGHT);
        ui.label(localization.text(Key::ProjectsSaved));
        if model.projects.is_empty() {
            ui.weak(localization.text(Key::ProjectsEmpty));
        }
        ScrollArea::vertical()
            .id_salt("saved-projects")
            .max_height(list_height)
            .show_island(ui, |ui| {
                ui.set_width((ui.available_width() - metrics::SCROLLBAR_WIDTH - 5.).max(0.));
                for project in model.projects {
                    let active = model
                        .active
                        .is_some_and(|current| current.id() == project.id());
                    let text = if active {
                        format!(
                            "{} · {}",
                            project.name(),
                            localization.text(Key::ProjectCurrent)
                        )
                    } else {
                        project.name().to_owned()
                    };
                    if ui
                        .add(Button::selectable(active, &text).truncate())
                        .on_hover_text(text)
                        .clicked()
                    {
                        actions.push(ProjectAction::Open(project.id()));
                    }
                }
            });
        ui.separator();
        ui.label(localization.text(Key::ProjectName));
        let mut project_name = model.project_name.to_owned();
        ui.horizontal(|ui| {
            let width = field_width(ui);
            if project_field(
                ui,
                TextEdit::singleline(&mut project_name)
                    .id_salt("new-project-name")
                    .hint_text(localization.text(Key::ProjectNameHint)),
                width,
            ) {
                actions.push(ProjectAction::EditProjectName(project_name.clone()));
            }
            if primary.secondary_button(
                ui,
                localization.text(Key::ProjectCreate),
                !project_name.trim().is_empty(),
            ) {
                actions.push(ProjectAction::Create);
            }
        });

        if let Some(project) = model.active {
            ui.separator();
            ui.label(
                localization
                    .text(Key::ProjectServers)
                    .replace("{project}", project.name()),
            );
            if project.roots().is_empty() {
                ui.weak(localization.text(Key::ProjectNoServers));
            }
            ScrollArea::vertical()
                .id_salt("server-roots")
                .auto_shrink([false, true])
                .max_height(list_height)
                .show_island(ui, |ui| {
                    ui.set_width((ui.available_width() - metrics::SCROLLBAR_WIDTH - 5.).max(0.));
                    for root in project.roots() {
                        ui.label(root.name());
                        ui.weak(crate::presentation::display_native_path(root.path()));
                        ui.add_enabled_ui(model.root_management_enabled, |ui| {
                            root_action_buttons(ui, primary, localization, root.id(), actions);
                        });
                    }
                });
            ui.separator();
            let enabled = self.root_form(ui, model, primary, actions);
            if primary.secondary_button(ui, localization.text(Key::ProjectAddRoot), enabled) {
                actions.push(ProjectAction::AddRoot);
            }
        }
    }

    fn compact_project_manager(
        &self,
        ui: &mut Ui,
        model: ProjectManagerModel<'_>,
    ) -> Vec<ProjectAction> {
        let localization = self.localization;
        let mut actions = Vec::new();
        // Затемняем рабочую область, но не нативный заголовок.
        ui.painter().rect_filled(
            ui.max_rect()
                .with_min_y(ui.max_rect().top() + metrics::HEADER_HEIGHT),
            0.,
            eframe::egui::Color32::from_black_alpha(100),
        );
        let id = Id::unique("project-manager-compact");
        let stage = if let Some(dialog) = model.root_dialog {
            Some(id.with(("root-change", dialog.root, dialog.remove, model.root_path)))
        } else if model.add_root_only {
            Some(id.with((
                "add-root",
                model.active.map(|project| project.id()),
                model.root_name,
                model.root_path,
            )))
        } else {
            None
        };
        let response = modal_action::show(
            Modal::new(id)
                .backdrop_color(eframe::egui::Color32::TRANSPARENT)
                .frame(Frame::popup(ui.style()).inner_margin(Margin {
                    left: 20,
                    right: 8,
                    top: 16,
                    bottom: 16,
                })),
            ui.ctx(),
            stage,
            Fields::Preserve,
            |ui, primary| {
                ui.set_width(
                    (ui.ctx().content_rect().width() - 64.)
                        .clamp(280., metrics::PROJECT_DIALOG_WIDTH),
                );
                ui.set_max_height((ui.ctx().content_rect().height() - 64.).max(200.));
                ui.spacing_mut().item_spacing = vec2(8., 8.);
                ui.spacing_mut().interact_size.y = metrics::DIALOG_CONTROL_HEIGHT;
                ui.spacing_mut().button_padding = vec2(10., 4.);
                ui.visuals_mut().widgets.inactive.bg_stroke =
                    Stroke::new(1., color(self.palette.toolbar_border));
                ui.visuals_mut().text_cursor.blink = false;
                let title = localization.text(if let Some(dialog) = model.root_dialog {
                    if dialog.remove {
                        Key::ProjectRootRemove
                    } else {
                        Key::ProjectRootRelink
                    }
                } else if model.add_root_only {
                    Key::ProjectAddRootTitle
                } else {
                    Key::ProjectsTitle
                });
                ui.label(RichText::new(title).font(FontId::new(
                    15.,
                    eframe::egui::FontFamily::Name("inter-reference-bold".into()),
                )));
                ui.add_space(4.);
                let mut can_add = false;
                let mut can_change_root = false;
                // Полоса прокрутки Islands рисуется поверх содержимого.
                // Оставляем ей место справа, чтобы не перекрывать кнопки.
                let content_width = ui.available_width() - metrics::SCROLLBAR_WIDTH - 5.;
                // Диалог центрирован: сверху и снизу оставляем высоту заголовка,
                // чтобы при 680×420 не закрывать системные кнопки окна.
                let max_height = (ui.ctx().content_rect().height()
                    - 2. * metrics::HEADER_HEIGHT
                    - 104.
                    - ui.min_rect().height())
                .max(100.);
                ScrollArea::vertical()
                    .max_height(max_height)
                    .auto_shrink([false, true])
                    .show_island(ui, |ui| {
                        ui.set_width(content_width);
                        if let Some(key) = model.busy {
                            ui.colored_label(color(self.palette.muted), localization.text(key));
                        }
                        if let Some(key) = model.notice {
                            ui.label(localization.text(key));
                        }
                        ui.add_enabled_ui(model.busy.is_none(), |ui| {
                            if let Some(dialog) = model.root_dialog {
                                if let Some(root) = model.active.and_then(|project| {
                                    project.roots().iter().find(|r| r.id() == dialog.root)
                                }) {
                                    ui.label(root.name());
                                    ui.weak(crate::presentation::display_native_path(root.path()));
                                    ui.label(localization.text(if dialog.remove {
                                        Key::ProjectRootRemoveDescription
                                    } else {
                                        Key::ProjectRootRelinkDescription
                                    }));
                                    if !dialog.remove {
                                        self.root_path_form(ui, &model, primary, &mut actions);
                                    }
                                    can_change_root = dialog.remove || !model.root_path.is_empty();
                                }
                                return;
                            }
                            can_add = self.root_form(ui, &model, primary, &mut actions);
                        });
                    });
                ui.add_space(4.);
                ui.scope(|ui| {
                    ui.set_width(content_width);
                    ui.separator();
                });
                // Ограничиваем высоту строки: в модальном окне with_layout
                // центрирует кнопки по всей оставшейся высоте экрана.
                ui.allocate_ui_with_layout(
                    vec2(content_width, metrics::DIALOG_CONTROL_HEIGHT),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        let close = localization.text(
                            if model.root_dialog.is_some() || model.add_root_only {
                                Key::ProjectImportCancel
                            } else {
                                Key::ProjectsClose
                            },
                        );
                        let (_response, activated) = primary.secondary(
                            ui,
                            close,
                            model.busy.is_none(),
                            modal_action::dialog_button(close),
                        );
                        #[cfg(test)]
                        super::test_support::ui_lab::observe::response(
                            ui,
                            "project.footer.close",
                            &_response,
                        );
                        if activated {
                            actions.push(ProjectAction::Close);
                        }
                        if let Some(dialog) = model.root_dialog {
                            if primary.footer_button(
                                ui,
                                localization.text(if dialog.remove {
                                    Key::ProjectRootConfirmRemove
                                } else {
                                    Key::ProjectRootConfirmRelink
                                }),
                                can_change_root && model.busy.is_none(),
                            ) {
                                actions.push(ProjectAction::ConfirmRootChange);
                            }
                        } else if model.add_root_only
                            && primary.footer_button(
                                ui,
                                localization.text(Key::ProjectAddRoot),
                                can_add && model.busy.is_none(),
                            )
                        {
                            actions.push(ProjectAction::AddRoot);
                        }
                    },
                );
            },
        );
        let chrome_click = response.backdrop_response.clicked()
            && ui
                .input(|input| input.pointer.interact_pos())
                .is_some_and(|position| modal_chrome_contains(ui.ctx(), ui.max_rect(), position));
        if model.busy.is_none() && response.should_close() && !chrome_click {
            actions.push(ProjectAction::Close);
        }
        actions
    }

    fn root_form(
        &self,
        ui: &mut Ui,
        model: &ProjectManagerModel<'_>,
        primary: &mut modal_action::Primary,
        actions: &mut Vec<ProjectAction>,
    ) -> bool {
        let localization = self.localization;
        ui.label(localization.text(Key::ProjectRootName));
        let mut root_name = model.root_name.to_owned();
        if project_field(
            ui,
            TextEdit::singleline(&mut root_name)
                .id_salt("new-root-name")
                .hint_text(localization.text(Key::ProjectRootNameHint)),
            f32::INFINITY,
        ) {
            actions.push(ProjectAction::EditRootName(root_name.clone()));
        }
        ui.add_space(4.);
        self.root_path_form(ui, model, primary, actions);
        ui.weak(localization.text(Key::ProjectRootDescription));
        !root_name.trim().is_empty() && !model.root_path.is_empty()
    }

    fn root_path_form(
        &self,
        ui: &mut Ui,
        model: &ProjectManagerModel<'_>,
        primary: &mut modal_action::Primary,
        actions: &mut Vec<ProjectAction>,
    ) {
        let localization = self.localization;
        ui.label(localization.text(Key::ProjectRootPath));
        let mut path = model.root_path.to_owned();
        ui.horizontal(|ui| {
            let chooser = cfg!(any(target_os = "linux", windows));
            let width = if chooser {
                field_width(ui)
            } else {
                ui.available_width()
            };
            if project_field(
                ui,
                TextEdit::singleline(&mut path)
                    .id_salt("new-root-path")
                    .hint_text(localization.text(Key::ProjectRootPathHint)),
                width,
            ) {
                actions.push(ProjectAction::EditRootPath(path.clone()));
            }
            if chooser && primary.secondary_button(ui, localization.text(Key::ProjectBrowse), true)
            {
                actions.push(ProjectAction::Browse);
            }
        });
    }

    pub(super) fn project_status(
        &self,
        ui: &mut Ui,
        status: (Key, bool),
        actions: &mut Vec<Action>,
    ) {
        let (key, dismissible) = status;
        let viewport = ui.max_rect();
        Area::new(Id::unique("project-operation-status"))
            .order(Order::Foreground)
            .pivot(eframe::egui::Align2::CENTER_BOTTOM)
            .fixed_pos(pos2(
                viewport.center().x,
                viewport.bottom() - metrics::STATUS_HEIGHT - 8.,
            ))
            .show(ui.ctx(), |ui| {
                Frame::popup(ui.style()).inner_margin(8).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(8., 0.);
                    ui.horizontal(|ui| {
                        ui.label(self.localization.text(key));
                        if dismissible
                            && ui
                                .button(self.localization.text(Key::ProjectsClose))
                                .clicked()
                        {
                            actions.push(Action::DismissProjectNotice);
                        }
                    });
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::{Context, RawInput};

    #[test]
    fn project_actions_wrap_whole_buttons_without_expanding_dialog_width() {
        let ctx = Context::default();
        crate::ui::widgets::configure_theme(&ctx, &crate::theme::ISLAND_DARK);
        let l = Localization::russian();
        let labels = [
            Key::ProjectRootRelink,
            Key::ProjectRootRetry,
            Key::MaterialsOpen,
            Key::ProjectRootRemove,
        ]
        .map(|key| l.text(key));
        ctx.run_headless_ui(RawInput::default(), |ui| {
            ui.spacing_mut().item_spacing = vec2(8., 8.);
            ui.spacing_mut().button_padding = vec2(10., 4.);
            for width in [448., 320., 210., 90.] {
                let (slots, height) = project_button_rows(ui, labels, width);
                let bounds = Rect::from_min_size(pos2(0., 0.), vec2(width, height));
                for (i, slot) in slots.iter().enumerate() {
                    assert!(bounds.contains_rect(*slot), "{width}: {slot:?}");
                    assert_eq!(slot.height(), metrics::DIALOG_CONTROL_HEIGHT);
                    assert!(slots[i + 1..].iter().all(|other| !slot.intersects(*other)));
                }
                assert!(height > metrics::DIALOG_CONTROL_HEIGHT);
                let font = TextStyle::Button.resolve(ui.style());
                let full_remove = ui
                    .painter()
                    .layout_no_wrap(labels[3].to_owned(), font, eframe::egui::Color32::WHITE)
                    .size()
                    .x
                    + 2. * ui.spacing().button_padding.x;
                assert_eq!(slots[3].width(), full_remove.ceil().min(width));
            }
        })
        .drop_without_applying_deltas();
    }
}
