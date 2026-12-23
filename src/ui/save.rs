//! Завершение сохранения перед уходом из вкладки, проекта или окна.
use std::time::{Duration, Instant};

use eframe::egui::{Context, Frame, Id, Modal, Ui, ViewportCommand};

use crate::{
    localization::Key,
    presentation::{Action, EditExit, ProjectAction, WindowAction},
    workspace::FileId,
};

use super::Studio;

const EXIT_WAIT: Duration = Duration::from_secs(5);

pub(super) struct PendingExit {
    intent: EditExit,
    files: Vec<FileId>,
    deadline: Instant,
}

impl Studio {
    pub(super) fn guard_action(&mut self, context: &Context, action: Action) -> bool {
        if self.close_permitted && action == Action::Window(WindowAction::Close) {
            return false;
        }
        let Some(files) = self.presentation.edit_action_files(action) else {
            return false;
        };
        self.begin_edit_exit(context, EditExit::Action(action), files);
        true
    }

    pub(super) fn apply_project_action(&mut self, context: &Context, action: ProjectAction) {
        if let Some(files) = self.presentation.edit_project_files(&action) {
            self.begin_edit_exit(context, EditExit::Project(action), files);
        } else {
            let effect = self.presentation.dispatch_project(action);
            self.apply_effect(context, effect);
        }
    }

    fn begin_edit_exit(&mut self, context: &Context, intent: EditExit, files: Vec<FileId>) {
        if self.pending_edit_exit.is_none() {
            self.pending_edit_exit = Some(PendingExit {
                intent,
                files,
                deadline: Instant::now() + EXIT_WAIT,
            });
            context.request_repaint();
        }
    }

    fn continue_edit_exit(&mut self, context: &Context) {
        let Some(pending) = self.pending_edit_exit.take() else {
            return;
        };
        match pending.intent {
            EditExit::Action(action) => {
                if action == Action::Window(WindowAction::Close) {
                    self.close_permitted = true;
                }
                let effect = self.presentation.dispatch(action);
                self.apply_effect(context, effect);
            }
            EditExit::Project(action) => {
                let effect = self.presentation.dispatch_project(action);
                self.apply_effect(context, effect);
            }
        }
        context.request_repaint();
    }

    pub(super) fn pump_autosave(&mut self, context: &Context) {
        // Logic вызывается и в свёрнутом окне, где рендер не работает.
        if let Some(saved) = self.project_io.take_saved(context)
            && self.presentation.finish_save(saved)
        {
            context.request_repaint();
        }

        if context.input(|input| input.viewport().close_requested())
            && !self.close_permitted
            && self.guard_action(context, Action::Window(WindowAction::Close))
        {
            context.send_viewport_cmd(ViewportCommand::CancelClose);
        }

        if self
            .pending_edit_exit
            .as_ref()
            .is_some_and(|exit| !self.presentation.edit_pending(&exit.files))
        {
            self.continue_edit_exit(context);
        }

        if !self.project_io.saving() && !self.project_io.project_pending() {
            let now = Instant::now();
            let (job, wake) = self
                .presentation
                .next_save(now, self.pending_edit_exit.is_some());
            if let Some(job) = job {
                self.project_io.submit_save(context, job);
            } else if let Some(wake) = wake {
                context.request_repaint_after(wake.saturating_duration_since(now));
            }
        }

        if let Some(pending) = &self.pending_edit_exit {
            let now = Instant::now();
            if now < pending.deadline {
                // Только предельный срок модальности, не периодический опрос диска.
                context.request_repaint_after(pending.deadline.saturating_duration_since(now));
            }
        }
    }

    pub(super) fn edit_exit_modal(&mut self, ui: &mut Ui) {
        let Some(pending) = &self.pending_edit_exit else {
            return;
        };
        let (failure, durable) = self.presentation.edit_blockers(&pending.files);
        let expired = Instant::now() >= pending.deadline;
        let mut retry = false;
        let mut leave = false;
        let mut cancel = false;
        let response = Modal::new(Id::unique("editor-autosave-exit"))
            .frame(Frame::popup(ui.style()).inner_margin(16))
            .show(ui.ctx(), |ui| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                ui.spacing_mut().item_spacing.y = 8.;
                let t = self.localization;
                ui.heading(t.text(Key::EditorFlushTitle));
                ui.label(t.text(if failure && durable {
                    Key::EditorFlushDurable
                } else if failure {
                    Key::EditorFlushBlocked
                } else if expired {
                    Key::EditorFlushTimeout
                } else {
                    Key::EditorFlushPending
                }));
                ui.horizontal(|ui| {
                    cancel = ui.button(t.text(Key::EditorFlushCancel)).clicked();
                    if failure {
                        retry = ui.button(t.text(Key::EditorRetry)).clicked();
                    }
                    // Нельзя закрыть буфер, если свежая версия известна только в памяти.
                    let can_leave_recorded = !self.project_io.saving()
                        || expired
                            && matches!(
                                pending.intent,
                                EditExit::Action(Action::Window(WindowAction::Close))
                            );
                    if durable && (failure || expired) && can_leave_recorded {
                        leave = ui.button(t.text(Key::EditorFlushLeave)).clicked();
                    }
                });
            });
        if response.should_close() {
            cancel = true;
        }
        if retry {
            self.presentation.edit_retry(&pending.files);
            if let Some(pending) = self.pending_edit_exit.as_mut() {
                pending.deadline = Instant::now() + EXIT_WAIT;
            }
        } else if leave {
            self.continue_edit_exit(ui.ctx());
        } else if cancel {
            self.pending_edit_exit = None;
        }
        if retry || leave || cancel {
            ui.ctx().request_repaint();
        }
    }
}
