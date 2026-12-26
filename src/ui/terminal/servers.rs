//! Сопоставление запуска с вкладкой PTY; shell-сеансы не меняют владельца.
use super::*;

pub(in crate::ui) enum RunSlot {
    Ready,
    Previous,
    Unavailable,
    Finishing,
    Starting,
    Running(TabId),
    Stopping,
    Restarting(TabId),
}

pub(super) struct PendingRestart {
    previous: TabId,
    target: ServerLaunch,
}

impl Pane {
    fn server_tab(&self, binding: &RootBinding) -> Option<&Tab<TerminalTab>> {
        // Один и тот же канонический каталог может быть открыт в двух
        // проектах. Проверяем путь, а не только ID логической ссылки.
        self.sessions.tabs().iter().find(|tab| {
            !tab.retiring
                && tab
                    .value
                    .server
                    .as_ref()
                    .is_some_and(|target| target.binding().path() == binding.path())
        })
    }

    pub(in crate::ui) fn run_slot(&self, binding: &RootBinding) -> RunSlot {
        match self.server_tab(binding) {
            Some(tab)
                if self
                    .restart
                    .as_ref()
                    .is_some_and(|pending| pending.previous == tab.id) =>
            {
                RunSlot::Restarting(tab.id)
            }
            Some(tab) => match tab.value.session.status() {
                Status::Starting => RunSlot::Starting,
                Status::Running { .. } => RunSlot::Running(tab.id),
                Status::Stopping | Status::Closing => RunSlot::Stopping,
                Status::Exited(_) | Status::Failed(_) if tab.value.session.worker_done() => {
                    RunSlot::Previous
                }
                Status::Exited(_) | Status::Failed(_) => RunSlot::Finishing,
            },
            None if self.sessions.can_open() => RunSlot::Ready,
            None => RunSlot::Unavailable,
        }
    }

    pub(in crate::ui) fn start_server(
        &mut self,
        context: &Context,
        target: ServerLaunch,
        repository: Result<ProjectRepository, ProjectError>,
        palette: &Palette,
    ) -> bool {
        let replace = match self.run_slot(target.binding()) {
            RunSlot::Previous => self.server_tab(target.binding()).map(|tab| tab.id),
            RunSlot::Ready => None,
            _ => return false,
        };
        self.start_program(
            context,
            Program::Server(target),
            repository,
            palette,
            replace,
        )
    }

    pub(in crate::ui) fn begin_restart(&mut self, target: ServerLaunch, id: TabId) -> bool {
        if self.restart.is_some() || self.closing_window || self.confirm.is_some() {
            return false;
        }
        if !matches!(self.run_slot(target.binding()), RunSlot::Running(current) if current == id) {
            return false;
        }
        let Some(tab) = self.server_tab(target.binding()).filter(|tab| tab.id == id) else {
            return false;
        };
        if !tab.value.session.terminate() {
            return false;
        }
        self.restart = Some(PendingRestart {
            previous: id,
            target,
        });
        true
    }

    pub(in crate::ui) fn restart_target(&self) -> Option<&ServerLaunch> {
        self.restart.as_ref().map(|pending| &pending.target)
    }

    pub(in crate::ui) fn cancel_restart(&mut self) -> bool {
        self.restart.take().is_some()
    }

    pub(super) fn cancel_restart_of(&mut self, id: TabId) -> bool {
        self.restart
            .as_ref()
            .is_some_and(|pending| pending.previous == id)
            && self.cancel_restart()
    }

    /// Вызывается после обработки действий текущего кадра. Только успешный
    /// reap и join разрешают ровно один последующий запуск; отказ SIGTERM
    /// (снова Running), Failed и удаление старой вкладки отменяют намерение.
    pub(in crate::ui) fn take_ready_restart(
        &mut self,
        context: &Context,
    ) -> Result<Option<ServerLaunch>, Key> {
        let Some(pending) = self.restart.as_ref() else {
            return Ok(None);
        };
        let phase = self
            .sessions
            .get(pending.previous)
            .filter(|tab| !tab.retiring)
            .map(|tab| {
                (
                    tab.value.session.status(),
                    tab.value.session.worker_joined(),
                )
            });
        match phase {
            Some((Status::Stopping, _)) => Ok(None),
            Some((Status::Exited(_), false)) => {
                // Штатный terminal.poll должен присоединить уже завершившийся worker.
                context.request_repaint();
                Ok(None)
            }
            Some((Status::Exited(_), true)) if !self.closing_window && self.confirm.is_none() => {
                Ok(self.restart.take().map(|pending| pending.target))
            }
            _ => {
                self.cancel_restart();
                Err(Key::ToolbarRerunCancelled)
            }
        }
    }

    pub(in crate::ui) fn nbt_server_busy(&self, binding: &RootBinding) -> bool {
        let covers = |owner: &RootBinding| {
            let root = binding.path();
            let running = owner.path();
            root.starts_with(running) || running.starts_with(root)
        };
        self.sessions.tabs().iter().any(|tab| {
            tab.value.server.as_ref().is_some_and(|target| {
                covers(target.binding())
                    && (tab.value.session.status().live() || !tab.value.session.worker_done())
            })
        }) || self
            .restart_target()
            .is_some_and(|target| covers(target.binding()))
    }

    pub(in crate::ui) fn live_server_tab(&self) -> Option<TabId> {
        self.sessions
            .tabs()
            .iter()
            .find(|tab| tab.value.server.is_some() && tab.value.session.status().live())
            .map(|tab| tab.id)
    }

    pub(in crate::ui) fn stop_server(&mut self, id: TabId) {
        if self.cancel_restart_of(id) {
            return;
        }
        if let Some(tab) = self
            .sessions
            .get(id)
            .filter(|tab| !tab.retiring && tab.value.server.is_some())
        {
            tab.value.session.terminate();
        }
    }
}
