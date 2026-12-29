//! Модель запуска не рисует кнопки и не открывает процессы.
use std::{path::Path, sync::Arc};

use crate::domain::projects::{
    CoreDetection, ProjectFileId, ProjectId, RootBinding, ServerCore, ServerLaunch, ServerRoot,
};

use super::{Effect, Presentation, ServerRootId};
use crate::localization::Key;

pub struct RunModel {
    pub project: ProjectId,
    pub binding: RootBinding,
    pub name: Arc<str>,
    pub core: Result<ServerCore, Key>,
    pub settings_available: bool,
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
        if !cfg!(any(windows, target_os = "linux", target_os = "macos")) {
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
            Some(CoreDetection::Unknown) => Err(Key::ToolbarRunUnknown),
            None => Err(Key::ToolbarRunInspecting),
        }
    }

    pub(super) fn server_run_model(&self) -> Option<RunModel> {
        let root = self.root_to_run()?;
        Some(RunModel {
            project: self.projects.active_project()?.id(),
            binding: root.binding(),
            name: root.name().into(),
            core: self.launch_core(root).cloned(),
            settings_available: self.root_actions_available()
                && root.artifacts().is_some()
                && self.workspace.root_binding(root.id()) == Some(&root.binding()),
        })
    }

    pub fn restart_binding_matches(&self, target: &ServerLaunch) -> bool {
        self.projects
            .active_project()
            .is_some_and(|p| p.id() == target.project())
            && self.root_to_run().is_some_and(|root| {
                &root.binding() == target.binding() && root.run_settings() == target.settings()
            })
    }

    /// Только подсказка о наличии уже известных дескрипторов. Сам отчёт
    /// перед запуском строится по свежей инспекции на рабочем потоке.
    pub fn has_known_launch_plugins(&self, target: &ServerLaunch) -> bool {
        self.restart_binding_matches(target)
            && self.root_to_run().is_some_and(|root| {
                root.confirmed_artifacts()
                    .is_some_and(|artifacts| !artifacts.plugins().is_empty())
            })
    }

    pub fn revalidate_restart(&mut self, target: &ServerLaunch) -> Option<Box<ServerLaunch>> {
        if !self.restart_binding_matches(target) {
            return None;
        }
        match self.request_server_launch(target.binding().id()) {
            Effect::StartServer(current) if current.as_ref() == target => Some(current),
            _ => None,
        }
    }

    pub fn open_preflight_config(&mut self, launch: &ServerLaunch, path: &Path) -> Effect {
        if !self.restart_binding_matches(launch) || self.project_busy() || self.project_is_modal() {
            return Effect::None;
        }
        let source = ProjectFileId::new(launch.binding().id(), path.to_owned());
        let Some(file) = self.workspace.project_file_for_open(&source) else {
            return Effect::None;
        };
        self.open_file(file)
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
                ServerLaunch::new(
                    project.id(),
                    target.binding(),
                    core,
                    target.name().into(),
                    target.run_settings().cloned(),
                )
            })
            .map_or(Effect::None, |launch| Effect::StartServer(Box::new(launch)))
    }
}
