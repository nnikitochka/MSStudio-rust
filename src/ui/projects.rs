//! Диалог выбора проекта поверх существующего рабочего экрана.

use eframe::egui::{Area, Button, Frame, Id, Modal, Order, ScrollArea, TextEdit, Ui, pos2, vec2};

use crate::{
    localization::Key,
    presentation::{
        Action, DeleteDialogModel, DeleteUncertainModel, ImportConflictModel, MoveDialogModel,
        MoveUncertainModel, ProjectAction, ProjectManagerModel, RootControls, UndoDialogModel,
        UndoUncertainModel,
    },
    theme::metrics,
};

use super::{
    Studio,
    modal_action::{self, Fields, Primary},
    scroll::IslandScrollArea,
    widgets::color,
    window::modal_chrome_contains,
};

impl Studio {
    pub(super) fn root_context_menu(
        &self,
        ui: &mut Ui,
        controls: RootControls,
        actions: &mut Vec<Action>,
    ) {
        for (key, action) in controls.commands {
            if ui.button(self.localization.text(key)).clicked() {
                actions.push(action);
                ui.close();
            }
        }
        ui.separator();
        if ui
            .button(self.localization.text(Key::MaterialsOpen))
            .clicked()
        {
            actions.push(controls.materials);
            ui.close();
        }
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
                ui.spacing_mut().item_spacing.y = 8.;
                let t = self.localization;
                ui.heading(t.text(Key::ProjectUndoTitle));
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
                ui.horizontal(|ui| {
                    if ui.button(t.text(Key::ProjectImportCancel)).clicked() {
                        action = Some(model.cancel);
                    }
                    let confirm = if model.forget.is_none() {
                        primary.button(ui, t.text(Key::ProjectUndoConfirm), true)
                    } else {
                        ui.button(t.text(Key::ProjectUndoConfirm)).clicked()
                    };
                    if confirm {
                        action = Some(model.confirm);
                    }
                    if let Some(forget) = model.forget
                        && ui
                            .button(t.text(Key::ProjectUndoForget))
                            .on_hover_text(t.text(Key::ProjectUndoForgetExplain))
                            .clicked()
                    {
                        action = Some(forget);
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
        let response = Modal::new(Id::unique("file-undo-uncertain"))
            .frame(Frame::popup(ui.style()).inner_margin(16))
            .show(ui.ctx(), |ui| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                ui.spacing_mut().item_spacing.y = 8.;
                let t = self.localization;
                ui.heading(t.text(Key::ProjectUndoUncertainTitle));
                ui.label(t.text(Key::ProjectUndoUncertainBody));
                ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 230.).clamp(60., 250.))
                    .show_island(ui, |ui| {
                        for path in &model.paths {
                            ui.label(path);
                        }
                    });
                ui.button(t.text(Key::ProjectImportCancel)).clicked()
            });
        if response.inner || response.should_close() {
            let effect = self.presentation.dispatch(model.close);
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
                ui.spacing_mut().item_spacing.y = 8.;
                let t = self.localization;
                ui.heading(t.text(Key::ProjectMoveTitle));
                ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 230.).clamp(60., 250.))
                    .show_island(ui, |ui| {
                        ui.weak(t.text(Key::ProjectMoveSource));
                        ui.label(&model.source);
                        ui.weak(t.text(Key::ProjectMoveDestination));
                        ui.label(&model.destination);
                    });
                ui.weak(t.text(Key::ProjectMoveExplain));
                ui.horizontal(|ui| {
                    if ui.button(t.text(Key::ProjectImportCancel)).clicked() {
                        action = Some(model.cancel);
                    }
                    if primary.button(ui, t.text(Key::ProjectMoveConfirm), true) {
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
        let response = Modal::new(Id::unique("file-move-uncertain"))
            .frame(Frame::popup(ui.style()).inner_margin(16))
            .show(ui.ctx(), |ui| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                ui.spacing_mut().item_spacing.y = 8.;
                let t = self.localization;
                ui.heading(t.text(Key::ProjectMoveUncertainTitle));
                ui.label(t.text(Key::ProjectMoveUncertainBody));
                ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 230.).clamp(60., 250.))
                    .show_island(ui, |ui| {
                        ui.weak(t.text(Key::ProjectMoveSource));
                        ui.label(&model.source);
                        ui.weak(t.text(Key::ProjectMoveDestination));
                        ui.label(&model.destination);
                    });
                ui.button(t.text(Key::ProjectImportCancel)).clicked()
            });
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
                ui.spacing_mut().item_spacing.y = 8.;
                let t = self.localization;
                ui.heading(t.text(Key::ProjectDeleteTitle));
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
                ui.horizontal(|ui| {
                    if ui.button(t.text(Key::ProjectImportCancel)).clicked() {
                        action = Some(model.cancel);
                    }
                    if primary.button(ui, t.text(Key::ProjectDeleteConfirm), true) {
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
                ui.spacing_mut().item_spacing.y = 8.;
                let t = self.localization;
                ui.heading(t.text(Key::ProjectDeleteUncertainTitle));
                ui.label(t.text(Key::ProjectDeleteUncertainBody));
                ui.label(t.text(Key::ProjectDeleteOriginal));
                ui.label(&model.original);
                if let Some(path) = &model.trash_path {
                    ui.label(t.text(Key::ProjectDeletePossiblyPreserved));
                    ui.label(path);
                }
                primary.button(ui, t.text(Key::ProjectsClose), true)
            },
        );
        if response.inner || response.should_close() {
            let effect = self.presentation.dispatch(model.close);
            self.apply_effect(ui.ctx(), effect);
        }
    }

    pub(super) fn import_conflict_modal(&mut self, ui: &mut Ui, model: ImportConflictModel) {
        let mut action = None;
        let response = Modal::new(Id::unique("project-import-conflict"))
            .frame(Frame::popup(ui.style()).inner_margin(16))
            .show(ui.ctx(), |ui| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                ui.spacing_mut().item_spacing.y = 8.;
                let localization = self.localization;
                ui.heading(localization.text(Key::ProjectImportConflictTitle));
                let body = localization
                    .text(Key::ProjectImportConflictBody)
                    .replace("{count}", &model.count.to_string());
                ui.label(body);
                ui.horizontal(|ui| {
                    if ui
                        .button(localization.text(Key::ProjectImportReplace))
                        .clicked()
                    {
                        action = Some(model.replace);
                    }
                    if ui
                        .button(localization.text(Key::ProjectImportRename))
                        .clicked()
                    {
                        action = Some(model.rename);
                    }
                    if ui
                        .button(localization.text(Key::ProjectImportCancel))
                        .clicked()
                    {
                        action = Some(model.cancel);
                    }
                });
            });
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
        let id = Id::unique("project-manager");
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
                .frame(Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            stage,
            Fields::Preserve,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 490.));
                ui.spacing_mut().item_spacing = vec2(8., 7.);
                ui.visuals_mut().text_cursor.blink = false;
                ui.heading(localization.text(if let Some(dialog) = model.root_dialog {
                    if dialog.remove {
                        Key::ProjectRootRemove
                    } else {
                        Key::ProjectRootRelink
                    }
                } else if model.add_root_only {
                    Key::ProjectAddRootTitle
                } else {
                    Key::ProjectsTitle
                }));
                if let Some(key) = model.busy {
                    ui.colored_label(color(self.palette.muted), localization.text(key));
                }
                if let Some(key) = model.notice {
                    ui.label(localization.text(key));
                }
                ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 130.).max(120.))
                    .show_island(ui, |ui| {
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
                                        self.root_path_form(ui, &model, &mut actions);
                                    }
                                    if primary.button(
                                        ui,
                                        localization.text(if dialog.remove {
                                            Key::ProjectRootConfirmRemove
                                        } else {
                                            Key::ProjectRootConfirmRelink
                                        }),
                                        dialog.remove || !model.root_path.is_empty(),
                                    ) {
                                        actions.push(ProjectAction::ConfirmRootChange);
                                    }
                                }
                                return;
                            }
                            if model.add_root_only {
                                self.root_form(ui, &model, &mut actions, Some(primary));
                                return;
                            }
                            ui.label(localization.text(Key::ProjectsSaved));
                            if model.projects.is_empty() {
                                ui.weak(localization.text(Key::ProjectsEmpty));
                            }
                            ScrollArea::vertical()
                                .id_salt("saved-projects")
                                .max_height(130.)
                                .show_island(ui, |ui| {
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
                                        if ui.selectable_label(active, text).clicked() {
                                            actions.push(ProjectAction::Open(project.id()));
                                        }
                                    }
                                });
                            ui.separator();
                            ui.label(localization.text(Key::ProjectName));
                            let mut project_name = model.project_name.to_owned();
                            ui.horizontal(|ui| {
                                if ui
                                    .add(
                                        TextEdit::singleline(&mut project_name)
                                            .id_salt("new-project-name")
                                            .desired_width((ui.available_width() - 90.).max(100.))
                                            .hint_text(localization.text(Key::ProjectNameHint)),
                                    )
                                    .changed()
                                {
                                    actions
                                        .push(ProjectAction::EditProjectName(project_name.clone()));
                                }
                                if ui
                                    .add_enabled(
                                        !project_name.trim().is_empty(),
                                        Button::new(localization.text(Key::ProjectCreate)),
                                    )
                                    .clicked()
                                {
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
                                    .max_height(105.)
                                    .show_island(ui, |ui| {
                                        for root in project.roots() {
                                            ui.label(root.name());
                                            ui.weak(crate::presentation::display_native_path(
                                                root.path(),
                                            ));
                                            ui.add_enabled_ui(
                                                model.root_management_enabled,
                                                |ui| {
                                                    ui.horizontal_wrapped(|ui| {
                                                        if ui
                                                            .button(
                                                                localization
                                                                    .text(Key::ProjectRootRelink),
                                                            )
                                                            .clicked()
                                                        {
                                                            actions.push(
                                                                ProjectAction::ManageRoot(
                                                                    root.id(),
                                                                    false,
                                                                ),
                                                            );
                                                        }
                                                        if ui
                                                            .button(
                                                                localization
                                                                    .text(Key::ProjectRootRetry),
                                                            )
                                                            .clicked()
                                                        {
                                                            actions.push(ProjectAction::CheckRoot(
                                                                root.id(),
                                                            ));
                                                        }
                                                        if ui
                                                            .button(
                                                                localization
                                                                    .text(Key::MaterialsOpen),
                                                            )
                                                            .clicked()
                                                        {
                                                            actions.push(ProjectAction::Materials(
                                                                root.id(),
                                                            ));
                                                        }
                                                        if ui
                                                            .button(
                                                                localization
                                                                    .text(Key::ProjectRootRemove),
                                                            )
                                                            .clicked()
                                                        {
                                                            actions.push(
                                                                ProjectAction::ManageRoot(
                                                                    root.id(),
                                                                    true,
                                                                ),
                                                            );
                                                        }
                                                    });
                                                },
                                            );
                                        }
                                    });
                                self.root_form(ui, &model, &mut actions, None);
                            }
                        });
                    });
                ui.separator();
                ui.with_layout(
                    eframe::egui::Layout::right_to_left(eframe::egui::Align::Center),
                    |ui| {
                        if ui
                            .add_enabled(
                                model.busy.is_none(),
                                Button::new(localization.text(if model.root_dialog.is_some() {
                                    Key::ProjectImportCancel
                                } else {
                                    Key::ProjectsClose
                                })),
                            )
                            .clicked()
                        {
                            actions.push(ProjectAction::Close);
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
        actions: &mut Vec<ProjectAction>,
        primary: Option<&mut Primary>,
    ) {
        let localization = self.localization;
        ui.label(localization.text(Key::ProjectRootName));
        let mut root_name = model.root_name.to_owned();
        if ui
            .add(
                TextEdit::singleline(&mut root_name)
                    .id_salt("new-root-name")
                    .desired_width(f32::INFINITY)
                    .hint_text(localization.text(Key::ProjectRootNameHint)),
            )
            .changed()
        {
            actions.push(ProjectAction::EditRootName(root_name.clone()));
        }
        self.root_path_form(ui, model, actions);
        ui.weak(localization.text(Key::ProjectRootDescription));
        let enabled = !root_name.trim().is_empty() && !model.root_path.is_empty();
        let label = localization.text(Key::ProjectAddRoot);
        let submit = if let Some(primary) = primary {
            primary.button(ui, label, enabled)
        } else {
            ui.add_enabled(enabled, Button::new(label)).clicked()
        };
        if submit {
            actions.push(ProjectAction::AddRoot);
        }
    }

    fn root_path_form(
        &self,
        ui: &mut Ui,
        model: &ProjectManagerModel<'_>,
        actions: &mut Vec<ProjectAction>,
    ) {
        let localization = self.localization;
        ui.label(localization.text(Key::ProjectRootPath));
        let mut path = model.root_path.to_owned();
        ui.horizontal(|ui| {
            let chooser_width = if cfg!(any(target_os = "linux", windows)) {
                92.
            } else {
                0.
            };
            if ui
                .add(
                    TextEdit::singleline(&mut path)
                        .id_salt("new-root-path")
                        .desired_width((ui.available_width() - chooser_width).max(100.))
                        .hint_text(localization.text(Key::ProjectRootPathHint)),
                )
                .changed()
            {
                actions.push(ProjectAction::EditRootPath(path.clone()));
            }
            if cfg!(any(target_os = "linux", windows))
                && ui.button(localization.text(Key::ProjectBrowse)).clicked()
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
