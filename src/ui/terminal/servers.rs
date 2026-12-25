//! Сопоставление запуска с вкладкой PTY; shell-сеансы не меняют владельца.
use super::*;

pub(in crate::ui) enum RunSlot {
    Ready,
    Previous,
    Unavailable,
    Finishing,
    Starting(TabId),
    Running(TabId),
    Stopping(TabId),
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
            Some(tab) => match tab.value.session.status() {
                Status::Starting => RunSlot::Starting(tab.id),
                Status::Running { .. } => RunSlot::Running(tab.id),
                Status::Stopping | Status::Closing => RunSlot::Stopping(tab.id),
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

    pub(in crate::ui) fn live_server_tab(&self) -> Option<TabId> {
        self.sessions
            .tabs()
            .iter()
            .find(|tab| tab.value.server.is_some() && tab.value.session.status().live())
            .map(|tab| tab.id)
    }

    pub(in crate::ui) fn stop_server(&self, id: TabId) {
        if let Some(tab) = self
            .sessions
            .get(id)
            .filter(|tab| !tab.retiring && tab.value.server.is_some())
        {
            tab.value.session.terminate();
        }
    }
}
