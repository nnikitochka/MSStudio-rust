//! Черновик диалога запуска; домен и worker не зависят от egui.
use std::sync::Arc;

use super::error_key;
use crate::domain::projects::{
    CoreDetection, JavaCandidate, JavaRuntime, MAX_MEMORY_MB, MAX_RUN_ROW_BYTES, MAX_RUN_ROWS,
    MIN_MEMORY_MB, MemoryUnit, Project, ProjectError, ProjectId, RootBinding, RunSettingsError,
    ServerCoreKind, ServerRootId, ServerRunSettings,
};
use crate::{
    localization::Key,
    presentation::{Effect, NotificationSource, Presentation, ProjectOperation},
};

mod download;
pub use download::{
    JavaCatalogEvent, JavaCatalogRequest, JavaDownloadAction, JavaDownloadModel, JavaDownloadSignal,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunSettingsTask {
    pub project: ProjectId,
    pub binding: RootBinding,
    pub epoch: u64,
    pub serial: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunSettingsTab {
    Jvm,
    Program,
    Java,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArgumentTable {
    Jvm,
    Program,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HeapKind {
    Initial,
    Maximum,
}

pub enum RunSettingsAction {
    Download(JavaDownloadAction),
    Tab(RunSettingsTab),
    ToggleHeap(HeapKind, bool),
    Memory(HeapKind, u32),
    Unit(HeapKind, MemoryUnit),
    FocusDone,
    Select(ArgumentTable, usize),
    Edit(ArgumentTable, usize, String),
    Add(ArgumentTable),
    Remove(ArgumentTable),
    Move(ArgumentTable, i8),
    SelectJava(JavaRuntime),
    OpenJavaChoices,
    CloseJavaChoices,
    Browse(&'static str),
    JavaPath(String),
    AddJavaPath,
    Reset,
    Save,
    Cancel,
}

pub(crate) struct RunSettingsDialog {
    download: Option<download::JavaDownloadDialog>,
    task: RunSettingsTask,
    expected: Option<ServerRunSettings>,
    loaded: bool,
    draft: ServerRunSettings,
    name: String,
    default_program: Vec<String>,
    tab: RunSettingsTab,
    selected: [Option<usize>; 2],
    candidates: Option<Arc<Vec<JavaCandidate>>>,
    java_refresh_pending: bool,
    manually_added: Vec<JavaCandidate>,
    java_path: String,
    notice: Option<Key>,
    focus_row: Option<(ArgumentTable, usize)>,
}

const MAX_MANUAL_CANDIDATES: usize = 16;

pub(super) struct JavaDiscoverySnapshot {
    project: ProjectId,
    binding: RootBinding,
    candidates: Arc<Vec<JavaCandidate>>,
}

impl JavaDiscoverySnapshot {
    fn matches(&self, task: &RunSettingsTask) -> bool {
        self.project == task.project && self.binding == task.binding
    }
}

pub struct RunSettingsModel<'a> {
    pub download: Option<JavaDownloadModel<'a>>,
    pub target: &'a RunSettingsTask,
    pub name: &'a str,
    pub loaded: bool,
    pub can_save: bool,
    pub draft: &'a ServerRunSettings,
    pub tab: RunSettingsTab,
    pub selected: [Option<usize>; 2],
    pub candidates: Option<&'a [JavaCandidate]>,
    pub manually_added: &'a [JavaCandidate],
    pub java_path: &'a str,
    pub busy: Option<Key>,
    pub notice: Option<Key>,
    pub focus_row: Option<(ArgumentTable, usize)>,
}

fn index(table: ArgumentTable) -> usize {
    match table {
        ArgumentTable::Jvm => 0,
        ArgumentTable::Program => 1,
    }
}
impl RunSettingsDialog {
    pub(crate) fn download_open(&self) -> bool {
        self.download.is_some()
    }

    fn rows(&mut self, table: ArgumentTable) -> &mut Vec<String> {
        match table {
            ArgumentTable::Jvm => &mut self.draft.jvm,
            ArgumentTable::Program => &mut self.draft.program,
        }
    }
    fn heap(&mut self, kind: HeapKind) -> &mut crate::domain::projects::HeapSize {
        match kind {
            HeapKind::Initial => &mut self.draft.initial,
            HeapKind::Maximum => &mut self.draft.maximum,
        }
    }
    fn defaults(&self) -> ServerRunSettings {
        ServerRunSettings {
            program: self.default_program.clone(),
            ..Default::default()
        }
    }
}

fn validation_key(error: RunSettingsError) -> Key {
    match error {
        RunSettingsError::Memory => Key::RunSettingsInvalidMemory,
        RunSettingsError::Arguments => Key::RunSettingsInvalidArguments,
        RunSettingsError::Java => Key::RunSettingsInvalidJava,
    }
}

impl Presentation {
    pub(in crate::presentation) fn open_run_settings(&mut self, root: ServerRootId) -> Effect {
        if !self.root_actions_available() || self.workspace.active_root() != Some(root) {
            return Effect::None;
        }
        let Some(project) = self.projects.active_project() else {
            return Effect::None;
        };
        let Some(server) = project.roots().iter().find(|r| r.id() == root) else {
            return Effect::None;
        };
        let binding = server.binding();
        if server.artifacts().is_none() || self.workspace.root_binding(root) != Some(&binding) {
            return Effect::None;
        }
        let project_id = project.id();
        let expected = server.run_settings().cloned();
        let no_gui = !matches!(server.core(), Some(CoreDetection::Detected { core }) if matches!(core.kind, ServerCoreKind::Velocity | ServerCoreKind::BungeeCord | ServerCoreKind::Waterfall));
        let default_program = if no_gui {
            vec!["nogui".into()]
        } else {
            Vec::new()
        };
        let mut draft = expected.clone().unwrap_or_else(ServerRunSettings::legacy);
        if draft.program.is_empty() {
            draft.program.clone_from(&default_program);
        }
        let name = server.name().to_owned();
        self.projects.run_settings_serial = self.projects.run_settings_serial.wrapping_add(1);
        let task = RunSettingsTask {
            project: project_id,
            binding,
            epoch: self.workspace.epoch(),
            serial: self.projects.run_settings_serial,
        };
        self.close_search();
        self.switcher = None;
        self.show_menu = false;
        self.projects.run_settings = Some(RunSettingsDialog {
            download: None,
            task: task.clone(),
            expected,
            loaded: false,
            draft,
            name,
            default_program,
            tab: RunSettingsTab::Jvm,
            selected: [None, None],
            candidates: None,
            java_refresh_pending: false,
            manually_added: Vec::new(),
            java_path: String::new(),
            notice: None,
            focus_row: None,
        });
        self.projects
            .request(ProjectOperation::LoadRunSettings(task))
    }

    pub fn run_settings_model(&self) -> Option<RunSettingsModel<'_>> {
        let dialog = self.projects.run_settings.as_ref()?;
        Some(RunSettingsModel {
            download: dialog
                .download
                .as_ref()
                .map(download::JavaDownloadDialog::model),
            target: &dialog.task,
            name: &dialog.name,
            loaded: dialog.loaded,
            can_save: dialog.loaded && dialog.draft.validate_draft().is_ok(),
            draft: &dialog.draft,
            tab: dialog.tab,
            selected: dialog.selected,
            candidates: dialog.candidates.as_deref().map(Vec::as_slice),
            manually_added: &dialog.manually_added,
            java_path: &dialog.java_path,
            busy: self.projects.busy,
            notice: dialog.notice.or_else(|| {
                dialog
                    .loaded
                    .then(|| dialog.draft.validate_draft().err().map(validation_key))
                    .flatten()
            }),
            focus_row: dialog.focus_row,
        })
    }

    pub fn dispatch_run_settings(&mut self, action: RunSettingsAction) -> Effect {
        let action = match action {
            RunSettingsAction::Download(action) => return self.dispatch_java_download(action),
            action => action,
        };
        if self
            .projects
            .run_settings
            .as_ref()
            .is_some_and(|dialog| dialog.download.is_some())
        {
            return if matches!(action, RunSettingsAction::Cancel) {
                self.dispatch_java_download(JavaDownloadAction::Cancel)
            } else {
                Effect::None
            };
        }
        let Some(dialog) = &mut self.projects.run_settings else {
            return Effect::None;
        };
        if self.projects.busy.is_some() {
            if matches!(action, RunSettingsAction::Cancel)
                && !matches!(self.projects.busy, Some(Key::RunSettingsSaving))
            {
                self.projects.run_settings = None;
                return Effect::Changed;
            }
            // Если после запуска поиска список закрыли и открыли снова,
            // прежний проход мог уже пропустить новую установку. Объединяем
            // все такие раскрытия в один следующий проход, не ставим очередь.
            if self.projects.busy == Some(Key::RunSettingsDiscovering)
                && dialog.tab == RunSettingsTab::Java
                && matches!(action, RunSettingsAction::OpenJavaChoices)
            {
                dialog.java_refresh_pending = true;
                return Effect::None;
            }
            // Поиск не останавливает ввод и выбор в раскрытом списке;
            // остальные операции worker ждут завершения.
            if self.projects.busy != Some(Key::RunSettingsDiscovering)
                || matches!(
                    action,
                    RunSettingsAction::Browse(_)
                        | RunSettingsAction::AddJavaPath
                        | RunSettingsAction::Save
                )
            {
                return Effect::None;
            }
        }
        if !dialog.loaded && !matches!(action, RunSettingsAction::Cancel) {
            return Effect::None;
        }
        if !matches!(
            action,
            RunSettingsAction::FocusDone
                | RunSettingsAction::OpenJavaChoices
                | RunSettingsAction::CloseJavaChoices
        ) {
            dialog.notice = None;
        }
        match action {
            RunSettingsAction::Download(_) => unreachable!("download handled above"),
            RunSettingsAction::Cancel => self.projects.run_settings = None,
            RunSettingsAction::Tab(tab) => {
                let entering_java = tab == RunSettingsTab::Java && dialog.tab != tab;
                dialog.tab = tab;
                if tab != RunSettingsTab::Java {
                    dialog.java_refresh_pending = false;
                }
                if entering_java
                    && dialog.candidates.is_none()
                    && let Some(snapshot) = &self.projects.java_cache
                    && snapshot.matches(&dialog.task)
                {
                    dialog.candidates = Some(Arc::clone(&snapshot.candidates));
                }
            }
            RunSettingsAction::OpenJavaChoices if dialog.tab == RunSettingsTab::Java => {
                dialog.java_refresh_pending = false;
                if dialog.notice == Some(Key::ProjectIoError) {
                    dialog.notice = None;
                }
                let task = dialog.task.clone();
                return self
                    .projects
                    .request(ProjectOperation::DiscoverRunJava(task));
            }
            RunSettingsAction::OpenJavaChoices => return Effect::None,
            RunSettingsAction::CloseJavaChoices => {
                dialog.java_refresh_pending = false;
                return Effect::None;
            }
            RunSettingsAction::ToggleHeap(kind, enabled) => dialog.heap(kind).enabled = enabled,
            RunSettingsAction::Memory(kind, mb) => {
                dialog.heap(kind).mb = mb.clamp(MIN_MEMORY_MB, MAX_MEMORY_MB)
            }
            RunSettingsAction::Unit(kind, unit) => dialog.heap(kind).unit = unit,
            RunSettingsAction::FocusDone => dialog.focus_row = None,
            RunSettingsAction::Select(table, row) => {
                if row < dialog.rows(table).len() {
                    dialog.selected[index(table)] = Some(row);
                }
            }
            RunSettingsAction::Edit(table, row, value) => {
                if value.len() <= MAX_RUN_ROW_BYTES
                    && !value.contains('\0')
                    && let Some(entry) = dialog.rows(table).get_mut(row)
                {
                    *entry = value;
                }
            }
            RunSettingsAction::Add(table) => {
                let rows = dialog.rows(table);
                if rows.len() < MAX_RUN_ROWS {
                    let row = rows.len();
                    rows.push(String::new());
                    dialog.selected[index(table)] = Some(row);
                    dialog.focus_row = Some((table, row));
                }
            }
            RunSettingsAction::Remove(table) => {
                if let Some(row) = dialog.selected[index(table)] {
                    let rows = dialog.rows(table);
                    if row < rows.len() {
                        rows.remove(row);
                        let next = rows.len().checked_sub(1).map(|last| row.min(last));
                        dialog.selected[index(table)] = next;
                        dialog.focus_row = next.map(|row| (table, row));
                    }
                }
            }
            RunSettingsAction::Move(table, delta) => {
                if let Some(row) = dialog.selected[index(table)] {
                    let rows = dialog.rows(table);
                    if let Some(target) = row.checked_add_signed(isize::from(delta))
                        && row < rows.len()
                        && target < rows.len()
                    {
                        rows.swap(row, target);
                        dialog.selected[index(table)] = Some(target);
                        dialog.focus_row = Some((table, target));
                    }
                }
            }
            RunSettingsAction::SelectJava(selection) => {
                let found = dialog.candidates.as_deref().map_or(&[][..], Vec::as_slice);
                if selection == JavaRuntime::Path
                    || found
                        .iter()
                        .chain(&dialog.manually_added)
                        .any(|candidate| selection.matches_candidate(candidate))
                {
                    dialog.draft.java = selection;
                }
            }
            RunSettingsAction::JavaPath(path) => {
                if path.len() <= MAX_RUN_ROW_BYTES && !path.contains('\0') {
                    dialog.java_path = path;
                }
            }
            RunSettingsAction::AddJavaPath => {
                let task = dialog.task.clone();
                let path = std::path::PathBuf::from(&dialog.java_path);
                return self
                    .projects
                    .request(ProjectOperation::AddRunJavaPath { task, path });
            }
            RunSettingsAction::Browse(title) => {
                let task = dialog.task.clone();
                return self
                    .projects
                    .request(ProjectOperation::BrowseRunJava { task, title });
            }
            RunSettingsAction::Reset => {
                dialog.draft = dialog.defaults();
                dialog.java_path.clear();
                dialog.selected = [None, None];
                dialog.focus_row = None;
            }
            RunSettingsAction::Save => match dialog.draft.clone().clean() {
                Ok(mut settings) => {
                    if settings.program == dialog.default_program {
                        settings.program.clear();
                    }
                    let task = dialog.task.clone();
                    let expected = dialog.expected.clone();
                    return self.projects.request(ProjectOperation::SaveRunSettings {
                        task,
                        expected,
                        settings,
                    });
                }
                Err(error) => dialog.notice = Some(validation_key(error)),
            },
        }
        Effect::Changed
    }

    fn accepts_run_settings(&self, task: &RunSettingsTask) -> bool {
        self.projects
            .run_settings
            .as_ref()
            .is_some_and(|dialog| &dialog.task == task)
            && self.workspace.project_id() == Some(task.project)
            && self.workspace.epoch() == task.epoch
            && self.workspace.root_binding(task.binding.id()) == Some(&task.binding)
    }
    pub(super) fn complete_run_settings_load(
        &mut self,
        task: RunSettingsTask,
        result: Result<Option<ServerRunSettings>, ProjectError>,
        configured_java: Option<JavaCandidate>,
    ) -> Effect {
        if !self.accepts_run_settings(&task) {
            return Effect::Changed;
        }
        let dialog = self.projects.run_settings.as_mut().unwrap();
        match result {
            Ok(settings)
                if self.projects.active.as_mut().is_some_and(|active| {
                    active.id() == task.project
                        && active
                            .apply_run_settings_snapshot(&task.binding, settings.clone())
                            .is_ok()
                }) =>
            {
                dialog.expected = settings.clone();
                dialog.draft = settings.unwrap_or_else(ServerRunSettings::legacy);
                if let Some(path) = dialog.draft.java.path() {
                    let candidate = configured_java
                        .filter(|candidate| dialog.draft.java.matches_candidate(candidate))
                        .unwrap_or_else(|| JavaCandidate {
                            path: path.to_path_buf(),
                            label: self
                                .localization
                                .text(Key::RunSettingsJavaSavedUnknown)
                                .to_owned(),
                            release: None,
                            alias: matches!(&dialog.draft.java, JavaRuntime::Alias(_)),
                        });
                    dialog.manually_added.push(candidate);
                }
                if dialog.draft.program.is_empty() {
                    dialog.draft.program.clone_from(&dialog.default_program);
                }
                dialog.loaded = true;
            }
            Ok(_) => dialog.notice = Some(Key::RunSettingsChanged),
            Err(error) => {
                dialog.notice = Some(error_key(error));
                self.notify_project_failure(NotificationSource::Projects, error);
            }
        }
        Effect::Changed
    }
    pub(super) fn complete_run_java(
        &mut self,
        task: RunSettingsTask,
        candidates: Vec<JavaCandidate>,
    ) -> Effect {
        if self.accepts_run_settings(&task) {
            let dialog = self.projects.run_settings.as_mut().unwrap();
            if std::mem::take(&mut dialog.java_refresh_pending)
                && dialog.tab == RunSettingsTab::Java
            {
                // Текущее раскрытие произошло после начала завершившегося
                // прохода. Оставляем видимый снимок и перечитываем один раз.
                return self
                    .projects
                    .request(ProjectOperation::DiscoverRunJava(task));
            }
            // При неизменных данных остаётся тот же снимок и те же строки.
            let candidates = match &dialog.candidates {
                Some(previous) if previous.as_slice() == candidates.as_slice() => {
                    Arc::clone(previous)
                }
                _ => Arc::new(candidates),
            };
            self.projects.java_cache = Some(JavaDiscoverySnapshot {
                project: task.project,
                binding: task.binding,
                candidates: Arc::clone(&candidates),
            });
            dialog.candidates = Some(candidates);
        }
        Effect::Changed
    }
    pub(super) fn complete_run_java_pick(
        &mut self,
        task: RunSettingsTask,
        result: Result<Option<JavaCandidate>, RunSettingsError>,
    ) -> Effect {
        if !self.accepts_run_settings(&task) {
            return Effect::Changed;
        }
        if matches!(&result, Ok(Some(_))) {
            self.projects.invalidate_java_discovery();
        }
        let dialog = self.projects.run_settings.as_mut().unwrap();
        match result {
            Ok(Some(candidate)) => {
                dialog.draft.java = JavaRuntime::Local(candidate.path.clone());
                dialog.java_path.clear();
                let manually_added = &mut dialog.manually_added;
                if let Some(row) = manually_added
                    .iter_mut()
                    .find(|row| row.path == candidate.path)
                {
                    *row = candidate;
                } else {
                    if manually_added.len() == MAX_MANUAL_CANDIDATES {
                        manually_added.remove(0);
                    }
                    manually_added.push(candidate);
                }
            }
            Ok(None) => {}
            Err(error) => dialog.notice = Some(validation_key(error)),
        }
        Effect::Changed
    }
    pub(super) fn complete_run_settings_save(
        &mut self,
        task: RunSettingsTask,
        result: Result<Project, ProjectError>,
    ) -> Effect {
        if !self.accepts_run_settings(&task) {
            return Effect::Changed;
        }
        match result {
            Ok(project) => {
                let saved = project
                    .roots()
                    .iter()
                    .find(|r| r.binding() == task.binding)
                    .and_then(|r| r.run_settings())
                    .cloned();
                // The worker changed only this setting. Do not install other concurrent
                // catalog topology changes into a workspace whose tree was not rescanned.
                if let Some(active) = &mut self.projects.active
                    && active.id() == task.project
                    && let Some(saved) = saved
                    && active
                        .apply_run_settings_snapshot(&task.binding, Some(saved))
                        .is_ok()
                {
                    self.projects.run_settings = None;
                    self.session_notice(Key::RunSettingsSaved);
                } else {
                    self.projects.run_settings.as_mut().unwrap().notice =
                        Some(Key::RunSettingsChanged);
                }
            }
            Err(error) => {
                self.projects.run_settings.as_mut().unwrap().notice = Some(error_key(error));
                self.notify_project_failure(NotificationSource::Projects, error);
            }
        }
        Effect::Changed
    }
    pub(super) fn run_settings_worker_failed(&mut self) -> Effect {
        if let Some(dialog) = &mut self.projects.run_settings {
            dialog.java_refresh_pending = false;
            dialog.notice = Some(Key::ProjectIoError);
        }
        Effect::Changed
    }
}

#[cfg(test)]
mod tests {
    mod download;
    pub(super) mod java;

    use super::*;
    use crate::domain::projects::ProjectRepository;
    use crate::{presentation::Action, workspace::Workspace};
    use std::fs;

    #[test]
    fn fresh_settings_snapshot_modal_reset_cancel_and_ordered_rows() {
        let path =
            std::env::temp_dir().join(format!("msstudio-settings-modal-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(path.clone());
        let root_path = path.join("server");
        fs::create_dir(&root_path).unwrap();
        let repo = ProjectRepository::new(path.join("metadata"));
        let project = repo.create("Settings").unwrap();
        let project = repo.add_root(&project.id(), "Game", &root_path).unwrap();
        let project = repo.refresh_server_artifacts(project, None);
        let binding = project.roots()[0].binding();
        let root = binding.id();
        let mut state = Presentation::new(crate::localization::Localization::russian());
        state.workspace = Workspace::for_project(&project);
        let tree = project.scan_root(&root).unwrap();
        state
            .workspace
            .append_root(&project.roots()[0], Ok(Some(&tree)), true);
        state.projects.active = Some(project.clone());
        let saved = ServerRunSettings {
            jvm: vec!["-ea".into(), "-ea".into()],
            ..Default::default()
        };
        repo.save_run_settings(project.id(), &binding, None, saved.clone())
            .unwrap();
        let Effect::Project(ProjectOperation::LoadRunSettings(task)) =
            state.dispatch(Action::OpenRunSettings(root))
        else {
            panic!("expected async load");
        };
        assert!(!state.run_settings_model().unwrap().loaded);
        assert_eq!(state.dispatch(Action::RunServer(root)), Effect::None);
        state.complete_project(crate::presentation::ProjectCompletion::RunSettingsLoaded {
            task: task.clone(),
            result: repo.load_run_settings(project.id(), &binding),
            configured_java: None,
        });
        assert_eq!(
            state.run_settings_model().unwrap().draft.jvm,
            ["-ea", "-ea"]
        );
        state.dispatch_run_settings(RunSettingsAction::Select(ArgumentTable::Jvm, 1));
        state.dispatch_run_settings(RunSettingsAction::Edit(
            ArgumentTable::Jvm,
            1,
            "-Dmy=two words".into(),
        ));
        state.dispatch_run_settings(RunSettingsAction::Move(ArgumentTable::Jvm, -1));
        assert_eq!(
            state.run_settings_model().unwrap().draft.jvm,
            ["-Dmy=two words", "-ea"]
        );
        state.dispatch_run_settings(RunSettingsAction::Remove(ArgumentTable::Jvm));
        assert_eq!(state.run_settings_model().unwrap().draft.jvm, ["-ea"]);
        state.dispatch_run_settings(RunSettingsAction::Reset);
        assert_eq!(
            state.run_settings_model().unwrap().draft.jvm,
            Vec::<String>::new()
        );
        assert_eq!(state.dispatch(Action::Escape), Effect::Changed);
        assert!(state.run_settings_model().is_none());
        assert_eq!(
            repo.load_run_settings(project.id(), &binding).unwrap(),
            Some(saved)
        );
        let Effect::Project(ProjectOperation::LoadRunSettings(task)) =
            state.dispatch(Action::OpenRunSettings(root))
        else {
            panic!("reopen");
        };
        state.complete_project(crate::presentation::ProjectCompletion::RunSettingsLoaded {
            task,
            result: Ok(None),
            configured_java: None,
        });
        assert!(!state.run_settings_model().unwrap().draft.maximum.enabled);
        state.dispatch_run_settings(RunSettingsAction::Reset);
        assert!(state.run_settings_model().unwrap().draft.maximum.enabled);
        let Effect::Project(ProjectOperation::SaveRunSettings {
            settings, expected, ..
        }) = state.dispatch_run_settings(RunSettingsAction::Save)
        else {
            panic!("save");
        };
        assert!(expected.is_none());
        assert!(settings.program.is_empty()); // implicit nogui rather than stale copied default
        assert_eq!(settings.jvm_arguments(), ["-Xmx2048m"]);
    }
}
