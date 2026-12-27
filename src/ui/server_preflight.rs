//! Один запуск, один снимок диагностики, одна модаль. UI не читает ОС.
use eframe::egui::{Id, Modal, Ui};
use msstudio::{
    projects::{
        Check, LaunchWarning, ProcessIdentity, ProcessOwner, ServerLaunch, ServerPreflight,
    },
    terminal::TabId,
};

use super::{Studio, modal_action};
use crate::{localization::Key, presentation::NotificationSource};

struct Pending {
    id: u64,
    launch: ServerLaunch,
    previous: Option<TabId>,
    owned_processes: Vec<(ProcessIdentity, TabId)>,
    allowed_warning: Option<LaunchWarning>,
}

struct Conflict {
    pending: Pending,
    result: ServerPreflight,
}

#[derive(Default)]
pub(super) struct Flow {
    last_request: u64,
    pending: Option<Pending>,
    conflict: Option<Conflict>,
}

impl Flow {
    fn next_id(&mut self) -> Option<u64> {
        self.last_request = self.last_request.checked_add(1)?;
        Some(self.last_request)
    }

    fn finish(&mut self, id: u64) -> Option<Pending> {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.id == id)
        {
            self.pending.take()
        } else {
            None
        }
    }

    pub(super) fn checking(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn has_conflict(&self) -> bool {
        self.conflict.is_some()
    }
}

#[derive(Clone, Copy)]
enum Choice {
    Retry,
    Continue,
    Config,
    WorldConfig,
    Console(TabId),
    Cancel,
}

impl Studio {
    fn preflight_allowed(&self, context: &eframe::egui::Context) -> bool {
        self.pending_edit_exit.is_none()
            && self.terminal.confirm.is_none()
            && !self.terminal.closing_window
            && !self.close_permitted
            && !self.color_preview.progress.opened()
            && !context.input(|input| input.viewport().close_requested())
    }

    fn preflight_matches(&self, pending: &Pending) -> bool {
        self.presentation.restart_binding_matches(&pending.launch)
            && self.terminal.preflight_slot(pending.launch.binding()) == Some(pending.previous)
    }

    pub(super) fn reconcile_server_preflight(&mut self, context: &eframe::egui::Context) {
        let allowed = self.preflight_allowed(context);
        if self
            .server_preflight
            .pending
            .as_ref()
            .is_some_and(|pending| !allowed || !self.preflight_matches(pending))
        {
            self.server_preflight.pending = None;
            context.request_repaint();
        }
        if self
            .server_preflight
            .conflict
            .as_ref()
            .is_some_and(|conflict| !allowed || !self.preflight_matches(&conflict.pending))
        {
            self.server_preflight.conflict = None;
            context.request_repaint();
        }
    }

    pub(super) fn submit_server_preflight(
        &mut self,
        context: &eframe::egui::Context,
        launch: ServerLaunch,
    ) -> bool {
        self.submit_preflight_with_warning(context, launch, None)
    }

    fn submit_preflight_with_warning(
        &mut self,
        context: &eframe::egui::Context,
        launch: ServerLaunch,
        allowed_warning: Option<LaunchWarning>,
    ) -> bool {
        if !self.preflight_allowed(context)
            || self.server_preflight.checking()
            || self.server_preflight.has_conflict()
            || self.presentation.nbt_saving_for(launch.binding())
        {
            return false;
        }
        let Some(previous) = self.terminal.preflight_slot(launch.binding()) else {
            return false;
        };
        let Some(current) = self.presentation.revalidate_restart(&launch) else {
            return false;
        };
        let Some(id) = self.server_preflight.next_id() else {
            return false;
        };
        let owned_processes = self.terminal.server_processes().collect();
        if !self
            .project_io
            .submit_server_preflight(&self.io_host, id, launch)
        {
            return false;
        }
        self.server_preflight.pending = Some(Pending {
            id,
            launch: *current,
            previous,
            owned_processes,
            allowed_warning,
        });
        context.request_repaint();
        true
    }

    pub(super) fn pump_server_preflight(&mut self, context: &eframe::egui::Context) {
        self.reconcile_server_preflight(context);
        let Some((id, result)) = self.project_io.take_server_preflight() else {
            return;
        };
        let Some(pending) = self.server_preflight.finish(id) else {
            return;
        };
        if !self.preflight_allowed(context)
            || !self.preflight_matches(&pending)
            || self
                .presentation
                .revalidate_restart(&pending.launch)
                .is_none()
            || self.presentation.nbt_saving_for(pending.launch.binding())
        {
            context.request_repaint();
            return;
        }
        match result {
            Ok(result)
                if result.blocked()
                    || result.warning().is_some_and(|warning| {
                        pending.allowed_warning.as_ref() != Some(&warning)
                    }) =>
            {
                if matches!(result.tcp, Check::Conflict(_)) {
                    self.presentation
                        .notify_error(NotificationSource::Terminal, Key::ServerPreflightPortNotice);
                }
                if matches!(result.world, Check::Conflict(_)) {
                    self.presentation.notify_error(
                        NotificationSource::Terminal,
                        Key::ServerPreflightWorldNotice,
                    );
                }
                self.server_preflight.conflict = Some(Conflict { pending, result });
            }
            Ok(_) => {
                if self.terminal.start_server(
                    context,
                    pending.launch,
                    self.project_io.repository(),
                    self.palette,
                ) {
                    self.activate_server_console(context);
                }
            }
            Err(_) => {
                self.presentation.session_notice(Key::ServerPreflightFailed);
                self.presentation
                    .notify_error(NotificationSource::Terminal, Key::ServerPreflightFailed);
            }
        }
        context.request_repaint();
    }

    fn owner_console(&self, pending: &Pending, process: ProcessIdentity) -> Option<TabId> {
        let tab = pending
            .owned_processes
            .iter()
            .find_map(|&(owner, tab)| (owner == process).then_some(tab))?;
        self.terminal
            .server_processes()
            .any(|pair| pair == (process, tab))
            .then_some(tab)
    }

    pub(super) fn server_preflight_modal(&mut self, ui: &mut Ui) {
        let Some(conflict) = &self.server_preflight.conflict else {
            return;
        };
        let context = ui.ctx();
        let l = self.localization;
        let possible = !conflict.result.blocked() && conflict.result.warning().is_some();
        let modal = Modal::new(Id::unique("server-launch-conflict"));
        let response = modal_action::show(
            modal,
            context,
            Some(Id::unique(("server-launch-retry", conflict.pending.id))),
            modal_action::Fields::Preserve,
            |ui, primary| {
                modal_action::dialog_style(ui);
                ui.set_width(440.0);
                modal_action::title(
                    ui,
                    l.text(if possible {
                        Key::ServerPreflightPossibleTitle
                    } else {
                        Key::ServerPreflightTitle
                    }),
                );
                let mut choice = None;
                if let Check::Conflict(tcp) | Check::Possible(tcp) = &conflict.result.tcp {
                    ui.label(format!(
                        "{} {}",
                        l.text(if matches!(conflict.result.tcp, Check::Possible(_)) {
                            Key::ServerPreflightPossiblePort
                        } else {
                            Key::ServerPreflightPort
                        }),
                        tcp.port
                    ));
                    if let Some(address) = tcp.address {
                        ui.label(address.to_string());
                    }
                    if let Some(tab) = self.preflight_owner_row(
                        ui,
                        primary,
                        &conflict.pending,
                        tcp.owner.as_ref(),
                        false,
                    ) {
                        choice = Some(Choice::Console(tab));
                    }
                }
                if let Check::Conflict(world) | Check::Possible(world) = &conflict.result.world {
                    ui.label(format!(
                        "{} {}",
                        l.text(if matches!(conflict.result.world, Check::Possible(_)) {
                            Key::ServerPreflightPossibleWorld
                        } else {
                            Key::ServerPreflightWorld
                        }),
                        crate::presentation::display_native_path(&world.path),
                    ));
                    if let Some(tab) = self.preflight_owner_row(
                        ui,
                        primary,
                        &conflict.pending,
                        world.owner.as_ref(),
                        true,
                    ) {
                        choice = Some(Choice::Console(tab));
                    }
                }
                if conflict.result.config.is_some()
                    && primary.secondary_button(ui, l.text(Key::ServerPreflightConfig), true)
                {
                    choice = Some(Choice::Config);
                }
                if conflict.result.world_config.is_some()
                    && matches!(
                        conflict.result.world,
                        Check::Conflict(_) | Check::Possible(_)
                    )
                    && primary.secondary_button(ui, l.text(Key::ServerPreflightWorldConfig), true)
                {
                    choice = Some(Choice::WorldConfig);
                }
                modal_action::footer(ui, |ui| {
                    if primary.secondary_button(ui, l.text(Key::TerminalCancel), true) {
                        choice = Some(Choice::Cancel);
                    }
                    if possible
                        && primary.secondary_button(ui, l.text(Key::ServerPreflightContinue), true)
                    {
                        choice = Some(Choice::Continue);
                    }
                    if primary.footer_button(ui, l.text(Key::ServerPreflightRetry), true) {
                        choice = Some(Choice::Retry);
                    }
                });
                choice
            },
        );
        let choice = response
            .inner
            .or_else(|| response.should_close().then_some(Choice::Cancel));
        let Some(choice) = choice else {
            return;
        };
        let Some(conflict) = self.server_preflight.conflict.take() else {
            return;
        };
        match choice {
            Choice::Retry => {
                if !self.submit_server_preflight(context, conflict.pending.launch) {
                    self.presentation.session_notice(Key::ServerPreflightFailed);
                }
            }
            Choice::Continue => {
                if !conflict.result.blocked()
                    && let Some(warning) = conflict.result.warning()
                    && !self.submit_preflight_with_warning(
                        context,
                        conflict.pending.launch,
                        Some(warning),
                    )
                {
                    self.presentation.session_notice(Key::ServerPreflightFailed);
                }
            }
            Choice::Config | Choice::WorldConfig => {
                let path = if matches!(choice, Choice::WorldConfig) {
                    conflict.result.world_config
                } else {
                    conflict.result.config
                };
                if let Some(path) = path {
                    let effect = self
                        .presentation
                        .open_preflight_config(&conflict.pending.launch, &path);
                    self.apply_effect(context, effect);
                }
            }
            Choice::Console(tab) => {
                if self.terminal.select_tab(context, tab) {
                    self.activate_server_console(context);
                }
            }
            Choice::Cancel => {}
        }
        context.request_repaint();
    }

    fn preflight_owner_row(
        &self,
        ui: &mut Ui,
        primary: &mut modal_action::Primary,
        pending: &Pending,
        owner: Option<&ProcessOwner>,
        world: bool,
    ) -> Option<TabId> {
        let l = self.localization;
        if let Some(owner) = owner {
            let text = owner.name.as_deref().map_or_else(
                || format!("PID {}", owner.pid),
                |name| format!("{name} · PID {}", owner.pid),
            );
            ui.label(text);
        } else {
            ui.label(l.text(Key::ServerPreflightOwnerUnknown));
        }
        if let Some(tab) = owner
            .and_then(ProcessOwner::identity)
            .and_then(|process| self.owner_console(pending, process))
        {
            ui.label(l.text(Key::ServerPreflightOurOwner));
            return ui
                .push_id(("server-conflict-console", world), |ui| {
                    primary.secondary_button(ui, l.text(Key::ServerPreflightConsole), true)
                })
                .inner
                .then_some(tab);
        }
        ui.label(l.text(if world {
            Key::ServerPreflightWorldHelp
        } else {
            Key::ServerPreflightPortHelp
        }));
        None
    }
}

#[cfg(test)]
mod tests {
    use msstudio::projects::{Project, ServerCore};

    use super::*;

    fn launch() -> ServerLaunch {
        let project: Project = serde_json::from_value(serde_json::json!({
            "id":1, "name":"Test", "roots":[{"id":1,"name":"Server","path":"/fixture"}]
        }))
        .unwrap();
        let core: ServerCore = serde_json::from_value(serde_json::json!({
            "kind":"paper","evidence":"bundled_distribution","jar":"test.jar","minecraft_version":"1.21.11"
        })).unwrap();
        ServerLaunch::new(
            project.id(),
            project.roots()[0].binding(),
            &core,
            "Test".into(),
            None,
        )
        .unwrap()
    }

    #[test]
    fn stale_completion_cannot_consume_replaced_intent() {
        let mut flow = Flow::default();
        let stale = flow.next_id().unwrap();
        let current = flow.next_id().unwrap();
        flow.pending = Some(Pending {
            id: current,
            launch: launch(),
            previous: None,
            owned_processes: Vec::new(),
            allowed_warning: None,
        });
        assert!(flow.finish(stale).is_none());
        assert_eq!(flow.finish(current).unwrap().id, current);
        assert!(flow.finish(current).is_none());
    }
}
