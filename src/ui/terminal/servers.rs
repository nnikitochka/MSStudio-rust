//! Сопоставление запуска с вкладкой PTY; shell-сеансы не меняют владельца.
use super::*;

pub(in crate::ui) use msstudio_app::server_lifecycle::RunSlot;

impl Pane {
    fn server_tab<'a>(
        sessions: &'a Sessions<TerminalTab>,
        binding: &RootBinding,
    ) -> Option<&'a Tab<TerminalTab>> {
        // Один и тот же канонический каталог может быть открыт в двух
        // проектах. Проверяем путь, а не только ID логической ссылки.
        sessions.tabs_in(SessionGroup::Server).find(|tab| {
            !tab.retiring
                && tab
                    .value
                    .server
                    .as_ref()
                    .is_some_and(|target| target.binding().path() == binding.path())
        })
    }

    pub(in crate::ui) fn run_slot(&self, binding: &RootBinding) -> RunSlot {
        match Self::server_tab(&self.sessions, binding) {
            Some(tab) => self.restart.slot(tab.id, &tab.value.session),
            None if self.sessions.can_open() => RunSlot::Ready,
            None => RunSlot::Unavailable,
        }
    }

    pub(in crate::ui) fn preflight_slot(&self, binding: &RootBinding) -> Option<Option<TabId>> {
        match self.run_slot(binding) {
            RunSlot::Ready => Some(None),
            RunSlot::Previous => Some(Some(Self::server_tab(&self.sessions, binding)?.id)),
            _ => None,
        }
    }

    pub(in crate::ui) fn server_processes(
        &self,
    ) -> impl Iterator<Item = (msstudio::projects::ProcessIdentity, TabId)> + '_ {
        self.sessions
            .tabs_in(SessionGroup::Server)
            .filter(|tab| !tab.retiring)
            .filter_map(|tab| Some((tab.value.session.running_server_process()?, tab.id)))
    }

    pub(in crate::ui) fn start_server(
        &mut self,
        context: &Context,
        target: ServerLaunch,
        repository: Result<ProjectRepository, ProjectError>,
        palette: &Palette,
    ) -> bool {
        let Some(replace) = self.preflight_slot(target.binding()) else {
            return false;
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
        if self.closing_window || self.confirm.is_some() {
            return false;
        }
        let Some(tab) =
            Self::server_tab(&self.sessions, target.binding()).filter(|tab| tab.id == id)
        else {
            return false;
        };
        self.restart.begin(target, id, &tab.value.session)
    }

    pub(in crate::ui) fn restart_target(&self) -> Option<&ServerLaunch> {
        self.restart.target()
    }

    pub(in crate::ui) fn cancel_restart(&mut self) -> bool {
        self.restart.cancel()
    }

    pub(super) fn cancel_restart_of(&mut self, id: TabId) -> bool {
        self.restart.cancel_of(id)
    }

    pub(in crate::ui) fn take_ready_restart(
        &mut self,
        context: &Context,
    ) -> Result<Option<ServerLaunch>, Key> {
        self.restart.poll(
            |id| {
                self.sessions
                    .get(id)
                    .filter(|tab| !tab.retiring)
                    .map(|tab| {
                        (
                            tab.value.session.status(),
                            tab.value.session.worker_joined(),
                        )
                    })
            },
            !self.closing_window && self.confirm.is_none(),
            || context.request_repaint(),
        )
    }

    pub(in crate::ui) fn nbt_server_busy(&self, binding: &RootBinding) -> bool {
        let covers = |owner: &RootBinding| {
            let root = binding.path();
            let running = owner.path();
            root.starts_with(running) || running.starts_with(root)
        };
        self.sessions.tabs_in(SessionGroup::Server).any(|tab| {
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
            .tabs_in(SessionGroup::Server)
            .find(|tab| tab.value.session.status().live())
            .map(|tab| tab.id)
    }

    pub(in crate::ui) fn stop_server(&mut self, ctx: &Context, id: TabId) {
        if self.cancel_restart_of(id) {
            return;
        }
        if let Some(tab) = self
            .sessions
            .get(id)
            .filter(|tab| !tab.retiring && tab.group == SessionGroup::Server)
        {
            match tab.value.session.status() {
                Status::Stopping => self.confirm_close(Close::ForceServer(id), ctx),
                Status::Running { .. } => {
                    tab.value.session.terminate();
                }
                _ => {}
            }
        }
    }
}
