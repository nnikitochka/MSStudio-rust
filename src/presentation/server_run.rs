//! Модель запуска не рисует кнопки и не открывает процессы.
use std::sync::Arc;

use msstudio::projects::{CoreDetection, RootBinding, ServerCore, ServerLaunch, ServerRoot};

use super::{Effect, Presentation, ServerRootId};
use crate::localization::Key;

pub(crate) struct RunModel {
    pub binding: RootBinding,
    pub name: Arc<str>,
    pub core: Result<ServerCore, Key>,
}

impl Presentation {
    fn root_to_run(&self) -> Option<&ServerRoot> {
        let active = self.workspace.active_root()?;
        self.projects
            .active_project()?
            .roots()
            .iter()
            .find(|r| r.id() == active)
    }

    fn launch_core<'a>(&self, root: &'a ServerRoot) -> Result<&'a ServerCore, Key> {
        if !cfg!(any(target_os = "linux", target_os = "macos")) {
            return Err(Key::TerminalUnsupported);
        }
        if self.project_busy() || self.project_is_modal() {
            return Err(Key::ToolbarRunBusy);
        }
        let id = root.id();
        if self.workspace.root_binding(id) != Some(&root.binding())
            || self
                .workspace
                .root_health(id)
                .is_none_or(|health| health.unavailable())
        {
            return Err(Key::ToolbarRunUnavailableRoot);
        }
        // Только открытые вкладки, включая редакторы того же файла через
        // пересекающуюся ссылку на родительскую/вложенную сборку.
        if self.workspace.pending_sources().iter().any(|source| {
            self.workspace
                .root_binding(source.root_id())
                .is_some_and(|binding| {
                    binding.path().starts_with(root.path())
                        || root
                            .path()
                            .strip_prefix(binding.path())
                            .is_ok_and(|prefix| source.relative_path().starts_with(prefix))
                })
        }) {
            return Err(Key::ToolbarRunDirty);
        }
        match root.core() {
            Some(CoreDetection::Detected { core }) => Ok(core),
            Some(CoreDetection::Ambiguous) => Err(Key::ToolbarRunAmbiguous),
            Some(CoreDetection::Incomplete) => Err(Key::ToolbarRunIncomplete),
            _ => Err(Key::ToolbarRunUnknown),
        }
    }

    pub(super) fn server_run_model(&self) -> Option<RunModel> {
        let root = self.root_to_run()?;
        Some(RunModel {
            binding: root.binding(),
            name: root.name().into(),
            core: self.launch_core(root).cloned(),
        })
    }

    pub(super) fn request_server_launch(&mut self, root: ServerRootId) -> Effect {
        let Some(target) = self.root_to_run().filter(|target| target.id() == root) else {
            return Effect::None;
        };
        let core = match self.launch_core(target) {
            Ok(core) => core,
            Err(reason) => {
                self.session_notice(reason);
                return Effect::Changed;
            }
        };
        self.projects
            .active_project()
            .and_then(|project| {
                ServerLaunch::new(project.id(), target.binding(), core, target.name().into())
            })
            .map_or(Effect::None, |launch| Effect::StartServer(Box::new(launch)))
    }
}
