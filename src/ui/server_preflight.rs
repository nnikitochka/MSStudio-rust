//! Один запуск, один снимок диагностики, одна модаль. UI не читает ОС.
use eframe::egui::{Frame, Id, Ui};
use msstudio::{
    projects::{
        Check, LaunchWarning, PluginLoadPhase, ProcessIdentity, ProcessOwner, ServerLaunch,
        ServerPreflight,
    },
    terminal::TabId,
};

use super::{Studio, modal_action};
use crate::{
    localization::{Key, Localization},
    presentation::NotificationSource,
};
use msstudio_projects::plugin_graph::{GraphIssueKind, PluginIssueReport};

const PLUGIN_ISSUES_PER_PAGE: usize = 16;

struct Pending {
    id: u64,
    launch: ServerLaunch,
    previous: Option<TabId>,
    owned_processes: Vec<(ProcessIdentity, TabId)>,
    check_plugins: bool,
}

struct Conflict {
    pending: Pending,
    result: ServerPreflight,
    plugin_page: usize,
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
    PluginPage(usize),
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
            self.project_io.cancel_server_preflight();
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
        self.submit_preflight_with_warning(context, launch, LaunchWarning::default(), false)
    }

    fn submit_preflight_with_warning(
        &mut self,
        context: &eframe::egui::Context,
        launch: ServerLaunch,
        approval: LaunchWarning,
        recheck_plugins: bool,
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
        // Продолжение/Retry не теряет уже проверяемый этап, даже если watcher
        // ещё не опубликовал свежий снимок после внешнего изменения плагинов.
        let check_plugins = recheck_plugins
            || approval.plugins.is_some()
            || self.presentation.has_known_launch_plugins(&current);
        if !self.project_io.submit_server_preflight(
            &self.io_host,
            id,
            launch,
            approval,
            check_plugins,
        ) {
            return false;
        }
        self.server_preflight.pending = Some(Pending {
            id,
            launch: *current,
            previous,
            owned_processes,
            check_plugins,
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
            Ok(result) if result.needs_input() => {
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
                self.server_preflight.conflict = Some(Conflict {
                    pending,
                    result,
                    plugin_page: 0,
                });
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
        let possible = !conflict.result.blocked() && conflict.result.needs_input();
        let plugin_report = match &conflict.result.plugins {
            Check::Possible(report) => Some(report.as_ref()),
            _ => None,
        };
        let response = modal_action::bounded::Dialog {
            id: Id::unique("server-launch-conflict"),
            frame: Frame::popup(ui.style()),
            width: 440.,
            title: l.text(if plugin_report.is_some() {
                Key::ServerPreflightPluginsTitle
            } else if possible {
                Key::ServerPreflightPossibleTitle
            } else {
                Key::ServerPreflightTitle
            }),
            actions: [
                Some((Choice::Cancel, l.text(Key::TerminalCancel))),
                possible.then(|| (Choice::Continue, l.text(Key::ServerPreflightContinue))),
                Some((Choice::Retry, l.text(Key::ServerPreflightRetry))),
            ],
            default: Some(2),
        }
        .show(
            context,
            Some(Id::unique(("server-launch-retry", conflict.pending.id))),
            |ui, primary| {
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
                if let Some(report) = plugin_report {
                    return plugin_warning(ui, primary, l, report, conflict.plugin_page);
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
                choice
            },
        );
        let choice = response
            .inner
            .or_else(|| response.should_close().then_some(Choice::Cancel));
        let Some(choice) = choice else {
            return;
        };
        if let Choice::PluginPage(page) = choice {
            if let Some(conflict) = &mut self.server_preflight.conflict {
                conflict.plugin_page = page;
            }
            context.request_repaint();
            return;
        }
        let Some(conflict) = self.server_preflight.conflict.take() else {
            return;
        };
        match choice {
            Choice::Retry => {
                if !self.submit_preflight_with_warning(
                    context,
                    conflict.pending.launch,
                    conflict.result.acknowledged(),
                    conflict.pending.check_plugins,
                ) {
                    self.presentation.session_notice(Key::ServerPreflightFailed);
                }
            }
            Choice::Continue => {
                if let Some(approval) = conflict.result.accept_current_warning()
                    && !self.submit_preflight_with_warning(
                        context,
                        conflict.pending.launch,
                        approval,
                        conflict.pending.check_plugins,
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
            Choice::PluginPage(_) => unreachable!("страница не закрывает диалог"),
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

fn plugin_warning(
    ui: &mut Ui,
    primary: &mut modal_action::Primary,
    l: Localization,
    report: &PluginIssueReport,
    page: usize,
) -> Option<Choice> {
    ui.label(l.text(Key::ServerPreflightPluginsHelp));
    if !report.complete {
        ui.label(l.text(Key::ServerPreflightPluginsIncomplete));
    }
    let count = report.issues.len();
    let pages = count.div_ceil(PLUGIN_ISSUES_PER_PAGE).max(1);
    let page = page.min(pages - 1);
    let start = page * PLUGIN_ISSUES_PER_PAGE;
    let end = (start + PLUGIN_ISSUES_PER_PAGE).min(count);
    // Даже у патологической сборки число рисуемых строк ограничено.
    // Кнопки повторной проверки и запуска остаются закреплены за пределами списка.
    let mut choice = None;
    if pages > 1 {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{}–{} / {count}", start + 1, end));
            if primary.secondary_button(ui, l.text(Key::ServerPreflightPluginPrevious), page > 0) {
                choice = Some(Choice::PluginPage(page.saturating_sub(1)));
            }
            if primary.secondary_button(
                ui,
                l.text(Key::ServerPreflightPluginNext),
                page + 1 < pages,
            ) {
                choice = Some(Choice::PluginPage(page + 1));
            }
        });
    }
    for issue in &report.issues[start..end] {
        let description = l.text(match issue.kind {
            GraphIssueKind::MissingRequired => Key::ServerPreflightPluginMissing,
            GraphIssueKind::DisabledRequired => Key::ServerPreflightPluginDisabled,
            GraphIssueKind::AmbiguousRequired => Key::ServerPreflightPluginAmbiguous,
            GraphIssueKind::UnknownRequired => Key::ServerPreflightPluginUnknown,
            GraphIssueKind::MissingBootstrapProvider => Key::ServerPreflightPluginBootstrapProvider,
            GraphIssueKind::LegacyHardCycle => Key::ServerPreflightPluginLegacyCycle,
            GraphIssueKind::PaperOrderCycle => Key::ServerPreflightPluginOrderCycle,
            GraphIssueKind::PaperOptionalOrderCycle => Key::ServerPreflightPluginOptionalCycle,
            GraphIssueKind::HardDependencyCycle => Key::ServerPreflightPluginPresenceCycle,
        });
        let phase = issue.phase.map(|phase| {
            l.text(match phase {
                PluginLoadPhase::Bootstrap => Key::ServerPreflightPluginBootstrap,
                PluginLoadPhase::Server => Key::ServerPreflightPluginServer,
            })
        });
        let line = if let Some(phase) = phase {
            format!(
                "{} → {}: {description} ({phase})",
                issue.source, issue.target
            )
        } else {
            format!("{} → {}: {description}", issue.source, issue.target)
        };
        ui.label(line);
    }
    choice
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
            check_plugins: false,
        });
        assert!(flow.finish(stale).is_none());
        assert_eq!(flow.finish(current).unwrap().id, current);
        assert!(flow.finish(current).is_none());
    }
}
