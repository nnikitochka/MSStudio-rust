//! Завершение сохранения перед уходом из вкладки, проекта или окна.
use std::time::{Duration, Instant};

use eframe::egui::{Context, Frame, Id, Modal, Ui, ViewportCommand};

use crate::{
    localization::Key,
    presentation::{Action, EditExit, ProjectAction, WindowAction},
    workspace::FileId,
};

use super::{
    Studio,
    modal_action::{self, Fields},
};

const EXIT_WAIT: Duration = Duration::from_secs(5);

pub(super) struct PendingExit {
    intent: EditExit,
    files: Vec<FileId>,
    deadline: Instant,
    confirm_stale_exit: bool,
}

impl Studio {
    #[cfg(test)]
    pub(in crate::ui) fn ui_lab_pending_exit(&mut self, context: &Context, timeout: bool) {
        self.begin_edit_exit(
            context,
            EditExit::Action(Action::Window(WindowAction::Close)),
            Vec::new(),
        );
        if timeout {
            self.pending_edit_exit.as_mut().unwrap().deadline = Instant::now();
        }
    }
    pub(super) fn guard_action(&mut self, context: &Context, action: Action) -> bool {
        if action == Action::Window(WindowAction::Close) {
            self.terminal.cancel_restart();
        }
        if self.presentation.file_mutation_running()
            && action == Action::Window(WindowAction::Close)
        {
            return true;
        }
        if action == Action::Window(WindowAction::Close)
            && let Some(server) = self.terminal.live_server_tab()
        {
            // До завершения Java нельзя использовать обычное закрытие PTY,
            // которое может принудительно оборвать долгий shutdown.
            let effect = self
                .presentation
                .dispatch(Action::ShowServerConsole(server));
            self.apply_effect(context, effect);
            self.presentation
                .session_notice(Key::TerminalStopBeforeWindowClose);
            context.request_repaint();
            return true;
        }
        if action == Action::Window(WindowAction::Close) && self.terminal.requires_window_close() {
            self.terminal
                .confirm_close(super::terminal::Close::Window, context);
            return true;
        }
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
                confirm_stale_exit: false,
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

    pub(super) fn pump_nbt(&mut self, context: &Context) {
        if let Some((id, outcome)) = self.project_io.take_nbt(&self.io_host)
            && self.presentation.finish_nbt_job(id, outcome)
        {
            context.request_repaint();
        }
        if !self.project_io.nbt_pending()
            && !self.project_io.saving()
            && !self.project_io.project_pending()
        {
            let now = Instant::now();
            let (job, wake) = self.presentation.next_nbt_job(now);
            if let Some(job) = job {
                self.project_io.submit_nbt(&self.io_host, job);
            } else if let Some(wake) = wake {
                context.request_repaint_after(wake.saturating_duration_since(now));
            }
        }
    }

    pub(super) fn pump_autosave(&mut self, context: &Context) {
        // Logic вызывается и в свёрнутом окне, где рендер не работает.
        if let Some(saved) = self.project_io.take_saved(&self.io_host)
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
                self.project_io.submit_save(&self.io_host, job);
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
        if self.presentation.nbt_pending_exit(&pending.files) {
            let saving = self.presentation.nbt_busy_exit(&pending.files);
            let mut discard = false;
            let response = modal_action::show(
                Modal::new(Id::unique("nbt-editor-exit"))
                    .frame(Frame::popup(ui.style()).inner_margin(16)),
                ui.ctx(),
                None,
                Fields::Preserve,
                |ui, primary| {
                    let t = self.localization;
                    ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                    ui.heading(t.text(Key::NbtDirtyTitle));
                    ui.label(t.text(if saving {
                        Key::NbtSaving
                    } else {
                        Key::NbtDirtyDescription
                    }));
                    let cancel_label = t.text(Key::EditorFlushCancel);
                    let cancel = primary
                        .secondary(
                            ui,
                            cancel_label,
                            true,
                            eframe::egui::Button::new(cancel_label),
                        )
                        .1;
                    let discard_label = t.text(Key::NbtDiscard);
                    discard = primary
                        .secondary(
                            ui,
                            discard_label,
                            !saving,
                            eframe::egui::Button::new(discard_label),
                        )
                        .1;
                    cancel
                },
            );
            if response.inner || response.should_close() {
                self.pending_edit_exit = None;
                ui.ctx().request_repaint();
            } else if discard {
                self.presentation.discard_nbt_edits(&pending.files);
                ui.ctx().request_repaint();
            }
            return;
        }
        let (failure, durable) = self.presentation.edit_blockers(&pending.files);
        let expired = Instant::now() >= pending.deadline;
        let stale = self
            .presentation
            .stale_exit_files(&pending.files)
            .filter(|_| !self.project_io.saving() && !self.project_io.project_pending());
        let mut copy = None;
        let mut confirm = false;
        let mut discard = false;
        let mut retry = false;
        let mut leave = false;
        let mut cancel = false;
        let can_leave_recorded = !self.project_io.saving()
            || expired
                && matches!(
                    pending.intent,
                    EditExit::Action(Action::Window(WindowAction::Close))
                );
        let can_leave = durable && (failure || expired) && can_leave_recorded;
        let id = Id::unique("editor-autosave-exit");
        let stage = if stale.is_some() {
            pending
                .confirm_stale_exit
                .then(|| id.with(("stale-final", &pending.files)))
        } else if failure != can_leave {
            Some(id.with((if failure { "retry" } else { "leave" }, &pending.files)))
        } else {
            None
        };
        let response = modal_action::show(
            Modal::new(id).frame(Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            stage,
            Fields::Preserve,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                modal_action::dialog_style(ui);
                let t = self.localization;
                modal_action::title(ui, t.text(Key::EditorFlushTitle));
                if let Some(stale) = &stale {
                    if pending.confirm_stale_exit {
                        ui.label(t.text(Key::EditorStaleConfirmDescription));
                    } else {
                        ui.label(t.text(Key::EditorStaleDescription));
                        eframe::egui::ScrollArea::vertical()
                            .max_height(150.)
                            .show(ui, |ui| {
                                for (file, name) in stale {
                                    let label =
                                        t.text(Key::EditorStaleCopy).replace("{file}", name);
                                    if primary
                                        .secondary(
                                            ui,
                                            &label,
                                            true,
                                            eframe::egui::Button::new(&label),
                                        )
                                        .1
                                    {
                                        copy = Some(*file);
                                    }
                                }
                            });
                    }
                    modal_action::footer(ui, |ui| {
                        cancel = primary.secondary_button(ui, t.text(Key::EditorFlushCancel), true);
                        if pending.confirm_stale_exit {
                            discard = primary.destructive_button(
                                ui,
                                t.text(Key::EditorStaleConfirmExit),
                                true,
                            );
                        } else {
                            confirm =
                                primary.secondary_button(ui, t.text(Key::EditorStaleExit), true);
                        }
                    });
                    return;
                }
                ui.label(t.text(if failure && durable {
                    Key::EditorFlushDurable
                } else if failure {
                    Key::EditorFlushBlocked
                } else if expired {
                    Key::EditorFlushTimeout
                } else {
                    Key::EditorFlushPending
                }));
                modal_action::footer(ui, |ui| {
                    let label = t.text(Key::EditorFlushCancel);
                    let (_response, activated) =
                        primary.secondary(ui, label, true, modal_action::dialog_button(label));
                    #[cfg(test)]
                    crate::ui::test_support::ui_lab::observe::response(
                        ui,
                        "dialog.save.cancel",
                        &_response,
                    );
                    cancel = activated;
                    if failure {
                        retry = if stage.is_some() {
                            primary.footer_button(ui, t.text(Key::EditorRetry), true)
                        } else {
                            primary.secondary_button(ui, t.text(Key::EditorRetry), true)
                        };
                    }
                    // Нельзя закрыть буфер, если свежая версия известна только в памяти.
                    if can_leave {
                        leave = if stage.is_some() {
                            primary.footer_button(ui, t.text(Key::EditorFlushLeave), true)
                        } else {
                            primary.secondary_button(ui, t.text(Key::EditorFlushLeave), true)
                        };
                    }
                });
            },
        );
        if response.should_close() {
            cancel = true;
        }
        if let Some(file) = copy {
            let effect = self.presentation.copy_stale_draft(file);
            self.apply_effect(ui.ctx(), effect);
            ui.ctx().request_repaint();
            return;
        }
        if cancel {
            self.pending_edit_exit = None;
        } else if discard && stale.is_some() && pending.confirm_stale_exit {
            // Это именно подтверждённое оставление старого RAM-буфера. Не
            // пишем в другой корень и не удаляем ни одной записи recovery.
            self.continue_edit_exit(ui.ctx());
        } else if confirm && stale.is_some() {
            if let Some(pending) = self.pending_edit_exit.as_mut() {
                pending.confirm_stale_exit = true;
            }
        } else if retry {
            self.presentation.edit_retry(&pending.files);
            if let Some(pending) = self.pending_edit_exit.as_mut() {
                pending.deadline = Instant::now() + EXIT_WAIT;
            }
        } else if leave {
            self.continue_edit_exit(ui.ctx());
        }
        if retry || leave || cancel || confirm || discard || copy.is_some() {
            ui.ctx().request_repaint();
        }
    }
}

/// Быстрое отпускание Ctrl может попасть в тот же кадр, что и нажатие S.
/// Проверяем модификаторы самого события, а не итоговое состояние клавиатуры.
pub(super) fn consume_nbt_save_key(events: &mut Vec<eframe::egui::Event>) -> bool {
    use eframe::egui::{Event, Key};
    let mut consumed = false;
    events.retain(|event| {
        let save = matches!(
            event,
            Event::Key {
                key: Key::S,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } if modifiers.ctrl && !modifiers.shift && !modifiers.alt && !modifiers.mac_cmd
        );
        consumed |= save;
        !save
    });
    consumed
}

#[cfg(test)]
mod nbt_shortcut_tests {
    use super::*;
    use eframe::egui::{Event, Key, Modifiers};

    fn s(pressed: bool, modifiers: Modifiers, repeat: bool) -> Event {
        Event::Key {
            key: Key::S,
            physical_key: Some(Key::S),
            pressed,
            repeat,
            modifiers,
        }
    }

    #[test]
    fn nbt_save_uses_modifier_at_press_even_if_ctrl_was_released_in_this_frame() {
        let release = s(false, Modifiers::NONE, false);
        let paste = Event::Paste("42L".into());
        let alternatives = [
            s(true, Modifiers::SHIFT | Modifiers::CTRL, false),
            s(true, Modifiers::ALT | Modifiers::CTRL, false),
            s(true, Modifiers::NONE, false),
            s(true, Modifiers::CTRL, true),
        ];
        let mut events = vec![
            paste.clone(),
            s(true, Modifiers::CTRL, false),
            release.clone(),
        ];
        events.extend(alternatives.clone());
        assert!(consume_nbt_save_key(&mut events));
        let mut remaining = vec![paste, release];
        remaining.extend(alternatives);
        assert_eq!(events, remaining);
        assert!(!consume_nbt_save_key(&mut events));
    }
}
