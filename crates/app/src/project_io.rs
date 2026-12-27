//! Одноразовые фоновые операции. Файловая система не вызывается рендерами,
//! завершение будит egui ровно один раз; нет постоянного сканера/таймера.

use std::sync::{
    Arc,
    atomic::Ordering,
    mpsc::{self, Receiver, TryRecvError},
};

use crate::presentation::ExternalOpenTarget;
use std::path::PathBuf;

pub type CheckedPath<'a> = dyn Fn() -> Result<PathBuf, ExternalOpenError> + 'a;
type ChooseDirectory = fn(&str) -> Result<Option<PathBuf>, ()>;
type OpenExternal =
    fn(&CheckedPath<'_>, ExternalOpenTarget) -> Result<ExternalOpenOutcome, ExternalOpenError>;

/// Host callbacks keep windowing and system dialogs outside background jobs.
#[derive(Clone)]
pub struct IoHost {
    pub wake: Arc<dyn Fn() + Send + Sync>,
    pub choose_directory: ChooseDirectory,
    pub open_external: OpenExternal,
}

#[cfg(test)]
impl IoHost {
    fn headless() -> Self {
        Self {
            wake: Arc::new(|| {}),
            choose_directory: |_| panic!("unexpected native picker"),
            open_external: |_, _| panic!("unexpected external open"),
        }
    }
}
use crate::domain::image_preview::ImagePreviewError;
use crate::domain::projects::{
    BuildSnapshot, DirectoryWatcher, LaunchWarning, MaterialCatalog, MaterialError, Project,
    ProjectError, ProjectFileId, ProjectRepository, RecoveryRepository, RootBinding,
    RootMaintenance, ServerLaunch, ServerPreflight, TrashRepository, WatchDirectory, WatchEvent,
    WatchScope,
};

use crate::{
    presentation::{
        BuildRequest, DisplayLogPage, ExternalOpenError, ExternalOpenOutcome, ExternalOpenRequest,
        LargeReadRequest, LogOperation, LogRequest, LogResult, ProjectCompletion, ProjectOperation,
        RootChange, RootUpdate,
    },
    workspace::{
        LoadedDocument, LoadedFile, NbtJob, NbtJobId, NbtOutcome, RestoredFile, SaveJob, SavePhase,
        SaveResult, Workspace,
    },
};

mod deletion;

mod batch;
mod file_copy;
mod movement;
mod naming;
mod nbt;
mod undo;

pub struct ProjectIo {
    repository: Result<ProjectRepository, ProjectError>,
    pending: Option<Receiver<ProjectCompletion>>,
    server_preflight_pending: Option<(u64, Receiver<Result<ServerPreflight, ProjectError>>)>,
    completion_pending: Option<(
        crate::presentation::CompletionTarget,
        Receiver<crate::presentation::CompletionOutcome>,
    )>,
    large_pending: Option<(
        LargeReadRequest,
        Receiver<Result<crate::domain::projects::LargeTextPage, ProjectError>>,
    )>,
    log_pending: Option<(u64, Receiver<LogResult>)>,
    log_watch: DirectorySubscription,
    build_watch: DirectorySubscription,
    build_pending: Option<(BuildRequest, Receiver<Result<BuildSnapshot, ProjectError>>)>,
    opening_external: Option<Receiver<Result<ExternalOpenOutcome, ExternalOpenError>>>,
    recovery: Result<RecoveryRepository, ProjectError>,
    trash: Result<TrashRepository, ProjectError>,
    saving: Option<(SaveJob, Receiver<SaveResult>)>,
    nbt_pending: Option<(NbtJobId, Receiver<NbtOutcome>)>,
    queued: Option<ProjectOperation>,
}

#[derive(Default)]
struct DirectorySubscription {
    watcher: Option<DirectoryWatcher>,
    scope: Option<(u64, WatchScope)>,
}

impl DirectorySubscription {
    fn poll(
        &mut self,
        context: &IoHost,
        directory: WatchDirectory,
        scope: Option<(u64, WatchScope)>,
    ) -> Option<WatchEvent> {
        if self.scope != scope {
            let reopen = self
                .scope
                .as_ref()
                .zip(scope.as_ref())
                .is_some_and(|(old, new)| old.1 == new.1 && old.0 != new.0);
            self.scope = scope.clone();
            if scope.is_some() && self.watcher.is_none() {
                let wake = context.clone();
                match DirectoryWatcher::new(directory, move || (wake.wake)()) {
                    Ok(watcher) => self.watcher = Some(watcher),
                    Err(_) => {
                        return scope.map(|(_, scope)| WatchEvent {
                            scope,
                            available: false,
                            artifacts: directory == WatchDirectory::Build,
                        });
                    }
                }
            }
            if let Some(watcher) = &mut self.watcher {
                if reopen {
                    watcher.sync(None);
                }
                watcher.sync(scope.map(|(_, scope)| scope));
            }
        }
        self.watcher.as_ref().and_then(DirectoryWatcher::take)
    }
}

impl ProjectIo {
    pub fn new(repository: Result<ProjectRepository, ProjectError>) -> Self {
        Self {
            repository,
            pending: None,
            server_preflight_pending: None,
            completion_pending: None,
            large_pending: None,
            log_pending: None,
            log_watch: DirectorySubscription::default(),
            build_watch: DirectorySubscription::default(),
            build_pending: None,
            opening_external: None,
            recovery: RecoveryRepository::default_local(),
            trash: TrashRepository::default_local(),
            saving: None,
            nbt_pending: None,
            queued: None,
        }
    }

    pub fn repository(&self) -> Result<ProjectRepository, ProjectError> {
        self.repository.clone()
    }

    pub fn submit_server_preflight(
        &mut self,
        context: &IoHost,
        id: u64,
        launch: ServerLaunch,
        approval: LaunchWarning,
    ) -> bool {
        if self.server_preflight_pending.is_some() {
            return false;
        }
        let (sender, receiver) = mpsc::channel();
        let wake = context.wake.clone();
        let repository = self.repository.clone();
        if std::thread::Builder::new()
            .name("msstudio-project-preflight".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    repository?.probe_server_launch(&launch, &approval)
                })
                .unwrap_or(Err(ProjectError::Io(std::io::ErrorKind::Other)));
                let _ = sender.send(result);
                wake();
            })
            .is_err()
        {
            return false;
        }
        self.server_preflight_pending = Some((id, receiver));
        true
    }

    pub fn take_server_preflight(
        &mut self,
    ) -> Option<(u64, Result<ServerPreflight, ProjectError>)> {
        let (id, receiver) = self.server_preflight_pending.as_ref()?;
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(ProjectError::Io(std::io::ErrorKind::Other)),
            Err(TryRecvError::Empty) => return None,
        };
        let id = *id;
        self.server_preflight_pending = None;
        Some((id, result))
    }

    pub fn submit(&mut self, context: &IoHost, operation: ProjectOperation) {
        // Приоритет явной операции, изменяющей каталог/файлы. Одна
        // отложенная проверка JAR не удерживает общую блокировку до
        // конца большого архива, если пользователь уже выбрал действие.
        let mutation = matches!(
            &operation,
            ProjectOperation::Open { .. }
                | ProjectOperation::Create(_)
                | ProjectOperation::AddRoot { .. }
                | ProjectOperation::MaintainRoot { .. }
                | ProjectOperation::CommitName(_)
                | ProjectOperation::UndoFile(_)
                | ProjectOperation::PasteFile { .. }
                | ProjectOperation::MoveFile { .. }
                | ProjectOperation::MoveToTrash { .. }
                | ProjectOperation::Import { .. }
                | ProjectOperation::SaveRunSettings { .. }
        ) || matches!(&operation, ProjectOperation::Batch(work) if work.mutates_files());
        if mutation && let Some((request, _)) = &self.build_pending {
            request.cancel.store(true, Ordering::Relaxed);
        }
        if self.saving() {
            debug_assert!(self.queued.is_none());
            self.queued = Some(operation);
            return;
        }
        // Presentation не разрешает вторую операцию одновременно.
        debug_assert!(self.pending.is_none());
        let (sender, receiver) = mpsc::channel();
        self.pending = Some(receiver);
        let repository = self.repository.clone();
        let recovery = self.recovery.clone();
        let trash = self.trash.clone();
        let wake = context.clone();
        if std::thread::Builder::new()
            .name("msstudio-project-io".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    execute(
                        repository,
                        recovery,
                        trash,
                        operation,
                        wake.choose_directory,
                    )
                }))
                .unwrap_or(ProjectCompletion::Failed);
                if sender.send(result).is_ok() {
                    (wake.wake)();
                }
            })
            .is_err()
        {
            (context.wake)();
        }
    }

    pub fn large_pending(&self) -> bool {
        self.large_pending.is_some()
    }

    pub fn submit_large_read(&mut self, context: &IoHost, request: LargeReadRequest) {
        debug_assert!(self.large_pending.is_none());
        let (sender, receiver) = mpsc::channel();
        let projects = self.repository.clone();
        let worker = request.clone();
        self.large_pending = Some((request, receiver));
        let wake = context.clone();
        if std::thread::Builder::new()
            .name("msstudio-large-view-io".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| read_large_window(projects, &worker))
                    .unwrap_or(Err(ProjectError::InvalidMetadata));
                if sender.send(result).is_ok() {
                    (wake.wake)();
                }
            })
            .is_err()
        {
            (context.wake)();
        }
    }

    pub fn take_large_completed(
        &mut self,
    ) -> Option<(
        LargeReadRequest,
        Result<crate::domain::projects::LargeTextPage, ProjectError>,
    )> {
        let result = match self.large_pending.as_ref()?.1.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(ProjectError::InvalidMetadata),
        };
        let (request, _) = self.large_pending.take()?;
        Some((request, result))
    }

    pub fn poll_log_watch(
        &mut self,
        context: &IoHost,
        scope: Option<crate::domain::projects::LogScope>,
    ) -> Option<WatchEvent> {
        self.log_watch
            .poll(context, WatchDirectory::Logs, scope.map(|scope| (0, scope)))
    }

    pub fn poll_build_watch(
        &mut self,
        context: &IoHost,
        scope: Option<(u64, WatchScope)>,
    ) -> Option<WatchEvent> {
        self.build_watch.poll(context, WatchDirectory::Build, scope)
    }

    pub fn completion_pending(&self) -> bool {
        self.completion_pending.is_some()
    }

    pub fn submit_key_completion(
        &mut self,
        context: &IoHost,
        request: crate::presentation::CompletionRequest,
    ) {
        debug_assert!(self.completion_pending.is_none());
        let (sender, receiver) = mpsc::channel();
        let repo = self.repository.clone();
        self.completion_pending = Some((request.target.clone(), receiver));
        let wake = context.clone();
        if std::thread::Builder::new()
            .name("msstudio-completion-io".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| request.resolve(repo)).unwrap_or(
                    crate::presentation::CompletionOutcome::Unavailable(
                        crate::localization::Key::ProjectIoError,
                    ),
                );
                if sender.send(result).is_ok() {
                    (wake.wake)();
                }
            })
            .is_err()
        {
            (context.wake)();
        }
    }

    pub fn take_key_completion(
        &mut self,
    ) -> Option<(
        crate::presentation::CompletionTarget,
        crate::presentation::CompletionOutcome,
    )> {
        use crate::presentation::CompletionOutcome;
        let result = match self.completion_pending.as_ref()?.1.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => {
                CompletionOutcome::Unavailable(crate::localization::Key::ProjectIoError)
            }
        };
        let (target, _) = self.completion_pending.take()?;
        Some((target, result))
    }

    pub fn build_pending(&self) -> bool {
        self.build_pending.is_some()
    }

    pub fn submit_build(&mut self, context: &IoHost, request: BuildRequest) {
        debug_assert!(self.build_pending.is_none());
        let (sender, receiver) = mpsc::channel();
        let projects = self.repository.clone();
        let scope = request.scope.clone();
        let artifacts = request.artifacts;
        let tree_mode = request.tree_mode;
        let cancel = request.cancel.clone();
        self.build_pending = Some((request, receiver));
        let wake = context.clone();
        if std::thread::Builder::new()
            .name("msstudio-build-io".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    projects.and_then(|projects| {
                        projects.inspect_build_cancellable(&scope, tree_mode, artifacts, &cancel)
                    })
                })
                .unwrap_or(Err(ProjectError::InvalidMetadata));
                if sender.send(result).is_ok() {
                    (wake.wake)();
                }
            })
            .is_err()
        {
            (context.wake)();
        }
    }

    pub fn cancel_stale_build(&self, current: impl FnOnce(&BuildRequest) -> bool) {
        if let Some((request, _)) = &self.build_pending
            && !current(request)
        {
            request.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn take_build_completed(
        &mut self,
    ) -> Option<(BuildRequest, Result<BuildSnapshot, ProjectError>)> {
        let result = match self.build_pending.as_ref()?.1.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(ProjectError::InvalidMetadata),
        };
        let (request, _) = self.build_pending.take()?;
        Some((request, result))
    }

    pub fn logs_pending(&self) -> bool {
        self.log_pending.is_some()
    }

    pub fn submit_log(&mut self, context: &IoHost, request: LogRequest) {
        debug_assert!(self.log_pending.is_none());
        let (sender, receiver) = mpsc::channel();
        self.log_pending = Some((request.serial, receiver));
        let projects = self.repository.clone();
        let wake = context.clone();
        if std::thread::Builder::new()
            .name("msstudio-logs-io".into())
            .spawn(move || {
                use crate::domain::projects::{LogError, LoggerProfile, LogsRepository};
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let projects = projects.map_err(LogError::Project)?;
                    let repository = LogsRepository::new(&projects);
                    match request.operation {
                        LogOperation::List(scope) => repository
                            .list(&scope, &request.cancel)
                            .map(LogResult::List),
                        LogOperation::Duration { scope, entries } => repository
                            .analyses(&scope, &entries, &request.cancel)
                            .map(LogResult::Duration),
                        LogOperation::Open {
                            scope,
                            relative,
                            previous,
                            profile,
                            hit,
                        } => {
                            let (handle, page) = repository.open_window_hit(
                                scope,
                                relative,
                                previous,
                                hit.as_deref(),
                                &request.cancel,
                            )?;
                            let profile = if let Some(profile) = profile
                                && profile.is_current(handle.scope())
                            {
                                profile
                            } else {
                                std::sync::Arc::new(LoggerProfile::load(
                                    &projects,
                                    handle.scope(),
                                    &request.cancel,
                                )?)
                            };
                            Ok(LogResult::Open(
                                handle,
                                DisplayLogPage::from_window(page, profile),
                            ))
                        }
                        LogOperation::Search {
                            scope,
                            listing,
                            query,
                        } => repository
                            .search(&scope, &listing, query, &request.cancel)
                            .map(LogResult::Search),
                        LogOperation::Page {
                            handle,
                            profile,
                            position,
                        } => {
                            let page = repository.window(&handle, position, &request.cancel)?;
                            // A positive or negatively resolved profile shares
                            // the same typed scope and cheap candidate stamps.
                            let profile = if profile.is_current(handle.scope()) {
                                profile
                            } else {
                                std::sync::Arc::new(LoggerProfile::load(
                                    &projects,
                                    handle.scope(),
                                    &request.cancel,
                                )?)
                            };
                            Ok(LogResult::Page(DisplayLogPage::from_window(page, profile)))
                        }
                    }
                }))
                .unwrap_or(Err(LogError::Invalid))
                .unwrap_or_else(LogResult::Failed);
                if sender.send(result).is_ok() {
                    (wake.wake)();
                }
            })
            .is_err()
        {
            (context.wake)();
        }
    }

    pub fn take_log_completed(&mut self) -> Option<(u64, LogResult)> {
        let (serial, pending) = self.log_pending.as_ref()?;
        let result = match pending.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => {
                LogResult::Failed(crate::domain::projects::LogError::Invalid)
            }
            Err(TryRecvError::Empty) => return None,
        };
        let serial = *serial;
        self.log_pending = None;
        Some((serial, result))
    }

    pub fn submit_external(&mut self, context: &IoHost, request: ExternalOpenRequest) {
        debug_assert!(self.opening_external.is_none());
        let (sender, receiver) = mpsc::channel();
        self.opening_external = Some(receiver);
        let repository = self.repository.clone();
        let wake = context.clone();
        if std::thread::Builder::new()
            .name("msstudio-external-open".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    execute_external_open(repository, request, wake.open_external)
                })
                .unwrap_or(Err(ExternalOpenError::HandlerFailed));
                if sender.send(result).is_ok() {
                    (wake.wake)();
                }
            })
            .is_err()
        {
            (context.wake)();
        }
    }

    pub fn take_external_opened(
        &mut self,
    ) -> Option<Result<ExternalOpenOutcome, ExternalOpenError>> {
        let result = match self.opening_external.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(ExternalOpenError::HandlerFailed),
            Err(TryRecvError::Empty) => return None,
        };
        self.opening_external = None;
        Some(result)
    }

    pub fn take_completed(&mut self) -> Option<ProjectCompletion> {
        match self.pending.as_ref()?.try_recv() {
            Ok(result) => {
                self.pending = None;
                Some(result)
            }
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                Some(ProjectCompletion::Failed)
            }
            Err(TryRecvError::Empty) => None,
        }
    }
    pub fn project_pending(&self) -> bool {
        self.pending.is_some() || self.queued.is_some()
    }

    pub fn saving(&self) -> bool {
        self.saving.is_some()
            || self
                .nbt_pending
                .as_ref()
                .is_some_and(|(id, _)| id.is_save())
    }

    pub fn nbt_pending(&self) -> bool {
        self.nbt_pending.is_some()
    }

    pub fn submit_nbt(&mut self, context: &IoHost, job: NbtJob) {
        debug_assert!(self.nbt_pending.is_none());
        debug_assert!(!job.id.is_save() || (!self.saving() && !self.project_pending()));
        let (sender, receiver) = mpsc::channel();
        self.nbt_pending = Some((job.id, receiver));
        let repository = self.repository.clone();
        let recovery = self.recovery.clone();
        let wake = context.clone();
        if std::thread::Builder::new()
            .name("msstudio-editor-nbt".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    nbt::execute(repository, recovery, job)
                }))
                .unwrap_or(NbtOutcome::Failed(crate::localization::Key::NbtSaveFailed));
                if sender.send(result).is_ok() {
                    (wake.wake)();
                }
            })
            .is_err()
        {
            (context.wake)();
        }
    }

    pub fn take_nbt(&mut self, context: &IoHost) -> Option<(NbtJobId, NbtOutcome)> {
        let (id, receiver) = self.nbt_pending.as_ref()?;
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => {
                NbtOutcome::Failed(crate::localization::Key::NbtSaveFailed)
            }
            Err(TryRecvError::Empty) => return None,
        };
        let id = *id;
        self.nbt_pending = None;
        // Тот же барьер, что и у обычного сохранения: импорт и операции
        // над файлами ждут конца бинарной записи, включая её ошибку.
        // Анализ JSON — только чтение снимка и барьер не удерживает.
        if id.is_save() {
            self.resume_queued(context);
        }
        Some((id, result))
    }

    fn resume_queued(&mut self, context: &IoHost) {
        if let Some(operation) = self.queued.take() {
            self.submit(context, operation);
        }
    }

    pub fn submit_save(&mut self, context: &IoHost, job: SaveJob) {
        debug_assert!(!self.saving() && !self.project_pending());
        let (sender, receiver) = mpsc::channel();
        self.saving = Some((job.clone(), receiver));
        let repository = self.repository.clone();
        let recovery = self.recovery.clone();
        let wake = context.clone();
        if std::thread::Builder::new()
            .name("msstudio-editor-save".into())
            .spawn(move || {
                let result = execute_save(repository, recovery, job);
                if sender.send(result).is_ok() {
                    (wake.wake)();
                }
            })
            .is_err()
        {
            (context.wake)();
        }
    }

    pub fn take_saved(&mut self, context: &IoHost) -> Option<SaveResult> {
        let (job, pending) = self.saving.as_ref()?;
        let result = match pending.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => SaveResult {
                job: job.clone(),
                result: Err(ProjectError::Io(std::io::ErrorKind::Other)),
                analysis: None,
                encoded: None,
            },
            Err(TryRecvError::Empty) => return None,
        };
        self.saving = None;
        self.resume_queued(context);
        Some(result)
    }
}

fn execute_external_open(
    repository: Result<ProjectRepository, ProjectError>,
    request: ExternalOpenRequest,
    open: impl FnOnce(
        &CheckedPath<'_>,
        crate::presentation::ExternalOpenTarget,
    ) -> Result<ExternalOpenOutcome, ExternalOpenError>,
) -> Result<ExternalOpenOutcome, ExternalOpenError> {
    let repo = repository.map_err(|_| ExternalOpenError::FileUnavailable)?;
    let resolve = || {
        repo.with_project(&request.project, |project| {
            project.check_binding(&request.binding)?;
            project.external_file_path(&request.source)
        })
        .map_err(|_| ExternalOpenError::FileUnavailable)
    };
    open(&resolve, request.target)
}

fn unavailable_root(
    project: &Project,
    root: crate::domain::projects::ServerRootId,
) -> Option<ProjectError> {
    match project.check_root(&root) {
        Err(ProjectError::Io(kind)) => Some(ProjectError::RootUnavailable(kind)),
        _ => None,
    }
}

fn execute(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    trash: Result<TrashRepository, ProjectError>,
    operation: ProjectOperation,
    choose_directory: ChooseDirectory,
) -> ProjectCompletion {
    match operation {
        ProjectOperation::PrepareName(task) => naming::prepare(repository, recovery, task),
        ProjectOperation::CommitName(run) => naming::execute(repository, recovery, run),
        ProjectOperation::LoadRunSettings(task) => {
            let result =
                repository.and_then(|repo| repo.load_run_settings(task.project, &task.binding));
            ProjectCompletion::RunSettingsLoaded { task, result }
        }
        ProjectOperation::DiscoverRunJava(task) => {
            let candidates = crate::domain::projects::discover_java(task.binding.path());
            ProjectCompletion::RunJavaDiscovered { task, candidates }
        }
        ProjectOperation::AddRunJavaPath { task, path } => {
            let result =
                crate::domain::projects::validate_local_java(&path, task.binding.path()).map(Some);
            ProjectCompletion::RunJavaPicked { task, result }
        }
        ProjectOperation::BrowseRunJava { task, title } => {
            let result = choose_directory(title)
                .map_err(|_| crate::domain::projects::RunSettingsError::Java)
                .and_then(|path| {
                    path.map(|path| {
                        crate::domain::projects::validate_local_java(&path, task.binding.path())
                    })
                    .transpose()
                });
            ProjectCompletion::RunJavaPicked { task, result }
        }
        ProjectOperation::SaveRunSettings {
            task,
            expected,
            settings,
        } => {
            let result = repository.and_then(|repo| {
                repo.save_run_settings(task.project, &task.binding, expected.as_ref(), settings)
            });
            ProjectCompletion::RunSettingsSaved { task, result }
        }
        ProjectOperation::LoadMaterials(task) => {
            let result = repository
                .map_err(MaterialError::Project)
                .and_then(|repo| MaterialCatalog::load(&repo, task.project, &task.binding));
            ProjectCompletion::MaterialsLoaded { task, result }
        }
        ProjectOperation::UndoFile(task) => undo::execute(repository, recovery, trash, task),
        ProjectOperation::Batch(work) => batch::execute(repository, recovery, trash, work),
        ProjectOperation::PrepareCopy(task) => file_copy::prepare(repository, recovery, task),
        ProjectOperation::PasteFile { clipboard, task } => {
            file_copy::paste(repository, recovery, clipboard, task)
        }
        ProjectOperation::PrepareMove(task) => movement::prepare(repository, recovery, task),
        ProjectOperation::MoveFile { task, prepared } => {
            movement::execute(repository, recovery, task, *prepared)
        }
        ProjectOperation::PrepareDelete(task) => {
            deletion::prepare(repository, recovery, trash, task)
        }
        ProjectOperation::MoveToTrash { task, prepared } => {
            deletion::execute(repository, recovery, trash, task, *prepared)
        }
        ProjectOperation::List => {
            ProjectCompletion::Listed(repository.and_then(|repo| repo.list()))
        }
        ProjectOperation::Open { id, restore } => {
            ProjectCompletion::Opened(repository.and_then(|repo| {
                repo.with_project(&id, |current| {
                    let mut project = current.clone();
                    project.clear_legacy_core();
                    let recovered = recovery
                        .as_ref()
                        .map_err(|error| *error)
                        .and_then(|store| store.list(&project));
                    let mut workspace = scan_open_project(
                        &project,
                        restore.as_deref(),
                        recovered.as_deref().unwrap_or(&[]),
                    );
                    if let Some(state) = restore {
                        workspace.restore_incomplete =
                            workspace.restore_session(&project, &state, |file| {
                                classify_file(
                                    &project,
                                    recovery.as_ref().map_err(|error| *error),
                                    file,
                                    true,
                                )
                            });
                    }
                    match recovered {
                        Ok(paths) => {
                            workspace.recovery_incomplete =
                                workspace.restore_recovery(&paths, |file| {
                                    let store = recovery.as_ref().map_err(|error| *error)?;
                                    if is_large_draft(store, &project, file)? {
                                        return Ok(None);
                                    }
                                    read_document(&project, Ok(store), file).map(Some)
                                });
                        }
                        Err(_) => workspace.recovery_incomplete = true,
                    }
                    Ok((project, workspace))
                })
            }))
        }
        ProjectOperation::Create(name) => ProjectCompletion::Created(repository.and_then(|repo| {
            let project = repo.create(&name)?;
            let workspace = Workspace::for_project(&project);
            Ok((project, workspace))
        })),
        ProjectOperation::AddRoot {
            expected,
            name,
            path,
        } => ProjectCompletion::Added(repository.and_then(|repo| {
            let project = repo.add_root_checked(&expected, &name, &path)?;
            let root_id = project
                .roots()
                .last()
                .ok_or(ProjectError::RootNotFound)?
                .id();
            repo.with_project(&project.id(), |current| {
                current.check_catalog_snapshot(&project)?;
                let mut project = repo.refresh_server_artifacts(current.clone(), Some(root_id));
                project.retain_artifact_snapshots(&expected);
                let root = project
                    .roots()
                    .last()
                    .cloned()
                    .ok_or(ProjectError::RootNotFound)?;
                let tree = project.scan_root(&root.id());
                Ok((project, root, tree))
            })
        })),
        ProjectOperation::ProbeRoot { project, binding } => ProjectCompletion::RootProbed {
            root: binding.id(),
            result: repository.and_then(|repo| {
                repo.with_project(&project, |current| {
                    current.check_binding(&binding)?;
                    current
                        .check_root(&binding.id())
                        .map_err(|error| match error {
                            ProjectError::Io(kind) => ProjectError::RootUnavailable(kind),
                            _ => error,
                        })
                })
            }),
        },
        ProjectOperation::MaintainRoot {
            expected,
            root,
            change,
        } => ProjectCompletion::RootMaintained(repository.and_then(|repo| {
            let project = match change {
                RootChange::Retry => expected.clone(),
                RootChange::Relink(path) => {
                    RootMaintenance::new(&repo, recovery.as_ref().map_err(|error| *error)?)
                        .relink(&expected, root, &path)?
                }
                RootChange::Remove => {
                    let project =
                        RootMaintenance::new(&repo, recovery.as_ref().map_err(|error| *error)?)
                            .remove(&expected, root)?;
                    return Ok(RootUpdate::Removed { project, root });
                }
            };
            // Проверяем весь свежий снимок, сканируем и обновляем кэш под
            // общим lock каталога; параллельный relink/remove не может
            // перенаправить работу в другую привязку между проверками.
            repo.with_project(&project.id(), |current| {
                current.check_catalog_snapshot(&project)?;
                let tree = current.scan_root(&root);
                // При явном Retry старый снимок нельзя выдавать за свежий,
                // даже если каталог недоступен и дерево не построилось.
                let mut project = repo.refresh_server_artifacts(current.clone(), Some(root));
                project.retain_artifact_snapshots(&expected);
                Ok(RootUpdate::Scanned {
                    project,
                    root,
                    tree,
                })
            })
        })),
        ProjectOperation::ReadConfiguration(request) => {
            ProjectCompletion::ConfigurationRead(read_configuration(repository, recovery, *request))
        }
        ProjectOperation::ReadFile {
            binding,
            project,
            id,
            source,
        } => ProjectCompletion::ReadFile {
            project,
            id,
            result: load_file(repository, recovery, project, &source, &binding),
        },
        ProjectOperation::ReadFullFile { id, handle, limit } => {
            let result = repository.and_then(|repo| {
                repo.with_project(&handle.project(), |project| {
                    let store = recovery.as_ref().map_err(|error| *error)?;
                    let source = handle.source();
                    let size =
                        usize::try_from(handle.size()).map_err(|_| ProjectError::FileTooLarge)?;
                    if size > limit || limit > crate::domain::projects::MAX_FULL_EDIT_BYTES {
                        return Err(ProjectError::FileTooLarge);
                    }
                    store.check_full_edit_capacity(project, source, size, limit)?;
                    let disk = project.read_full_large_text(&handle).map_err(|error| {
                        unavailable_root(project, source.root_id()).unwrap_or(error)
                    })?;
                    let draft = store.recover(project, source, Some(&disk))?;
                    if let Some(draft) = &draft {
                        validate_large_recovery(draft)?;
                    }
                    LoadedDocument::new_full(disk, Ok(draft), source.relative_path(), limit)
                        .map(Box::new)
                })
            });
            ProjectCompletion::FullFileRead { id, handle, result }
        }
        ProjectOperation::LoadImage {
            binding,
            project,
            id,
            source,
        } => ProjectCompletion::ImageLoaded {
            project,
            id,
            result: load_file(repository, recovery, project, &source, &binding),
        },
        ProjectOperation::BrowseDirectory(title) => {
            ProjectCompletion::Picked(choose_directory(title))
        }
        ProjectOperation::CheckImport {
            panel,
            binding,
            project,
            root,
            target,
            sources,
        } => {
            let result = repository.clone().and_then(|repo| {
                repo.with_project(&project, |project_data| {
                    project_data.check_binding(&binding)?;
                    project_data
                        .import_conflicts(root, target.as_deref(), &sources)
                        .map_err(|error| unavailable_root(project_data, root).unwrap_or(error))
                })
            });
            ProjectCompletion::ImportChecked {
                panel,
                binding,
                project,
                root,
                target,
                sources,
                result,
            }
        }
        ProjectOperation::Import {
            panel,
            binding,
            project,
            root,
            target,
            sources,
            mode,
        } => {
            let result = repository
                .as_ref()
                .map_err(|error| *error)
                .and_then(|repo| {
                    repo.with_project(&project, |project_data| {
                        project_data.check_binding(&binding)?;
                        project_data
                            .import_files(root, target.as_deref(), &sources, mode)
                            .map_err(|error| {
                                if error == ProjectError::ImportRollbackFailed {
                                    error
                                } else {
                                    unavailable_root(project_data, root).unwrap_or(error)
                                }
                            })
                    })
                });
            let tree = match result.as_ref() {
                Ok(_) | Err(ProjectError::ImportRollbackFailed) => {
                    repository.clone().and_then(|repo| {
                        repo.with_project(&project, |project| {
                            project.check_binding(&binding)?;
                            project.scan_root(&root)
                        })
                    })
                }
                Err(error) => Err(*error),
            };
            ProjectCompletion::Imported {
                panel,
                project,
                root,
                tree,
                result,
            }
        }
    }
}

/// Для доказанного двоичного/изобразительного формата не скрываем
/// существующую текстовую страховочную копию. При недоступности всего
/// хранилища сохраняем прежний безопасный read-only маршрут.
fn protected_nontext(
    project: &Project,
    recovery: Result<&RecoveryRepository, ProjectError>,
    source: &ProjectFileId,
) -> Result<Option<RestoredFile>, ProjectError> {
    if let Ok(store) = recovery
        && let Some(draft) = store.recover(project, source, None)?
    {
        validate_large_recovery(&draft)?;
        return Ok(Some(RestoredFile::Text(Box::new(
            LoadedDocument::conflict(draft, source.relative_path()),
        ))));
    }
    Ok(None)
}

/// Проверяем сигнатуру только у явно открытого файла или сохранённой вкладки.
/// Черновик текста сохраняет приоритет, даже если исходник заменили картинкой.
fn classify_file(
    project: &Project,
    recovery: Result<&RecoveryRepository, ProjectError>,
    source: &ProjectFileId,
    restoring: bool,
) -> Result<RestoredFile, ProjectError> {
    if restoring
        && let Ok(store) = recovery
        && is_large_draft(store, project, source)?
    {
        return Ok(RestoredFile::DeferredRecovery);
    }
    if let Ok(Some(format)) = project.probe_image(source) {
        if let Some(protected) = protected_nontext(project, recovery, source)? {
            return Ok(protected);
        }
        return Ok(RestoredFile::Image(format));
    }
    if project.probe_nbt(source).unwrap_or(false) {
        let explicit = crate::domain::nbt::explicit_path(source.relative_path());
        // Явное двоичное расширение проверяем на черновик до доступа к
        // исходнику: его исчезновение не должно скрывать пользовательский текст.
        if explicit && let Some(protected) = protected_nontext(project, recovery, source)? {
            return Ok(protected);
        }
        let parsed = match project.open_nbt(source) {
            Ok(parsed) => parsed,
            Err(error) => {
                // Между пробой заголовка и открытием обычный .dat мог
                // исчезнуть. В первую очередь сохраняем защиту черновика.
                if let Some(protected) = protected_nontext(project, recovery, source)? {
                    return Ok(protected);
                }
                return Err(error);
            }
        };
        // Невалидный .dat не превращается в NBT-вкладку только из-за
        // расширения/похожего заголовка; прежний текстовый путь сохраняется.
        if parsed.is_ok() || explicit {
            if !explicit && let Some(protected) = protected_nontext(project, recovery, source)? {
                return Ok(protected);
            }
            return Ok(RestoredFile::Nbt(match parsed {
                Ok(snapshot) => {
                    crate::workspace::NbtState::from_snapshot(snapshot, recovery.is_ok())
                }
                Err(error) => crate::workspace::NbtState::Failed(error),
            }));
        }
    }
    match read_document(project, recovery, source) {
        Ok(document) => Ok(RestoredFile::Text(Box::new(document))),
        Err(ProjectError::FileTooLarge) => {
            // A malformed/oversized legacy draft can produce the same error.
            // Never replace a protected recovery tab by the ordinary disk
            // page unless the journal confirms there is no draft at all.
            if recovery?.draft_lengths(project, source)?.is_some() {
                return Err(ProjectError::RecoveryConflict);
            }
            project
                .inspect_large_text(source)
                .map(Arc::new)
                .map(RestoredFile::LargeText)
        }
        Err(error) => Err(error),
    }
}

fn read_configuration(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    request: crate::presentation::ConfigurationRead,
) -> crate::presentation::ConfigurationReadResult {
    use crate::presentation::ConfigurationReadData;
    let read = repository.and_then(|repo| {
        repo.with_project(&request.scope.project, |project| {
            project.check_binding(&request.scope.binding)?;
            let store = recovery.as_ref().map_err(|error| *error)?;
            Ok(request
                .sources
                .iter()
                .map(|(id, source)| {
                    let result = (|| {
                        if source.root_id() != request.scope.root
                            || crate::configuration::ConfigurationFile::for_path(
                                source.relative_path(),
                            )
                            .is_none()
                        {
                            return Err(ProjectError::InvalidFilePath);
                        }
                        // Ограничиваем и исходный текст, и уже существующий черновик.
                        let disk = project.read_text(source)?;
                        if disk.len() > crate::configuration::MAX_CONFIG_BYTES
                            || store
                                .draft_lengths(project, source)?
                                .is_some_and(|(base, raw)| {
                                    base.max(raw) > crate::configuration::MAX_CONFIG_BYTES
                                })
                        {
                            return Err(ProjectError::FileTooLarge);
                        }
                        let draft = store.recover(project, source, Some(&disk))?;
                        let document = LoadedDocument::new(disk, Ok(draft), source.relative_path());
                        if request.document {
                            Ok(ConfigurationReadData::Document(Box::new(document)))
                        } else {
                            Ok(ConfigurationReadData::Projection(
                                document.configuration_projection(),
                            ))
                        }
                    })();
                    (*id, result)
                })
                .collect())
        })
    });
    let files = read.unwrap_or_else(|error| {
        request
            .sources
            .iter()
            .map(|(id, _)| (*id, Err(error)))
            .collect()
    });
    crate::presentation::ConfigurationReadResult { request, files }
}

fn load_file(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    project: crate::domain::projects::ProjectId,
    source: &ProjectFileId,
    binding: &RootBinding,
) -> Result<LoadedFile, ImagePreviewError> {
    let recovery = recovery.as_ref().map_err(|error| *error);
    repository
        .and_then(|repo| {
            repo.with_project(&project, |project| {
                project.check_binding(binding)?;
                let result = load_bound_file(project, recovery, source);
                if result.is_err()
                    && let Some(error) = unavailable_root(project, source.root_id())
                {
                    return Err(error);
                }
                Ok(result)
            })
        })
        .map_err(ImagePreviewError::Project)?
}

fn read_large_window(
    repository: Result<ProjectRepository, ProjectError>,
    request: &LargeReadRequest,
) -> Result<crate::domain::projects::LargeTextPage, ProjectError> {
    repository.and_then(|repo| {
        repo.with_project(&request.handle.project(), |project| {
            project
                .read_large_text_window(&request.handle, request.position)
                .map_err(|error| {
                    unavailable_root(project, request.handle.source().root_id()).unwrap_or(error)
                })
        })
    })
}

fn load_bound_file(
    project: &Project,
    recovery: Result<&RecoveryRepository, ProjectError>,
    source: &ProjectFileId,
) -> Result<LoadedFile, ImagePreviewError> {
    match classify_file(project, recovery, source, false).map_err(ImagePreviewError::Project)? {
        RestoredFile::Text(document) => Ok(LoadedFile::Text(document)),
        RestoredFile::Nbt(state) => Ok(LoadedFile::Nbt(state)),
        RestoredFile::DeferredRecovery => {
            Err(ImagePreviewError::Project(ProjectError::RecoveryConflict))
        }
        RestoredFile::LargeText(handle) => {
            let page = if handle.needs_confirmation() {
                None
            } else {
                Some(
                    project
                        .read_large_text_window(
                            &handle,
                            crate::domain::projects::LargeWindowPosition::Seek(0),
                        )
                        .map_err(ImagePreviewError::Project)?,
                )
            };
            Ok(LoadedFile::LargeText(handle, page))
        }
        RestoredFile::Image(_) => match project.read_image(source) {
            Ok(image) => Ok(LoadedFile::Image(image)),
            // Сигнатура BMP/GIF может встретиться и в текстовом файле;
            // кроме того, файл мог измениться между проверкой и чтением.
            Err(image_error) => read_document(project, recovery, source)
                .map(Box::new)
                .map(LoadedFile::Text)
                .map_err(|_| image_error),
        },
    }
}

fn is_large_draft(
    store: &RecoveryRepository,
    project: &Project,
    source: &ProjectFileId,
) -> Result<bool, ProjectError> {
    Ok(store
        .draft_lengths(project, source)?
        .is_some_and(|(base, text)| {
            base.max(text) as u64 > crate::domain::projects::MAX_FILE_BYTES
        }))
}

fn validate_large_recovery(
    draft: &crate::domain::projects::RecoveryDraft,
) -> Result<(), ProjectError> {
    for text in [&draft.baseline, &draft.text] {
        if text.len() as u64 > crate::domain::projects::MAX_FILE_BYTES {
            crate::domain::projects::validate_large_editor_shape(text)
                .map_err(|_| ProjectError::RecoveryConflict)?;
        }
    }
    Ok(())
}

fn restore_large_document(
    project: &Project,
    store: &RecoveryRepository,
    source: &ProjectFileId,
    disk: String,
    draft: crate::domain::projects::RecoveryDraft,
) -> Result<LoadedDocument, ProjectError> {
    validate_large_recovery(&draft)?;
    let limit = crate::workspace::recovery_full_limit(draft.baseline.len().max(draft.text.len()))
        .filter(|&limit| {
            draft.baseline == disk
                && store
                    .check_full_edit_capacity(project, source, disk.len(), limit)
                    .is_ok()
        });
    let mut document =
        LoadedDocument::new_large_recovered(disk, draft, source.relative_path(), limit);
    document.prepare_buffer();
    Ok(document)
}

fn read_document(
    project: &Project,
    recovery: Result<&RecoveryRepository, ProjectError>,
    source: &ProjectFileId,
) -> Result<LoadedDocument, ProjectError> {
    match project.read_text(source) {
        Ok(disk) => {
            let draft = recovery.and_then(|store| store.recover(project, source, Some(&disk)));
            match draft {
                Ok(Some(draft))
                    if draft.baseline.len().max(draft.text.len()) as u64
                        > crate::domain::projects::MAX_FILE_BYTES =>
                {
                    restore_large_document(project, recovery?, source, disk, draft)
                }
                draft => Ok(LoadedDocument::new(disk, draft, source.relative_path())),
            }
        }
        Err(error) => {
            let store = recovery?;
            let Some(draft) = store.recover(project, source, None)? else {
                return Err(error);
            };
            validate_large_recovery(&draft)?;
            if error == ProjectError::FileTooLarge
                && draft.baseline.len().max(draft.text.len()) as u64
                    > crate::domain::projects::MAX_FILE_BYTES
                && let Ok(disk) = project.read_editor_text(source)
            {
                let recovered = if disk == draft.text {
                    store.recover(project, source, Some(&disk))?
                } else {
                    Some(draft)
                };
                let Some(recovered) = recovered else {
                    // The already saved draft was synchronized and removed.
                    // Ordinary reopening is once again economical, not a
                    // silently restored heavy full buffer.
                    return Err(ProjectError::FileTooLarge);
                };
                return restore_large_document(project, store, source, disk, recovered);
            }
            let mut document = LoadedDocument::conflict(draft, source.relative_path());
            document.prepare_buffer();
            Ok(document)
        }
    }
}

fn execute_save(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    job: SaveJob,
) -> SaveResult {
    let encoded = job.encoded();
    let result = repository.and_then(|repository| {
        repository.with_project(&job.project, |project| {
            project.check_binding(&job.binding)?;
            let recovery = recovery?;
            let raw = encoded.as_deref().ok_or(ProjectError::InvalidText)?;
            match job.phase {
                SavePhase::Record => recovery.record_draft(
                    project,
                    &job.source,
                    &job.baseline,
                    raw,
                    job.previous.as_deref(),
                ),
                SavePhase::Commit => {
                    recovery.commit_draft(project, &job.source, &job.baseline, raw)
                }
            }
        })
    });
    let analysis =
        (job.phase == SavePhase::Record && job.full_limit.is_none()).then(|| job.analyze());
    SaveResult {
        job,
        result,
        analysis,
        encoded,
    }
}

fn scan_open_project(
    project: &Project,
    restore: Option<&crate::domain::session::ProjectSessionState>,
    recovered: &[ProjectFileId],
) -> Workspace {
    let mut workspace = Workspace::for_project(project);
    let valid_session = restore.filter(|state| state.project_id == project.id());
    let active = valid_session
        .and_then(|state| state.active_root)
        .filter(|id| project.roots().iter().any(|root| root.id() == *id))
        .or_else(|| project.roots().first().map(|root| root.id()));
    let mut required = Vec::new();
    if let Some(root) = active {
        required.push(root);
    }
    if let Some(state) = valid_session {
        let valid = |source: &ProjectFileId| {
            project.roots().iter().any(|root| {
                root.id() == source.root_id()
                    && root.binding().revision()
                        == state.root_revisions.get(&root.id()).copied().unwrap_or(0)
            })
        };
        if let Some(source) = state.active.as_ref().filter(|source| valid(source)) {
            required.push(source.root_id());
        }
        if let Some(
            crate::domain::session::TreeSelection::File(source)
            | crate::domain::session::TreeSelection::Directory(source),
        ) = &state.selected
            && valid(source)
        {
            required.push(source.root_id());
        }

        required.extend(
            state
                .tabs
                .iter()
                .take(crate::domain::session::MAX_TABS)
                .filter(|tab| valid(&tab.file))
                .map(|tab| tab.file.root_id()),
        );
    }
    required.extend(recovered.iter().map(ProjectFileId::root_id));
    let mut scanned = std::collections::HashSet::new();
    for id in required {
        if !scanned.insert(id) {
            continue;
        }
        let Some(root) = project.roots().iter().find(|root| root.id() == id) else {
            continue;
        };
        let tree = if workspace.can_index_root() {
            project.scan_root(&id).map(Some)
        } else {
            project.check_root(&id).map(|()| None)
        };
        workspace.append_root(
            root,
            tree.as_ref()
                .map(|tree| tree.as_ref())
                .map_err(|error| *error),
            false,
        );
    }
    for root in project
        .roots()
        .iter()
        .filter(|root| !scanned.contains(&root.id()))
    {
        workspace.append_pending_root(root, project.check_root(&root.id()));
    }
    workspace.order_roots(project);
    workspace
}

#[cfg(test)]
fn scan_project(project: &Project) -> Workspace {
    let mut workspace = Workspace::for_project(project);
    for root in project.roots() {
        let tree = if workspace.can_index_root() {
            project.scan_root(&root.id()).map(Some)
        } else {
            project.check_root(&root.id()).map(|()| None)
        };
        workspace.append_root(
            root,
            tree.as_ref()
                .map(|tree| tree.as_ref())
                .map_err(|error| *error),
            false,
        );
    }
    workspace
}

#[cfg(any(test, feature = "test-support"))]
pub mod fixtures {
    use super::*;
    use crate::{
        localization::Localization,
        presentation::{Action, Effect, Presentation, ProjectAction},
        workspace::TreeId,
    };
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::AtomicU64,
        time::{SystemTime, UNIX_EPOCH},
    };
    pub(super) fn execute_fixture(
        repository: Result<ProjectRepository, ProjectError>,
        recovery: Result<RecoveryRepository, ProjectError>,
        trash: Result<TrashRepository, ProjectError>,
        operation: ProjectOperation,
    ) -> ProjectCompletion {
        super::execute(repository, recovery, trash, operation, |_| {
            panic!("unexpected native picker")
        })
    }
    pub(super) struct Sandbox(pub(super) PathBuf);
    impl Sandbox {
        pub fn new() -> Self {
            static NEXT_SANDBOX: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "msstudio-project-ui-{}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT_SANDBOX.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(super) fn complete(state: &mut Presentation, repo: &ProjectRepository, effect: Effect) {
        if let Effect::Project(operation) = effect {
            let completion = execute_fixture(
                Ok(repo.clone()),
                Ok(RecoveryRepository::new(
                    repo.storage_path().join("recovery-tests"),
                )),
                Ok(TrashRepository::home_only(
                    repo.storage_path().to_path_buf(),
                )),
                operation,
            );
            // Законченный снимок для существующих тестов операций над
            // всеми сборками. Саму ленивую очередь проверяем ниже через
            // настоящие действия и запросы, без этой оснастки.
            let completion = match completion {
                ProjectCompletion::Opened(Ok((project, mut workspace))) => {
                    for root in project
                        .roots()
                        .iter()
                        .filter(|root| {
                            workspace.root_health(root.id())
                                == Some(crate::workspace::RootHealth::Pending)
                        })
                        .map(|root| root.id())
                        .collect::<Vec<_>>()
                    {
                        let tree = if workspace.can_index_root() {
                            project.scan_root(&root).map(Some)
                        } else {
                            project.check_root(&root).map(|()| None)
                        };
                        workspace.complete_pending_root(
                            root,
                            tree.as_ref()
                                .map(|tree| tree.as_ref())
                                .map_err(|error| *error),
                        );
                    }
                    ProjectCompletion::Opened(Ok((
                        repo.refresh_server_artifacts(project, None),
                        workspace,
                    )))
                }
                other => other,
            };
            let effect = state.complete_project(completion);
            complete(state, repo, effect);
        }
        while let Some(request) = state.take_large_read_request() {
            let result = read_large_window(Ok(repo.clone()), &request);
            state.complete_large_read(request, result);
        }
    }

    pub fn project_action(
        state: &mut Presentation,
        repo: &ProjectRepository,
        action: ProjectAction,
    ) {
        let effect = state.dispatch_project(action);
        complete(state, repo, effect);
    }

    pub fn action(state: &mut Presentation, repo: &ProjectRepository, action: Action) {
        let effect = state.dispatch(action);
        complete(state, repo, effect);
    }

    #[cfg(any(target_os = "linux", windows))]
    pub struct EditingFixture {
        _sandbox: Sandbox,
        pub root: PathBuf,
        pub repo: ProjectRepository,
        #[cfg(test)]
        pub(super) recovery: RecoveryRepository,
        pub project_id: crate::domain::projects::ProjectId,
        pub state: Presentation,
        pub file: crate::workspace::FileId,
    }

    #[cfg(any(target_os = "linux", windows))]
    impl EditingFixture {
        pub fn config() -> Self {
            Self::for_file("config.yml", "\u{feff}value: old\r\n")
        }

        pub fn for_file(name: &str, content: &str) -> Self {
            let sandbox = Sandbox::new();
            let root = sandbox.0.join("root");
            fs::create_dir(&root).unwrap();
            fs::write(root.join(name), content).unwrap();
            let repo = ProjectRepository::new(sandbox.0.join("metadata"));
            #[cfg(test)]
            let recovery = RecoveryRepository::new(sandbox.0.join("drafts"));
            let project_id = repo.create("test").unwrap().id();
            repo.add_root(&project_id, "root", &root).unwrap();
            let mut state = Presentation::new(Localization::russian());
            action(&mut state, &repo, Action::ManageProjects);
            project_action(&mut state, &repo, ProjectAction::Open(project_id));
            let TreeId::File(file) = state.model().project.unwrap().rows[0].id else {
                panic!("expected file")
            };
            action(&mut state, &repo, Action::OpenFile(file));
            Self {
                _sandbox: sandbox,
                root,
                repo,
                #[cfg(test)]
                recovery,
                project_id,
                state,
                file,
            }
        }

        #[cfg(test)]
        pub(super) fn save(&mut self, job: SaveJob) -> Result<(), ProjectError> {
            let result = execute_save(Ok(self.repo.clone()), Ok(self.recovery.clone()), job);
            let status = result.result;
            assert!(self.state.finish_save(result));
            status
        }

        #[cfg(test)]
        pub(super) fn fresh(&self) -> Workspace {
            let completion = execute_fixture(
                Ok(self.repo.clone()),
                Ok(self.recovery.clone()),
                Ok(TrashRepository::home_only(
                    self.repo.storage_path().to_path_buf(),
                )),
                ProjectOperation::Open {
                    id: self.project_id,
                    restore: None,
                },
            );
            let ProjectCompletion::Opened(Ok((_, workspace))) = completion else {
                panic!("open fixture")
            };
            workspace
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use crate::{
        localization::Localization,
        presentation::{Action, Effect, Presentation, ProjectAction, SearchAction},
        workspace::{PreviewText, SyntaxAnalysis, SyntaxDiagnosticKind, SyntaxFormat, TreeId},
    };
    use std::fs;

    #[test]
    fn preflight_worker_rejects_replaced_catalog_settings_and_preserves_request_id() {
        use crate::domain::projects::{ServerCore, ServerRunSettings};
        use std::time::Duration;

        let area = Sandbox::new();
        let root = area.0.join("server");
        fs::create_dir(&root).unwrap();
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "server", &root).unwrap();
        let binding = project.roots()[0].binding();
        let core: ServerCore = serde_json::from_value(serde_json::json!({
            "kind":"forge","evidence":"launcher","jar":"fixture.jar"
        }))
        .unwrap();
        let launch = |settings| {
            ServerLaunch::new(
                project.id(),
                binding.clone(),
                &core,
                "fixture".into(),
                settings,
            )
            .unwrap()
        };
        let older = launch(None);
        let settings = ServerRunSettings::default();
        repo.save_run_settings(project.id(), &binding, None, settings.clone())
            .unwrap();
        let (wake, completions) = mpsc::channel();
        let host = IoHost {
            wake: Arc::new(move || {
                let _ = wake.send(());
            }),
            ..IoHost::headless()
        };
        let mut io = ProjectIo::new(Ok(repo));
        assert!(io.submit_server_preflight(&host, 19, older.clone(), LaunchWarning::default()));
        assert!(!io.submit_server_preflight(&host, 20, older, LaunchWarning::default()));
        completions.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            io.take_server_preflight(),
            Some((19, Err(ProjectError::RunSettingsChanged)))
        );
        assert!(io.submit_server_preflight(
            &host,
            21,
            launch(Some(settings)),
            LaunchWarning::default()
        ));
        completions.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            io.take_server_preflight(),
            Some((21, Ok(ServerPreflight::default())))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn lazy_open_preserves_session_and_recovery_then_indexes_on_explicit_search() {
        use crate::domain::{
            projects::BuildTreeInspection as TreeMode,
            session::{ProjectSessionState, TabState},
        };
        use crate::{localization::Key, presentation::SearchTab, workspace::RootHealth};

        let area = Sandbox::new();
        let a = area.0.join("a");
        let b = area.0.join("b");
        let c = area.0.join("c");
        fs::create_dir_all(a.join("unopened/folder")).unwrap();
        fs::create_dir(&b).unwrap();
        fs::create_dir(&c).unwrap();
        fs::write(a.join("unopened/folder/needle.yml"), "needle: yes\n").unwrap();
        fs::write(b.join("active.yml"), "value: active\n").unwrap();
        fs::write(c.join("draft.yml"), "value: original\n").unwrap();
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let recovery = RecoveryRepository::new(area.0.join("recovery-tests"));
        let id = repo.create("test").unwrap().id();
        let first = repo.add_root(&id, "a", &a).unwrap().roots()[0].id();
        let second = repo.add_root(&id, "b", &b).unwrap().roots()[1].id();
        let project = repo.add_root(&id, "c", &c).unwrap();
        let third = project.roots()[2].id();
        let active = ProjectFileId::new(second, "active.yml".into());
        let draft = ProjectFileId::new(third, "draft.yml".into());
        let expanded = ProjectFileId::new(first, "unopened".into());
        let nested = ProjectFileId::new(first, "unopened/folder".into());
        recovery
            .record_draft(
                &project,
                &draft,
                "value: original\n",
                "value: recovered\n",
                None,
            )
            .unwrap();
        let mut saved = ProjectSessionState::new(id);
        saved.active_root = Some(second);
        saved.active = Some(active.clone());
        saved.tabs.push(TabState {
            file: active.clone(),
            background: false,
            caret: (1, 4),
            scroll: None,
        });
        saved.expanded = vec![expanded.clone(), nested.clone()];
        saved.tree_scroll_by_root.insert(first, [0.0, 64.0]);

        let mut state = Presentation::new(Localization::russian());
        let open = |state: &mut Presentation, restore: Option<Box<ProjectSessionState>>| {
            action(state, &repo, Action::ManageProjects);
            assert!(matches!(
                state.dispatch_project(ProjectAction::Open(id)),
                Effect::Project(ProjectOperation::Open { .. })
            ));
            execute_fixture(
                Ok(repo.clone()),
                Ok(recovery.clone()),
                Ok(TrashRepository::home_only(
                    repo.storage_path().to_path_buf(),
                )),
                ProjectOperation::Open { id, restore },
            )
        };
        let completion = open(&mut state, Some(Box::new(saved)));
        let ProjectCompletion::Opened(Ok((project, workspace))) = &completion else {
            panic!("open failed");
        };
        assert_eq!(workspace.root_health(first), Some(RootHealth::Pending));
        assert_eq!(workspace.root_health(second), Some(RootHealth::Ready));
        assert_eq!(workspace.root_health(third), Some(RootHealth::Ready));
        assert_eq!(workspace.partial_roots(), 0);
        assert!(
            project
                .roots()
                .iter()
                .all(|root| root.artifacts().is_none())
        );
        assert!(workspace.pending_sources().contains(&draft));
        assert_eq!(workspace.file_ids().len(), 2);
        assert!(workspace.loaded_root_ids().contains(&second));
        assert!(workspace.loaded_root_ids().contains(&third));
        assert!(!workspace.loaded_root_ids().contains(&first));
        let before = workspace.session_state().unwrap();
        assert!(before.expanded.contains(&expanded) && before.expanded.contains(&nested));
        assert_eq!(before.tree_scroll_by_root.get(&first), Some(&[0.0, 64.0]));
        state.complete_project(completion);
        let run = state.model().toolbar.server_run.unwrap();
        assert!(matches!(run.core, Err(Key::ToolbarRunInspecting)));
        assert!(!run.settings_available);
        let active_id = state.model().editor.tabs[0].id;
        assert_eq!(
            &*state.model().editor.document.unwrap().document.text,
            "value: active\n"
        );

        // Единственная первичная проверка — выбранная сборка.
        let (_, watched) = state.sync_build_watch().unwrap();
        assert_eq!(watched.binding.id(), second);
        assert!(state.take_build_request().is_none());
        state.build_watch_event(WatchEvent {
            scope: watched,
            available: true,
            artifacts: true,
        });
        let request = state.take_build_request().unwrap();
        assert_eq!(request.scope.binding.id(), second);
        assert!(request.artifacts);
        let result = repo.inspect_build_cancellable(
            &request.scope,
            request.tree_mode,
            request.artifacts,
            &request.cancel,
        );
        assert!(state.complete_build(request, result));
        assert!(
            state.take_build_request().is_none(),
            "unused root stays pending"
        );

        // Непустой глобальный поиск требует ещё не прочитанное дерево,
        // без JAR и без объявления частичного индекса полным.
        state.dispatch(Action::OpenSearch);
        state.dispatch_search(SearchAction::SetTab(SearchTab::Files));
        state.dispatch_search(SearchAction::EditQuery("needle".into()));
        let search = state.search_model().unwrap();
        assert!(matches!(search.empty, Key::SearchIndexing));
        assert!(search.rows.is_empty());
        let request = state.take_build_request().unwrap();
        assert_eq!(request.scope.binding.id(), first);
        assert_eq!(request.tree_mode, TreeMode::Scan);
        assert!(!request.artifacts);
        let loaded = repo.inspect_build_cancellable(
            &request.scope,
            request.tree_mode,
            request.artifacts,
            &request.cancel,
        );
        assert!(state.complete_build(request, loaded));
        assert_eq!(state.search_model().unwrap().rows.len(), 1);
        assert!(state.take_build_request().is_none());

        // Если во время индексации подписка накопила изменение активного
        // дерева, новый текстовый поиск не должен принять прежний scope.
        state.configure_search_wake(Ok(repo.clone()), || {});
        state.dispatch_search(SearchAction::SetTab(SearchTab::Text));
        fs::write(b.join("late-needle.yml"), "needle: new\n").unwrap();
        let (_, watched) = state.sync_build_watch().unwrap();
        state.build_watch_event(WatchEvent {
            scope: watched,
            available: true,
            artifacts: false,
        });
        let live = state.take_build_request().unwrap();
        assert!(
            !live.artifacts,
            "ordinary tree events must not re-read JARs"
        );
        let result = repo.inspect_build_cancellable(
            &live.scope,
            live.tree_mode,
            live.artifacts,
            &live.cancel,
        );
        assert!(state.complete_build(live, result));
        let start = std::time::Instant::now();
        while !state.poll_search() {
            assert!(start.elapsed() < std::time::Duration::from_secs(3));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(state.search_model().unwrap().rows.len(), 2);
        state.dispatch_search(SearchAction::Dismiss);
        assert_eq!(state.model().editor.tabs[0].id, active_id);

        // Пересоздание рабочего пространства сбрасывает поколение и
        // оставляет невыбранный корень отложенным.
        let completion = open(&mut state, None);
        state.complete_project(completion);
        state.dispatch(Action::SelectRoot(second));
        assert!(state.sync_build_watch().is_none());
        assert!(state.model().project.unwrap().loading);
        assert!(
            state
                .import_target(state.model().editor.epoch, second, None)
                .is_none()
        );
        let request = state.take_build_request().unwrap();
        assert_eq!(request.scope.binding.id(), second);
        assert!(!request.artifacts);
        state.dispatch(Action::SelectRoot(first));
        state.sync_build_watch();
        assert!(!state.build_request_current(&request));
        let result = repo.inspect_build_cancellable(
            &request.scope,
            request.tree_mode,
            request.artifacts,
            &request.cancel,
        );
        assert!(!state.complete_build(request, result));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn run_server_requires_an_eligible_selected_root_and_clean_configs() {
        use crate::localization::Key;
        use std::{fs::File, io::Write};
        use zip::{ZipWriter, write::SimpleFileOptions};

        let area = Sandbox::new();
        let game = area.0.join("game");
        let proxy = area.0.join("proxy");
        fs::create_dir(&game).unwrap();
        fs::create_dir(&proxy).unwrap();
        let mut jar = ZipWriter::new(File::create(game.join("main jar.jar")).unwrap());
        for (name, data) in [
            (
                "META-INF/MANIFEST.MF",
                &b"Manifest-Version: 1.0\nMain-Class: net.minecraft.server.Main\n\n"[..],
            ),
            (
                "net/minecraft/server/Main.class",
                &b"synthetic fixture, never executed"[..],
            ),
        ] {
            jar.start_file(name, SimpleFileOptions::default()).unwrap();
            jar.write_all(data).unwrap();
        }
        drop(jar.finish().unwrap());
        fs::write(game.join("config.yml"), "value: before\n").unwrap();

        let repo = ProjectRepository::new(area.0.join("metadata"));
        let project = repo.create("test").unwrap();
        repo.add_root(&project.id(), "Game", &game).unwrap();
        let project = repo.add_root(&project.id(), "Proxy", &proxy).unwrap();
        let game_id = project.roots()[0].id();
        let proxy_id = project.roots()[1].id();
        let mut state = Presentation::new(Localization::russian());
        assert!(state.model().toolbar.server_run.is_none());
        assert_eq!(state.dispatch(Action::RunServer(game_id)), Effect::None);
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project.id()));
        action(&mut state, &repo, Action::SelectRoot(game_id));

        let Effect::StartServer(server) = state.dispatch(Action::RunServer(game_id)) else {
            panic!("a clean, verified assembly is runnable");
        };
        assert_eq!(server.binding().id(), game_id);
        assert_eq!(server.jar(), std::path::Path::new("main jar.jar"));
        assert!(server.no_gui());

        let file = state
            .model()
            .project
            .unwrap()
            .rows
            .into_iter()
            .find(|row| row.label.as_ref() == "config.yml")
            .unwrap()
            .id;
        let TreeId::File(id) = file else {
            panic!("text file")
        };
        action(&mut state, &repo, Action::OpenFile(id));
        assert!(state.update_text(id, "value: unsaved\n".into(), std::time::Instant::now()));
        let model = state.model().toolbar.server_run.unwrap();
        assert!(matches!(model.core, Err(Key::ToolbarRunDirty)));
        assert_eq!(state.dispatch(Action::RunServer(game_id)), Effect::Changed);
        assert_eq!(
            fs::read_to_string(game.join("config.yml")).unwrap(),
            "value: before\n"
        );

        action(&mut state, &repo, Action::SelectRoot(proxy_id));
        assert!(matches!(
            state.model().toolbar.server_run.unwrap().core,
            Err(Key::ToolbarRunUnknown)
        ));
        assert_eq!(state.dispatch(Action::RunServer(game_id)), Effect::None);
        assert_eq!(state.dispatch(Action::RunServer(proxy_id)), Effect::Changed);
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn name_dialog_create_rename_prefix_tabs_and_collision() {
        use crate::domain::projects::EntryKind;
        use crate::{
            localization::Key,
            presentation::{NameAction, NameModel},
        };
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("server");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("other.txt"), "keep").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "Game", &root).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project.id()));
        fn submit(state: &mut Presentation, repo: &ProjectRepository, name: &str) {
            state.dispatch_name(NameAction::Edit(name.into()));
            let effect = state.dispatch_name(NameAction::Submit);
            complete(state, repo, effect);
        }
        action(
            &mut state,
            &repo,
            Action::NewEntry(EntryKind::Directory, None),
        );
        assert!(matches!(
            state.name_model(),
            Some(NameModel::Editing { .. })
        ));
        submit(&mut state, &repo, "alpha");
        assert!(root.join("alpha").is_dir());
        let folder = state
            .model()
            .project
            .unwrap()
            .rows
            .into_iter()
            .find(|row| row.label.as_ref() == "alpha")
            .unwrap()
            .id;
        action(
            &mut state,
            &repo,
            Action::NewEntry(EntryKind::File, Some(folder)),
        );
        submit(&mut state, &repo, "x.txt");
        assert!(root.join("alpha/x.txt").is_file());
        let file = state
            .model()
            .project
            .unwrap()
            .rows
            .into_iter()
            .find(|row| row.label.as_ref() == "x.txt")
            .unwrap()
            .id;
        let TreeId::File(old) = file else {
            panic!("file")
        };
        action(&mut state, &repo, Action::ActivateTreeNode(file));
        assert!(state.model().editor.tabs.iter().any(|tab| tab.id == old));
        action(&mut state, &repo, Action::RenameEntry(file));
        submit(&mut state, &repo, "y.txt");
        assert!(root.join("alpha/y.txt").is_file());
        assert!(!root.join("alpha/x.txt").exists());
        let new = state
            .model()
            .editor
            .tabs
            .iter()
            .find(|tab| tab.name.as_ref() == "y.txt")
            .map(|tab| tab.id)
            .expect("retarget");
        assert_ne!(new, old);
        action(&mut state, &repo, Action::RenameEntry(folder));
        submit(&mut state, &repo, "beta");
        assert!(root.join("beta/y.txt").is_file());
        let model = state.model();
        let latest = model
            .editor
            .tabs
            .iter()
            .find(|tab| tab.name.as_ref() == "y.txt")
            .expect("folder retarget")
            .id;
        assert_ne!(latest, new);
        drop(model);
        action(&mut state, &repo, Action::NewEntry(EntryKind::File, None));
        submit(&mut state, &repo, "other.txt");
        assert!(matches!(
            state.name_model(),
            Some(NameModel::Editing {
                error: Some(Key::ProjectNameExists),
                ..
            })
        ));
        state.dispatch_name(NameAction::Cancel);
        assert_eq!(fs::read_to_string(root.join("other.txt")).unwrap(), "keep");
        let other = state
            .model()
            .project
            .unwrap()
            .rows
            .into_iter()
            .find(|row| row.label.as_ref() == "other.txt")
            .unwrap()
            .id;
        action(&mut state, &repo, Action::ActivateTreeNode(other));
        assert_eq!(
            state
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "keep"
        );
        action(&mut state, &repo, Action::RenameEntry(other));
        fs::rename(root.join("other.txt"), root.join("kept.txt")).unwrap();
        fs::write(root.join("other.txt"), "replacement").unwrap();
        submit(&mut state, &repo, "new.txt");
        assert!(matches!(
            state.name_model(),
            Some(NameModel::Editing {
                error: Some(Key::ProjectNameChanged),
                ..
            })
        ));
        assert!(
            state.model().editor.document.is_none(),
            "must not retain old clean preview"
        );
        state.dispatch_name(NameAction::Cancel);
        let effect = state.request_active_deferred();
        complete(&mut state, &repo, effect);
        assert_eq!(
            state
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "replacement"
        );
        assert_eq!(fs::read_to_string(root.join("kept.txt")).unwrap(), "keep");
        assert!(!root.join("new.txt").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tree_menu_dispatches_exact_paths_and_external_outcome_for_each_root() {
        use crate::{
            localization::Key,
            presentation::{ExternalOpenTarget, FilePathKind, ProjectMenuEntry, project_row_menu},
        };

        let sandbox = Sandbox::new();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        for name in ["game", "proxy"] {
            let path = sandbox.0.join(name);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("config.yml"), name).unwrap();
            repo.add_root(&project_id, name, &path).unwrap();
        }
        let project = repo.open(&project_id).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));

        for root in project.roots() {
            action(&mut state, &repo, Action::SelectRoot(root.id()));
            let tree = state.model().project.unwrap();
            let [row] = tree.rows.as_slice() else {
                panic!("each build has one file");
            };
            let menu = project_row_menu(&state, row);
            let [
                ProjectMenuEntry::Submenu {
                    children: new_items,
                    enabled: true,
                    ..
                },
                ProjectMenuEntry::Separator,
                ProjectMenuEntry::Command(cut_file),
                ProjectMenuEntry::Command(copy_file),
                ProjectMenuEntry::Command(path),
                ProjectMenuEntry::Command(paste_file),
                ProjectMenuEntry::Command(open),
                ProjectMenuEntry::Separator,
                ProjectMenuEntry::Command(rename),
                ProjectMenuEntry::Separator,
                ProjectMenuEntry::Command(delete),
                ProjectMenuEntry::Separator,
                ProjectMenuEntry::Submenu {
                    enabled: true,
                    children,
                    ..
                },
            ] = menu.as_slice()
            else {
                panic!("IDEA order");
            };
            assert_eq!(
                new_items[0].action,
                Action::NewEntry(crate::domain::projects::EntryKind::File, Some(row.id))
            );
            assert_eq!(
                new_items[1].action,
                Action::NewEntry(crate::domain::projects::EntryKind::Directory, Some(row.id))
            );
            assert_eq!(rename.action, Action::RenameEntry(row.id));
            assert_eq!(rename.shortcut, Some("Shift+F6"));
            assert!(delete.enabled && matches!(delete.action, Action::PrepareDelete(_)));
            assert_eq!(delete.shortcut, Some("Delete"));
            assert!(copy_file.enabled && matches!(copy_file.action, Action::CopyTreeFile(_)));
            assert!(matches!(
                cut_file.action,
                Action::PrepareTreeBatch(_, crate::presentation::BatchCommand::Cut)
            ));
            assert_eq!(copy_file.shortcut, Some("Ctrl+C"));
            assert!(!paste_file.enabled);
            assert_eq!(paste_file.shortcut, Some("Ctrl+V"));
            assert_eq!(open.action, row.activate_action);
            assert_eq!(path.action, Action::OpenTreePathPicker(row.id));
            let expected = root.path().join("config.yml");
            for (index, kind, expected_path) in [
                (0, FilePathKind::Absolute, expected.to_str().unwrap()),
                (1, FilePathKind::Name, "config.yml"),
                (2, FilePathKind::Relative, "config.yml"),
            ] {
                assert_eq!(state.dispatch(path.action), Effect::Changed);
                let choices = &state.tree_path_picker_model().unwrap().choices;
                assert_eq!(choices[index].action, Action::ChooseTreePath(kind));
                assert_eq!(choices[index].preview, expected_path);
                assert!(choices[index].enabled);
                let choose = choices[index].action;
                assert_eq!(state.dispatch(Action::SelectRoot(root.id())), Effect::None);
                assert_eq!(
                    state.dispatch(choose),
                    Effect::Clipboard(expected_path.into())
                );
                assert!(state.tree_path_picker_model().is_none());
            }
            for (command, target) in children.iter().zip([
                ExternalOpenTarget::FileManager,
                ExternalOpenTarget::AssociatedApplication,
            ]) {
                let Effect::OpenExternal(request) = state.dispatch(command.action) else {
                    panic!("expected typed external operation");
                };
                assert_eq!(request.project, project_id);
                assert_eq!(request.source.root_id(), root.id());
                assert_eq!(
                    request.source.relative_path(),
                    std::path::Path::new("config.yml")
                );
                assert_eq!(state.dispatch(command.action), Effect::None);
                assert!(matches!(
                    state.project_status(),
                    Some((Key::ProjectOpeningExternal, false))
                ));
                assert!(matches!(
                    project_row_menu(&state, row)
                        .into_iter()
                        .find(|entry| matches!(
                            entry,
                            ProjectMenuEntry::Submenu {
                                label: Key::TreeOpenIn,
                                ..
                            }
                        )),
                    Some(ProjectMenuEntry::Submenu { enabled: false, .. })
                ));
                let result = execute_external_open(Ok(repo.clone()), request, |resolve, actual| {
                    assert_eq!(resolve()?, expected.canonicalize().unwrap());
                    assert_eq!(actual, target);
                    match target {
                        ExternalOpenTarget::FileManager => Ok(ExternalOpenOutcome::RevealRequested),
                        ExternalOpenTarget::AssociatedApplication => {
                            Err(ExternalOpenError::HandlerFailed)
                        }
                    }
                });
                state.complete_external_open(result);
                match target {
                    ExternalOpenTarget::FileManager => assert!(matches!(
                        state.project_status(),
                        Some((Key::ProjectExternalRevealRequested, true))
                    )),
                    ExternalOpenTarget::AssociatedApplication => assert!(matches!(
                        state.project_status(),
                        Some((Key::ProjectExternalHandlerFailed, true))
                    )),
                }
            }
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn imported_tree_file_has_context_actions_and_external_completion_is_independent() {
        use crate::{
            localization::Key,
            presentation::{ExternalOpenTarget, FilePathKind},
        };

        let sandbox = Sandbox::new();
        let root_path = sandbox.0.join("server");
        fs::create_dir(&root_path).unwrap();
        fs::write(root_path.join("existing.yml"), "existing: true").unwrap();
        let source = sandbox.0.join("incoming.yml");
        fs::write(&source, "incoming: true").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let id = repo.create("test").unwrap().id();
        let project = repo.add_root(&id, "server", &root_path).unwrap();
        let root = project.roots()[0].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(id));

        let tree = state.model().project.unwrap();
        let TreeId::File(existing) = tree.rows[0].id else {
            panic!("expected existing file");
        };
        let target = state.import_target(tree.epoch, root, None).unwrap();
        let external = Action::OpenFileExternally(existing, ExternalOpenTarget::FileManager);
        assert!(matches!(state.dispatch(external), Effect::OpenExternal(_)));
        let import = state.import_dropped(target, vec![source.clone()]);
        assert!(matches!(
            import,
            Effect::Project(ProjectOperation::CheckImport { .. })
        ));
        assert!(matches!(
            state.project_status(),
            Some((Key::ProjectImportChecking, false))
        ));
        state.complete_external_open(Err(ExternalOpenError::HandlerFailed));
        assert!(matches!(
            state.project_status(),
            Some((Key::ProjectImportChecking, false))
        ));
        complete(&mut state, &repo, import);
        assert!(matches!(
            state.project_status(),
            Some((Key::ProjectExternalHandlerFailed, true))
        ));
        assert_eq!(
            state.dispatch(Action::DismissProjectNotice),
            Effect::Changed
        );

        let tree = state.model().project.unwrap();
        let incoming = tree
            .rows
            .iter()
            .find(|row| row.label.as_ref() == "incoming.yml")
            .unwrap();
        let TreeId::File(incoming) = incoming.id else {
            panic!("expected imported file");
        };
        let target = state.import_target(tree.epoch, root, None).unwrap();
        let expected = root_path.join("incoming.yml");
        assert_eq!(
            state.dispatch(Action::CopyFilePath(incoming, FilePathKind::Absolute)),
            Effect::Clipboard(expected.to_str().unwrap().into()),
        );
        let external = Action::OpenFileExternally(incoming, ExternalOpenTarget::FileManager);
        let Effect::OpenExternal(request) = state.dispatch(external) else {
            panic!("imported file must support external open");
        };
        let result = execute_external_open(Ok(repo.clone()), request, |resolve, _| {
            assert_eq!(resolve()?, expected.canonicalize().unwrap());
            Ok(ExternalOpenOutcome::RequestDispatched)
        });
        state.complete_external_open(result);

        let conflict = state.import_dropped(target, vec![source.clone()]);
        complete(&mut state, &repo, conflict);
        let conflict = state.import_conflict_model().unwrap();
        assert_eq!(conflict.count, 1);
        assert_eq!(state.dispatch(external), Effect::None);
        assert_eq!(state.dispatch(conflict.cancel), Effect::Changed);
        assert!(state.import_conflict_model().is_none());
        assert_eq!(fs::read(&source).unwrap(), fs::read(&expected).unwrap());
        assert!(matches!(state.dispatch(external), Effect::OpenExternal(_)));
    }

    #[cfg(unix)]
    #[test]
    fn copying_non_unicode_paths_does_not_replace_original_bytes() {
        use crate::{localization::Key, presentation::FilePathKind};
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let sandbox = Sandbox::new();
        let root = sandbox.0.join("server");
        fs::create_dir(&root).unwrap();
        fs::write(
            root.join(OsStr::from_bytes(b"config-\xff.yml")),
            "key: true",
        )
        .unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let id = repo.create("test").unwrap().id();
        repo.add_root(&id, "server", &root).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(id));
        let project = state.model().project.unwrap();
        let [row] = project.rows.as_slice() else {
            panic!("expected one file");
        };
        let TreeId::File(file) = row.id else {
            panic!("expected one file");
        };
        for kind in [
            FilePathKind::Name,
            FilePathKind::Relative,
            FilePathKind::Absolute,
        ] {
            assert_eq!(
                state.dispatch(Action::CopyFilePath(file, kind)),
                Effect::Changed
            );
            assert!(matches!(
                state.project_status(),
                Some((Key::ProjectPathNotUnicode, true))
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn external_launch_rejects_replaced_file_ancestor_and_root() {
        use crate::presentation::ExternalOpenTarget;
        use std::os::unix::fs::symlink;

        let sandbox = Sandbox::new();
        let root = sandbox.0.join("server");
        let nested = root.join("nested");
        fs::create_dir_all(&nested).unwrap();
        let name = "config.yml";
        let file = nested.join(name);
        fs::write(&file, "actual").unwrap();
        let outside = sandbox.0.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join(name), "outside").unwrap();

        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let id = repo.create("test").unwrap().id();
        let project = repo.add_root(&id, "root", &root).unwrap();
        let request = || ExternalOpenRequest {
            project: id,
            binding: project.roots()[0].binding(),
            source: ProjectFileId::new(project.roots()[0].id(), PathBuf::from("nested").join(name)),
            target: ExternalOpenTarget::AssociatedApplication,
        };
        let assert_denied = || {
            assert_eq!(
                execute_external_open(Ok(repo.clone()), request(), |resolve, _| {
                    let path = resolve()?;
                    panic!("redirected file must not reach launcher: {path:?}")
                }),
                Err(ExternalOpenError::FileUnavailable)
            );
        };

        fs::remove_file(&file).unwrap();
        symlink(outside.join(name), &file).unwrap();
        assert_denied();
        fs::remove_file(&file).unwrap();
        fs::remove_dir(&nested).unwrap();
        symlink(&outside, &nested).unwrap();
        assert_denied();
        fs::remove_file(&nested).unwrap();
        fs::remove_dir(&root).unwrap();
        symlink(&outside, &root).unwrap();
        assert_denied();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn opening_and_adding_roots_detects_and_persists_core_metadata() {
        use crate::domain::projects::{CoreDetection, ServerCoreKind};
        use std::{fs::File, io::Write};
        use zip::{ZipWriter, write::SimpleFileOptions};

        let area = Sandbox::new();
        let root = area.0.join("game");
        let proxy = area.0.join("proxy");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&proxy).unwrap();
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let recovery = Ok(RecoveryRepository::new(area.0.join("drafts")));
        let id = repo.create("test").unwrap().id();
        repo.add_root(&id, "game", &root).unwrap();
        let jar_path = root.join("renamed.jar");
        let mut zip = ZipWriter::new(File::create(&jar_path).unwrap());
        zip.start_file("META-INF/MANIFEST.MF", SimpleFileOptions::default())
            .unwrap();
        write!(
            zip,
            "Manifest-Version: 1.0\r\nMain-Class: net.minecraft.server.Main\r\n\r\n"
        )
        .unwrap();
        zip.start_file(
            "net/minecraft/server/Main.class",
            SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"test class").unwrap();
        drop(zip.finish().unwrap());

        let plugins = root.join("plugins");
        fs::create_dir(&plugins).unwrap();
        let mut zip = ZipWriter::new(File::create(plugins.join("renamed.jar")).unwrap());
        zip.start_file("plugin.yml", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"name: DummyPlugin\nversion: '1.0'\nmain: demo.Plugin\n")
            .unwrap();
        drop(zip.finish().unwrap());

        let op = ProjectOperation::Open { id, restore: None };
        let ProjectCompletion::Opened(Ok((mut project, _))) = execute_fixture(
            Ok(repo.clone()),
            recovery.clone(),
            Ok(TrashRepository::home_only(
                repo.storage_path().to_path_buf(),
            )),
            op,
        ) else {
            panic!("expected successful open");
        };
        assert!(project.roots()[0].artifacts().is_none());
        assert!(!root.join(".msstudio/artifacts.json").exists());
        let scope = WatchScope {
            project: id,
            binding: project.roots()[0].binding(),
        };
        let result = repo
            .inspect_build_cancellable(
                &scope,
                crate::domain::projects::BuildTreeInspection::Skip,
                true,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        assert!(result.tree.is_none());
        project.update_artifacts(&scope.binding, result.artifacts.unwrap());
        assert!(
            matches!(project.roots()[0].core(), Some(CoreDetection::Detected { core })
            if core.kind == ServerCoreKind::Vanilla)
        );
        assert!(repo.open(&id).unwrap().roots()[0].artifacts().is_none());
        let confirmed = project.roots()[0].confirmed_artifacts().unwrap().clone();
        assert!(project.invalidate_artifacts(&scope.binding));
        assert!(project.roots()[0].confirmed_artifacts().is_none());
        assert_eq!(project.roots()[0].artifacts(), Some(&confirmed));
        let mut restored = repo.open(&id).unwrap();
        restored.retain_artifact_snapshots(&project);
        assert!(restored.roots()[0].confirmed_artifacts().is_none());
        assert!(restored.update_artifacts(&scope.binding, confirmed));
        assert!(restored.roots()[0].confirmed_artifacts().is_some());
        assert!(project.update_artifacts(
            &scope.binding,
            restored.roots()[0].confirmed_artifacts().unwrap().clone()
        ));
        let artifacts = project.roots()[0].artifacts().unwrap();
        assert!(artifacts.plugins_complete());
        assert_eq!(artifacts.plugins()[0].manifests[0].name, "DummyPlugin");
        let store = fs::read_to_string(root.join(".msstudio/artifacts.json")).unwrap();
        assert!(store.contains("vanilla") && store.contains("DummyPlugin"));
        assert!(!store.contains(&*root.to_string_lossy()));
        let op = ProjectOperation::AddRoot {
            expected: project.clone(),
            name: "proxy".to_owned(),
            path: proxy,
        };
        let ProjectCompletion::Added(Ok((project, root, _))) = execute_fixture(
            Ok(repo.clone()),
            recovery.clone(),
            Ok(TrashRepository::home_only(
                repo.storage_path().to_path_buf(),
            )),
            op,
        ) else {
            panic!("expected successful add");
        };
        assert_eq!(root.core(), Some(&CoreDetection::Unknown));
        assert!(matches!(
            project.roots()[0].core(),
            Some(CoreDetection::Detected { .. })
        ));
        assert!(repo.open(&id).unwrap().roots()[0].artifacts().is_none());
        assert_eq!(project.roots()[0].artifacts(), Some(artifacts));

        fs::rename(jar_path.parent().unwrap(), area.0.join("game-moved")).unwrap();
        let unavailable = project.roots()[0].id();
        let op = ProjectOperation::MaintainRoot {
            expected: project.clone(),
            root: unavailable,
            change: RootChange::Retry,
        };
        let ProjectCompletion::RootMaintained(Ok(RootUpdate::Scanned {
            project,
            root: retried,
            tree,
        })) = execute_fixture(
            Ok(repo.clone()),
            recovery,
            Ok(TrashRepository::home_only(
                repo.storage_path().to_path_buf(),
            )),
            op,
        )
        else {
            panic!("expected retry result");
        };
        assert_eq!(retried, unavailable);
        assert!(tree.is_err());
        assert_eq!(project.roots()[0].core(), Some(&CoreDetection::Incomplete));
        assert_eq!(project.roots()[1].artifacts(), root.artifacts());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn project_picker_keeps_names_and_ids_while_active_artifact_snapshot_changes() {
        use std::{fs::File, io::Write};
        use zip::{ZipWriter, write::SimpleFileOptions};

        let area = Sandbox::new();
        let game = area.0.join("game");
        let other = area.0.join("other");
        fs::create_dir_all(game.join("plugins")).unwrap();
        fs::create_dir(&other).unwrap();
        let mut jar = ZipWriter::new(File::create(game.join("plugins/demo.jar")).unwrap());
        jar.start_file("plugin.yml", SimpleFileOptions::default())
            .unwrap();
        jar.write_all(b"name: DemoPlugin\nversion: '1.0'\nmain: demo.Plugin\n")
            .unwrap();
        drop(jar.finish().unwrap());

        let repo = ProjectRepository::new(area.0.join("metadata"));
        let a = repo.create("Zulu").unwrap().id();
        let b = repo.create("Alpha").unwrap().id();
        repo.add_root(&a, "game", &game).unwrap();
        repo.add_root(&b, "other", &other).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        let check_list = |state: &Presentation| {
            let model = state.project_manager_model().unwrap();
            assert_eq!(
                model
                    .projects
                    .iter()
                    .map(|entry| (entry.id(), entry.name()))
                    .collect::<Vec<_>>(),
                [(b, "Alpha"), (a, "Zulu")]
            );
        };
        check_list(&state);

        project_action(&mut state, &repo, ProjectAction::Open(a));
        // Проверяем список сразу после remember, ещё до нового ответа каталога.
        let list = state.dispatch(Action::ManageProjects);
        check_list(&state);
        {
            let model = state.project_manager_model().unwrap();
            let active = model.active.unwrap();
            assert_eq!(active.id(), a);
            let artifacts = active.roots()[0].artifacts().unwrap();
            assert!(
                artifacts
                    .plugins()
                    .iter()
                    .flat_map(|jar| &jar.manifests)
                    .any(|plugin| plugin.name == "DemoPlugin")
            );
        }
        complete(&mut state, &repo, list);
        project_action(&mut state, &repo, ProjectAction::Open(b));
        let list = state.dispatch(Action::ManageProjects);
        check_list(&state);
        {
            let model = state.project_manager_model().unwrap();
            let active = model.active.unwrap();
            assert_eq!(active.id(), b);
            assert!(active.roots()[0].artifacts().unwrap().plugins().is_empty());
        }
        complete(&mut state, &repo, list);
        check_list(&state);
    }

    #[test]
    fn plugins_panel_groups_actual_folders_metadata_and_names_and_switches_roots() {
        use crate::presentation::{PanelId, PluginRow};
        use std::{fs::File, io::Write};
        use zip::{ZipWriter, write::SimpleFileOptions};

        let area = Sandbox::new();
        let game = area.0.join("game");
        let proxy = area.0.join("proxy");
        for folder in ["ALPHA", "z-data", "b-unknown"] {
            fs::create_dir_all(game.join("plugins").join(folder)).unwrap();
        }
        fs::write(game.join("plugins/ALPHA/config.yml"), "value: yes").unwrap();
        fs::write(game.join("plugins/loose.yml"), "not a folder").unwrap();
        fs::create_dir_all(game.join("not-plugin")).unwrap();
        fs::create_dir_all(proxy.join("plugins/proxy-only")).unwrap();
        for (jar, name, version) in [
            ("unrelated.jar", "Alpha", "1.0"),
            ("renamed.jar", "NoFolder", "2"),
            ("conflicting.jar", "Conflicting", "3"),
        ] {
            let mut zip = ZipWriter::new(File::create(game.join("plugins").join(jar)).unwrap());
            for descriptor in ["plugin.yml", "paper-plugin.yml"] {
                zip.start_file(descriptor, SimpleFileOptions::default())
                    .unwrap();
                let version = if name == "Conflicting" && descriptor == "paper-plugin.yml" {
                    "4"
                } else {
                    version
                };
                write!(
                    zip,
                    "name: {name}\nversion: '{version}'\nmain: demo.Plugin\n"
                )
                .unwrap();
            }
            drop(zip.finish().unwrap());
        }
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let id = repo.create("Test").unwrap().id();
        let first = repo.add_root(&id, "game", &game).unwrap().roots()[0].id();
        let second = repo.add_root(&id, "proxy", &proxy).unwrap().roots()[1].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(id));
        action(&mut state, &repo, Action::SelectRoot(first));
        action(&mut state, &repo, Action::ActivatePanel(PanelId::Plugins));
        let summarize = |state: &Presentation| {
            let model = state.model();
            assert!(model.project.is_none());
            model
                .plugins
                .unwrap()
                .rows
                .iter()
                .map(|row| match row {
                    PluginRow::Tree { row, version } => format!(
                        "{}:{}:{}",
                        row.depth,
                        row.label,
                        version.as_deref().unwrap_or("")
                    ),
                    PluginRow::Separator => "---".to_owned(),
                    PluginRow::Name { name, version } => {
                        format!("plugin:{name}:{}", version.as_deref().unwrap_or(""))
                    }
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            summarize(&state),
            [
                "0:ALPHA:1.0",
                "---",
                "0:b-unknown:",
                "0:z-data:",
                "---",
                "plugin:Conflicting:",
                "plugin:NoFolder:2"
            ]
        );
        let panel = state.model().plugins.unwrap();
        let PluginRow::Tree { row, .. } = &panel.rows[0] else {
            panic!("expected folder")
        };
        let disclosure = row.disclosure_action.unwrap();
        action(&mut state, &repo, disclosure);
        assert_eq!(summarize(&state)[1], "1:config.yml:");
        let panel = state.model().plugins.unwrap();
        let PluginRow::Tree { row, .. } = &panel.rows[1] else {
            panic!("expected file")
        };
        let select = row.select_action;
        let open = row.activate_action;
        action(&mut state, &repo, select);
        action(&mut state, &repo, open);
        assert!(
            state
                .model()
                .editor
                .tabs
                .iter()
                .any(|tab| tab.name.as_ref() == "config.yml")
        );
        action(&mut state, &repo, Action::SelectRoot(second));
        assert_eq!(summarize(&state), ["0:proxy-only:"]);
        // Команда, выпущенная старой панелью, не открывает файл другой сборки.
        assert_eq!(state.dispatch(open), Effect::None);
        action(&mut state, &repo, Action::SelectRoot(first));
        assert_eq!(summarize(&state)[1], "1:config.yml:");
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn plugin_tree_operations_and_root_state_stay_with_the_initiating_panel() {
        use crate::domain::session::{SessionRepository, WindowState};
        use crate::presentation::{MoveDecision, PanelId, PluginRow, TreeMoveIntent};
        use crate::workspace::{TreePanel, TreeScrollRestore};

        let area = Sandbox::new();
        let game = area.0.join("game");
        let proxy = area.0.join("proxy");
        fs::create_dir_all(game.join("plugins/Alpha")).unwrap();
        fs::create_dir_all(game.join("plugins/Beta")).unwrap();
        fs::create_dir_all(proxy.join("plugins/Proxy")).unwrap();
        fs::write(game.join("plugins/Alpha/config.yml"), "value: yes").unwrap();
        fs::write(game.join("plugins/Beta/other.yml"), "value: no").unwrap();
        fs::write(game.join("marker.yml"), "marker: true").unwrap();
        fs::write(proxy.join("marker-proxy.yml"), "marker: false").unwrap();
        let external = area.0.join("external.yml");
        fs::write(&external, "outside: retained").unwrap();

        let repo = ProjectRepository::new(area.0.join("metadata"));
        let id = repo.create("test").unwrap().id();
        let first = repo.add_root(&id, "game", &game).unwrap().roots()[0].id();
        let second = repo.add_root(&id, "proxy", &proxy).unwrap().roots()[1].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(id));
        let files = |state: &Presentation, label: &str| {
            state
                .model()
                .project
                .unwrap()
                .rows
                .into_iter()
                .find(|row| row.label.as_ref() == label)
                .unwrap()
        };
        let plugins = |state: &Presentation, label: &str| {
            state
                .model()
                .plugins
                .unwrap()
                .rows
                .into_iter()
                .find_map(|entry| match entry {
                    PluginRow::Tree { row, .. } if row.label.as_ref() == label => Some(row),
                    _ => None,
                })
                .unwrap()
        };
        let marker = files(&state, "marker.yml").select_action;
        action(&mut state, &repo, marker);
        action(&mut state, &repo, Action::SetTreeScroll(first, 9, 41));
        action(&mut state, &repo, Action::ActivatePanel(PanelId::Plugins));
        let alpha = plugins(&state, "Alpha").disclosure_action.unwrap();
        action(&mut state, &repo, alpha);
        let source = plugins(&state, "config.yml");
        let beta = plugins(&state, "Beta");
        let (TreeId::File(file), TreeId::Folder(beta)) = (source.id, beta.id) else {
            panic!("expected actual file and folder");
        };
        action(&mut state, &repo, source.select_action);
        let seed = state.tree_move_seed_in(TreePanel::Plugins, file).unwrap();
        let intent = TreeMoveIntent {
            seed,
            folder: Some(beta),
        };
        let expanded = Action::ExpandTreeDropFolder(intent);
        action(&mut state, &repo, expanded);
        action(&mut state, &repo, expanded);
        assert!(plugins(&state, "config.yml").selected);
        assert!(matches!(
            plugins(&state, "Beta").item,
            crate::presentation::TreeItem::Folder { expanded: true, .. }
        ));
        assert!(!state.tree_move_target_valid(TreeMoveIntent { seed, folder: None }));
        action(
            &mut state,
            &repo,
            Action::PrepareMove(TreeMoveIntent {
                seed,
                folder: Some(beta),
            }),
        );
        assert!(state.move_dialog_model().is_some());
        action(&mut state, &repo, Action::ResolveMove(MoveDecision::Move));
        assert_eq!(
            fs::read_to_string(game.join("plugins/Beta/config.yml")).unwrap(),
            "value: yes"
        );
        assert!(!game.join("plugins/Alpha/config.yml").exists());
        assert!(plugins(&state, "config.yml").selected);
        let epoch = state.model().plugins.unwrap().epoch;
        action(
            &mut state,
            &repo,
            Action::ClearTreeSelection(TreePanel::Plugins, first, epoch),
        );
        assert!(state.rename_shortcut().is_none());

        // Архив или незарегистрированная точка не означают корень сервера.
        let model = state.model().plugins.unwrap();
        assert!(
            state
                .import_target_in(TreePanel::Plugins, model.epoch, first, None)
                .is_none()
        );
        let target = state
            .import_target_in(TreePanel::Plugins, model.epoch, first, model.folder)
            .unwrap();
        action(&mut state, &repo, Action::ActivatePanel(PanelId::Project));
        assert!(files(&state, "marker.yml").selected);
        assert!(state.import_target_current(&target));
        let effect = state.import_dropped(target, vec![external.clone()]);
        complete(&mut state, &repo, effect);
        assert_eq!(
            fs::read_to_string(game.join("plugins/external.yml")).unwrap(),
            "outside: retained"
        );
        assert!(external.is_file());
        assert!(!game.join("external.yml").exists());
        assert!(files(&state, "marker.yml").selected);

        action(&mut state, &repo, Action::SelectRoot(second));
        let marker = files(&state, "marker-proxy.yml").select_action;
        action(&mut state, &repo, marker);
        action(&mut state, &repo, Action::SetTreeScroll(second, 5, 65));
        action(&mut state, &repo, Action::ActivatePanel(PanelId::Plugins));
        let proxy_node = plugins(&state, "Proxy").select_action;
        action(&mut state, &repo, proxy_node);
        action(
            &mut state,
            &repo,
            Action::ClearTreeSelection(TreePanel::Plugins, first, epoch),
        );
        assert!(plugins(&state, "Proxy").selected);
        action(&mut state, &repo, Action::SetPluginsScroll(second, 2, 70));
        action(&mut state, &repo, Action::SelectRoot(first));
        let beta_node = plugins(&state, "Beta").select_action;
        action(&mut state, &repo, beta_node);
        action(&mut state, &repo, Action::SetPluginsScroll(first, 4, 33));
        action(&mut state, &repo, Action::SelectRoot(second));
        assert!(plugins(&state, "Proxy").selected);
        assert_eq!(state.model().plugins.unwrap().scroll, Some([2, 70]));
        action(&mut state, &repo, Action::SelectRoot(first));
        assert!(plugins(&state, "Beta").selected);
        assert_eq!(state.model().plugins.unwrap().scroll, Some([4, 33]));

        let session = SessionRepository::new(area.0.join("session"));
        session
            .save(&state.session_snapshot(WindowState::default()))
            .unwrap();
        fs::create_dir(game.join("plugins/000-before")).unwrap();
        let mut restarted = Presentation::new(Localization::russian());
        let effect = restarted.load_session(session.load().unwrap());
        complete(&mut restarted, &repo, effect);
        assert!(plugins(&restarted, "Beta").selected);
        let restored = restarted.model().plugins.unwrap();
        assert_eq!(restored.scroll, Some([4, 33]));
        assert!(matches!(
            restored.restore_scroll,
            Some(TreeScrollRestore::Session)
        ));
        action(
            &mut restarted,
            &repo,
            Action::ActivatePanel(PanelId::Project),
        );
        assert!(files(&restarted, "marker.yml").selected);
        assert_eq!(restarted.model().project.unwrap().scroll, Some([9, 41]));
        action(&mut restarted, &repo, Action::SelectRoot(second));
        assert!(files(&restarted, "marker-proxy.yml").selected);
        assert_eq!(restarted.model().project.unwrap().scroll, Some([5, 65]));
        action(
            &mut restarted,
            &repo,
            Action::ActivatePanel(PanelId::Plugins),
        );
        assert!(plugins(&restarted, "Proxy").selected);
        assert_eq!(restarted.model().plugins.unwrap().scroll, Some([2, 70]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tree_groups_cut_move_trash_undo_and_session_use_the_actual_panels() {
        use crate::domain::session::{SessionRepository, WindowState};
        use crate::presentation::{BatchCommand, PanelId, PluginRow, TreeBatchIntent};
        use crate::workspace::{TreePanel, TreeSelectionMode};

        let area = Sandbox::new();
        let server = area.0.join("game");
        let proxy = area.0.join("proxy");
        fs::create_dir_all(server.join("plugins/Alpha/nested")).unwrap();
        fs::create_dir_all(server.join("plugins/Beta")).unwrap();
        fs::create_dir_all(server.join("plugins/Target")).unwrap();
        fs::create_dir_all(proxy.join("plugins/Proxy")).unwrap();
        fs::write(
            server.join("plugins/Alpha/nested/config.yml"),
            "value: retained",
        )
        .unwrap();
        fs::write(server.join("plugins/Beta/a.yml"), "value: a").unwrap();
        fs::write(server.join("plugins/Beta/b.yml"), "value: b").unwrap();
        fs::write(server.join("marker.yml"), "marker: true").unwrap();
        fs::write(proxy.join("proxy.yml"), "proxy: true").unwrap();
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let id = repo.create("test").unwrap().id();
        let first = repo.add_root(&id, "game", &server).unwrap().roots()[0].id();
        let second = repo.add_root(&id, "proxy", &proxy).unwrap().roots()[1].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(id));
        let files = |state: &Presentation, label: &str| {
            state
                .model()
                .project
                .unwrap()
                .rows
                .into_iter()
                .find(|row| row.label.as_ref() == label)
                .unwrap()
        };
        let plugins = |state: &Presentation, label: &str| {
            state
                .model()
                .plugins
                .unwrap()
                .rows
                .into_iter()
                .find_map(|entry| match entry {
                    PluginRow::Tree { row, .. } if row.label.as_ref() == label => Some(row),
                    _ => None,
                })
                .unwrap()
        };
        let epoch = state.model().project.unwrap().epoch;
        let marker = files(&state, "marker.yml").id;
        let root_folder = files(&state, "plugins").id;
        action(
            &mut state,
            &repo,
            Action::SelectTreeMember(
                TreePanel::Files,
                first,
                epoch,
                marker,
                TreeSelectionMode::Replace,
            ),
        );
        action(
            &mut state,
            &repo,
            Action::SelectTreeMember(
                TreePanel::Files,
                first,
                epoch,
                root_folder,
                TreeSelectionMode::Toggle,
            ),
        );
        action(&mut state, &repo, Action::ActivatePanel(PanelId::Plugins));
        let alpha = plugins(&state, "Alpha");
        action(&mut state, &repo, alpha.disclosure_action.unwrap());
        let nested = plugins(&state, "nested");
        action(&mut state, &repo, nested.disclosure_action.unwrap());
        let beta = plugins(&state, "Beta");
        action(&mut state, &repo, beta.disclosure_action.unwrap());
        let alpha = plugins(&state, "Alpha").id;
        let child = plugins(&state, "config.yml").id;
        let a = plugins(&state, "a.yml").id;
        let b = plugins(&state, "b.yml").id;
        action(
            &mut state,
            &repo,
            Action::SelectTreeMember(
                TreePanel::Plugins,
                first,
                epoch,
                alpha,
                TreeSelectionMode::Replace,
            ),
        );
        action(
            &mut state,
            &repo,
            Action::SelectTreeMember(
                TreePanel::Plugins,
                first,
                epoch,
                child,
                TreeSelectionMode::Toggle,
            ),
        );
        action(
            &mut state,
            &repo,
            Action::SelectTreeMember(
                TreePanel::Plugins,
                first,
                epoch,
                a,
                TreeSelectionMode::Toggle,
            ),
        );
        action(
            &mut state,
            &repo,
            Action::SelectTreeMember(
                TreePanel::Plugins,
                first,
                epoch,
                b,
                TreeSelectionMode::Context,
            ),
        );
        // Контекст на ранее не выбранном объекте заменяет группу; восстановим диапазон.
        assert!(plugins(&state, "b.yml").selected);
        assert!(!plugins(&state, "Alpha").selected);
        action(
            &mut state,
            &repo,
            Action::SelectTreeMember(
                TreePanel::Plugins,
                first,
                epoch,
                a,
                TreeSelectionMode::Toggle,
            ),
        );
        // Сессия содержит целые наборы по двум панелям и проверяется репозиторием.
        action(&mut state, &repo, Action::SetPluginsScroll(first, 9, 41));
        action(&mut state, &repo, Action::SelectRoot(second));
        action(&mut state, &repo, Action::SelectRoot(first));
        assert!(plugins(&state, "a.yml").selected && plugins(&state, "b.yml").selected);
        let session = SessionRepository::new(area.0.join("session"));
        session
            .save(&state.session_snapshot(WindowState::default()))
            .unwrap();
        let mut restored = Presentation::new(Localization::russian());
        let effect = restored.load_session(session.load().unwrap());
        complete(&mut restored, &repo, effect);
        assert!(plugins(&restored, "a.yml").selected && plugins(&restored, "b.yml").selected);
        assert!(plugins(&restored, "a.yml").lead);
        assert_eq!(restored.model().plugins.unwrap().scroll, Some([9, 41]));
        action(
            &mut restored,
            &repo,
            Action::ActivatePanel(PanelId::Project),
        );
        assert!(files(&restored, "marker.yml").selected && files(&restored, "plugins").selected);
        // Ctrl+X закрепляет каталог и файл, но не удаляет их до Paste.
        action(
            &mut restored,
            &repo,
            Action::ActivatePanel(PanelId::Plugins),
        );
        let epoch = restored.model().plugins.unwrap().epoch;
        let alpha = plugins(&restored, "Alpha").id;
        let child = plugins(&restored, "config.yml").id;
        let a = plugins(&restored, "a.yml").id;
        for (node, mode) in [
            (alpha, TreeSelectionMode::Replace),
            (child, TreeSelectionMode::Toggle),
            (a, TreeSelectionMode::Toggle),
        ] {
            action(
                &mut restored,
                &repo,
                Action::SelectTreeMember(TreePanel::Plugins, first, epoch, node, mode),
            );
        }
        let cut = restored.tree_cut_action().unwrap();
        action(&mut restored, &repo, cut);
        assert!(
            server.join("plugins/Alpha/nested/config.yml").is_file()
                && server.join("plugins/Beta/a.yml").is_file()
        );
        assert!(restored.tree_cut_mark(alpha) && restored.tree_cut_mark(a));
        // Цель — отдельная папка. Выбранный descendant не становится вторым operand.
        let TreeId::Folder(nested) = plugins(&restored, "nested").id else {
            panic!("folder");
        };
        let seed = restored.tree_batch_seed(TreePanel::Plugins, a).unwrap();
        assert!(!restored.tree_batch_target_valid(TreeBatchIntent {
            seed,
            folder: Some(nested)
        }));
        let target = plugins(&restored, "Target").id;
        action(
            &mut restored,
            &repo,
            Action::SelectTreeMember(
                TreePanel::Plugins,
                first,
                epoch,
                target,
                TreeSelectionMode::Replace,
            ),
        );
        // A conflict on the second member refuses the whole preparation.
        fs::write(server.join("plugins/Target/a.yml"), "occupied").unwrap();
        action(&mut restored, &repo, Action::PasteTreeFile(Some(target)));
        assert!(restored.batch_dialog_model().is_none());
        assert!(restored.has_tree_cut());
        assert!(server.join("plugins/Alpha/nested/config.yml").is_file());
        assert_eq!(
            fs::read_to_string(server.join("plugins/Target/a.yml")).unwrap(),
            "occupied"
        );
        assert!(!server.join("plugins/Target/Alpha").exists());
        fs::remove_file(server.join("plugins/Target/a.yml")).unwrap();
        action(&mut restored, &repo, Action::PasteTreeFile(Some(target)));
        assert_eq!(restored.batch_dialog_model().unwrap().paths.len(), 2);
        action(&mut restored, &repo, Action::ResolveTreeBatch(false));
        assert!(restored.has_tree_cut());
        assert!(server.join("plugins/Alpha").is_dir());
        action(&mut restored, &repo, Action::PasteTreeFile(Some(target)));
        action(&mut restored, &repo, Action::ResolveTreeBatch(true));
        assert_eq!(
            fs::read_to_string(server.join("plugins/Target/Alpha/nested/config.yml")).unwrap(),
            "value: retained"
        );
        assert_eq!(
            fs::read_to_string(server.join("plugins/Target/a.yml")).unwrap(),
            "value: a"
        );
        assert!(!server.join("plugins/Alpha").exists());
        assert!(!restored.has_tree_cut());
        assert!(plugins(&restored, "Alpha").selected && plugins(&restored, "a.yml").selected);
        action(&mut restored, &repo, Action::UndoTreeFile);
        assert!(restored.batch_dialog_model().is_some());
        action(&mut restored, &repo, Action::ResolveTreeBatch(true));
        assert!(server.join("plugins/Alpha/nested/config.yml").is_file());
        assert!(server.join("plugins/Beta/a.yml").is_file());
        assert!(!server.join("plugins/Target/Alpha").exists());
        let alpha = plugins(&restored, "Alpha").id;
        let beta = plugins(&restored, "Beta").id;
        action(
            &mut restored,
            &repo,
            Action::SelectTreeMember(
                TreePanel::Plugins,
                first,
                epoch,
                alpha,
                TreeSelectionMode::Replace,
            ),
        );
        action(
            &mut restored,
            &repo,
            Action::SelectTreeMember(
                TreePanel::Plugins,
                first,
                epoch,
                beta,
                TreeSelectionMode::Toggle,
            ),
        );
        let commands = restored.tree_context_shortcuts(false, true);
        let [delete] = commands.as_slice() else {
            panic!("batch delete");
        };
        action(&mut restored, &repo, *delete);
        assert!(restored.batch_dialog_model().is_some());
        action(&mut restored, &repo, Action::ResolveTreeBatch(true));
        assert!(!server.join("plugins/Alpha").exists() && !server.join("plugins/Beta").exists());
        action(&mut restored, &repo, Action::UndoTreeFile);
        action(&mut restored, &repo, Action::ResolveTreeBatch(true));
        assert_eq!(
            fs::read_to_string(server.join("plugins/Alpha/nested/config.yml")).unwrap(),
            "value: retained"
        );
        assert_eq!(
            fs::read_to_string(server.join("plugins/Beta/b.yml")).unwrap(),
            "value: b"
        );
        assert!(matches!(
            cut,
            Action::PrepareTreeBatch(_, BatchCommand::Cut)
        ));
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn tree_select_all_is_not_the_mutation_limit() {
        use crate::{localization::Key, workspace::TreePanel};
        let area = Sandbox::new();
        let server = area.0.join("game");
        fs::create_dir(&server).unwrap();
        for index in 0..70 {
            fs::write(server.join(format!("row-{index:03}.txt")), "unchanged").unwrap();
        }
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let project = repo.create("test").unwrap().id();
        let root = repo.add_root(&project, "game", &server).unwrap().roots()[0].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project));
        action(
            &mut state,
            &repo,
            Action::FocusPanel(crate::presentation::PanelId::Project),
        );
        let epoch = state.model().project.unwrap().epoch;
        action(
            &mut state,
            &repo,
            Action::SelectAllTree(TreePanel::Files, root, epoch),
        );
        assert_eq!(
            state
                .model()
                .project
                .unwrap()
                .rows
                .iter()
                .filter(|row| row.selected)
                .count(),
            70
        );
        // Select-all is cheap; a mutation refuses rather than trimming the group.
        let commands = state.tree_context_shortcuts(false, true);
        let [delete] = commands.as_slice() else {
            panic!("expected batch delete");
        };
        assert_eq!(state.dispatch(*delete), Effect::Changed);
        assert!(matches!(
            state.project_status(),
            Some((Key::ProjectBatchLimit, true))
        ));
        assert!(state.batch_dialog_model().is_none());
        for index in 0..70 {
            assert_eq!(
                fs::read_to_string(server.join(format!("row-{index:03}.txt"))).unwrap(),
                "unchanged"
            );
        }
    }

    #[test]
    fn plugins_panel_hides_only_known_service_roots_without_matching_manifests() {
        use crate::presentation::{PanelId, PluginRow};
        use std::{fs::File, io::Write};
        use zip::{ZipWriter, write::SimpleFileOptions};

        let area = Sandbox::new();
        let server = area.0.join("game");
        let proxy = area.0.join("proxy");
        let service = ".paper-remapped";
        let ordinary = [
            "Alpha",
            "bStats",
            "faststats",
            "PluginMetrics",
            ".private",
            ".paper-remapped-backup",
            "cache",
            "libraries",
            "spark",
            "update",
        ];
        for name in std::iter::once(service).chain(ordinary) {
            fs::create_dir_all(server.join("plugins").join(name)).unwrap();
        }
        // Тот же служебный шаблон внутри папки плагина — обычные его данные.
        fs::create_dir_all(server.join("plugins/Alpha/.paper-remapped")).unwrap();
        fs::write(
            server.join("plugins/Alpha/.paper-remapped/data.yml"),
            "keep",
        )
        .unwrap();
        fs::create_dir_all(proxy.join("plugins/.paper-remapped")).unwrap();
        let mut jar = ZipWriter::new(File::create(proxy.join("plugins/actual.jar")).unwrap());
        jar.start_file("plugin.yml", SimpleFileOptions::default())
            .unwrap();
        jar.write_all(b"name: .paper-remapped\nversion: '1'\nmain: demo.Plugin\n")
            .unwrap();
        drop(jar.finish().unwrap());

        let repo = ProjectRepository::new(area.0.join("metadata"));
        let id = repo.create("Services").unwrap().id();
        let first = repo.add_root(&id, "game", &server).unwrap().roots()[0].id();
        let second = repo.add_root(&id, "proxy", &proxy).unwrap().roots()[1].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(id));
        action(&mut state, &repo, Action::SelectRoot(first));
        action(&mut state, &repo, Action::ActivatePanel(PanelId::Plugins));
        let rows = |state: &Presentation| {
            state
                .model()
                .plugins
                .unwrap()
                .rows
                .into_iter()
                .filter_map(|row| match row {
                    PluginRow::Tree { row, version } => Some((row, version)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let initial = rows(&state);
        assert_eq!(initial.len(), ordinary.len());
        for name in ordinary {
            assert!(
                initial.iter().any(|(row, _)| row.label.as_ref() == name),
                "{name}"
            );
        }
        let alpha = initial
            .iter()
            .find(|(row, _)| row.label.as_ref() == "Alpha")
            .unwrap();
        action(&mut state, &repo, alpha.0.disclosure_action.unwrap());
        assert!(
            rows(&state)
                .iter()
                .any(|(row, _)| row.depth == 1 && row.label.as_ref() == service)
        );

        // Файловое дерево по-прежнему содержит все настоящие каталоги.
        action(&mut state, &repo, Action::ActivatePanel(PanelId::Project));
        let plugins = state
            .model()
            .project
            .unwrap()
            .rows
            .into_iter()
            .find(|row| row.label.as_ref() == "plugins")
            .unwrap();
        action(&mut state, &repo, plugins.disclosure_action.unwrap());
        let files = state.model().project.unwrap().rows;
        assert!(
            files
                .iter()
                .any(|row| row.depth == 1 && row.label.as_ref() == service)
        );
        assert!(server.join("plugins").join(service).is_dir());
        // Настоящий манифест имеет приоритет над совпавшим служебным именем.
        action(&mut state, &repo, Action::SelectRoot(second));
        action(&mut state, &repo, Action::ActivatePanel(PanelId::Plugins));
        let proxy = rows(&state);
        assert_eq!(proxy.len(), 1);
        assert_eq!(proxy[0].0.label.as_ref(), service);
        assert_eq!(proxy[0].1.as_deref(), Some("1"));
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn build_panels_follow_native_events_and_keep_drafts_focus_and_scope() {
        use crate::presentation::{FocusTarget, PanelId, PluginRow};
        use std::{
            fs::File,
            io::Write,
            time::{Duration, Instant},
        };
        use zip::{ZipWriter, write::SimpleFileOptions};

        let area = Sandbox::new();
        let game = area.0.join("game");
        let proxy = area.0.join("proxy");
        let plugins = game.join("plugins");
        let folder = plugins.join("Alpha");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(proxy.join("plugins/Proxy")).unwrap();
        let config = folder.join("config.yml");
        fs::write(&config, "value: original\n").unwrap();
        fs::write(game.join("root-only.yml"), "value: untouched\n").unwrap();
        fs::create_dir_all(game.join("world/region")).unwrap();
        fs::write(game.join("world/region/keep.yml"), "keep").unwrap();
        let write_jar = |version: &str| {
            let temporary = plugins.join("new.tmp");
            let mut jar = ZipWriter::new(File::create(&temporary).unwrap());
            jar.start_file("plugin.yml", SimpleFileOptions::default())
                .unwrap();
            write!(
                jar,
                "name: Alpha\nversion: '{version}'\nmain: demo.Plugin\n"
            )
            .unwrap();
            drop(jar.finish().unwrap());
            fs::rename(temporary, plugins.join("alpha.jar")).unwrap();
        };
        write_jar("1");
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let id = repo.create("Test").unwrap().id();
        let first = repo.add_root(&id, "game", &game).unwrap().roots()[0].id();
        let second = repo.add_root(&id, "proxy", &proxy).unwrap().roots()[1].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(id));
        action(&mut state, &repo, Action::SelectRoot(first));
        action(&mut state, &repo, Action::ActivatePanel(PanelId::Plugins));

        let mut io = ProjectIo::new(Ok(repo.clone()));
        let (wake, ready) = std::sync::mpsc::sync_channel(1);
        let context = IoHost {
            wake: Arc::new(move || {
                let _ = wake.try_send(());
            }),
            ..IoHost::headless()
        };
        let deadline = || Instant::now() + Duration::from_secs(5);
        let wait_for_wake = |until: Instant, message: &str| {
            let remaining = until.saturating_duration_since(Instant::now());
            // Even a pending/unrelated wake must not extend the scenario's
            // absolute deadline: recv_timeout(0) could still return a message.
            assert!(!remaining.is_zero(), "{message}");
            ready
                .recv_timeout(remaining)
                .unwrap_or_else(|_| panic!("{message}"));
        };
        let get_event = |io: &mut ProjectIo, state: &mut Presentation, until: Instant| {
            let scope = state.sync_build_watch();
            loop {
                if let Some(event) = io.poll_build_watch(&context, scope.clone()) {
                    assert!(event.available);
                    return event;
                }
                wait_for_wake(until, "нет события ОС");
            }
        };
        let apply = |io: &mut ProjectIo, state: &mut Presentation, until: Instant| {
            let event = get_event(io, state, until);
            let artifacts = event.artifacts;
            state.build_watch_event(event);
            let request = state.take_build_request().unwrap();
            assert_eq!(request.artifacts, artifacts);
            io.submit_build(&context, request);
            loop {
                if let Some((request, result)) = io.take_build_completed() {
                    state.complete_build(request, Ok(result.unwrap()));
                    return artifacts;
                }
                wait_for_wake(until, "нет снимка панели");
            }
        };
        // Native notifications may coalesce with unrelated conservative full
        // refresh hints. Verify the resulting model, not the first hint alone.
        let apply_until = |io: &mut ProjectIo,
                           state: &mut Presentation,
                           expected: &dyn Fn(&Presentation) -> bool| {
            let until = deadline();
            let mut artifacts = false;
            loop {
                artifacts |= apply(io, state, until);
                if expected(state) {
                    return artifacts;
                }
                assert!(
                    Instant::now() < until,
                    "панель не отразила изменение файловой системы"
                );
            }
        };
        let get_artifact_event = |io: &mut ProjectIo, state: &mut Presentation| {
            let until = deadline();
            loop {
                let event = get_event(io, state, until);
                if event.artifacts {
                    return event;
                }
                state.build_watch_event(event);
                assert!(Instant::now() < until, "нет события изменения JAR");
            }
        };
        let rows = |state: &Presentation| {
            state
                .model()
                .plugins
                .unwrap()
                .rows
                .into_iter()
                .filter_map(|entry| match entry {
                    PluginRow::Tree { row, version } => Some((row, version)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        assert!(apply(&mut io, &mut state, deadline())); // ready закрывает окно до установки watch
        fs::create_dir(plugins.join(".paper-remapped")).unwrap();
        fs::create_dir(plugins.join(".ordinary")).unwrap();
        // Seeing the ordinary directory proves this snapshot was refreshed
        // after both creations; absence on the previous tree proves nothing.
        apply_until(&mut io, &mut state, &|state| {
            rows(state)
                .iter()
                .any(|(row, _)| row.label.as_ref() == ".ordinary")
        });
        let refreshed = rows(&state);
        assert!(
            refreshed
                .iter()
                .any(|(row, _)| row.label.as_ref() == ".ordinary")
        );
        assert!(
            !refreshed
                .iter()
                .any(|(row, _)| row.label.as_ref() == ".paper-remapped")
        );
        let first_row = rows(&state).into_iter().next().unwrap();
        assert_eq!(first_row.1.as_deref(), Some("1"));
        action(&mut state, &repo, first_row.0.disclosure_action.unwrap());
        let child = rows(&state)
            .into_iter()
            .find(|(row, _)| row.label.as_ref() == "config.yml")
            .unwrap()
            .0;
        action(&mut state, &repo, child.activate_action);
        let TreeId::File(file) = child.id else {
            panic!("expected config file")
        };
        assert!(state.update_text(file, "value: unsaved\n".into(), Instant::now()));

        // Изменение реального дочернего имени без повторной инспекции JAR.
        fs::write(folder.join("new.yml"), "value: new\n").unwrap();
        apply_until(&mut io, &mut state, &|state| {
            rows(state)
                .iter()
                .any(|(row, _)| row.label.as_ref() == "new.yml")
        });
        assert!(
            rows(&state)
                .iter()
                .any(|(row, _)| row.label.as_ref() == "new.yml")
        );
        assert_eq!(rows(&state)[0].0.id, first_row.0.id);
        assert_eq!(state.model().focus, FocusTarget::Editor);

        write_jar("2");
        assert!(apply_until(&mut io, &mut state, &|state| rows(state)
            .first()
            .is_some_and(|(_, version)| version.as_deref() == Some("2"))));
        assert_eq!(rows(&state)[0].1.as_deref(), Some("2"));
        assert!(rows(&state).iter().any(|(row, _)| row.id == child.id));
        fs::remove_file(config).unwrap();
        // Observe removal from the refreshed, still expanded folder before
        // checking that its dirty document survives in the editor.
        apply_until(&mut io, &mut state, &|state| {
            let refreshed = rows(state);
            !refreshed
                .iter()
                .any(|(row, _)| row.id == child.id || row.label.as_ref() == "config.yml")
                && refreshed
                    .iter()
                    .any(|(row, _)| row.label.as_ref() == "new.yml")
        });
        assert!(
            !rows(&state)
                .iter()
                .any(|(row, _)| row.id == child.id || row.label.as_ref() == "config.yml")
        );
        assert!(
            state
                .model()
                .editor
                .tabs
                .iter()
                .any(|tab| tab.name.as_ref() == "config.yml")
        );
        assert_eq!(
            &*state.model().editor.document.unwrap().document.text,
            "value: unsaved\n"
        );
        assert_eq!(
            fs::read_to_string(game.join("root-only.yml")).unwrap(),
            "value: untouched\n"
        );

        // Обе панели получают один снимок выбранной сборки; смена
        // вида не перевооружает watcher, а scroll/expand сохраняются.
        let scope = state.sync_build_watch();
        action(&mut state, &repo, Action::ActivatePanel(PanelId::Project));
        assert_eq!(state.sync_build_watch(), scope);
        let top_rows = state.model().project.unwrap().rows;
        let world = top_rows
            .iter()
            .find(|row| row.label.as_ref() == "world")
            .unwrap();
        let folder_id = world.id;
        action(&mut state, &repo, world.disclosure_action.unwrap());
        let region = state
            .model()
            .project
            .unwrap()
            .rows
            .into_iter()
            .find(|row| row.label.as_ref() == "region")
            .unwrap();
        action(&mut state, &repo, region.disclosure_action.unwrap());
        assert_eq!(
            state.dispatch(Action::SetTreeScroll(first, 9, 125)),
            Effect::Changed
        );
        fs::write(game.join("world/region/added.yml"), "new").unwrap();
        apply_until(&mut io, &mut state, &|state| {
            state
                .model()
                .project
                .unwrap()
                .rows
                .iter()
                .any(|row| row.label.as_ref() == "added.yml")
        });
        let project = state.model().project.unwrap();
        assert_eq!(project.scroll, Some([9, 125]));
        assert!(
            project
                .rows
                .iter()
                .any(|row| row.label.as_ref() == "added.yml")
        );
        assert_eq!(
            project
                .rows
                .iter()
                .find(|row| row.label.as_ref() == "world")
                .unwrap()
                .id,
            folder_id
        );
        assert!(project.rows.iter().any(|row| row.id == region.id));

        // Обычное изменение содержимого без структурного изменения не
        // затрагивает дерево. Внутренний снимок метаданных live не читает
        // заново даже при перемещении обычной папки.
        fs::rename(
            game.join("world/region/added.yml"),
            game.join("world/region/renamed.yml"),
        )
        .unwrap();
        apply_until(&mut io, &mut state, &|state| {
            state
                .model()
                .project
                .unwrap()
                .rows
                .iter()
                .any(|row| row.label.as_ref() == "renamed.yml")
        });
        assert!(
            state
                .model()
                .project
                .unwrap()
                .rows
                .iter()
                .any(|row| row.label.as_ref() == "renamed.yml")
        );
        action(&mut state, &repo, Action::ActivatePanel(PanelId::Plugins));
        assert_eq!(state.sync_build_watch(), scope);
        assert_eq!(rows(&state)[0].0.id, first_row.0.id);

        // Новое событие, доставленное во время скана, не публикует промежуточный JAR.
        write_jar("intermediate");
        let event = get_artifact_event(&mut io, &mut state);
        state.build_watch_event(event);
        let in_flight = state.take_build_request().unwrap();
        let snapshot = repo.inspect_build(&in_flight.scope, true);
        state.build_watch_event(WatchEvent {
            scope: in_flight.scope.clone(),
            available: true,
            artifacts: false,
        });
        assert!(!state.complete_build(in_flight, snapshot));
        assert_eq!(rows(&state)[0].1.as_deref(), Some("2"));
        let next = state.take_build_request().unwrap();
        assert!(next.artifacts);
        assert!(state.complete_build(
            next,
            Ok(BuildSnapshot {
                tree: Some(Err(ProjectError::Io(std::io::ErrorKind::PermissionDenied))),
                artifacts: None,
            })
        ));
        assert_eq!(rows(&state)[0].1.as_deref(), Some("2"));

        // A -> B -> A даже внутри прежнего workspace: старый serial недействителен.
        write_jar("stale");
        let event = get_artifact_event(&mut io, &mut state);
        state.build_watch_event(event);
        let old = state.take_build_request().unwrap();
        let result = repo.inspect_build(&old.scope, old.artifacts);
        action(&mut state, &repo, Action::SelectRoot(second));
        assert!(apply_until(&mut io, &mut state, &|state| rows(state)
            .first()
            .is_some_and(|(row, _)| row.label.as_ref() == "Proxy")));
        assert_eq!(rows(&state)[0].0.label.as_ref(), "Proxy");
        action(&mut state, &repo, Action::SelectRoot(first));
        assert!(state.sync_build_watch().is_some());
        assert!(!state.complete_build(old, result));
        write_jar("3");
        assert!(apply_until(&mut io, &mut state, &|state| rows(state)
            .first()
            .is_some_and(|(_, version)| version.as_deref() == Some("3"))));
        assert_eq!(rows(&state)[0].1.as_deref(), Some("3"));

        action(&mut state, &repo, Action::HidePanel(PanelId::Plugins));
        let scope = state.sync_build_watch();
        assert!(scope.is_none());
        assert!(io.poll_build_watch(&context, scope).is_none());
        assert!(state.take_build_request().is_none());
    }

    #[cfg(any(target_os = "linux", windows))]
    fn editor_batch(
        state: &Presentation,
        commands: Vec<crate::presentation::EditorInput>,
    ) -> crate::presentation::EditorBatch {
        let doc = state.model().editor.document.expect("тестовый файл");
        crate::presentation::EditorBatch {
            id: doc.id,
            epoch: doc.epoch,
            generation: doc.generation,
            revision: doc
                .editor_buffer
                .expect("текстовый буфер загружен")
                .revision,
            commands,
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn configuration_form_preserves_bytes_undo_and_external_conflicts() {
        use crate::presentation::{
            ConfigurationChange, ConfigurationValue as V, EditorInput as E, PanelId,
        };
        let original = "\u{feff}# keep\r\nmax-players = 20\r\npvp=true\r\nmotd=untouched\r\n";
        let mut f = EditingFixture::for_file("server.properties", original);
        let path = f.root.join("server.properties");
        f.state
            .dispatch(Action::ActivatePanel(PanelId::Configuration));
        let effect = f.state.request_configuration();
        complete(&mut f.state, &f.repo, effect);
        let pane = f.state.model().configuration.unwrap();
        assert_eq!(pane.fields.len(), 2);
        let first = Action::SetConfiguration(ConfigurationChange::new(
            pane.fields[0].target.unwrap(),
            0,
            V::Integer(120),
        ));
        assert_eq!(f.state.dispatch(first), Effect::Changed);
        assert_eq!(f.state.dispatch(first), Effect::None);
        let pane = f.state.model().configuration.unwrap();
        assert_eq!(pane.fields[0].value, V::Integer(120));
        let second = Action::SetConfiguration(ConfigurationChange::new(
            pane.fields[1].target.unwrap(),
            6,
            V::Bool(false),
        ));
        assert_eq!(f.state.dispatch(second), Effect::Changed);
        assert_eq!(
            f.state.model().configuration.unwrap().fields[1].value,
            V::Bool(false)
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        let now = std::time::Instant::now();
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        let changed = original
            .replace("= 20", "= 120")
            .replace("pvp=true", "pvp=false");
        assert_eq!(fs::read_to_string(&path).unwrap(), changed);
        for _ in 0..2 {
            let undo = editor_batch(&f.state, vec![E::Undo]);
            assert!(f.state.apply_editor_batch(undo, now).text_changed);
        }
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        let pane = f.state.model().configuration.unwrap();
        let third = Action::SetConfiguration(ConfigurationChange::new(
            pane.fields[0].target.unwrap(),
            0,
            V::Integer(42),
        ));
        assert_eq!(f.state.dispatch(third), Effect::Changed);
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        let external = original.replace("= 20", "= 99");
        fs::write(&path, &external).unwrap();
        let commit = f.state.next_save(now, true).0.unwrap();
        assert_eq!(f.save(commit), Err(ProjectError::SaveConflict));
        assert_eq!(fs::read_to_string(&path).unwrap(), external);
        assert!(
            f.state
                .model()
                .configuration
                .unwrap()
                .fields
                .iter()
                .all(|row| !row.editable)
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn configuration_groups_aggregate_and_reject_stale_root_and_deleted_file() {
        use crate::presentation::{
            ConfigurationChange, ConfigurationFile as F, ConfigurationGroup as G,
            ConfigurationValue as V, PanelId,
        };
        let area = Sandbox::new();
        let game = area.0.join("game");
        let proxy = area.0.join("proxy");
        fs::create_dir_all(game.join("config")).unwrap();
        fs::create_dir_all(proxy.join("plugins/Other")).unwrap();
        fs::write(
            game.join("server.properties"),
            "max-players=20\nview-distance=8\n",
        )
        .unwrap();
        fs::write(
            game.join("config/paper-global.yml"),
            "misc:\n  max-joins-per-tick: 5\n",
        )
        .unwrap();
        fs::write(proxy.join("bukkit.yml"), "settings:\n  allow-end: true\n").unwrap();
        fs::write(
            proxy.join("plugins/Other/server.properties"),
            "max-players=10\n",
        )
        .unwrap();
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let id = repo.create("test").unwrap().id();
        let first = repo.add_root(&id, "Game", &game).unwrap().roots()[0].id();
        let second = repo.add_root(&id, "Proxy", &proxy).unwrap().roots()[1].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(id));
        action(&mut state, &repo, Action::SelectRoot(first));
        action(
            &mut state,
            &repo,
            Action::ActivatePanel(PanelId::Configuration),
        );
        let effect = state.request_configuration();
        complete(&mut state, &repo, effect);
        assert!(state.model().editor.tabs.is_empty());
        action(
            &mut state,
            &repo,
            Action::SelectConfigurationGroup(G::Players),
        );
        let pane = state.model().configuration.unwrap();
        assert_eq!(
            pane.fields.iter().map(|row| row.kind).collect::<Vec<_>>(),
            vec![F::ServerProperties, F::PaperGlobal]
        );
        let old = pane.fields[0].target.unwrap();
        // Content changed before first actual edit: closed projection must
        // reject old proof and never overwrite or activate the file.
        fs::write(
            game.join("server.properties"),
            "max-players=99\nview-distance=8\n",
        )
        .unwrap();
        action(
            &mut state,
            &repo,
            Action::SetConfiguration(ConfigurationChange::new(old, 0, V::Integer(120))),
        );
        assert!(state.model().editor.tabs.is_empty());
        assert_eq!(
            fs::read_to_string(game.join("server.properties")).unwrap(),
            "max-players=99\nview-distance=8\n"
        );
        let pane = state.model().configuration.unwrap();
        assert_eq!(pane.fields[0].value, V::Integer(99));
        let old = pane.fields[0].target.unwrap();
        action(&mut state, &repo, Action::SelectRoot(second));
        assert_eq!(
            state.dispatch(Action::SetConfiguration(ConfigurationChange::new(
                old,
                0,
                V::Integer(999)
            ))),
            Effect::None
        );
        let effect = state.request_configuration();
        complete(&mut state, &repo, effect);
        let pane = state.model().configuration.unwrap();
        assert_eq!(pane.fields.len(), 1);
        assert_eq!(pane.fields[0].kind, F::Bukkit);
        assert_eq!(pane.fields[0].value, V::Bool(true));
        let old = pane.fields[0].target.unwrap();
        let field = pane.fields[0].index;
        fs::remove_file(proxy.join("bukkit.yml")).unwrap();
        let (_, scope) = state.sync_build_watch().unwrap();
        state.build_watch_event(WatchEvent {
            scope,
            available: true,
            artifacts: false,
        });
        let request = state.take_build_request().unwrap();
        let snapshot = repo.inspect_build(&request.scope, request.artifacts);
        assert!(state.complete_build(request, snapshot));
        assert!(state.model().configuration.unwrap().fields.is_empty());
        assert_eq!(
            state.dispatch(Action::SetConfiguration(ConfigurationChange::new(
                old,
                field,
                V::Bool(false)
            ))),
            Effect::None
        );
        assert!(!proxy.join("bukkit.yml").exists());
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn configuration_secrets_mask_reveal_edit_and_restore_without_activating() {
        use crate::presentation::{
            ConfigurationGroup as G, ConfigurationSecretInput, ConfigurationValue as V, PanelId,
        };
        let area = Sandbox::new();
        let root = area.0.join("server");
        fs::create_dir_all(root.join("config")).unwrap();
        let path = root.join("server.properties");
        let original =
            "# test\r\nmax-players=20\r\nrcon.password=synthetic-old\r\nenable-rcon=true\r\n";
        fs::write(&path, original).unwrap();
        fs::write(
            root.join("config/paper-global.yml"),
            "proxies:\n  velocity:\n    enabled: true\n    secret: 'synthetic-yaml'\n",
        )
        .unwrap();
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let id = repo.create("test").unwrap().id();
        repo.add_root(&id, "Game", &root).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(id));
        action(
            &mut state,
            &repo,
            Action::ActivatePanel(PanelId::Configuration),
        );
        let effect = state.request_configuration();
        complete(&mut state, &repo, effect);
        action(
            &mut state,
            &repo,
            Action::SelectConfigurationGroup(G::Security),
        );
        let pane = state.model().configuration.unwrap();
        let secret = pane
            .fields
            .iter()
            .find(|row| {
                row.kind == crate::presentation::ConfigurationFile::ServerProperties
                    && row.value == V::SecretPresent
            })
            .unwrap();
        let target = secret.target.unwrap();
        let field = secret.index;
        assert!(secret.secret.is_none());
        assert!(state.model().editor.tabs.is_empty());
        action(
            &mut state,
            &repo,
            Action::ToggleConfigurationSecret(target, field),
        );
        let pane = state.model().configuration.unwrap();
        assert!(
            pane.fields
                .iter()
                .filter_map(|row| row.secret.as_ref()?.revealed.as_deref())
                .eq(["synthetic-old"])
        );
        assert!(state.model().editor.tabs.is_empty());
        action(
            &mut state,
            &repo,
            Action::SelectConfigurationGroup(G::Players),
        );
        action(
            &mut state,
            &repo,
            Action::SelectConfigurationGroup(G::Security),
        );
        assert!(
            state
                .model()
                .configuration
                .unwrap()
                .fields
                .iter()
                .all(|row| row.secret.is_none())
        );
        action(
            &mut state,
            &repo,
            Action::BeginConfigurationSecretEdit(target, field),
        );
        let effect = state.dispatch_configuration_secret(ConfigurationSecretInput::Commit {
            target,
            field,
            text: "synthetic-new".into(),
        });
        complete(&mut state, &repo, effect);
        assert!(state.model().editor.document.is_none());
        assert_eq!(state.model().editor.tabs.len(), 1);
        let now = std::time::Instant::now();
        let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
        for _ in 0..2 {
            let job = state.next_save(now, true).0.unwrap();
            let result = execute_save(Ok(repo.clone()), Ok(recovery.clone()), job);
            assert!(result.result.is_ok());
            assert!(state.finish_save(result));
        }
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            original.replace("synthetic-old", "synthetic-new")
        );
        let saved = state.session_snapshot(crate::domain::session::WindowState::default());
        let project_session = saved
            .projects
            .iter()
            .find(|project| project.project_id == id)
            .unwrap();
        assert!(project_session.active.is_none());
        assert_eq!(project_session.tabs.len(), 1);
        assert!(project_session.tabs[0].background);
        let mut restored = Presentation::new(Localization::russian());
        let effect = restored.load_session(saved);
        complete(&mut restored, &repo, effect);
        assert!(restored.model().editor.document.is_none());
        assert_eq!(restored.model().editor.tabs.len(), 1);
        action(&mut restored, &repo, Action::NextFile);
        assert!(restored.model().editor.document.is_none());
        action(&mut restored, &repo, Action::ShowSwitcher(true));
        assert!(restored.model().editor.document.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn windows_keeps_ordinary_v1_recovery_and_refuses_full_large_editing() {
        use crate::{localization::Key, presentation::LargePageAction};
        let f = EditingFixture::for_file("config.yml", "base");
        assert!(f.state.model().editor.document.unwrap().editable);
        let project = f.repo.open(&f.project_id).unwrap();
        let id = ProjectFileId::new(project.roots()[0].id(), "config.yml".into());
        assert_eq!(f.recovery.draft_lengths(&project, &id), Ok(None));
        f.recovery
            .record_draft(&project, &id, "base", "черновик", None)
            .unwrap();
        assert_eq!(
            f.recovery.draft_lengths(&project, &id),
            Ok(Some(("base".len(), "черновик".len())))
        );
        let oversized = "x".repeat(crate::domain::projects::MAX_FILE_BYTES as usize + 1);
        assert_eq!(
            f.recovery
                .check_full_edit_capacity(&project, &id, oversized.len(), oversized.len()),
            Err(ProjectError::SaveUnsupported)
        );
        assert_eq!(
            project.save_text(&id, "base", &oversized),
            Err(ProjectError::FileTooLarge)
        );
        assert_eq!(
            fs::read_to_string(f.root.join("config.yml")).unwrap(),
            "base"
        );
        assert_eq!(
            f.recovery
                .recover(&project, &id, Some("base"))
                .unwrap()
                .unwrap()
                .text,
            "черновик"
        );
        f.recovery
            .commit_draft(&project, &id, "base", "черновик")
            .unwrap();
        assert_eq!(
            fs::read_to_string(f.root.join("config.yml")).unwrap(),
            "черновик"
        );
        assert_eq!(f.recovery.draft_lengths(&project, &id), Ok(None));

        let mut f = EditingFixture::for_file("large.txt", &oversized);
        assert!(f.state.model().editor.large_text.unwrap().page.is_some());
        assert_eq!(
            f.state
                .dispatch(Action::PageLargeFile(f.file, LargePageAction::Full)),
            Effect::Changed,
        );
        assert!(f.state.large_dialog_model().is_none());
        let viewer = f.state.model().editor.large_text.unwrap();
        assert!(matches!(
            viewer.full_error,
            Some(Key::LargeTextFullUnavailable)
        ));
        assert!(viewer.page.is_some());
        assert_eq!(
            fs::read_to_string(f.root.join("large.txt")).unwrap(),
            oversized
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn large_window_navigation_is_passive_and_coalesces_latest_seek() {
        use crate::presentation::LargePageAction as P;
        let original = format!("{}\n", "x".repeat(1023)).repeat(2048);
        let mut f = EditingFixture::for_file("large.txt", &original);
        let model = f.state.model().editor.large_text.unwrap();
        let generation = model.stream_generation;
        let before = model.page.unwrap();
        let len = u16::try_from(before.text.len()).unwrap();
        let shift = Action::PageLargeFile(
            f.file,
            P::Shift {
                generation,
                window_start: before.offset,
                window_len: len,
                anchor: len - 8192,
                keep_start: len - 8192,
                keep_end: len,
                forward: true,
            },
        );
        let remember = |anchor| {
            Action::PageLargeFile(
                f.file,
                P::Remember {
                    generation,
                    window_start: before.offset,
                    window_len: len,
                    anchor,
                },
            )
        };
        // A wheel reversal during a passive read must not publish the
        // result around the now-stale anchor or move the actual viewport.
        assert_eq!(f.state.dispatch(remember(len - 8192)), Effect::None);
        assert_eq!(f.state.dispatch(shift), Effect::Changed);
        let reversing = f.state.take_large_read_request().unwrap();
        assert_eq!(f.state.dispatch(remember(0)), Effect::None);
        let result = read_large_window(Ok(f.repo.clone()), &reversing);
        assert!(f.state.complete_large_read(reversing, result));
        assert_eq!(
            f.state
                .model()
                .editor
                .large_text
                .unwrap()
                .page
                .unwrap()
                .offset,
            before.offset
        );
        assert_eq!(f.state.dispatch(remember(len - 8192)), Effect::None);
        assert_eq!(f.state.dispatch(shift), Effect::Changed);
        let pending = f.state.take_large_read_request().unwrap();
        // Another UI seek while the old read runs is replaceable intent,
        // not another project busy state or a second simultaneous worker.
        let seek = |byte| {
            Action::PageLargeFile(
                f.file,
                P::Seek {
                    generation,
                    byte,
                    passive: false,
                },
            )
        };
        assert_eq!(f.state.dispatch(seek(100_000)), Effect::Changed);
        assert_eq!(
            f.state.dispatch(seek(original.len() as u64)),
            Effect::Changed
        );
        // Production controller does not take this until the passively
        // outstanding receiver completes. Its predecessor cannot publish.
        let old = read_large_window(Ok(f.repo.clone()), &pending);
        assert!(!f.state.complete_large_read(pending, old));
        let newest = f.state.take_large_read_request().unwrap();
        assert_eq!(
            newest.position,
            crate::domain::projects::LargeWindowPosition::Seek(original.len() as u64)
        );
        let result = read_large_window(Ok(f.repo.clone()), &newest);
        assert!(f.state.complete_large_read(newest, result));
        let tail = f.state.model().editor.large_text.unwrap().page.unwrap();
        assert!(tail.seek && tail.anchor == tail.total && tail.end == tail.total);
        assert_eq!(&*tail.text, &original[tail.offset as usize..]);
        // A stale local viewport action from the old window is ignored,
        // and a valid backward shift preserves the precise visible slice.
        assert_eq!(f.state.dispatch(shift), Effect::None);
        let len = u16::try_from(tail.text.len()).unwrap();
        let anchor = 8192;
        assert_eq!(
            f.state.dispatch(Action::PageLargeFile(
                f.file,
                P::Remember {
                    generation,
                    window_start: tail.offset,
                    window_len: len,
                    anchor,
                }
            )),
            Effect::None
        );
        action(
            &mut f.state,
            &f.repo,
            Action::PageLargeFile(
                f.file,
                P::Shift {
                    generation,
                    window_start: tail.offset,
                    window_len: len,
                    anchor,
                    keep_start: 0,
                    keep_end: anchor + 1024,
                    forward: false,
                },
            ),
        );
        let back = f.state.model().editor.large_text.unwrap().page.unwrap();
        assert!(
            !back.seek
                && back.offset < tail.offset
                && back.end >= tail.offset + u64::from(anchor + 1024)
        );
        assert_eq!(
            &*back.text,
            &original[back.offset as usize..back.end as usize]
        );
        assert_eq!(
            std::fs::read_to_string(f.root.join("large.txt")).unwrap(),
            original
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn large_file_safe_view_full_consent_autosave_and_deferred_recovery() {
        use crate::presentation::{EditorInput as E, LargePageAction as P};
        // Ordinary LF text larger than the search/automatic editor limit.
        let original = format!("{}\n", "x".repeat(1023)).repeat(16_384);
        let mut f = EditingFixture::for_file("large.txt", &original);
        let path = f.root.join("large.txt");
        let page = f.state.model().editor.large_text.unwrap().page.unwrap();
        assert_eq!(page.offset, 0);
        assert!(page.end < page.total);
        assert!(f.state.model().editor.document.is_none());
        assert!(!f.state.model().editor.tabs[0].dirty);

        let generation = f
            .state
            .model()
            .editor
            .large_text
            .as_ref()
            .unwrap()
            .stream_generation;
        action(
            &mut f.state,
            &f.repo,
            Action::PageLargeFile(
                f.file,
                P::Seek {
                    generation,
                    byte: original.len() as u64,
                    passive: false,
                },
            ),
        );
        let end = f.state.model().editor.large_text.unwrap().page.unwrap();
        assert_eq!(end.end, original.len() as u64);
        action(
            &mut f.state,
            &f.repo,
            Action::PageLargeFile(f.file, P::Full),
        );
        let first = f.state.large_dialog_model().unwrap();
        assert!(first.full_limit.unwrap() >= original.len());
        action(&mut f.state, &f.repo, first.cancel);
        assert!(f.state.model().editor.large_text.is_some());
        assert!(f.state.model().editor.document.is_none());
        action(
            &mut f.state,
            &f.repo,
            Action::PageLargeFile(f.file, P::Full),
        );
        let confirm = f.state.large_dialog_model().unwrap();
        assert_eq!(f.state.dispatch(first.confirm), Effect::None);
        let Effect::Project(op) = f.state.dispatch(confirm.confirm) else {
            panic!("confirmed full")
        };
        let result = execute_fixture(
            Ok(f.repo.clone()),
            Ok(f.recovery.clone()),
            Ok(TrashRepository::home_only(
                f.repo.storage_path().to_path_buf(),
            )),
            op,
        );
        f.state.complete_project(result);
        assert!(f.state.model().editor.large_text.is_none());
        assert!(f.state.model().editor.document.unwrap().editable);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        let now = std::time::Instant::now();
        let input = editor_batch(&f.state, vec![E::Insert("ё".into())]);
        assert!(f.state.apply_editor_batch(input, now).text_changed);
        let updated = format!("ё{original}");
        let record = f.state.next_save(now, true).0.expect("large draft");
        assert_eq!(record.phase, SavePhase::Record);
        f.save(record).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        let restored = f.fresh();
        let id = restored.active_file().unwrap();
        assert!(restored.deferred_tab(id).is_some_and(|tab| tab.recovery
            && tab.state
                == crate::workspace::DeferredState::Failed(
                    crate::workspace::DeferredError::RecoveryLarge
                )));
        assert!(!restored.has_preview(id));
        assert!(restored.tab_has_pending_data(id));
        let commit = f.state.next_save(now, true).0.expect("large saved");
        assert_eq!(commit.phase, SavePhase::Commit);
        f.save(commit).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), updated);
        action(&mut f.state, &f.repo, Action::OpenEconomicFile(f.file));
        assert!(f.state.model().editor.large_text.is_some());
        assert!(f.state.model().editor.document.is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), updated);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn oversized_legacy_draft_never_becomes_an_ordinary_large_view() {
        let f = EditingFixture::for_file("large.txt", "base");
        let project = f.repo.open(&f.project_id).unwrap();
        let id = ProjectFileId::new(project.roots()[0].id(), "large.txt".into());
        f.recovery
            .record_draft(&project, &id, "base", "draft", None)
            .unwrap();
        let entry = fs::read_dir(f.recovery.storage_path())
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| entry.path().extension().is_some_and(|ext| ext == "draft"))
            .unwrap()
            .path();
        let mut stored: serde_json::Value =
            serde_json::from_slice(&fs::read(&entry).unwrap()).unwrap();
        stored["text"] = serde_json::Value::String(
            "x".repeat(crate::domain::projects::MAX_FILE_BYTES as usize + 1),
        );
        let corrupt = serde_json::to_vec(&stored).unwrap();
        fs::write(&entry, &corrupt).unwrap();
        fs::write(
            f.root.join("large.txt"),
            "z".repeat(crate::domain::projects::MAX_FILE_BYTES as usize + 1),
        )
        .unwrap();
        assert!(classify_file(&project, Ok(&f.recovery), &id, false).is_err());
        assert_eq!(fs::read(entry).unwrap(), corrupt);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn oversized_approval_cannot_authorize_replaced_file() {
        use crate::domain::projects::LARGE_TEXT_CONFIRM_BYTES;
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        let path = root.join("huge.txt");
        fs::File::create(&path)
            .unwrap()
            .set_len(LARGE_TEXT_CONFIRM_BYTES + 1)
            .unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        repo.add_root(&project_id, "root", &root).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        let TreeId::File(id) = state.model().project.unwrap().rows[0].id else {
            panic!("file")
        };
        action(&mut state, &repo, Action::OpenFile(id));
        let modal = state.large_dialog_model().expect("actual size consent");
        assert_eq!(modal.size, LARGE_TEXT_CONFIRM_BYTES + 1);
        assert!(state.model().editor.large_text.unwrap().page.is_none());
        action(&mut state, &repo, modal.cancel);
        assert!(state.model().editor.tabs.is_empty());
        action(&mut state, &repo, Action::OpenFile(id));
        let modal = state.large_dialog_model().unwrap();
        fs::write(&path, "replaced").unwrap();
        action(&mut state, &repo, modal.confirm);
        let large = state.model().editor.large_text.unwrap();
        assert!(large.page.is_none());
        assert!(matches!(
            large.error,
            Some(crate::localization::Key::LargeTextChanged)
        ));
        assert!(state.model().editor.document.is_none());
        assert_eq!(fs::read_to_string(path).unwrap(), "replaced");
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn editor_shared_command_and_undo_preserve_exact_bom_crlf_on_disk() {
        use crate::domain::editor_engine::Selection;
        use crate::presentation::{EditorInput as E, EditorOperation as Op};
        let original = "\u{feff}title: ё🚀\r\nsecond: x\r\nlast: 42\r\n";
        let target = "\u{feff}  title: ё🚀\r\n  second: x\r\nlast: 42\r\n";
        let mut f = EditingFixture::for_file("config.yml", original);
        let now = std::time::Instant::now();
        let initial = Selection {
            anchor: "title: ё🚀\nsecond: x\n".len(),
            head: 0,
        };
        let input = editor_batch(
            &f.state,
            vec![
                E::SetSelection {
                    anchor: initial.anchor,
                    head: initial.head,
                },
                E::Operation(Op::Indent),
                E::PublishSelection,
            ],
        );
        let feedback = f.state.apply_editor_batch(input, now);
        assert!(feedback.changed && feedback.error.is_none());
        assert_eq!(
            feedback.primary.as_deref(),
            Some("  title: ё🚀\n  second: x\n")
        );
        assert_eq!(
            fs::read_to_string(f.root.join("config.yml")).unwrap(),
            original
        );
        let selection = f
            .state
            .model()
            .editor
            .document
            .unwrap()
            .editor_buffer
            .unwrap()
            .primary;
        assert_eq!(
            selection,
            Selection {
                anchor: initial.anchor + 4,
                head: 0
            }
        );
        let record = f.state.next_save(now, true).0.unwrap();
        assert_eq!(record.phase, SavePhase::Record);
        f.save(record).unwrap();
        let commit = f.state.next_save(now, true).0.unwrap();
        assert_eq!(commit.phase, SavePhase::Commit);
        f.save(commit).unwrap();
        assert_eq!(
            fs::read_to_string(f.root.join("config.yml")).unwrap(),
            target
        );

        let input = editor_batch(&f.state, vec![E::Undo]);
        assert!(f.state.apply_editor_batch(input, now).changed);
        let selection = f
            .state
            .model()
            .editor
            .document
            .unwrap()
            .editor_buffer
            .unwrap()
            .primary;
        assert_eq!(selection, initial);
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert_eq!(
            fs::read_to_string(f.root.join("config.yml")).unwrap(),
            original
        );
        assert!(!f.state.edit_pending(&[f.file]));
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn editor_text_drop_and_single_undo_preserve_disk_bom_crlf() {
        use crate::domain::editor_engine::Selection;
        use crate::presentation::EditorInput as E;
        let original = "\u{feff}title: ё🚀\r\nsecond: x\r\nlast: 42\r\n";
        let moved = "\u{feff}second: x\r\nlast: 42\r\ntitle: ё🚀\r\n";
        let mut f = EditingFixture::for_file("config.yml", original);
        let now = std::time::Instant::now();
        let file = f.root.join("config.yml");
        let primary = Selection {
            anchor: 0,
            head: "title: ё🚀\n".len(),
        };
        let input = editor_batch(
            &f.state,
            vec![E::SetSelection {
                anchor: primary.anchor,
                head: primary.head,
            }],
        );
        assert!(f.state.apply_editor_batch(input, now).changed);
        let input = editor_batch(
            &f.state,
            vec![E::DropSelection {
                source: primary,
                target: "title: ё🚀\nsecond: x\nlast: 42\n".len(),
                copy: false,
            }],
        );
        let feedback = f.state.apply_editor_batch(input, now);
        assert!(feedback.text_changed && feedback.error.is_none());
        assert_eq!(fs::read(&file).unwrap(), original.as_bytes());
        for (command, bytes) in [(None, moved), (Some(E::Undo), original)] {
            if let Some(command) = command {
                let input = editor_batch(&f.state, vec![command]);
                assert!(f.state.apply_editor_batch(input, now).text_changed);
            }
            for phase in [SavePhase::Record, SavePhase::Commit] {
                let job = f.state.next_save(now, true).0.unwrap();
                assert_eq!(job.phase, phase);
                f.save(job).unwrap();
            }
            assert_eq!(fs::read(&file).unwrap(), bytes.as_bytes());
            assert!(!f.state.edit_pending(&[f.file]));
        }
        let doc = f.state.model().editor.document.unwrap();
        assert_eq!(doc.editor_buffer.unwrap().primary, primary);
        let input = editor_batch(&f.state, vec![E::Undo]);
        assert!(!f.state.apply_editor_batch(input, now).changed);
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn editor_preserves_order_bom_crlf_and_late_record() {
        use crate::presentation::{EditorInput as E, EditorMove};
        let original = "\u{feff}value: old\r\nlater: 42\r\n";
        let mut f = EditingFixture::for_file("config.yml", original);
        assert!(
            f.state
                .model()
                .editor
                .document
                .unwrap()
                .editor_buffer
                .is_some()
        );
        let now = std::time::Instant::now();
        let stale = editor_batch(&f.state, vec![E::SelectAll, E::Insert("stale".into())]);
        let input = editor_batch(
            &f.state,
            vec![
                E::Move {
                    direction: EditorMove::DocumentStart,
                    extend: false,
                },
                E::MoveVertical {
                    rows: 1,
                    page_scroll: false,
                    extend: true,
                    exact: None,
                },
                E::Insert("значение: ё🚀\r\n".into()),
                E::Backspace,
                E::Insert("\n".into()),
            ],
        );
        assert!(f.state.apply_editor_batch(input, now).changed);
        assert!(!f.state.apply_editor_batch(stale, now).changed);
        let first = f.state.next_save(now, true).0.expect("запись черновика");
        assert_eq!(first.phase, SavePhase::Record);
        let target = f.root.join("config.yml");
        assert_eq!(fs::read_to_string(&target).unwrap(), original);
        let input = editor_batch(
            &f.state,
            vec![
                E::Move {
                    direction: EditorMove::DocumentStart,
                    extend: false,
                },
                E::MoveVertical {
                    rows: 1,
                    page_scroll: false,
                    extend: true,
                    exact: None,
                },
                E::Insert("значение: более новое\n".into()),
                E::Undo,
                E::Redo,
            ],
        );
        assert!(f.state.apply_editor_batch(input, now).changed);
        f.save(first).unwrap();
        {
            // Полностью заменённая строка не обязана иметь временные
            // цвета, но реальный числовой токен нетронутой строки должен
            // пережить обе правки и устаревший результат анализа.
            let document = f.state.model().editor.document.unwrap().document;
            assert!(document.analysis().is_none());
            let number = document.text.find("42").unwrap();
            assert_eq!(
                document
                    .highlight_analysis()
                    .and_then(|analysis| analysis.number_at(number)),
                Some(number..number + 2)
            );
        }
        assert_eq!(fs::read_to_string(&target).unwrap(), original);
        let record = f.state.next_save(now, true).0.expect("новый черновик");
        assert_eq!(record.phase, SavePhase::Record);
        assert_eq!(
            record.previous.as_deref(),
            Some("\u{feff}значение: ё🚀\r\nlater: 42\r\n")
        );
        f.save(record).unwrap();
        assert!(
            f.state
                .model()
                .editor
                .document
                .unwrap()
                .document
                .analysis()
                .is_some()
        );
        let commit = f
            .state
            .next_save(now, true)
            .0
            .expect("подтверждённый новый черновик");
        assert_eq!(commit.phase, SavePhase::Commit);
        f.save(commit).unwrap();
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "\u{feff}значение: более новое\r\nlater: 42\r\n"
        );
        assert!(!f.state.edit_pending(&[f.file]));
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn editor_blocks_invalid_input_and_preserves_external_changes() {
        use crate::presentation::EditorInput as E;
        let mut f = EditingFixture::config();
        let now = std::time::Instant::now();
        let target = f.root.join("config.yml");
        let input = editor_batch(
            &f.state,
            vec![E::Insert(
                "x".repeat(crate::workspace::MAX_EDITOR_LINE_COLUMNS + 1),
            )],
        );
        let failure = f.state.apply_editor_batch(input, now);
        assert_eq!(
            failure.error,
            Some(crate::domain::editor_engine::EditError::BudgetRejected)
        );
        assert!(!failure.changed);
        let input = editor_batch(&f.state, vec![E::Undo]);
        assert!(!f.state.apply_editor_batch(input, now).changed);
        assert!(!f.state.edit_pending(&[f.file]));
        let input = editor_batch(
            &f.state,
            vec![
                E::Insert("x".into()),
                E::SetCaret {
                    byte: 0,
                    extend: false,
                },
                E::Insert("ignored".into()),
            ],
        );
        let mixed = f.state.apply_editor_batch(input, now);
        assert!(mixed.changed);
        assert_eq!(
            mixed.error,
            Some(crate::domain::editor_engine::EditError::StaleRevision)
        );
        assert_eq!(
            f.state
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "xvalue: old\n"
        );
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        fs::write(&target, "внешняя правка\r\n").unwrap();
        let commit = f.state.next_save(now, true).0.unwrap();
        assert_eq!(f.save(commit), Err(ProjectError::SaveConflict));
        assert_eq!(f.state.edit_blockers(&[f.file]), (true, true));
        assert_eq!(fs::read_to_string(&target).unwrap(), "внешняя правка\r\n");
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn editor_large_raw_input_is_rejected_before_normalization_or_history() {
        use crate::domain::editor_engine::EditError;
        use crate::presentation::EditorInput as E;
        let mut f = EditingFixture::config();
        let now = std::time::Instant::now();
        let size = crate::domain::projects::MAX_FILE_BYTES as usize;
        let input = editor_batch(&f.state, vec![E::SelectAll]);
        assert!(f.state.apply_editor_batch(input, now).changed);
        let (revision, primary) = {
            let document = f
                .state
                .model()
                .editor
                .document
                .unwrap()
                .editor_buffer
                .unwrap();
            (document.revision, document.primary)
        };

        // Сырые байты больше двукратного предела, затем другой случай:
        // размер сырого ввода допустим, но одиночные CR не уменьшают объём.
        for value in ["\r\n".repeat(size + 1), "\r".repeat(size + 1)] {
            let input = editor_batch(&f.state, vec![E::Insert(value), E::Delete]);
            let result = f.state.apply_editor_batch(input, now);
            assert_eq!(result.error, Some(EditError::FileTooLarge));
            assert!(!result.changed);
            assert!(result.clipboard.is_none());
            let document = f.state.model().editor.document.unwrap();
            assert_eq!(document.document.text.as_ref(), "value: old\n");
            let view = document.editor_buffer.unwrap();
            assert_eq!(view.revision, revision);
            assert_eq!(view.primary, primary);
            assert!(f.state.next_save(now, true).0.is_none());
            assert!(!f.state.edit_pending(&[f.file]));
        }

        let undo = editor_batch(&f.state, vec![E::Undo]);
        assert!(!f.state.apply_editor_batch(undo, now).changed);
        let input = editor_batch(
            &f.state,
            vec![E::Insert("ключ: ё\r\n\rследующее: да\r\n".into())],
        );
        assert!(f.state.apply_editor_batch(input, now).changed);
        assert_eq!(
            f.state
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "ключ: ё\n\nследующее: да\n"
        );
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert_eq!(
            fs::read_to_string(f.root.join("config.yml")).unwrap(),
            "\u{feff}ключ: ё\r\n\r\nследующее: да\r\n"
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn editor_find_replace_autosaves_bom_crlf_and_undo_restores_exact_disk_bytes() {
        use crate::presentation::EditorInput as E;
        let mut f = EditingFixture::config();
        let now = std::time::Instant::now();
        let target = f.root.join("config.yml");
        let original = "\u{feff}value: old\r\n";
        assert_eq!(fs::read_to_string(&target).unwrap(), original);
        let range = "value: ".len().."value: old".len();
        let jump = editor_batch(
            &f.state,
            vec![E::FindJump {
                range: range.clone(),
                select: true,
            }],
        );
        let feedback = f.state.apply_editor_batch(jump, now);
        assert!(feedback.reveal_caret && !feedback.text_changed);
        assert!(f.state.next_save(now, true).0.is_none());

        let replace = editor_batch(
            &f.state,
            vec![E::ReplaceRange {
                range,
                text: "ёж🚀\nsecond: ok".into(),
            }],
        );
        let feedback = f.state.apply_editor_batch(replace, now);
        assert!(feedback.text_changed && feedback.error.is_none());
        let record = f.state.next_save(now, true).0.unwrap();
        assert_eq!(record.phase, SavePhase::Record);
        assert_eq!(fs::read_to_string(&target).unwrap(), original);
        f.save(record).unwrap();
        let commit = f.state.next_save(now, true).0.unwrap();
        assert_eq!(commit.phase, SavePhase::Commit);
        f.save(commit).unwrap();
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "\u{feff}value: ёж🚀\r\nsecond: ok\r\n"
        );

        let undo = editor_batch(&f.state, vec![E::Undo]);
        assert!(f.state.apply_editor_batch(undo, now).text_changed);
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), original);
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn indent_guides_survive_edit_and_exact_analysis_without_stale_semantics() {
        use crate::presentation::EditorInput as E;
        let source = "root:\n  child:\n    value: 1\n    other: 2\n  sibling:\n    last: 3";
        let mut f = EditingFixture::for_file("config.yml", source);
        let now = std::time::Instant::now();
        let geometry = |state: &Presentation| {
            let doc = state.model().editor.document.unwrap().document;
            let index = doc.indent_guides().unwrap();
            (0..doc.line_count())
                .map(|row| index.at(row).map(|g| g.column).collect::<Vec<_>>())
                .collect::<Vec<_>>()
        };
        let expected = geometry(&f.state);
        let at = source.find("value: 1").unwrap() + "value: 1".len();
        let input = editor_batch(
            &f.state,
            vec![
                E::SetCaret {
                    byte: at,
                    extend: false,
                },
                E::Insert("2".into()),
            ],
        );
        assert!(f.state.apply_editor_batch(input, now).text_changed);
        let doc = f.state.model().editor.document.unwrap().document;
        assert!(doc.analysis().is_none());
        assert_eq!(geometry(&f.state), expected);
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        assert!(
            f.state
                .model()
                .editor
                .document
                .unwrap()
                .document
                .analysis()
                .is_some()
        );
        assert_eq!(geometry(&f.state), expected);
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();

        // Незакрытая кавычка влияет на последующие строки. Сохраняются
        // только прежние подтверждённые отступы до границы, и в кадре
        // exact диагностики эти отступы не исчезают.
        let current = f.state.model().editor.document.unwrap().document;
        let start = current.text.find("other: 2").unwrap() + "other: ".len();
        let input = editor_batch(
            &f.state,
            vec![E::ReplaceRange {
                range: start..start + 1,
                text: "\"".into(),
            }],
        );
        assert!(f.state.apply_editor_batch(input, now).text_changed);
        let partial = geometry(&f.state);
        assert_eq!(partial[2], vec![2]);
        assert_eq!(partial[3], vec![2]);
        assert!(partial[5].is_empty());
        f.save(f.state.next_save(now, true).0.unwrap()).unwrap();
        let exact = f.state.model().editor.document.unwrap().document;
        assert!(exact.first_error().is_some() && exact.analysis().is_some());
        assert_eq!(geometry(&f.state), partial);
        f.save(f.state.next_save(now, true).0.unwrap()).unwrap();

        let input = editor_batch(
            &f.state,
            vec![E::ReplaceRange {
                range: start..start + 1,
                text: "2".into(),
            }],
        );
        assert!(f.state.apply_editor_batch(input, now).text_changed);
        f.save(f.state.next_save(now, true).0.unwrap()).unwrap();
        assert_eq!(geometry(&f.state), expected);
        f.save(f.state.next_save(now, true).0.unwrap()).unwrap();

        // Авторитетно пустая структура удаляет прежние линии.
        let input = editor_batch(
            &f.state,
            vec![E::ReplaceRange {
                range: 0..source.len() + 1,
                text: "flat: true".into(),
            }],
        );
        assert!(f.state.apply_editor_batch(input, now).text_changed);
        f.save(f.state.next_save(now, true).0.unwrap()).unwrap();
        assert!(
            f.state
                .model()
                .editor
                .document
                .unwrap()
                .document
                .indent_guides()
                .is_none()
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn editor_reopen_rejects_late_save_result_from_old_generation() {
        use crate::presentation::EditorInput as E;
        let mut f = EditingFixture::config();
        let now = std::time::Instant::now();
        let input = editor_batch(&f.state, vec![E::Insert("one".into())]);
        assert!(f.state.apply_editor_batch(input, now).changed);
        let record = f.state.next_save(now, true).0.unwrap();
        let delayed = SaveResult {
            encoded: record.encoded(),
            analysis: Some(record.analyze()),
            job: record.clone(),
            result: Ok(()),
        };
        f.save(record).unwrap();
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        action(&mut f.state, &f.repo, Action::CloseFile(f.file));
        action(&mut f.state, &f.repo, Action::OpenFile(f.file));
        let input = editor_batch(&f.state, vec![E::Insert("two".into())]);
        assert!(f.state.apply_editor_batch(input, now).changed);
        assert!(!f.state.finish_save(delayed));
        let record = f.state.next_save(now, true).0.unwrap();
        assert_eq!(record.phase, SavePhase::Record);
        assert!(record.previous.is_none());
        assert_eq!(
            record.encoded().as_deref(),
            Some("\u{feff}twoonevalue: old\r\n")
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn autosave_draft_precedes_overwrite_and_stale_ack_does_not_clear_newer_edit() {
        let mut f = EditingFixture::config();
        let now = std::time::Instant::now();
        let target = f.root.join("config.yml");
        assert!(
            f.state
                .update_text(f.file, "значение: первый\n".into(), now)
        );
        let record = f.state.next_save(now, false).0.unwrap();
        assert_eq!(record.phase, SavePhase::Record);
        // API never autosaves until the worker has persisted the draft.
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "\u{feff}value: old\r\n"
        );
        assert!(
            f.state
                .update_text(f.file, "значение: второй 🚀\n".into(), now)
        );
        f.save(record).unwrap();
        let record = f.state.next_save(now, false).0.unwrap();
        assert_eq!(record.phase, SavePhase::Record);
        assert!(record.previous.is_some());
        f.save(record).unwrap();
        assert!(f.state.next_save(now, false).0.is_none());
        let commit = f.state.next_save(now, true).0.unwrap();
        assert_eq!(commit.phase, SavePhase::Commit);
        assert!(
            f.state
                .update_text(f.file, "значение: третий\n".into(), now)
        );
        f.save(commit).unwrap();
        assert!(f.state.edit_pending(&[f.file]));
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "\u{feff}значение: второй 🚀\r\n"
        );
        let record = f.state.next_save(now, true).0.unwrap();
        assert_eq!(&*record.baseline, "\u{feff}значение: второй 🚀\r\n");
        assert!(record.previous.is_none());
        f.save(record).unwrap();
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert!(!f.state.edit_pending(&[f.file]));
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "\u{feff}значение: третий\r\n"
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn autosave_recovers_unlisted_drafts_and_conflict_is_copyable_not_written() {
        use crate::workspace::EditStatus;
        let target_name = "notes.custom";
        let mut f = EditingFixture::for_file(target_name, "\u{feff}value: old\r\n");
        let now = std::time::Instant::now();
        let target = f.root.join(target_name);
        assert!(f.state.update_text(f.file, "value: draft\n".into(), now));
        let draft_job = f.state.next_save(now, false).0.unwrap();
        f.save(draft_job).unwrap();
        let restored = f.fresh();
        let tab = restored.active_file().unwrap();
        assert_eq!(&*restored.document(tab).unwrap().text, "value: draft\n");
        assert_eq!(restored.edit_status(tab), EditStatus::Recovered);
        fs::write(&target, "value: external\n").unwrap();
        let commit = f.state.next_save(now, true).0.unwrap();
        assert_eq!(f.save(commit), Err(ProjectError::SaveConflict));
        assert_eq!(f.state.edit_blockers(&[f.file]), (true, true));
        let recovered = f.fresh();
        let tab = recovered.active_file().unwrap();
        assert!(!recovered.can_edit(tab));
        assert_eq!(&*recovered.document(tab).unwrap().text, "value: draft\n");
        assert_eq!(fs::read_to_string(&target).unwrap(), "value: external\n");
        fs::remove_file(&target).unwrap();
        let deleted = f.fresh();
        let tab = deleted.active_file().unwrap();
        assert_eq!(&*deleted.document(tab).unwrap().text, "value: draft\n");
        assert!(!deleted.can_edit(tab));
        assert!(!deleted.file_ids().contains(&tab));
        assert!(deleted.document(tab).unwrap().analysis().is_none());
        assert!(!target.exists());
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn bounded_mixed_recovery_uses_raw_journal_not_an_editable_encoding() {
        let name = "mixed.custom";
        let baseline = "\u{feff}old\r\nnext\nbare\rline";
        let draft = "\u{feff}новый\r\nnext 🚀\nbare\rline";
        let f = EditingFixture::for_file(name, baseline);
        f.repo
            .with_project(&f.project_id, |project| {
                let source = ProjectFileId::new(project.roots()[0].id(), name.into());
                f.recovery
                    .record_draft(project, &source, baseline, draft, None)
            })
            .unwrap();
        let mut restored = f.fresh();
        let tab = restored.active_file().unwrap();
        assert_eq!(&*restored.document(tab).unwrap().text, draft);
        assert!(restored.editor_buffer_view(tab).is_some());
        assert!(!restored.can_edit(tab));
        assert!(restored.edit_dirty(tab));
        let target = f.root.join(name);
        assert_eq!(fs::read(&target).unwrap(), baseline.as_bytes());
        let job = restored
            .next_save(std::time::Instant::now(), true)
            .0
            .expect("raw recovery still pending");
        assert_eq!(job.phase, SavePhase::Commit);
        let result = execute_save(Ok(f.repo.clone()), Ok(f.recovery.clone()), job);
        assert_eq!(result.result, Ok(()));
        assert!(restored.finish_save(result));
        assert_eq!(fs::read(&target).unwrap(), draft.as_bytes());
        assert!(!restored.edit_dirty(tab));
        assert!(!restored.can_edit(tab));
        assert!(
            restored
                .next_save(std::time::Instant::now(), true)
                .0
                .is_none()
        );
        f.repo
            .with_project(&f.project_id, |project| {
                assert!(f.recovery.list(project)?.is_empty());
                Ok(())
            })
            .unwrap();
    }

    fn assert_build_files(root: &std::path::Path, files: &[&str]) {
        let names = |path: &std::path::Path| {
            let mut names: Vec<_> = fs::read_dir(path)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort_unstable();
            names
        };
        let mut expected = files.to_vec();
        if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            expected.push(".msstudio");
            assert_eq!(
                names(&root.join(".msstudio")),
                ["artifacts.json", "artifacts.lock"]
            );
        }
        expected.sort_unstable();
        assert_eq!(names(root), expected);
    }

    #[test]
    fn yaml_preview_cache_is_bound_to_the_loaded_text_and_restores_fresh_analysis() {
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        let good = "ключ: \"Привет 🚀\"\r\ncount: 2 # текст\r\n";
        let broken = "list: [1,\n";
        fs::write(root.join("good.YML"), good).unwrap();
        fs::write(root.join("broken.yaml"), broken).unwrap();
        fs::write(root.join("server.properties"), "port=25565\n").unwrap();
        fs::write(root.join("server.json5"), "{example: true,}\n").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        repo.add_root(&project_id, "root", &root).unwrap();

        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        let file = |name| {
            state
                .model()
                .project
                .unwrap()
                .rows
                .iter()
                .find_map(|row| match row.id {
                    TreeId::File(id) if row.label.as_ref() == name => Some(id),
                    _ => None,
                })
                .unwrap()
        };
        let (good_id, broken_id, properties_id, json_id) = (
            file("good.YML"),
            file("broken.yaml"),
            file("server.properties"),
            file("server.json5"),
        );

        action(&mut state, &repo, Action::OpenFile(good_id));
        let doc = state.model().editor.document.unwrap().document;
        assert_eq!(&*doc.text, good.replace("\r\n", "\n"));
        let analysis = doc.analysis().unwrap();
        let SyntaxAnalysis::Yaml(yaml) = analysis else {
            panic!("YAML expected")
        };
        assert!(!yaml.highlights.is_empty());
        assert!(yaml.diagnostics.is_empty());
        assert!(doc.bytes() > PreviewText::new(good.into()).bytes());
        assert_eq!(doc.line(0), "ключ: \"Привет 🚀\"");
        assert_eq!(doc.line_column(good.find('🚀').unwrap()), (1, 15));
        assert_eq!(doc.line_column(doc.text.find("count").unwrap()), (2, 1));
        assert_eq!(state.model().editor.syntax().unwrap().errors, 0);

        action(&mut state, &repo, Action::OpenFile(broken_id));
        let invalid = state.model().editor.document.unwrap().document;
        assert!(
            invalid
                .analysis()
                .unwrap()
                .diagnostics()
                .any(|d| d.kind == SyntaxDiagnosticKind::Syntax)
        );
        assert_eq!(state.model().editor.syntax().unwrap().errors, 1);
        action(&mut state, &repo, Action::OpenFile(properties_id));
        let status = state.model().editor.syntax().unwrap();
        assert_eq!(status.format, SyntaxFormat::Properties);
        assert_eq!(status.errors, 0);
        action(&mut state, &repo, Action::OpenFile(json_id));
        assert!(state.model().editor.syntax().is_none());
        assert!(
            state
                .model()
                .editor
                .document
                .unwrap()
                .document
                .analysis()
                .is_none()
        );

        // Выбор существующей вкладки не запускает парсер и сохраняет тот же Arc.
        action(&mut state, &repo, Action::OpenFile(good_id));
        let selected = state.model().editor.document.unwrap().document;
        assert!(std::ptr::eq(analysis, selected.analysis().unwrap()));

        let snapshot = state.session_snapshot(Default::default());
        fs::write(root.join("good.YML"), broken).unwrap();
        let mut restored = Presentation::new(Localization::russian());
        let effect = restored.load_session(snapshot);
        complete(&mut restored, &repo, effect);
        let active = restored.model().editor.document.unwrap().document;
        assert_eq!(&*active.text, broken);
        assert!(
            active
                .analysis()
                .unwrap()
                .diagnostics()
                .any(|d| d.kind == SyntaxDiagnosticKind::Syntax)
        );
        assert!(!std::ptr::eq(analysis, active.analysis().unwrap()));
        assert_eq!(restored.model().editor.syntax().unwrap().errors, 1);
        assert_eq!(fs::read_to_string(root.join("good.YML")).unwrap(), broken);
        assert_eq!(
            fs::read_to_string(root.join("broken.yaml")).unwrap(),
            broken
        );
        assert_build_files(
            &root,
            &[
                "good.YML",
                "broken.yaml",
                "server.properties",
                "server.json5",
            ],
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn toml_analysis_follows_the_latest_edit_and_keeps_autosave_independent() {
        let initial = "name = \"Игрок🚀\"\ncount = 1\n";
        let target_name = "server.TOML";
        let mut f = EditingFixture::for_file(target_name, initial);
        let target = f.root.join(target_name);
        let now = std::time::Instant::now();
        let document = f.state.model().editor.document.unwrap().document;
        let Some(SyntaxAnalysis::Toml(toml)) = document.analysis() else {
            panic!("TOML expected");
        };
        assert!(!toml.highlights.is_empty());
        assert!(toml.diagnostics.is_empty());
        assert!(document.bytes() > PreviewText::new(initial.into()).bytes());
        let status = f.state.model().editor.syntax().unwrap();
        assert_eq!(status.format, SyntaxFormat::Toml);
        assert_eq!(status.errors, 0);

        let invalid = "name = \"Игрок🚀\"\ncount = [1,\n";
        assert!(f.state.update_text(f.file, invalid.into(), now));
        let stale = f.state.next_save(now, false).0.unwrap();
        assert_eq!(stale.phase, SavePhase::Record);
        // Более новая версия не должна получить красную диагностику старой.
        let valid = "name = \"Игрок🚀\"\ncount = 2\n";
        assert!(f.state.update_text(f.file, valid.into(), now));
        f.save(stale).unwrap();
        let current = f.state.model();
        let preview = &current.editor.document.as_ref().unwrap().document;
        assert_eq!(&*preview.text, valid);
        assert!(preview.analysis().is_none());
        assert!(
            current
                .editor
                .syntax()
                .is_some_and(|syntax| syntax.pending && syntax.errors == 0)
        );

        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        assert_eq!(f.state.model().editor.syntax().unwrap().errors, 0);
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), valid);

        // Даже синтаксически неверный текст остаётся пользовательским файлом:
        // проверка информирует, но не запрещает запись.
        let duplicate = "name = \"Игрок🚀\"\nname = \"Повтор\"\n";
        assert!(f.state.update_text(f.file, duplicate.into(), now));
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        let status = f.state.model().editor.syntax().unwrap();
        assert_eq!(status.errors, 1);
        let error = status.first_error.unwrap();
        assert_eq!(error.kind, SyntaxDiagnosticKind::DuplicateKey);
        assert_eq!(error.line, 2);
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), duplicate);

        let mut restored = Presentation::new(Localization::russian());
        let effect = restored.load_session(f.state.session_snapshot(Default::default()));
        complete(&mut restored, &f.repo, effect);
        let doc = restored.model().editor.document.unwrap().document;
        assert_eq!(&*doc.text, duplicate);
        assert_eq!(doc.analysis().unwrap().format(), SyntaxFormat::Toml);
        assert_eq!(
            doc.first_error().unwrap().kind,
            SyntaxDiagnosticKind::DuplicateKey
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn properties_analysis_is_revision_bound_and_never_rewrites_java_values() {
        let initial = "name=Привет🚀\nname=\\q\n";
        let target_name = "server.PROPERTIES";
        let mut f = EditingFixture::for_file(target_name, initial);
        let target = f.root.join(target_name);
        let now = std::time::Instant::now();
        let document = f.state.model().editor.document.unwrap().document;
        let Some(SyntaxAnalysis::Properties(properties)) = document.analysis() else {
            panic!("Properties expected");
        };
        assert!(!properties.highlights.is_empty());
        assert!(properties.diagnostics.is_empty());
        assert!(document.bytes() > PreviewText::new(initial.into()).bytes());
        let status = f.state.model().editor.syntax().unwrap();
        assert_eq!(status.format, SyntaxFormat::Properties);
        assert_eq!(status.errors, 0);

        let invalid = "motd=Привет🚀\\uG123\n";
        assert!(f.state.update_text(f.file, invalid.into(), now));
        let stale = f.state.next_save(now, false).0.unwrap();
        let valid = "motd=Привет🚀\\u0041\n";
        assert!(f.state.update_text(f.file, valid.into(), now));
        f.save(stale).unwrap();
        let current = f.state.model();
        let preview = &current.editor.document.as_ref().unwrap().document;
        assert_eq!(&*preview.text, valid);
        assert!(preview.analysis().is_none());
        assert!(
            current
                .editor
                .syntax()
                .is_some_and(|syntax| syntax.pending && syntax.errors == 0)
        );
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        assert_eq!(f.state.model().editor.syntax().unwrap().errors, 0);
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), valid);

        // Даже ошибочный Unicode сохраняется байт-в-байт, без исправления.
        assert!(f.state.update_text(f.file, invalid.into(), now));
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        let status = f.state.model().editor.syntax().unwrap();
        assert_eq!(status.errors, 1);
        let error = status.first_error.unwrap();
        assert_eq!(error.kind, SyntaxDiagnosticKind::InvalidUnicodeEscape);
        assert_eq!((error.line, error.column), (1, 13));
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), invalid);

        let mut restored = Presentation::new(Localization::russian());
        let effect = restored.load_session(f.state.session_snapshot(Default::default()));
        complete(&mut restored, &f.repo, effect);
        let doc = restored.model().editor.document.unwrap().document;
        assert_eq!(&*doc.text, invalid);
        assert_eq!(doc.analysis().unwrap().format(), SyntaxFormat::Properties);
        assert_eq!(
            doc.first_error().unwrap().kind,
            SyntaxDiagnosticKind::InvalidUnicodeEscape
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn color_preview_waits_only_for_a_current_record() {
        let now = std::time::Instant::now();
        let mut fixture = EditingFixture::for_file("preview.yml", "motd: '&aBefore'\n");
        let file = fixture.file;
        assert!(!fixture.state.color_preview_waits_for_analysis(file));
        assert!(
            fixture
                .state
                .update_text(file, "motd: '&aAfter'\n".into(), now)
        );
        assert!(fixture.state.color_preview_waits_for_analysis(file));
        let record = fixture.state.next_save(now, true).0.unwrap();
        assert_eq!(record.phase, SavePhase::Record);
        fixture.save(record).unwrap();
        assert!(!fixture.state.color_preview_waits_for_analysis(file));
        assert!(
            fixture
                .state
                .update_text(file, "motd: '&aFailure'\n".into(), now)
        );
        let record = fixture.state.next_save(now, true).0.unwrap();
        assert!(fixture.state.finish_save(SaveResult {
            job: record,
            result: Err(ProjectError::Io(std::io::ErrorKind::Other)),
            analysis: None,
            encoded: None,
        }));
        assert!(!fixture.state.color_preview_waits_for_analysis(file));
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn sticky_headers_survive_incomplete_worker_roundtrip_without_reinstating_folds() {
        for (name, initial, invalid, flat) in [
            (
                "sticky.json",
                "{\n  \"root\": {\n    \"a\": 1,\n    \"b\": 2,\n    \"c\": 3,\n    \"d\": 4\n  }\n}\n",
                "{\n  \"root\": {\n    \"a\": 1,\n    \"b\": ,\n    \"c\": 3,\n    \"d\": 4\n  }\n}\n",
                "{\"root\": false}\n",
            ),
            (
                "sticky.conf",
                "root {\n  a = 1\n  b = 2\n  c = 3\n  d = 4\n}\n",
                "root {\n  a = 1\n  b = \n  c = 3\n  d = 4\n}\n",
                "root = false\n",
            ),
        ] {
            let mut fixture = EditingFixture::for_file(name, initial);
            let now = std::time::Instant::now();
            let headers = |state: &Presentation| {
                let doc = state.model().editor.document.unwrap().document;
                doc.highlight_analysis()
                    .unwrap()
                    .sticky_scopes()
                    .scopes()
                    .iter()
                    .map(|scope| {
                        let range = scope.range();
                        assert!(doc.text.get(range.clone()).is_some());
                        doc.line(doc.line_index(range.start)).trim().to_owned()
                    })
                    .collect::<Vec<_>>()
            };
            let original = headers(&fixture.state);
            assert_eq!(original.len(), 1, "{name}");
            assert!(fixture.state.update_text(fixture.file, invalid.into(), now));
            assert_eq!(headers(&fixture.state), original, "{name}: pending");
            let record = fixture.state.next_save(now, true).0.unwrap();
            fixture.save(record).unwrap();
            let model = fixture.state.model();
            assert!(model.editor.syntax().unwrap().errors > 0, "{name}");
            let doc = model.editor.document.unwrap();
            assert!(
                doc.document.analysis().is_some(),
                "{name}: worker result must be authoritative for diagnostics"
            );
            assert!(
                doc.folding.is_none(),
                "{name}: no semantic folding from projected header"
            );
            assert_eq!(
                headers(&fixture.state),
                original,
                "{name}: worker returned an incomplete structure"
            );

            // Вторая ошибка в той же строке не сбрасывает сохранённый
            // визуальный индекс: предыдущий результат уже authoritative
            // по диагностике, но ещё не содержит доказанной структуры.
            let edited = invalid.replace("b", "bb");
            assert!(fixture.state.update_text(fixture.file, edited, now));
            assert_eq!(headers(&fixture.state), original, "{name}: next revision");
            let record = fixture.state.next_save(now, true).0.unwrap();
            fixture.save(record).unwrap();
            assert_eq!(
                headers(&fixture.state),
                original,
                "{name}: repeated incomplete result"
            );

            assert!(fixture.state.update_text(fixture.file, flat.into(), now));
            let record = fixture.state.next_save(now, true).0.unwrap();
            fixture.save(record).unwrap();
            assert!(
                headers(&fixture.state).is_empty(),
                "{name}: exact empty index replaces old markers"
            );
            assert_eq!(
                fixture.state.model().editor.syntax().unwrap().errors,
                0,
                "{name}"
            );
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn json_analysis_is_revision_bound_and_autosave_preserves_raw_text() {
        let initial = "\u{feff}{\r\n  \"motd\": \"Привет🚀\", \"enabled\": true\r\n}\r\n";
        let target_name = "server.JSON";
        let mut f = EditingFixture::for_file(target_name, initial);
        let target = f.root.join(target_name);
        let now = std::time::Instant::now();
        let document = f.state.model().editor.document.unwrap().document;
        let Some(SyntaxAnalysis::Json(json)) = document.analysis() else {
            panic!("JSON expected");
        };
        assert!(!json.highlights.is_empty());
        assert!(json.diagnostics.is_empty());
        assert!(document.bytes() > PreviewText::new(document.text.to_string()).bytes());
        let status = f.state.model().editor.syntax().unwrap();
        assert_eq!(status.format, SyntaxFormat::Json);
        assert_eq!(status.errors, 0);

        let invalid = "{\n  \"motd\": \"Игрок🚀\\q\"\n}\n";
        let valid = "{\n  \"motd\": \"Игрок🚀\\u0041\", \"enabled\": false\n}\n";
        assert!(f.state.update_text(f.file, invalid.into(), now));
        let stale = f.state.next_save(now, false).0.unwrap();
        assert!(f.state.update_text(f.file, valid.into(), now));
        f.save(stale).unwrap();
        let model = f.state.model();
        let preview = &model.editor.document.as_ref().unwrap().document;
        assert_eq!(&*preview.text, valid);
        assert!(preview.analysis().is_none());
        assert!(
            model
                .editor
                .syntax()
                .is_some_and(|syntax| syntax.pending && syntax.errors == 0)
        );
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        assert_eq!(f.state.model().editor.syntax().unwrap().errors, 0);
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        let raw = |text: &str| format!("\u{feff}{}", text.replace('\n', "\r\n"));
        assert_eq!(fs::read_to_string(&target).unwrap(), raw(valid));

        // Ошибочный текст сохраняется без вмешательства валидатора.
        assert!(f.state.update_text(f.file, invalid.into(), now));
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        let status = f.state.model().editor.syntax().unwrap();
        assert_eq!(status.errors, 1);
        let error = status.first_error.unwrap();
        assert_eq!(error.kind, SyntaxDiagnosticKind::InvalidEscape);
        let position = invalid.find("\\q").unwrap();
        let expected = invalid[invalid.find('\n').unwrap() + 1..position]
            .chars()
            .count()
            + 1;
        assert_eq!((error.line, error.column), (2, expected));
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), raw(invalid));

        let mut restored = Presentation::new(Localization::russian());
        let effect = restored.load_session(f.state.session_snapshot(Default::default()));
        complete(&mut restored, &f.repo, effect);
        let doc = restored.model().editor.document.unwrap().document;
        assert_eq!(&*doc.text, invalid);
        assert_eq!(doc.analysis().unwrap().format(), SyntaxFormat::Json);
        assert_eq!(
            doc.first_error().unwrap().kind,
            SyntaxDiagnosticKind::InvalidEscape
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn colors_survive_rapid_unicode_edits_while_save_worker_is_withheld() {
        use crate::domain::yaml::YamlHighlightKind;
        let initial = "name: \"Игрок🚀\"\nkeep: \"unchanged\"\nnumber: 42\n";
        let mut f = EditingFixture::for_file("config.yml", initial);
        let now = std::time::Instant::now();
        let target = f.root.join("config.yml");
        let body = "name: \"Игрок😀a\"\nkeep: \"unchanged\"\nnumber: 42\n";
        assert!(f.state.update_text(f.file, body.into(), now));
        let stale = f.state.next_save(now, false).0.unwrap();

        // Рабочий поток ещё не закончил первую версию; редактируем другую
        // строку, затем удаляем Unicode-символ и вставляем целую строку.
        let second = "name: \"Игрок😀a\"\nkeep: \"unchanged\"\nnumber: 43\n";
        let third = "name: \"Игрокa\"\nkeep: \"unchanged\"\nnumber: 43\n";
        let latest = "name: \"Игрокa\"\nnew: \"🚀\"\nkeep: \"unchanged\"\nnumber: 43\n";
        for text in [second, third, latest] {
            assert!(f.state.update_text(f.file, text.into(), now));
            let current = f.state.model();
            let document = &current.editor.document.as_ref().unwrap().document;
            assert_eq!(&*document.text, text);
            assert!(document.analysis().is_none());
            assert!(document.first_error().is_none());
            assert!(
                current
                    .editor
                    .syntax()
                    .is_some_and(|syntax| syntax.pending && syntax.errors == 0)
            );
            let Some(SyntaxAnalysis::Yaml(analysis)) = document.highlight_analysis() else {
                panic!("projected YAML expected");
            };
            let start = text.find("keep:").unwrap();
            assert!(analysis.highlights.iter().any(|token| {
                token.kind == YamlHighlightKind::Key && token.range == (start..start + 4)
            }));
            assert!(analysis.highlights.iter().any(|token| {
                token.kind == YamlHighlightKind::Quoted
                    && &text[token.range.clone()] == "\"unchanged\""
            }));
            assert!(document.bytes() > PreviewText::new(text.into()).bytes());
        }
        let pending = f.state.model().editor.document.unwrap().document;
        assert_eq!(fs::read_to_string(&target).unwrap(), initial);
        f.save(stale).unwrap();
        let after_stale = f.state.model().editor.document.unwrap().document;
        assert!(std::ptr::eq(
            pending.highlight_analysis().unwrap(),
            after_stale.highlight_analysis().unwrap()
        ));
        assert!(after_stale.analysis().is_none());

        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        let exact = f.state.model();
        let document = &exact.editor.document.as_ref().unwrap().document;
        assert!(document.analysis().is_some());
        assert_eq!(exact.editor.syntax().unwrap().errors, 0);
        let Some(SyntaxAnalysis::Yaml(analysis)) = document.analysis() else {
            panic!("YAML expected")
        };
        assert!(analysis.highlights.iter().any(|token| {
            token.kind == YamlHighlightKind::Key && &latest[token.range.clone()] == "new"
        }));
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), latest);
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn hocon_analysis_is_local_revision_bound_and_preserves_autosave() {
        let initial = "\u{feff}motd = \"Привет🚀\"\r\nvalue = ${?UNDEFINED}\r\ninclude file(\"missing-fixture.conf\")\r\n";
        let target_name = "server.HOCON";
        let mut f = EditingFixture::for_file(target_name, initial);
        let target = f.root.join(target_name);
        let now = std::time::Instant::now();
        let doc = f.state.model().editor.document.unwrap().document;
        let Some(SyntaxAnalysis::Hocon(hocon)) = doc.analysis() else {
            panic!("HOCON expected");
        };
        // Подстановки и include проверены по синтаксису без обращения к среде.
        assert!(!hocon.highlights.is_empty());
        assert!(hocon.diagnostics.is_empty());
        assert!(doc.bytes() > PreviewText::new(doc.text.to_string()).bytes());
        let status = f.state.model().editor.syntax().unwrap();
        assert_eq!(status.format, SyntaxFormat::Hocon);
        assert_eq!(status.errors, 0);
        assert!(!status.limited && !status.unavailable);

        let invalid = "motd = \"Привет🚀\\q\"\nvalue = ${?UNDEFINED}\n";
        let valid = "motd = \"Привет🚀\\u0041\"\nvalue = ${?UNDEFINED}\n";
        assert!(f.state.update_text(f.file, invalid.into(), now));
        let stale = f.state.next_save(now, false).0.unwrap();
        assert!(f.state.update_text(f.file, valid.into(), now));
        f.save(stale).unwrap();
        let model = f.state.model();
        let preview = &model.editor.document.as_ref().unwrap().document;
        assert_eq!(&*preview.text, valid);
        assert!(preview.analysis().is_none());
        assert!(
            model
                .editor
                .syntax()
                .is_some_and(|syntax| syntax.pending && syntax.errors == 0)
        );
        let Some(SyntaxAnalysis::Hocon(projected)) = preview.highlight_analysis() else {
            panic!("HOCON temporary highlights expected");
        };
        assert!(!projected.highlights.is_empty());
        assert!(projected.diagnostics.is_empty());

        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        assert_eq!(f.state.model().editor.syntax().unwrap().errors, 0);
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        let raw = |text: &str| format!("\u{feff}{}", text.replace('\n', "\r\n"));
        assert_eq!(fs::read_to_string(&target).unwrap(), raw(valid));

        assert!(f.state.update_text(f.file, invalid.into(), now));
        let record = f.state.next_save(now, true).0.unwrap();
        f.save(record).unwrap();
        let status = f.state.model().editor.syntax().unwrap();
        assert!(status.errors > 0);
        let error = status.first_error.unwrap();
        assert_eq!(error.kind, SyntaxDiagnosticKind::InvalidEscape);
        let expected = invalid[..invalid.find("\\q").unwrap()].chars().count() + 1;
        assert_eq!((error.line, error.column), (1, expected));
        let commit = f.state.next_save(now, true).0.unwrap();
        f.save(commit).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), raw(invalid));

        let mut restored = Presentation::new(Localization::russian());
        let effect = restored.load_session(f.state.session_snapshot(Default::default()));
        complete(&mut restored, &f.repo, effect);
        let doc = restored.model().editor.document.unwrap().document;
        assert_eq!(&*doc.text, invalid);
        assert_eq!(doc.analysis().unwrap().format(), SyntaxFormat::Hocon);
        assert_eq!(
            doc.first_error().unwrap().kind,
            SyntaxDiagnosticKind::InvalidEscape
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn scripts_share_revision_bound_analysis_links_and_autosave_without_execution() {
        use crate::domain::script::ScriptKind;
        for (name, kind, initial, invalid, valid) in [
            (
                "start.SH",
                ScriptKind::Shell,
                "#!/bin/bash\n# https://example.com/doc\nprintf '%s' \"https://example.com/value\"\n",
                "#!/bin/bash\n# https://example.com/doc\nif true; then\n echo hello\n",
                "#!/bin/bash\n# https://example.com/doc\nprintf '%s' \"https://example.com/updated\"\n",
            ),
            (
                "start.BAT",
                ScriptKind::Batch,
                "@echo off\nREM https://example.com/doc\necho https://example.com/value\n",
                "@echo off\nREM https://example.com/doc\nif exist file (\n echo hello\n",
                "@echo off\nREM https://example.com/doc\necho https://example.com/updated\n",
            ),
        ] {
            let raw = |text: &str| format!("\u{feff}{}", text.replace('\n', "\r\n"));
            let mut f = EditingFixture::for_file(name, &raw(initial));
            let target = f.root.join(name);
            let now = std::time::Instant::now();
            let document = f.state.model().editor.document.unwrap().document;
            let analysis = document.analysis().unwrap();
            assert_eq!(analysis.format(), SyntaxFormat::Script(kind));
            assert!(analysis.diagnostics().all(|d| !d.kind.is_error()), "{name}");
            assert_eq!(document.links().len(), 1, "{name}");
            assert_eq!(
                &document.text[document.links()[0].clone()],
                "https://example.com/doc"
            );
            assert!(f.state.update_text(f.file, invalid.into(), now));
            let stale = f.state.next_save(now, false).0.unwrap();
            assert!(f.state.update_text(f.file, valid.into(), now));
            f.save(stale).unwrap();
            let model = f.state.model();
            let preview = &model.editor.document.as_ref().unwrap().document;
            assert_eq!(&*preview.text, valid);
            assert!(preview.analysis().is_none());
            assert!(
                model
                    .editor
                    .syntax()
                    .is_some_and(|s| s.pending && s.errors == 0)
            );
            let Some(SyntaxAnalysis::Script(_, projected)) = preview.highlight_analysis() else {
                panic!("script highlights expected");
            };
            assert!(!projected.highlights.is_empty());
            assert!(projected.diagnostics.is_empty());
            let record = f.state.next_save(now, true).0.unwrap();
            f.save(record).unwrap();
            let commit = f.state.next_save(now, true).0.unwrap();
            f.save(commit).unwrap();
            assert_eq!(fs::read_to_string(&target).unwrap(), raw(valid));

            assert!(f.state.update_text(f.file, invalid.into(), now));
            let record = f.state.next_save(now, true).0.unwrap();
            f.save(record).unwrap();
            let status = f.state.model().editor.syntax().unwrap();
            assert!(status.errors > 0 || status.uncertain, "{name}");
            let commit = f.state.next_save(now, true).0.unwrap();
            f.save(commit).unwrap();
            assert_eq!(fs::read_to_string(&target).unwrap(), raw(invalid));
        }
    }

    #[test]
    fn many_open_tabs_restore_lazily_and_revisit_fresh_bytes() {
        use crate::domain::session::SessionRepository;
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        for index in 0..72 {
            fs::write(
                root.join(format!("tab-{index:02}.yml")),
                format!("number: {index}\ntext: Привет🚀\n"),
            )
            .unwrap();
        }
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("tabs").unwrap().id();
        repo.add_root(&project_id, "root", &root).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        let rows = state.model().project.unwrap().rows;
        let ids = rows
            .iter()
            .filter_map(|row| match row.id {
                TreeId::File(id) => Some(id),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(ids.len(), 72);
        action(&mut state, &repo, Action::OpenFile(ids[0]));
        let first_generation = state.model().editor.document.unwrap().generation;
        state.dispatch(Action::SetCaret(ids[0], 2, 4));
        state.dispatch(Action::SetEditorScroll(ids[0], 15, 99));
        for &id in &ids[1..] {
            action(&mut state, &repo, Action::OpenFile(id));
        }
        let model = state.model();
        assert_eq!(model.editor.tabs.len(), 72);
        assert_eq!(
            model.editor.tabs[0].generation, 0,
            "oldest resident evicted, tab retained"
        );
        assert_eq!(
            model
                .editor
                .tabs
                .iter()
                .filter(|tab| tab.generation != 0)
                .count(),
            24
        );
        assert_eq!(model.editor.tabs.last().unwrap().id, ids[71]);
        assert!(model.editor.tabs.last().unwrap().selected);
        assert!(state.project_status().is_none());
        fs::write(root.join("tab-00.yml"), "number: 500\ntext: Новый🚀\n").unwrap();
        action(&mut state, &repo, Action::OpenFile(ids[0]));
        let document = state.model().editor.document.unwrap();
        assert_eq!(document.document.line(0), "number: 500");
        assert_eq!(document.caret, (2, 4));
        assert_eq!(document.scroll, Some([15, 99]));
        assert!(document.restore_scroll);
        assert_ne!(document.generation, first_generation);
        assert_eq!(
            document.document.analysis().unwrap().format(),
            SyntaxFormat::Yaml
        );

        let store = SessionRepository::new(sandbox.0.join("session"));
        let snapshot = state.session_snapshot(Default::default());
        store.save(&snapshot).unwrap();
        let mut restored = Presentation::new(Localization::russian());
        let effect = restored.load_session(store.load().unwrap());
        complete(&mut restored, &repo, effect);
        let model = restored.model();
        assert_eq!(model.editor.tabs.len(), 72);
        assert_eq!(
            model
                .editor
                .tabs
                .iter()
                .filter(|tab| tab.generation != 0)
                .count(),
            1
        );
        assert_eq!(
            model.editor.document.unwrap().document.line(0),
            "number: 500"
        );
        assert_eq!(restored.session_snapshot(Default::default()), snapshot);
        let second = model.editor.tabs[1].id;
        let third = model.editor.tabs[2].id;
        fs::write(root.join("tab-01.yml"), "number: 501\ntext: Новый🚀\n").unwrap();
        action(&mut restored, &repo, Action::NextFile);
        assert_eq!(restored.model().editor.document.unwrap().id, second);
        assert_eq!(
            restored.model().editor.document.unwrap().document.line(0),
            "number: 501"
        );
        action(&mut restored, &repo, Action::OpenFileAt(third, 2, 5));
        let current = restored.model().editor.document.unwrap();
        assert_eq!(current.id, third);
        assert_eq!(current.caret, (2, 5));
        assert!(current.reveal_caret);
        // Закрытие во время ленивого чтения не восстанавливает вкладку поздним ответом.
        let deferred = restored.model().editor.tabs[3].id;
        let loading = restored.dispatch(Action::OpenFile(deferred));
        assert!(matches!(
            loading,
            Effect::Project(ProjectOperation::ReadFile { .. })
        ));
        assert!(restored.model().editor.deferred.is_some());
        action(&mut restored, &repo, Action::CloseFile(deferred));
        complete(&mut restored, &repo, loading);
        let model = restored.model();
        assert_eq!(model.editor.tabs.len(), 71);
        assert!(model.editor.tabs.iter().all(|tab| tab.id != deferred));
        assert_eq!(model.editor.document.unwrap().id, third);
    }

    #[test]
    fn actual_document_byte_budget_evicts_clean_preview_before_count_limit() {
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        // Почти 1 МиБ CRLF на файл: нормализованная строка и индекс строк
        // занимают ещё больше памяти. Такие файлы доступны как предпросмотр.
        let text = "a\r\n".repeat(340_000);
        for index in 0..36 {
            fs::write(root.join(format!("long-{index:02}.txt")), &text).unwrap();
        }
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("bytes").unwrap().id();
        repo.add_root(&project_id, "root", &root).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        let rows = state.model().project.unwrap().rows;
        for row in rows {
            if let TreeId::File(id) = row.id {
                action(&mut state, &repo, Action::OpenFile(id));
            }
        }
        let model = state.model();
        assert_eq!(model.editor.tabs.len(), 36);
        let resident = model
            .editor
            .tabs
            .iter()
            .filter(|tab| tab.generation != 0)
            .count();
        assert!(
            resident > 6 && resident < 24,
            "byte budget should evict before count: {resident}"
        );
        assert_eq!(
            model.editor.document.unwrap().document.line_count(),
            340_001
        );
        assert!(state.project_status().is_none());
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn lazy_cache_never_evicts_dirty_or_conflicting_recovery_document() {
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        for index in 0..38 {
            fs::write(
                root.join(format!("file-{index:02}.txt")),
                format!("value {index}\n"),
            )
            .unwrap();
        }
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
        let project_id = repo.create("dirty").unwrap().id();
        repo.add_root(&project_id, "root", &root).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        let ids = state
            .model()
            .project
            .unwrap()
            .rows
            .iter()
            .filter_map(|row| match row.id {
                TreeId::File(id) => Some(id),
                _ => None,
            })
            .collect::<Vec<_>>();
        let protected = ids[0];
        action(&mut state, &repo, Action::OpenFile(protected));
        let generation = state.model().editor.document.unwrap().generation;
        let now = std::time::Instant::now();
        assert!(state.update_text(protected, "сохранённый черновик🚀\n".into(), now));
        for &id in &ids[1..] {
            action(&mut state, &repo, Action::OpenFile(id));
        }
        let model = state.model();
        let protected_tab = model
            .editor
            .tabs
            .iter()
            .find(|tab| tab.id == protected)
            .unwrap();
        assert_eq!(protected_tab.generation, generation);
        assert!(protected_tab.dirty);
        action(&mut state, &repo, Action::OpenFile(protected));
        assert_eq!(
            &*state.model().editor.document.unwrap().document.text,
            "сохранённый черновик🚀\n"
        );
        let job = state.next_save(now, true).0.unwrap();
        assert_eq!(job.phase, SavePhase::Record);
        let result = execute_save(Ok(repo.clone()), Ok(recovery.clone()), job);
        assert_eq!(result.result, Ok(()));
        assert!(state.finish_save(result));
        // Внешнее изменение после записи страховой копии: восстановленная
        // конфликтная вкладка имеет dirty=false, но не должна вытесняться.
        let target = root.join("file-00.txt");
        fs::write(&target, "внешние данные\n").unwrap();
        let saved = state.session_snapshot(Default::default());
        let mut restored = Presentation::new(Localization::russian());
        let effect = restored.load_session(saved);
        complete(&mut restored, &repo, effect);
        let document = restored.model().editor.document.unwrap();
        let protected = document.id;
        let generation = document.generation;
        assert!(!document.editable);
        assert!(!restored.edit_pending(&[protected]));
        let ids = restored
            .model()
            .editor
            .tabs
            .iter()
            .filter(|tab| tab.id != protected)
            .map(|tab| tab.id)
            .collect::<Vec<_>>();
        for id in ids {
            action(&mut restored, &repo, Action::OpenFile(id));
        }
        let model = restored.model();
        let protected_tab = model
            .editor
            .tabs
            .iter()
            .find(|tab| tab.id == protected)
            .unwrap();
        assert_eq!(protected_tab.generation, generation);
        assert!(
            protected_tab.dirty,
            "durable conflict remains visibly marked"
        );
        action(&mut restored, &repo, Action::OpenFile(protected));
        let document = restored.model().editor.document.unwrap();
        assert!(!document.editable);
        assert_eq!(&*document.document.text, "сохранённый черновик🚀\n");
        assert_eq!(fs::read_to_string(&target).unwrap(), "внешние данные\n");
    }

    #[test]
    fn actual_project_lifecycle_search_and_read_distinct_roots() {
        let sandbox = Sandbox::new();
        let game = sandbox.0.join("game");
        let proxy = sandbox.0.join("proxy");
        fs::create_dir(&game).unwrap();
        fs::create_dir(&proxy).unwrap();
        fs::write(game.join("server.properties"), "port=25565\n").unwrap();
        fs::write(proxy.join("server.properties"), "port=25566\n").unwrap();
        fs::write(game.join("plugin.jar"), "not a config").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));

        let mut state = Presentation::new(Localization::russian());
        assert!(state.model().editor.tabs.is_empty());
        action(&mut state, &repo, Action::ManageProjects);
        assert!(state.project_manager_model().unwrap().projects.is_empty());
        project_action(
            &mut state,
            &repo,
            ProjectAction::EditProjectName("TerraTest".into()),
        );
        project_action(&mut state, &repo, ProjectAction::Create);
        let id = state.project_manager_model().unwrap().active.unwrap().id();

        project_action(
            &mut state,
            &repo,
            ProjectAction::EditRootName("invalid".into()),
        );
        project_action(
            &mut state,
            &repo,
            ProjectAction::EditRootPath(sandbox.0.join("missing").to_str().unwrap().into()),
        );
        project_action(&mut state, &repo, ProjectAction::AddRoot);
        assert!(state.project_manager_model().unwrap().notice.is_some());
        assert_eq!(repo.open(&id).unwrap().roots().len(), 0);

        for (name, root) in [("Игровая", &game), ("Прокси", &proxy)] {
            if state.project_manager_model().is_none() {
                action(&mut state, &repo, Action::AddServerRoot);
                assert!(state.project_manager_model().unwrap().add_root_only);
            }
            project_action(&mut state, &repo, ProjectAction::EditRootName(name.into()));
            project_action(
                &mut state,
                &repo,
                ProjectAction::EditRootPath(root.to_str().unwrap().into()),
            );
            project_action(&mut state, &repo, ProjectAction::AddRoot);
        }
        assert_eq!(repo.open(&id).unwrap().roots().len(), 2);
        let roots = repo
            .open(&id)
            .unwrap()
            .roots()
            .iter()
            .map(|root| root.id())
            .collect::<Vec<_>>();
        let toolbar = state.model().toolbar;
        assert_eq!(toolbar.roots.len(), 2);
        assert!(toolbar.roots[1].selected); // только что добавленный root
        let mut ids = Vec::new();
        for (root, expected, rows_count) in
            [(roots[0], "port=25565", 2), (roots[1], "port=25566", 1)]
        {
            action(&mut state, &repo, Action::SelectRoot(root));
            let model = state.model();
            let tree = model.project.unwrap();
            assert_eq!(tree.root, Some(root));
            assert_eq!(tree.rows.len(), rows_count);
            assert!(tree.rows.iter().all(|row| row.depth == 0));
            let file = tree
                .rows
                .iter()
                .find_map(|row| match row.id {
                    TreeId::File(id) if row.label.as_ref() == "server.properties" => Some(id),
                    _ => None,
                })
                .unwrap();
            ids.push(file);
            action(&mut state, &repo, Action::OpenFile(file));
            assert_eq!(
                state.model().editor.document.unwrap().document.line(0),
                expected
            );
        }
        assert_ne!(ids[0], ids[1]);
        assert_eq!(state.model().editor.tabs.len(), 2);
        state.dispatch(Action::CloseFile(ids[1]));
        fs::write(proxy.join("server.properties"), "port=25567\n").unwrap();
        action(&mut state, &repo, Action::OpenFile(ids[1]));
        assert_eq!(
            state.model().editor.document.unwrap().document.line(0),
            "port=25567"
        );

        // Новый экземпляр читает только метаданные списка до выбора проекта.
        let mut reopened = Presentation::new(Localization::russian());
        action(&mut reopened, &repo, Action::ManageProjects);
        assert!(reopened.model().editor.tabs.is_empty());
        project_action(&mut reopened, &repo, ProjectAction::Open(id));
        assert!(reopened.model().editor.tabs.is_empty());
        action(&mut reopened, &repo, Action::OpenSearch);
        reopened.dispatch_search(SearchAction::EditQuery("Прокси server.properties".into()));
        assert_eq!(reopened.search_model().unwrap().rows.len(), 1);
        let effect = reopened.dispatch_search(SearchAction::Confirm);
        complete(&mut reopened, &repo, effect);
        assert_eq!(
            reopened.model().editor.document.unwrap().document.line(0),
            "port=25567"
        );
        assert_eq!(reopened.model().project.unwrap().root, Some(roots[1]));
        assert!(reopened.model().project.unwrap().rows[0].selected);

        assert_eq!(
            fs::read_to_string(game.join("server.properties")).unwrap(),
            "port=25565\n"
        );
        assert_build_files(&game, &["server.properties", "plugin.jar"]);

        // Пропавший каталог не прячет остальные сборки.
        fs::remove_dir_all(&proxy).unwrap();
        action(&mut reopened, &repo, Action::ManageProjects);
        project_action(&mut reopened, &repo, ProjectAction::Open(id));
        assert!(reopened.project_status().is_some());
        assert_eq!(reopened.model().toolbar.project.as_ref(), "TerraTest");
    }

    #[test]
    fn session_reopens_stable_tabs_tree_and_per_project_layout() {
        use crate::domain::session::{SessionRepository, SessionState, WindowState};
        use crate::presentation::PanelId;

        let sandbox = Sandbox::new();
        let game = sandbox.0.join("game");
        let proxy = sandbox.0.join("proxy");
        fs::create_dir_all(game.join("nested")).unwrap();
        fs::create_dir(&proxy).unwrap();
        let config = "first: abc\nsecond: xyz\nthird: 3\n";
        fs::write(game.join("nested/config.yml"), config).unwrap();
        fs::write(proxy.join("config.yml"), "proxy: true\n").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        let other_id = repo.create("other").unwrap().id();
        repo.add_root(&project_id, "game", &game).unwrap();
        repo.add_root(&project_id, "proxy", &proxy).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        let roots = repo
            .open(&project_id)
            .unwrap()
            .roots()
            .iter()
            .map(|root| root.id())
            .collect::<Vec<_>>();
        assert_eq!(state.model().project.unwrap().root, Some(roots[0]));
        let nested = state
            .model()
            .project
            .unwrap()
            .rows
            .iter()
            .find_map(|row| match row.id {
                TreeId::Folder(id) if row.label.as_ref() == "nested" => Some(id),
                _ => None,
            })
            .unwrap();
        state.dispatch(Action::ToggleFolder(nested));
        let game_file = state
            .model()
            .project
            .unwrap()
            .rows
            .iter()
            .find_map(|row| match row.id {
                TreeId::File(id) if row.label.as_ref() == "config.yml" => Some(id),
                _ => None,
            })
            .unwrap();
        action(&mut state, &repo, Action::OpenFile(game_file));
        state.dispatch(Action::SetCaret(game_file, 2, 4));
        state.dispatch(Action::SetEditorScroll(game_file, 5, 90));
        state.dispatch(Action::SetTreeScroll(roots[0], 7, 42));
        action(&mut state, &repo, Action::SelectRoot(roots[1]));
        assert_eq!(state.model().project.unwrap().scroll, Some([0, 0]));
        state.dispatch(Action::SetTreeScroll(roots[1], 13, 69));
        let proxy_file = state
            .model()
            .project
            .unwrap()
            .rows
            .iter()
            .find_map(|row| match row.id {
                TreeId::File(id) if row.label.as_ref() == "config.yml" => Some(id),
                _ => None,
            })
            .unwrap();
        assert_ne!(game_file, proxy_file);
        action(&mut state, &repo, Action::OpenFile(proxy_file));
        state.dispatch(Action::SetCaret(proxy_file, 1, 5));
        state.dispatch(Action::SetEditorScroll(proxy_file, 10, 30));
        action(&mut state, &repo, Action::SelectRoot(roots[0]));
        // Раскрытие сохраняется между сборками, открытая вкладка прокси независима.
        assert_eq!(state.model().editor.tabs.len(), 2);
        assert!(
            state
                .model()
                .project
                .unwrap()
                .rows
                .iter()
                .any(|row| row.id == TreeId::File(game_file))
        );
        assert_eq!(state.model().project.unwrap().scroll, Some([7, 42]));
        state.dispatch(Action::SelectTreeNode(TreeId::File(game_file)));
        assert_eq!(
            state.dispatch(Action::SetTreeScroll(roots[1], 20, 20)),
            Effect::None
        );
        state.dispatch(Action::ResizePanel(PanelId::Project, 350));
        state.dispatch(Action::HidePanel(PanelId::Terminal));

        let window = WindowState {
            inner_size: [1050., 700.],
            outer_position: Some([80., 90.]),
            maximized: true,
        };
        let saved = state.session_snapshot(window.clone());
        let project = saved
            .projects
            .iter()
            .find(|p| p.project_id == project_id)
            .unwrap()
            .clone();
        assert_eq!(saved.last_project, Some(project_id));
        assert_eq!(project.tabs.len(), 2);
        assert_eq!(project.tabs[0].caret, (2, 4));
        assert_eq!(project.tabs[0].scroll, Some([5., 90.]));
        assert_eq!(project.tabs[1].caret, (1, 5));
        assert_eq!(project.active, Some(project.tabs[1].file.clone()));
        assert_eq!(project.expanded.len(), 1);
        assert_eq!(project.active_root, Some(roots[0]));
        assert_eq!(
            project.tree_scroll_by_root,
            [(roots[0], [7., 42.]), (roots[1], [13., 69.])].into()
        );
        assert_eq!(project.tree_scroll, None);
        assert_eq!(project.panels.visible, [true, false, false]);
        assert_eq!(project.panels.project_size, 350);

        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(other_id));
        state.dispatch(Action::ResizePanel(PanelId::Project, 170));
        // Другой проект не должен менять сохранённые вкладки и размеры первого.
        let saved = state.session_snapshot(window.clone());
        assert_eq!(saved.last_project, Some(other_id));
        assert_eq!(
            saved.projects.iter().find(|p| p.project_id == project_id),
            Some(&project)
        );
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        assert_eq!(
            state.session_snapshot(window.clone()).projects.last(),
            Some(&project)
        );

        let session = SessionRepository::new(sandbox.0.join("session"));
        let saved = state.session_snapshot(window.clone());
        session.save(&saved).unwrap();
        // Новое имя меняет сессионные номера узлов; восстановление не зависит от них.
        fs::write(game.join("nested/aaa.yml"), "new: true\n").unwrap();
        let mut restored = Presentation::new(Localization::russian());
        let loaded: SessionState = session.load().unwrap();
        assert_eq!(loaded.window, window);
        let effect = restored.load_session(loaded);
        assert!(restored.restoring_session());
        assert!(restored.project_manager_model().is_none());
        complete(&mut restored, &repo, effect);
        assert!(!restored.restoring_session());
        assert!(restored.project_manager_model().is_none());
        let model = restored.model();
        assert_eq!(model.editor.tabs.len(), 2);
        assert_eq!(model.project.as_ref().unwrap().root, Some(roots[0]));
        assert_eq!(
            model.editor.document.as_ref().unwrap().document.line(0),
            "proxy: true"
        );
        assert_eq!(model.editor.document.as_ref().unwrap().caret, (1, 5));
        assert!(model.editor.document.as_ref().unwrap().restore_scroll);
        assert_eq!(model.project.as_ref().unwrap().scroll, Some([7, 42]));
        assert!(model.project.as_ref().unwrap().restore_scroll.is_some());
        assert!(
            model
                .project
                .as_ref()
                .unwrap()
                .rows
                .iter()
                .any(|row| row.selected && row.label.as_ref() == "config.yml")
        );
        assert_eq!(restored.session_snapshot(window.clone()), saved);
        action(&mut restored, &repo, Action::SelectRoot(roots[1]));
        let tree = restored.model().project.unwrap();
        assert_eq!(tree.scroll, Some([13, 69]));
        assert!(tree.restore_scroll.is_some());
        action(&mut restored, &repo, Action::SelectRoot(roots[0]));
        let tree = restored.model().project.unwrap();
        assert_eq!(tree.scroll, Some([7, 42]));
        assert!(
            tree.rows
                .iter()
                .any(|row| row.label.as_ref() == "config.yml")
        );
        // Удалённая вкладка пропускается, оставшаяся и геометрия восстанавливаются.
        fs::remove_file(proxy.join("config.yml")).unwrap();
        let mut partial = Presentation::new(Localization::russian());
        let effect = partial.load_session(session.load().unwrap());
        complete(&mut partial, &repo, effect);
        assert_eq!(partial.model().editor.tabs.len(), 1);
        assert_eq!(
            partial.model().editor.document.unwrap().document.line(0),
            "first: abc"
        );
        assert!(partial.project_status().is_some());
        assert_eq!(
            fs::read_to_string(game.join("nested/config.yml")).unwrap(),
            config
        );
    }

    #[test]
    fn server_console_ratio_is_global_through_real_project_switch_and_restart() {
        use crate::domain::session::{SessionRepository, WindowState};
        use crate::presentation::PanelId;
        let sandbox = Sandbox::new();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let first = repo.create("first").unwrap().id();
        let second = repo.create("second").unwrap().id();
        for (id, name) in [(first, "first"), (second, "second")] {
            let root = sandbox.0.join(name);
            fs::create_dir(&root).unwrap();
            repo.add_root(&id, name, &root).unwrap();
        }
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(first));
        state.dispatch(Action::ActivatePanel(PanelId::Server));
        let revision = state.session_revision();
        assert_eq!(
            state.dispatch(Action::ResizeServerConsole(7350)),
            Effect::Changed
        );
        assert_ne!(state.session_revision(), revision);
        assert_eq!(
            state.dispatch(Action::ResizeServerConsole(999)),
            Effect::None
        );
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(second));
        assert_eq!(state.model().server_console_ratio.basis_points(), 7350);
        if state.model().server.is_none() {
            state.dispatch(Action::ActivatePanel(PanelId::Server));
        }
        assert_eq!(
            state.dispatch(Action::ResizeServerConsole(5900)),
            Effect::Changed
        );
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(first));
        assert_eq!(state.model().server_console_ratio.basis_points(), 5900);
        state.dispatch(Action::HidePanel(PanelId::Server));
        assert_eq!(
            state.dispatch(Action::ResizeServerConsole(8000)),
            Effect::None
        );
        let repository = SessionRepository::new(sandbox.0.join("session"));
        repository
            .save(&state.session_snapshot(WindowState::default()))
            .unwrap();
        let mut restarted = Presentation::new(Localization::russian());
        let effect = restarted.load_session(repository.load().unwrap());
        complete(&mut restarted, &repo, effect);
        assert_eq!(restarted.model().server_console_ratio.basis_points(), 5900);
    }

    #[test]
    fn collapsed_parent_remembers_hidden_descendants_through_root_switch_and_restart() {
        use crate::domain::session::{SessionRepository, WindowState};
        use crate::workspace::TreeMovement;

        let sandbox = Sandbox::new();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        for name in ["game", "proxy"] {
            let root = sandbox.0.join(name);
            let folder = root.join("outer/middle/inner");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("config.yml"), "test: true\n").unwrap();
            repo.add_root(&project_id, name, &root).unwrap();
        }
        let project = repo.open(&project_id).unwrap();
        let [game, proxy] = project.roots() else {
            panic!("expected two registered roots");
        };

        // Действия берутся из той же модели строк, которую использует дерево UI.
        let row = |state: &Presentation, label: &str| {
            state
                .model()
                .project
                .unwrap()
                .rows
                .into_iter()
                .find(|row| row.label.as_ref() == label)
        };
        let disclosure = |state: &mut Presentation, label: &str| {
            let action = row(state, label).unwrap().disclosure_action.unwrap();
            state.dispatch(action);
        };
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        for label in ["outer", "middle", "inner"] {
            disclosure(&mut state, label);
        }
        assert!(row(&state, "config.yml").is_some());

        let outer = row(&state, "outer").unwrap();
        state.dispatch(outer.select_action);
        state.dispatch(Action::MoveTreeSelection(TreeMovement::Left));
        assert!(row(&state, "middle").is_none());
        state.dispatch(Action::MoveTreeSelection(TreeMovement::Right));
        assert!(row(&state, "config.yml").is_some());
        // Двойной щелчок по строке тоже меняет состояние только родителя.
        state.dispatch(outer.activate_action);
        assert!(row(&state, "middle").is_none());

        // Одинаковый относительный путь в другой сборке не наследует раскрытие.
        action(&mut state, &repo, Action::SelectRoot(proxy.id()));
        disclosure(&mut state, "outer");
        assert!(row(&state, "middle").is_some());
        assert!(row(&state, "inner").is_none());
        action(&mut state, &repo, Action::SelectRoot(game.id()));
        assert!(row(&state, "middle").is_none());

        // Перенумерация узлов после сканирования не меняет идентичность папки.
        let session = SessionRepository::new(sandbox.0.join("session"));
        session
            .save(&state.session_snapshot(WindowState::default()))
            .unwrap();
        fs::create_dir(sandbox.0.join("game/aaa-first")).unwrap();
        let mut reopened = Presentation::new(Localization::russian());
        let effect = reopened.load_session(session.load().unwrap());
        complete(&mut reopened, &repo, effect);
        assert!(row(&reopened, "middle").is_none());
        disclosure(&mut reopened, "outer");
        assert!(row(&reopened, "config.yml").is_some());
        action(&mut reopened, &repo, Action::SelectRoot(proxy.id()));
        assert!(row(&reopened, "middle").is_some());
        assert!(row(&reopened, "inner").is_none());
    }

    #[test]
    fn old_or_stale_session_root_falls_back_to_first_registered_root() {
        use crate::domain::session::{ProjectSessionState, SessionState};
        let sandbox = Sandbox::new();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        let other_id = repo.create("other").unwrap().id();
        for (project, name) in [(project_id, "a"), (project_id, "b"), (other_id, "foreign")] {
            let path = sandbox.0.join(name);
            fs::create_dir(&path).unwrap();
            fs::write(path.join(format!("{name}.yml")), "test: 1").unwrap();
            repo.add_root(&project, name, &path).unwrap();
        }
        let first = repo.open(&project_id).unwrap().roots()[0].id();
        let foreign = repo.open(&other_id).unwrap().roots()[0].id();
        for (root, expected) in [
            (None, [0, 0]),
            (Some(foreign), [0, 0]),
            (Some(first), [500, 200]),
        ] {
            let mut profile = ProjectSessionState::new(project_id);
            profile.active_root = root;
            profile.tree_scroll = Some([500., 200.]);
            // Устаревший корень не должен попасть в новый снимок даже из карты.
            profile.tree_scroll_by_root.insert(foreign, [333., 333.]);
            let state = SessionState {
                last_project: Some(project_id),
                projects: vec![profile],
                ..Default::default()
            };
            let mut restored = Presentation::new(Localization::russian());
            let effect = restored.load_session(state);
            complete(&mut restored, &repo, effect);
            let tree = restored.model().project.unwrap();
            assert_eq!(tree.root, Some(first));
            assert_eq!(tree.scroll, Some(expected));
            assert_eq!(tree.rows.len(), 1);
            assert_eq!(tree.rows[0].label.as_ref(), "a.yml");
            let profile = restored
                .session_snapshot(Default::default())
                .projects
                .remove(0);
            assert!(!profile.tree_scroll_by_root.contains_key(&foreign));
            assert_eq!(profile.tree_scroll, None);
        }
    }

    #[test]
    fn unavailable_or_failed_startup_restore_returns_to_picker() {
        use crate::domain::session::SessionState;
        let sandbox = Sandbox::new();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        let state = SessionState {
            last_project: Some(project_id),
            ..Default::default()
        };
        for result in [
            ProjectCompletion::Failed,
            ProjectCompletion::Opened(Err(ProjectError::ProjectNotFound)),
        ] {
            let mut restored = Presentation::new(Localization::russian());
            assert!(matches!(
                restored.load_session(state.clone()),
                Effect::Project(ProjectOperation::Open { .. })
            ));
            assert!(restored.restoring_session());
            let effect = restored.complete_project(result);
            complete(&mut restored, &repo, effect);
            assert!(!restored.restoring_session());
            assert!(restored.project_manager_model().is_some());
            assert!(restored.project_manager_model().unwrap().notice.is_some());
            assert_eq!(
                restored.session_snapshot(Default::default()).last_project,
                None
            );
        }
    }

    #[test]
    fn image_tabs_release_pixels_and_restore_lazily_beside_text() {
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        let png = include_bytes!("../../codecs/src/image_preview/fixtures/alpha.png");
        let jpeg = include_bytes!("../../codecs/src/image_preview/fixtures/solid.jpg");
        fs::write(root.join("texture"), png).unwrap();
        fs::write(root.join("photo.jpg"), jpeg).unwrap();
        fs::write(root.join("notes.png"), "BMобычный текст\n").unwrap();
        fs::write(root.join("broken.png"), &png[..18]).unwrap();
        let mut huge = png.to_vec();
        huge[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        fs::write(root.join("huge.png"), &huge).unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        repo.add_root(&project_id, "root", &root).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        let file = |state: &Presentation, name: &str| {
            state
                .model()
                .project
                .unwrap()
                .rows
                .iter()
                .find_map(|row| match row.id {
                    TreeId::File(id) if row.label.as_ref() == name => Some(id),
                    _ => None,
                })
                .unwrap()
        };
        let texture = file(&state, "texture");
        let photo = file(&state, "photo.jpg");
        let notes = file(&state, "notes.png");
        let broken = file(&state, "broken.png");
        let huge = file(&state, "huge.png");
        action(&mut state, &repo, Action::OpenFile(texture));
        let model = state.model();
        assert_eq!(model.status.image_dimensions, Some((3, 2)));
        assert!(model.status.image_view && model.status.caret.is_none());
        assert!(model.editor.document.is_none());
        assert!(state.next_save(std::time::Instant::now(), true).0.is_none());
        let weak = std::sync::Arc::downgrade(model.editor.image.unwrap().data.as_ref().unwrap());
        // Переход к JPEG освобождает RGBA предыдущей вкладки, саму вкладку оставляет.
        action(&mut state, &repo, Action::OpenFile(photo));
        assert!(weak.upgrade().is_none());
        assert_eq!(state.model().status.image_dimensions, Some((16, 16)));
        action(&mut state, &repo, Action::OpenFile(notes));
        assert_eq!(
            state
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "BMобычный текст\n"
        );
        assert!(!state.model().status.image_view);
        for id in [broken, huge] {
            action(&mut state, &repo, Action::OpenFile(id));
            assert_eq!(state.model().editor.tabs.len(), 3);
            assert!(state.project_status().is_some());
        }
        action(&mut state, &repo, Action::OpenFile(texture));
        assert!(state.model().editor.image.unwrap().data.is_none());
        let effect = state.request_active_image();
        complete(&mut state, &repo, effect);
        assert_eq!(state.model().status.image_dimensions, Some((3, 2)));
        let mut restored = Presentation::new(Localization::russian());
        let effect = restored.load_session(state.session_snapshot(Default::default()));
        complete(&mut restored, &repo, effect);
        assert_eq!(restored.model().editor.tabs.len(), 3);
        // Сессия содержит только идентификаторы вкладок, а не пиксели.
        assert!(restored.model().editor.image.unwrap().data.is_none());
        let effect = restored.request_active_image();
        assert!(matches!(
            effect,
            Effect::Project(ProjectOperation::LoadImage { .. })
        ));
        complete(&mut restored, &repo, effect);
        assert_eq!(restored.model().status.image_dimensions, Some((3, 2)));
        let photo = file(&restored, "photo.jpg");
        // Неактивная вкладка при восстановлении не читалась вообще:
        // первая активация проверяет формат и загружает пиксели одним запросом.
        let loading = restored.dispatch(Action::OpenFile(photo));
        assert!(matches!(
            loading,
            Effect::Project(ProjectOperation::ReadFile { .. })
        ));
        // Даже уже декодированный поздний ответ не восстанавливает закрытую вкладку.
        action(&mut restored, &repo, Action::CloseFile(photo));
        complete(&mut restored, &repo, loading);
        assert!(
            restored
                .model()
                .editor
                .tabs
                .iter()
                .all(|tab| tab.id != photo)
        );
        assert!(
            restored
                .next_save(std::time::Instant::now(), true)
                .0
                .is_none()
        );
        assert_eq!(fs::read(root.join("texture")).unwrap(), png);
        assert_eq!(fs::read(root.join("photo.jpg")).unwrap(), jpeg);
    }

    #[test]
    fn nbt_tabs_follow_real_open_route_and_release_inactive_snapshot() {
        use crate::localization::Key;
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        let raw = [10, 0, 0, 3, 0, 1, b'x', 0, 0, 0, 42, 0];
        fs::write(root.join("level.dat"), raw).unwrap();
        fs::write(root.join("notes.dat"), "\nordinary text\n").unwrap();
        fs::write(root.join("broken.dat"), b"\x1f\x8b\x00\xff").unwrap();
        fs::write(root.join("broken.nbt"), [10, 0, 0]).unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        repo.add_root(&project_id, "root", &root).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        let file = |state: &Presentation, name: &str| {
            state
                .model()
                .project
                .unwrap()
                .rows
                .iter()
                .find_map(|row| match row.id {
                    TreeId::File(id) if row.label.as_ref() == name => Some(id),
                    _ => None,
                })
                .unwrap()
        };
        let level = file(&state, "level.dat");
        let notes = file(&state, "notes.dat");
        let invalid = file(&state, "broken.dat");
        let explicit = file(&state, "broken.nbt");
        action(&mut state, &repo, Action::OpenFile(level));
        let model = state.model();
        let is_nbt = |model: &crate::presentation::WorkbenchModel| {
            model
                .editor
                .nbt
                .as_ref()
                .is_some_and(|view| view.data.is_some())
                || model
                    .editor
                    .document
                    .as_ref()
                    .is_some_and(|doc| doc.nbt_edit.is_some())
        };
        assert!(is_nbt(&model));
        assert!(!model.editor.tabs.iter().any(|tab| tab.dirty));
        if cfg!(target_os = "linux") {
            assert!(model.editor.nbt.is_none());
            let document = model.editor.document.unwrap();
            assert!(document.editable);
            assert!(document.document.text.contains("42"));
        } else {
            assert!(model.status.nbt_view && model.status.caret.is_none());
            assert!(model.editor.document.is_none());
        }
        assert!(state.next_save(std::time::Instant::now(), true).0.is_none());
        action(&mut state, &repo, Action::OpenFile(notes));
        assert_eq!(
            state
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            "\nordinary text\n"
        );
        assert!(state.model().editor.nbt.is_none());
        action(&mut state, &repo, Action::OpenFile(invalid));
        assert!(state.model().editor.nbt.is_none());
        assert!(
            !state
                .model()
                .editor
                .tabs
                .iter()
                .any(|tab| tab.id == invalid)
        );
        action(&mut state, &repo, Action::OpenFile(explicit));
        let failed = state.model().editor.nbt.unwrap();
        assert!(failed.data.is_none());
        assert!(matches!(failed.notice, Key::NbtInvalid));
        action(&mut state, &repo, Action::OpenFile(level));
        let request = state.request_active_deferred();
        complete(&mut state, &repo, request);
        assert!(is_nbt(&state.model()));
        let mut restored = Presentation::new(Localization::russian());
        let effect = restored.load_session(state.session_snapshot(Default::default()));
        complete(&mut restored, &repo, effect);
        assert!(is_nbt(&restored.model()));
        assert_eq!(restored.model().editor.tabs.len(), 3);
        assert_eq!(fs::read(root.join("level.dat")).unwrap(), raw);
        assert_eq!(
            fs::read_to_string(root.join("notes.dat")).unwrap(),
            "\nordinary text\n"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn nbt_json_save_never_uses_text_autosave_and_retains_conflicts() {
        use crate::domain::nbt::TagKind;
        use crate::localization::Key;
        use std::time::{Duration, Instant};

        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        let path = root.join("level.dat");
        let raw = [10, 0, 0, 3, 0, 1, b'x', 0, 0, 0, 42, 0];
        fs::write(&path, raw).unwrap();
        fs::write(root.join("other.txt"), "Other").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        let project = repo.add_root(&project_id, "root", &root).unwrap();
        let source = ProjectFileId::new(project.roots()[0].id(), "level.dat".into());
        let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
        // Недоступный журнал не мешает безопасному двоичному просмотру.
        assert!(matches!(
            classify_file(
                &project,
                Err(ProjectError::StorageUnavailable),
                &source,
                false
            ),
            Ok(RestoredFile::Nbt(crate::workspace::NbtState::Ready(_)))
        ));
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        let model = state.model();
        let file = |name| {
            model
                .project
                .as_ref()
                .unwrap()
                .rows
                .iter()
                .find_map(|row| match row.id {
                    TreeId::File(id) if row.label.as_ref() == name => Some(id),
                    _ => None,
                })
                .unwrap()
        };
        let level = file("level.dat");
        let other = file("other.txt");
        let now = Instant::now();
        let settle = |state: &mut Presentation| {
            let job = state.next_nbt_job(now + Duration::from_secs(2)).0.unwrap();
            let id = job.id;
            assert!(state.finish_nbt_job(
                id,
                nbt::execute(Ok(repo.clone()), Ok(recovery.clone()), job)
            ));
        };
        action(&mut state, &repo, Action::OpenFile(level));
        assert!(state.update_text(level, r#"{"x":43,"new":1}"#.into(), now));
        assert_eq!(fs::read(&path).unwrap(), raw);
        assert!(state.next_save(now, true).0.is_none());
        action(&mut state, &repo, Action::OpenFile(other));
        assert!(state.nbt_pending_exit(&[level]));
        assert_eq!(state.dispatch(Action::CloseFile(level)), Effect::None);
        action(&mut state, &repo, Action::OpenFile(level));
        assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
        assert!(
            !state
                .model()
                .editor
                .document
                .unwrap()
                .nbt_edit
                .unwrap()
                .saving
        );
        let first = state.next_nbt_job(now + Duration::from_secs(2)).0.unwrap();
        let stale_id = first.id;
        assert!(state.finish_nbt_job(
            stale_id,
            nbt::execute(Ok(repo.clone()), Ok(recovery.clone()), first)
        ));
        assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
        settle(&mut state);
        assert_eq!(fs::read(&path).unwrap(), raw);
        assert!(matches!(
            state
                .model()
                .editor
                .document
                .unwrap()
                .nbt_edit
                .unwrap()
                .notice,
            Some(Key::NbtMissingType)
        ));
        let document = state.model().editor.document.unwrap();
        let revision = document.editor_buffer.unwrap().revision;
        let edit = document.nbt_edit.unwrap();
        let analysis = edit.analysis.unwrap();
        let issue = analysis.unresolved.first().unwrap();
        let byte = issue.range.start as u32;
        let choice = issue
            .options
            .iter()
            .position(|option| option.kind == TagKind::Byte)
            .unwrap() as u16;
        let choose = Action::ChooseNbtType(level, edit.generation, revision, byte, choice);
        assert_eq!(state.dispatch(choose), Effect::Changed);
        // Старую семантику отвергаем сразу, прежняя полная раскладка
        // остаётся доступной исключительно для отрисовки.
        assert_eq!(state.dispatch(choose), Effect::None);
        assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
        assert!(
            !state
                .model()
                .editor
                .document
                .unwrap()
                .nbt_edit
                .unwrap()
                .saving
        );
        assert!(!state.finish_nbt_job(stale_id, NbtOutcome::Failed(Key::NbtSaveFailed)));
        action(&mut state, &repo, Action::OpenFile(other));
        assert_eq!(state.dispatch(Action::CloseFile(level)), Effect::None);
        action(&mut state, &repo, Action::OpenFile(level));
        for _ in 0..6 {
            let frame = state.model().editor.document.unwrap().nbt_edit.unwrap();
            assert!(frame.analysis.is_none());
            assert!(Arc::ptr_eq(frame.paint.as_ref().unwrap(), &analysis));
        }
        settle(&mut state);
        let new_frame = state.model().editor.document.unwrap().nbt_edit.unwrap();
        assert!(new_frame.paint.is_none());
        let published = new_frame.analysis.unwrap();
        assert!(published.unresolved.is_empty());
        assert_eq!(published.hints.len(), analysis.hints.len());
        for (old, new) in analysis.hints.iter().zip(&published.hints) {
            assert_eq!(old.range, new.range);
            if old.range.start == byte as usize {
                assert_eq!(new.ty.unwrap().kind, TagKind::Byte);
            } else {
                assert_eq!(old.ty, new.ty);
            }
        }
        assert_eq!(state.dispatch(choose), Effect::None);
        assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
        let saving = state.next_nbt_job(now + Duration::from_secs(2)).0.unwrap();
        action(&mut state, &repo, Action::OpenFile(other));
        assert!(state.nbt_pending_exit(&[level]));
        // Удерживаем транспорт результата записи, а второй файловый
        // writer действительно отправляем через очередь ProjectIo.
        let mut io = ProjectIo::new(Ok(repo.clone()));
        io.recovery = Ok(recovery.clone());
        let context = IoHost::headless();
        let (release, recv) = mpsc::channel();
        io.nbt_pending = Some((saving.id, recv));
        assert!(io.saving()); // Блокирует также pump_autosave.
        let queued = ProjectOperation::Create("queued-after-nbt".into());
        io.submit(&context, queued);
        assert!(io.pending.is_none());
        assert!(io.queued.is_some());
        assert!(io.project_pending());
        assert!(io.take_nbt(&context).is_none());
        let saved_id = saving.id;
        assert!(
            release
                .send(nbt::execute(Ok(repo.clone()), Ok(recovery.clone()), saving))
                .is_ok()
        );
        let (id, result) = io.take_nbt(&context).unwrap();
        assert!(!io.saving());
        assert!(io.queued.is_none());
        assert!(state.finish_nbt_job(id, result));
        assert!(matches!(
            io.pending
                .take()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .unwrap(),
            ProjectCompletion::Created(Ok(_))
        ));
        // Отключившийся writer тоже освобождает очередь, не выдавая успех.
        let (disconnected, recv) = mpsc::channel();
        io.nbt_pending = Some((saved_id, recv));
        io.submit(&context, ProjectOperation::List);
        drop(disconnected);
        assert!(matches!(
            io.take_nbt(&context),
            Some((_, NbtOutcome::Failed(_)))
        ));
        assert!(io.queued.is_none());
        assert!(matches!(
            io.pending
                .take()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .unwrap(),
            ProjectCompletion::Listed(Ok(_))
        ));
        assert!(!state.nbt_pending_exit(&[level]));
        let reopen = state.dispatch(Action::OpenFile(level));
        assert!(matches!(
            reopen,
            Effect::Project(ProjectOperation::ReadFile { .. })
        ));
        complete(&mut state, &repo, reopen);
        let reopened = state.model().editor.document.unwrap();
        assert_ne!(reopened.nbt_edit.unwrap().generation, edit.generation);
        let saved = project.read_nbt(&source).unwrap().unwrap();
        let children: Vec<_> = saved.children(saved.root()).collect();
        assert_eq!(saved.node(children[0]).unwrap().kind, TagKind::Int);
        assert_eq!(saved.value(children[0]).as_deref(), Some("43"));
        assert_eq!(saved.node(children[1]).unwrap().kind, TagKind::Byte);

        let prior = state.model().editor.document.unwrap();
        let canonical = prior.document.text.as_ref().to_owned();
        let malformed = canonical.replace(r#""new": 1"#, r#""new": }"#);
        assert_ne!(canonical, malformed);
        assert!(state.update_text(level, malformed, now));
        let waiting = state.model().editor.document.unwrap();
        assert!(waiting.document.analysis().is_none());
        let proof = waiting.nbt_edit.unwrap().paint.unwrap();
        assert!(
            proof
                .hints
                .iter()
                .any(|hint| { waiting.document.text.get(hint.range.clone()) == Some("43") })
        );
        settle(&mut state);
        let invalid = state.model().editor.document.unwrap();
        assert!(invalid.document.first_error().is_some());
        assert!(invalid.document.analysis().is_some());
        assert!(invalid.nbt_edit.as_ref().unwrap().analysis.is_none());
        assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
        assert!(
            !state
                .model()
                .editor
                .document
                .unwrap()
                .nbt_edit
                .unwrap()
                .saving
        );
        assert!(state.update_text(level, canonical.replace(r#""new": 1"#, r#""new": 1,"#), now));
        let outdated = state.next_nbt_job(now + Duration::from_secs(2)).0.unwrap();
        assert!(state.update_text(level, r#"{"x":44,"new":1}"#.into(), now));
        assert!(!state.finish_nbt_job(
            outdated.id,
            nbt::execute(Ok(repo.clone()), Ok(recovery.clone()), outdated)
        ));
        assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
        assert!(
            !state
                .model()
                .editor
                .document
                .unwrap()
                .nbt_edit
                .unwrap()
                .saving
        );
        settle(&mut state);
        let repaired = state.model().editor.document.unwrap();
        assert!(repaired.document.first_error().is_none());
        assert!(repaired.nbt_edit.unwrap().analysis.is_some());
        fs::write(&path, raw).unwrap();
        assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
        settle(&mut state);
        assert_eq!(fs::read(&path).unwrap(), raw);
        assert!(state.nbt_pending_exit(&[level]));
        assert!(state.next_save(now, true).0.is_none());
        let document = state.model().editor.document.unwrap();
        assert!(document.document.text.contains("44"));
        assert!(matches!(
            document.nbt_edit.unwrap().notice,
            Some(Key::NbtSaveConflict)
        ));
        // Журнал мог измениться между открытием NBT и нажатием Ctrl+S.
        recovery
            .record_draft(&project, &source, "old", "late text draft", None)
            .unwrap();
        assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
        settle(&mut state);
        assert!(state.nbt_pending_exit(&[level]));
        assert!(matches!(
            state
                .model()
                .editor
                .document
                .unwrap()
                .nbt_edit
                .unwrap()
                .notice,
            Some(Key::NbtRecoveryBlocked)
        ));
        assert_eq!(fs::read(&path).unwrap(), raw);
        assert_eq!(
            recovery
                .recover(&project, &source, None)
                .unwrap()
                .unwrap()
                .text,
            "late text draft"
        );
        assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
        let unavailable = state.next_nbt_job(Instant::now()).0.unwrap();
        assert!(state.finish_nbt_job(
            unavailable.id,
            nbt::execute(
                Ok(repo.clone()),
                Err(ProjectError::StorageUnavailable),
                unavailable
            )
        ));
        assert!(matches!(
            state
                .model()
                .editor
                .document
                .unwrap()
                .nbt_edit
                .unwrap()
                .notice,
            Some(Key::NbtRecoveryBlocked)
        ));
        state.discard_nbt_edits(&[level]);
        assert!(!state.nbt_pending_exit(&[level]));
        assert_eq!(state.dispatch(Action::CloseFile(level)), Effect::Changed);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn nbt_known_type_survives_whole_line_edit_save_and_undo_across_saves() {
        use crate::domain::nbt::{Compression, TagKind};
        use crate::presentation::EditorInput;
        use std::{io::Write, time::Instant};

        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        let path = root.join("level.dat_old");
        let raw = [
            10, 0, 4, b'T', b'e', b's', b't', 3, 0, 1, b'x', 0, 0, 0, 42, 3, 0, 1, b'y', 0, 0, 0,
            42, 0,
        ];
        let mut writer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        writer.write_all(&raw).unwrap();
        let initial = writer.finish().unwrap();
        fs::write(&path, &initial).unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        let project = repo.add_root(&project_id, "root", &root).unwrap();
        let source = ProjectFileId::new(project.roots()[0].id(), "level.dat_old".into());
        let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        let level = state
            .model()
            .project
            .unwrap()
            .rows
            .iter()
            .find_map(|row| match row.id {
                TreeId::File(id) if row.label.as_ref() == "level.dat_old" => Some(id),
                _ => None,
            })
            .unwrap();
        action(&mut state, &repo, Action::OpenFile(level));
        action(&mut state, &repo, Action::FocusEditor);
        let settle = |state: &mut Presentation| {
            let job = state
                .next_nbt_job(Instant::now() + std::time::Duration::from_secs(2))
                .0
                .unwrap();
            let id = job.id;
            assert!(state.finish_nbt_job(
                id,
                nbt::execute(Ok(repo.clone()), Ok(recovery.clone()), job)
            ));
        };
        let dispatch = |state: &mut Presentation, commands: Vec<EditorInput>| {
            let (mut batch, enabled) = state.editor_input_target().unwrap();
            assert!(enabled);
            batch.commands = commands;
            let response = state.apply_editor_batch(batch, Instant::now());
            assert!(response.changed && response.error.is_none());
        };
        let disk = || {
            let doc = project.read_nbt(&source).unwrap().unwrap();
            assert_eq!(doc.compression(), Compression::Gzip);
            assert_eq!(doc.name(doc.root()).as_deref(), Some("Test"));
            doc.children(doc.root())
                .map(|id| {
                    (
                        doc.name(id).unwrap().into_owned(),
                        doc.node(id).unwrap().kind,
                        doc.value(id).unwrap().into_owned(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let assert_disk = |kind, value: &str| {
            assert_eq!(
                disk(),
                vec![
                    ("x".into(), kind, value.into()),
                    ("y".into(), TagKind::Int, "42".into())
                ]
            );
        };
        let document = state.model().editor.document.unwrap();
        let text = document.document.text.as_ref().to_owned();
        let x = text.find(r#""x": 42"#).unwrap();
        let edit = document.nbt_edit.unwrap();
        let analysis = edit.analysis.unwrap();
        let hint = analysis
            .hints
            .iter()
            .find(|hint| hint.range.start == x + 5)
            .unwrap();
        assert_eq!(hint.ty.unwrap().kind, TagKind::Int);
        let option = hint
            .alternatives
            .iter()
            .position(|ty| ty.kind == TagKind::Long)
            .unwrap();
        assert_eq!(
            state.dispatch(Action::ChooseNbtType(
                level,
                edit.generation,
                document.editor_buffer.unwrap().revision,
                hint.range.start as u32,
                option as u16,
            )),
            Effect::Changed
        );
        settle(&mut state);
        assert!(state.nbt_pending_exit(&[level]));
        assert_eq!(fs::read(&path).unwrap(), initial);
        assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
        settle(&mut state);
        assert_disk(TagKind::Long, "42");
        assert!(!state.nbt_pending_exit(&[level]));

        dispatch(
            &mut state,
            vec![EditorInput::ReplaceRange {
                range: x..x + r#""x": 42"#.len(),
                text: r#""x": 43"#.into(),
            }],
        );
        settle(&mut state);
        assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
        settle(&mut state);
        assert_disk(TagKind::Long, "43");

        // Команды из одного пакета идут в исходном порядке: сначала текст,
        // затем тип. Отмена после двух сохранений не меняет соседний Int.
        dispatch(&mut state, vec![EditorInput::Undo, EditorInput::Undo]);
        settle(&mut state);
        assert_eq!(
            state
                .model()
                .editor
                .document
                .unwrap()
                .document
                .text
                .as_ref(),
            text
        );
        assert!(state.nbt_pending_exit(&[level]));
        assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
        settle(&mut state);
        assert_disk(TagKind::Int, "42");

        dispatch(&mut state, vec![EditorInput::Redo, EditorInput::Redo]);
        settle(&mut state);
        assert_eq!(state.dispatch(Action::SaveNbt(level)), Effect::Changed);
        settle(&mut state);
        assert_disk(TagKind::Long, "43");
        assert!(!state.nbt_pending_exit(&[level]));
        assert_eq!(state.dispatch(Action::CloseFile(level)), Effect::Changed);
        action(&mut state, &repo, Action::OpenFile(level));
        let reopened = state.model().editor.document.unwrap();
        let edit = reopened.nbt_edit.unwrap();
        assert_eq!(
            edit.analysis
                .unwrap()
                .hints
                .iter()
                .find(|h| h.range.start == x + 5)
                .unwrap()
                .ty
                .unwrap()
                .kind,
            TagKind::Long
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn nbt_classification_preserves_durable_text_conflict() {
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        let project = repo.add_root(&project_id, "root", &root).unwrap();
        let source = ProjectFileId::new(project.roots()[0].id(), "notes.dat".into());
        fs::write(root.join("notes.dat"), "original").unwrap();
        let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
        recovery
            .record_draft(&project, &source, "original", "unsaved text", None)
            .unwrap();
        let raw = [10, 0, 0, 0];
        fs::write(root.join("notes.dat"), raw).unwrap();
        let binding = repo.open(&project_id).unwrap().roots()[0].binding();
        let result = load_file(Ok(repo), Ok(recovery), project_id, &source, &binding).unwrap();
        let LoadedFile::Text(document) = result else {
            panic!("lost the existing text draft")
        };
        assert_eq!(document.preview.text.as_ref(), "unsaved text");
        assert_eq!(fs::read(root.join("notes.dat")).unwrap(), raw);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn nbt_explicit_missing_source_keeps_durable_text_conflict() {
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        let project = repo.add_root(&project_id, "root", &root).unwrap();
        let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
        for name in ["missing.nbt", "missing.dat"] {
            let source = ProjectFileId::new(project.roots()[0].id(), name.into());
            fs::write(root.join(name), "original").unwrap();
            recovery
                .record_draft(&project, &source, "original", "unsaved text", None)
                .unwrap();
            fs::remove_file(root.join(name)).unwrap();
            let binding = repo.open(&project_id).unwrap().roots()[0].binding();
            let result = load_file(
                Ok(repo.clone()),
                Ok(RecoveryRepository::new(
                    repo.storage_path().join("recovery-tests"),
                )),
                project_id,
                &source,
                &binding,
            )
            .unwrap();
            let LoadedFile::Text(document) = result else {
                panic!("lost the missing text draft")
            };
            assert_eq!(document.preview.text.as_ref(), "unsaved text");
            assert!(!root.join(name).exists());
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn image_classification_keeps_pending_text_recovery_conflict() {
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        let png = include_bytes!("../../codecs/src/image_preview/fixtures/alpha.png");
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        let project = repo.add_root(&project_id, "root", &root).unwrap();
        let source = ProjectFileId::new(project.roots()[0].id(), "notes".into());
        fs::write(root.join("notes"), "original").unwrap();
        let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
        recovery
            .record_draft(&project, &source, "original", "unsaved text", None)
            .unwrap();
        fs::write(root.join("notes"), png).unwrap();
        let binding = repo.open(&project_id).unwrap().roots()[0].binding();
        let result = load_file(Ok(repo), Ok(recovery), project_id, &source, &binding).unwrap();
        let LoadedFile::Text(document) = result else {
            panic!("lost the existing text draft")
        };
        assert_eq!(document.preview.text.as_ref(), "unsaved text");
        assert_eq!(fs::read(root.join("notes")).unwrap(), png);
    }

    #[test]
    fn preview_open_errors_are_reported_without_tabs() {
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("binary.yml"), b"binary\0\xff").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project = repo.create("test").unwrap();
        repo.add_root(&project.id(), "root", &root).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project.id()));
        let rows = state.model().project.unwrap().rows;
        let file = rows
            .iter()
            .find_map(|row| match row.id {
                TreeId::File(id) => Some(id),
                _ => None,
            })
            .unwrap();
        action(&mut state, &repo, Action::OpenFile(file));
        assert!(state.model().editor.tabs.is_empty());
        assert!(state.project_status().is_some());
    }

    #[test]
    fn root_repair_dispatch_preserves_other_tabs_and_rejects_stale_drop() {
        use crate::localization::Key;
        let sandbox = Sandbox::new();
        let old = sandbox.0.join("old");
        let moved = sandbox.0.join("moved");
        let healthy = sandbox.0.join("healthy");
        let empty = sandbox.0.join("empty");
        for path in [&old, &healthy, &empty] {
            fs::create_dir(path).unwrap();
        }
        fs::write(old.join("same.yml"), "moved: true").unwrap();
        fs::write(healthy.join("same.yml"), "healthy: true").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let id = repo.create("Repair").unwrap().id();
        let project = repo.add_root(&id, "Moved", &old).unwrap();
        let root = project.roots()[0].id();
        let project = repo.add_root(&id, "Healthy", &healthy).unwrap();
        let other = project.roots()[1].id();
        let project = repo.add_root(&id, "Empty", &empty).unwrap();
        let empty_id = project.roots()[2].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(id));
        let old_panel = state.model().project.unwrap();
        let old_drop = state.import_target(old_panel.epoch, root, None).unwrap();
        let TreeId::File(old_file) = old_panel.rows[0].id else {
            panic!("expected file")
        };
        action(&mut state, &repo, Action::OpenFile(old_file));
        action(&mut state, &repo, Action::SelectRoot(other));
        let TreeId::File(other_file) = state.model().project.unwrap().rows[0].id else {
            panic!("expected file")
        };
        action(&mut state, &repo, Action::OpenFile(other_file));
        fs::rename(&old, &moved).unwrap();
        action(&mut state, &repo, Action::SelectRoot(root));
        action(&mut state, &repo, Action::RetryRoot(root));
        let repair = state.model().project.unwrap();
        assert!(repair.rows.is_empty());
        assert!(matches!(
            repair.repair.unwrap().1.health,
            Some(Key::ProjectRootMissing)
        ));
        assert!(state.import_target(repair.epoch, root, None).is_none());
        action(&mut state, &repo, Action::ChangeRootPath(root));
        project_action(&mut state, &repo, ProjectAction::Close);
        assert_eq!(repo.open(&id).unwrap(), project);
        action(&mut state, &repo, Action::ChangeRootPath(root));
        project_action(
            &mut state,
            &repo,
            ProjectAction::EditRootPath(healthy.to_string_lossy().into()),
        );
        project_action(&mut state, &repo, ProjectAction::ConfirmRootChange);
        assert!(matches!(
            state.project_manager_model().unwrap().notice,
            Some(Key::ProjectDuplicateRootPath)
        ));
        project_action(
            &mut state,
            &repo,
            ProjectAction::EditRootPath(moved.to_string_lossy().into()),
        );
        project_action(&mut state, &repo, ProjectAction::ConfirmRootChange);
        let panel = state.model().project.unwrap();
        assert!(panel.repair.is_none());
        assert_eq!(panel.root_revision, 1);
        let TreeId::File(new_file) = panel.rows[0].id else {
            panic!("expected file")
        };
        assert_ne!(new_file, old_file);
        assert_eq!(
            state
                .model()
                .editor
                .tabs
                .iter()
                .map(|tab| tab.id)
                .collect::<Vec<_>>(),
            [other_file]
        );
        assert_eq!(
            state.model().editor.document.unwrap().document.line(0),
            "healthy: true"
        );
        assert!(!state.import_target_current(&old_drop));
        assert_eq!(
            state.import_dropped(old_drop, vec![healthy.join("same.yml")]),
            Effect::None
        );
        action(&mut state, &repo, Action::OpenFile(new_file));
        assert_eq!(
            state.model().editor.document.unwrap().document.line(0),
            "moved: true"
        );
        action(&mut state, &repo, Action::RemoveServerRoot(root));
        project_action(&mut state, &repo, ProjectAction::ConfirmRootChange);
        assert_eq!(state.model().editor.tabs[0].id, other_file);
        action(&mut state, &repo, Action::SelectRoot(empty_id));
        let panel = state.model().project.unwrap();
        assert!(panel.rows.is_empty() && panel.repair.is_none());
        fs::rename(&empty, sandbox.0.join("removed-empty")).unwrap();
        action(&mut state, &repo, Action::RetryRoot(empty_id));
        assert!(state.model().project.unwrap().repair.is_some());
        action(&mut state, &repo, Action::RemoveServerRoot(empty_id));
        project_action(&mut state, &repo, ProjectAction::ConfirmRootChange);
        action(&mut state, &repo, Action::RemoveServerRoot(other));
        project_action(&mut state, &repo, ProjectAction::ConfirmRootChange);
        assert!(repo.open(&id).unwrap().roots().is_empty());
        assert!(state.model().toolbar.roots.is_empty());
        assert!(state.model().project.unwrap().root.is_none());
        assert!(state.model().editor.tabs.is_empty());
        assert_eq!(
            fs::read_to_string(moved.join("same.yml")).unwrap(),
            "moved: true"
        );
        assert_eq!(
            fs::read_to_string(healthy.join("same.yml")).unwrap(),
            "healthy: true"
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn stale_save_read_external_and_session_are_not_redirected_after_relink() {
        use crate::presentation::ExternalOpenTarget;
        use std::time::Instant;
        let sandbox = Sandbox::new();
        let old = sandbox.0.join("old");
        let new = sandbox.0.join("new");
        for dir in [&old, &new] {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("same.txt"), "same baseline").unwrap();
        }
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let id = repo.create("Repair").unwrap().id();
        let project = repo.add_root(&id, "Main", &old).unwrap();
        let root = project.roots()[0].id();
        let source = ProjectFileId::new(root, "same.txt".into());
        let journal = RecoveryRepository::new(sandbox.0.join("drafts"));
        let mut workspace = scan_project(&project);
        let file = workspace.file_ids()[0];
        assert!(workspace.accept_loaded_file(
            file,
            LoadedFile::Text(Box::new(LoadedDocument::new(
                "same baseline".into(),
                Ok(None),
                source.relative_path()
            )))
        ));
        let old_session = workspace.session_state().unwrap();
        let model = workspace.editor_buffer_view(file).unwrap();
        let revision = model.revision;
        let input = crate::presentation::EditorBatch {
            id: file,
            epoch: workspace.epoch(),
            generation: workspace.edit_generation(file),
            revision,
            commands: vec![crate::presentation::EditorInput::ReplaceRange {
                range: 0.."same baseline".len(),
                text: "new edit".into(),
            }],
        };
        assert!(
            workspace
                .apply_editor_batch(input, Instant::now())
                .text_changed
        );
        assert!(workspace.stale_exit_files(&[file]).is_none());
        let job = workspace.next_save(Instant::now(), true).0.unwrap();
        let linked = RootMaintenance::new(&repo, &journal)
            .relink(&project, root, &new)
            .unwrap();
        let result = execute_save(Ok(repo.clone()), Ok(journal.clone()), job);
        assert_eq!(result.result, Err(ProjectError::RootBindingChanged));
        assert!(workspace.finish_save(result));
        assert!(workspace.tab_has_pending_data(file));
        assert_eq!(workspace.document(file).unwrap().text.as_ref(), "new edit");
        assert_eq!(workspace.stale_exit_files(&[file]), Some(vec![file]));
        assert_eq!(
            workspace.stale_draft_text(file).as_deref(),
            Some("new edit")
        );
        assert!(journal.list(&linked).unwrap().is_empty());
        assert!(matches!(
            load_file(
                Ok(repo.clone()),
                Ok(journal.clone()),
                id,
                &source,
                &project.roots()[0].binding()
            ),
            Err(ImagePreviewError::Project(ProjectError::RootBindingChanged))
        ));
        let request = ExternalOpenRequest {
            project: id,
            source: source.clone(),
            binding: project.roots()[0].binding(),
            target: ExternalOpenTarget::FileManager,
        };
        assert_eq!(
            execute_external_open(Ok(repo.clone()), request, |resolve, _| {
                let _ = resolve()?;
                panic!("stale launch")
            }),
            Err(ExternalOpenError::FileUnavailable)
        );
        let mut fresh = scan_project(&linked);
        assert!(fresh.restore_session(&linked, &old_session, |_| panic!("stale session read")));
        assert!(fresh.open_files().is_empty());
        assert_eq!(
            fs::read_to_string(new.join("same.txt")).unwrap(),
            "same baseline"
        );
        assert_eq!(
            fs::read_to_string(old.join("same.txt")).unwrap(),
            "same baseline"
        );
    }

    #[test]
    fn stale_add_rejects_catalog_change_without_retargeting_old_rows() {
        use crate::{
            localization::Key,
            presentation::{ExternalOpenTarget, FilePathKind},
        };
        let sandbox = Sandbox::new();
        let old = sandbox.0.join("old");
        let new = sandbox.0.join("new");
        let extra = sandbox.0.join("extra");
        for dir in [&old, &new, &extra] {
            fs::create_dir(dir).unwrap();
        }
        fs::write(old.join("same.txt"), "old").unwrap();
        fs::write(new.join("same.txt"), "new").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project = repo.create("Repair").unwrap();
        let project = repo.add_root(&project.id(), "Main", &old).unwrap();
        let root = project.roots()[0].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project.id()));
        let TreeId::File(file) = state.model().project.unwrap().rows[0].id else {
            panic!("expected text")
        };
        let another = ProjectRepository::new(repo.storage_path().to_path_buf());
        let recovery = RecoveryRepository::new(sandbox.0.join("drafts"));
        let current = RootMaintenance::new(&another, &recovery)
            .relink(&project, root, &new)
            .unwrap();
        action(&mut state, &repo, Action::AddServerRoot);
        project_action(
            &mut state,
            &repo,
            ProjectAction::EditRootName("Extra".into()),
        );
        project_action(
            &mut state,
            &repo,
            ProjectAction::EditRootPath(extra.to_string_lossy().into()),
        );
        project_action(&mut state, &repo, ProjectAction::AddRoot);
        assert!(matches!(
            state.project_manager_model().unwrap().notice,
            Some(Key::ProjectRootBindingChanged)
        ));
        assert_eq!(repo.open(&project.id()).unwrap(), current);
        assert!(!extra.join(".msstudio").exists());
        project_action(&mut state, &repo, ProjectAction::Close);
        assert_eq!(
            state.dispatch(Action::CopyFilePath(file, FilePathKind::Absolute)),
            Effect::Clipboard(old.join("same.txt").to_string_lossy().into())
        );
        let Effect::OpenExternal(request) = state.dispatch(Action::OpenFileExternally(
            file,
            ExternalOpenTarget::FileManager,
        )) else {
            panic!("expected action")
        };
        assert_eq!(
            execute_external_open(Ok(repo.clone()), request, |resolve, _| {
                let _ = resolve()?;
                panic!("retargeted old row")
            }),
            Err(ExternalOpenError::FileUnavailable)
        );
    }

    #[test]
    fn missing_file_does_not_mark_healthy_root_but_missing_root_does() {
        use crate::localization::Key;
        let sandbox = Sandbox::new();
        let dir = sandbox.0.join("server");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("first.txt"), "one").unwrap();
        fs::write(dir.join("second.txt"), "two").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project = repo.create("Repair").unwrap();
        let project = repo.add_root(&project.id(), "Main", &dir).unwrap();
        let root = project.roots()[0].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project.id()));
        let panel = state.model().project.unwrap();
        let (TreeId::File(first), TreeId::File(second)) = (panel.rows[0].id, panel.rows[1].id)
        else {
            panic!("expected two files")
        };
        fs::remove_file(dir.join("first.txt")).unwrap();
        action(&mut state, &repo, Action::OpenFile(first));
        assert!(state.model().project.unwrap().repair.is_none());
        let stale_drop = state.import_target(panel.epoch, root, None).unwrap();
        fs::rename(&dir, sandbox.0.join("relocated")).unwrap();
        action(&mut state, &repo, Action::OpenFile(second));
        assert!(matches!(
            state.model().project.unwrap().repair.unwrap().1.health,
            Some(Key::ProjectRootMissing)
        ));
        assert!(!state.import_target_current(&stale_drop));
        fs::rename(sandbox.0.join("relocated"), &dir).unwrap();
        action(&mut state, &repo, Action::RetryRoot(root));
        let panel = state.model().project.unwrap();
        let target = state.import_target(panel.epoch, root, None).unwrap();
        fs::rename(&dir, sandbox.0.join("relocated")).unwrap();
        let incoming = sandbox.0.join("incoming.txt");
        fs::write(&incoming, "copy source").unwrap();
        let effect = state.import_dropped(target, vec![incoming.clone()]);
        complete(&mut state, &repo, effect);
        assert!(state.model().project.unwrap().repair.is_some());
        assert_eq!(fs::read_to_string(incoming).unwrap(), "copy source");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn deletion_dispatch_modal_cancel_dirty_and_clean_tab_reconciliation() {
        use crate::{
            localization::Key,
            presentation::{
                DeleteDecision, ExternalOpenTarget, ProjectMenuEntry, project_row_menu,
            },
        };
        let sandbox = Sandbox::new();
        let game = sandbox.0.join("game");
        let proxy = sandbox.0.join("proxy");
        fs::create_dir_all(game.join("folder")).unwrap();
        fs::create_dir(&proxy).unwrap();
        fs::write(game.join("same.txt"), "first").unwrap();
        fs::write(proxy.join("same.txt"), "other").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project = repo.create("Delete").unwrap();
        let project = repo.add_root(&project.id(), "Game", &game).unwrap();
        let project = repo.add_root(&project.id(), "Proxy", &proxy).unwrap();
        let game_id = project.roots()[0].id();
        let proxy_id = project.roots()[1].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project.id()));
        let panel = state.model().project.unwrap();
        let folder = panel
            .rows
            .iter()
            .find(|row| matches!(row.id, TreeId::Folder(_)))
            .unwrap();
        assert!(project_row_menu(&state, folder).iter().any(|entry| matches!(entry, ProjectMenuEntry::Command(c) if matches!(c.action, Action::PrepareTreeBatch(_, crate::presentation::BatchCommand::Delete)))));
        let TreeId::File(first) = panel
            .rows
            .iter()
            .find(|row| row.label.as_ref() == "same.txt")
            .unwrap()
            .id
        else {
            panic!("expected a file")
        };
        let target = state.import_target(panel.epoch, game_id, None).unwrap();
        action(&mut state, &repo, Action::OpenFile(first));
        action(&mut state, &repo, Action::SelectRoot(proxy_id));
        let TreeId::File(other) = state.model().project.unwrap().rows[0].id else {
            panic!("expected other file")
        };
        action(&mut state, &repo, Action::OpenFile(other));
        action(&mut state, &repo, Action::SelectRoot(game_id));
        let effect = state.dispatch(Action::PrepareDelete(first));
        assert!(matches!(
            effect,
            Effect::Project(ProjectOperation::PrepareDelete(_))
        ));
        assert!(state.delete_progress().is_some());
        assert!(state.import_target(panel.epoch, game_id, None).is_none());
        assert_eq!(
            state.import_dropped(target.clone(), vec![proxy.join("same.txt")]),
            Effect::None
        );
        assert_eq!(state.dispatch(Action::ManageProjects), Effect::None);
        assert_eq!(
            state.dispatch(Action::OpenFileExternally(
                first,
                ExternalOpenTarget::FileManager
            )),
            Effect::None
        );
        assert_eq!(state.dispatch(Action::SelectRoot(proxy_id)), Effect::None);
        complete(&mut state, &repo, effect);
        let dialog = state.delete_dialog_model().unwrap();
        assert_eq!(dialog.path, "same.txt");
        assert_eq!(dialog.root, "Game");
        assert!(!repo.storage_path().join("Trash").exists());
        assert_eq!(state.dispatch(dialog.cancel), Effect::Changed);
        assert!(state.delete_dialog_model().is_none() && game.join("same.txt").exists());
        action(&mut state, &repo, Action::OpenFile(first));
        assert!(state.update_text(first, "draft edit".into(), std::time::Instant::now()));
        assert_eq!(
            state.dispatch(Action::PrepareDelete(first)),
            Effect::Changed
        );
        assert!(matches!(
            state.project_status(),
            Some((Key::ProjectDeleteHasDraft, true))
        ));
        let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
        // Нормальное автосохранение делает файл снова допустимым к удалению.
        for _ in 0..2 {
            let job = state.next_save(std::time::Instant::now(), true).0.unwrap();
            let result = execute_save(Ok(repo.clone()), Ok(recovery.clone()), job);
            assert_eq!(result.result, Ok(()));
            assert!(state.finish_save(result));
        }
        action(&mut state, &repo, Action::PrepareDelete(first));
        let dialog = state.delete_dialog_model().unwrap();
        let effect = state.dispatch(dialog.confirm);
        assert!(matches!(
            effect,
            Effect::Project(ProjectOperation::MoveToTrash { .. })
        ));
        assert!(state.delete_moving());
        assert_eq!(state.dispatch(Action::ManageProjects), Effect::None);
        assert_eq!(
            state.dispatch(Action::ResolveDelete(DeleteDecision::Cancel)),
            Effect::None
        );
        assert_eq!(
            state.dispatch(Action::Window(crate::presentation::WindowAction::Close)),
            Effect::None
        );
        complete(&mut state, &repo, effect);
        assert!(!game.join("same.txt").exists());
        assert_eq!(fs::read_to_string(proxy.join("same.txt")).unwrap(), "other");
        let tabs = state.model().editor.tabs;
        assert_eq!(tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(), [other]);
        assert!(
            state
                .model()
                .project
                .unwrap()
                .rows
                .iter()
                .all(|row| row.label.as_ref() != "same.txt")
        );
        assert!(matches!(
            state.project_status(),
            Some((Key::ProjectFileTrashed, true))
        ));
        assert!(!state.delete_moving());
        let trash_files = repo.storage_path().join("Trash/files");
        let moved = fs::read_dir(trash_files)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(fs::read_to_string(moved).unwrap(), "draft edit");
        assert_eq!(repo.open(&project.id()).unwrap(), project);
    }
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn internal_move_dispatch_cancel_commit_preserves_tab_order_and_other_root() {
        use crate::{
            localization::Key,
            presentation::{ExternalOpenTarget, MoveDecision, TreeMoveIntent},
        };
        let sandbox = Sandbox::new();
        let game = sandbox.0.join("game");
        let proxy = sandbox.0.join("proxy");
        fs::create_dir_all(game.join("dest")).unwrap();
        fs::create_dir(&proxy).unwrap();
        fs::write(game.join("same.txt"), "source").unwrap();
        fs::write(proxy.join("same.txt"), "other").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project = repo.create("Move").unwrap();
        let project = repo.add_root(&project.id(), "Game", &game).unwrap();
        let project = repo.add_root(&project.id(), "Proxy", &proxy).unwrap();
        let game_id = project.roots()[0].id();
        let proxy_id = project.roots()[1].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project.id()));
        let panel = state.model().project.unwrap();
        let folder = panel
            .rows
            .iter()
            .find_map(|row| match row.id {
                TreeId::Folder(id) => Some(id),
                _ => None,
            })
            .unwrap();
        let first = panel
            .rows
            .iter()
            .find_map(|row| match row.id {
                TreeId::File(id) => Some(id),
                _ => None,
            })
            .unwrap();
        action(&mut state, &repo, Action::OpenFile(first));
        action(&mut state, &repo, Action::SelectRoot(proxy_id));
        let TreeId::File(other) = state.model().project.unwrap().rows[0].id else {
            panic!("proxy file");
        };
        action(&mut state, &repo, Action::OpenFile(other));
        action(&mut state, &repo, Action::SelectRoot(game_id));
        action(&mut state, &repo, Action::OpenFile(first));
        let seed = state.tree_move_seed(first).unwrap();
        let intent = TreeMoveIntent {
            seed,
            folder: Some(folder),
        };
        assert!(!state.tree_move_target_valid(TreeMoveIntent { seed, folder: None }));
        let target = state.import_target(panel.epoch, game_id, None).unwrap();
        let effect = state.dispatch(Action::PrepareMove(intent));
        assert!(matches!(
            effect,
            Effect::Project(ProjectOperation::PrepareMove(_))
        ));
        assert!(state.move_progress().is_some());
        assert_eq!(state.dispatch(Action::ManageProjects), Effect::None);
        assert_eq!(state.dispatch(Action::SelectRoot(proxy_id)), Effect::None);
        assert_eq!(
            state.dispatch(Action::OpenFileExternally(
                first,
                ExternalOpenTarget::FileManager
            )),
            Effect::None
        );
        assert_eq!(
            state.import_dropped(target.clone(), vec![proxy.join("same.txt")]),
            Effect::None
        );
        assert!(state.import_target_current(&target));
        complete(&mut state, &repo, effect);
        let dialog = state.move_dialog_model().unwrap();
        assert_eq!(dialog.source, "same.txt");
        assert_eq!(
            dialog.destination,
            std::path::Path::new("dest")
                .join("same.txt")
                .to_str()
                .unwrap()
        );
        assert_eq!(state.dispatch(dialog.cancel), Effect::Changed);
        assert!(game.join("same.txt").exists() && !game.join("dest/same.txt").exists());

        assert!(state.update_text(first, "dirty text".into(), std::time::Instant::now()));
        assert_eq!(state.dispatch(Action::PrepareMove(intent)), Effect::Changed);
        assert!(matches!(
            state.project_status(),
            Some((Key::ProjectMoveHasDraft, true))
        ));
        let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
        for _ in 0..2 {
            let job = state.next_save(std::time::Instant::now(), true).0.unwrap();
            let result = execute_save(Ok(repo.clone()), Ok(recovery.clone()), job);
            assert_eq!(result.result, Ok(()));
            assert!(state.finish_save(result));
        }
        action(&mut state, &repo, Action::PrepareMove(intent));
        let dialog = state.move_dialog_model().unwrap();
        let effect = state.dispatch(dialog.confirm);
        assert!(matches!(
            effect,
            Effect::Project(ProjectOperation::MoveFile { .. })
        ));
        assert!(state.file_mutation_running());
        assert_eq!(
            state.dispatch(Action::ResolveMove(MoveDecision::Cancel)),
            Effect::None
        );
        assert_eq!(
            state.dispatch(Action::Window(crate::presentation::WindowAction::Close)),
            Effect::None
        );
        complete(&mut state, &repo, effect);
        assert!(!game.join("same.txt").exists());
        assert_eq!(
            fs::read_to_string(game.join("dest/same.txt")).unwrap(),
            "dirty text"
        );
        assert_eq!(fs::read_to_string(proxy.join("same.txt")).unwrap(), "other");
        assert!(state.tree_move_seed(first).is_none());
        let tabs = state.model().editor.tabs;
        assert_eq!(tabs.len(), 2);
        let moved = tabs[0].id;
        assert_ne!(moved, first);
        assert_eq!(tabs[1].id, other);
        assert!(tabs[0].selected);
        assert_eq!(
            state.dispatch(Action::CopyFilePath(
                moved,
                crate::presentation::FilePathKind::Absolute
            )),
            Effect::Clipboard(game.join("dest").join("same.txt").to_str().unwrap().into())
        );
        let load = state.request_active_deferred();
        complete(&mut state, &repo, load);
        assert!(state.model().editor.document.is_some());
        assert_eq!(repo.open(&project.id()).unwrap(), project);
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn moved_root_during_confirmation_uses_existing_repair_state() {
        use crate::{localization::Key, presentation::TreeMoveIntent};
        let sandbox = Sandbox::new();
        let game = sandbox.0.join("game");
        fs::create_dir_all(game.join("dest")).unwrap();
        fs::write(game.join("x.txt"), "source").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project = repo.create("Move").unwrap();
        let project = repo.add_root(&project.id(), "Game", &game).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project.id()));
        let panel = state.model().project.unwrap();
        let folder = panel
            .rows
            .iter()
            .find_map(|row| match row.id {
                TreeId::Folder(id) => Some(id),
                _ => None,
            })
            .unwrap();
        let first = panel
            .rows
            .iter()
            .find_map(|row| match row.id {
                TreeId::File(id) => Some(id),
                _ => None,
            })
            .unwrap();
        let seed = state.tree_move_seed(first).unwrap();
        action(
            &mut state,
            &repo,
            Action::PrepareMove(TreeMoveIntent {
                seed,
                folder: Some(folder),
            }),
        );
        let dialog = state.move_dialog_model().unwrap();
        let relocated = sandbox.0.join("relocated");
        fs::rename(&game, &relocated).unwrap();
        action(&mut state, &repo, dialog.confirm);
        assert!(matches!(
            state.model().project.unwrap().repair.unwrap().1.health,
            Some(Key::ProjectRootMissing)
        ));
        assert_eq!(
            fs::read_to_string(relocated.join("x.txt")).unwrap(),
            "source"
        );
        assert!(!relocated.join("dest/x.txt").exists());
    }
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn tree_copy_paste_cross_root_context_and_keyboard_share_internal_clipboard() {
        use crate::{
            localization::Key,
            presentation::{
                FilePathKind, ProjectMenuEntry, project_background_menu, project_row_menu,
            },
        };
        let sandbox = Sandbox::new();
        let game = sandbox.0.join("game");
        let proxy = sandbox.0.join("proxy");
        fs::create_dir_all(game.join("empty")).unwrap();
        fs::create_dir_all(proxy.join("folder")).unwrap();
        fs::write(game.join("same.txt"), "source").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project = repo.create("copy").unwrap();
        let project = repo.add_root(&project.id(), "Game", &game).unwrap();
        let project = repo.add_root(&project.id(), "Proxy", &proxy).unwrap();
        let proxy_id = project.roots()[1].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project.id()));
        let panel = state.model().project.unwrap();
        let source = panel
            .rows
            .iter()
            .find(|row| row.label.as_ref() == "same.txt")
            .unwrap();
        let TreeId::File(source_id) = source.id else {
            panic!("source");
        };
        let empty = panel
            .rows
            .iter()
            .find(|row| row.label.as_ref() == "empty")
            .unwrap();
        let TreeId::Folder(empty_id) = empty.id else {
            panic!("folder");
        };
        action(&mut state, &repo, Action::OpenFile(source_id));
        action(&mut state, &repo, source.select_action);
        assert!(state.file_keyboard_focus());
        let keys = state.tree_clipboard_actions(true, false);
        assert_eq!(keys, [Action::CopyTreeFile(source_id)]);
        action(&mut state, &repo, keys[0]);
        assert!(matches!(
            state.project_status(),
            Some((Key::ProjectCopyReady, true))
        ));
        let commands = project_row_menu(&state, empty);
        let [
            ProjectMenuEntry::Submenu { .. },
            ProjectMenuEntry::Separator,
            ProjectMenuEntry::Command(cut),
            ProjectMenuEntry::Command(path),
            ProjectMenuEntry::Command(folder_paste),
            ProjectMenuEntry::Separator,
            ProjectMenuEntry::Command(rename),
            ProjectMenuEntry::Command(delete),
        ] = commands.as_slice()
        else {
            panic!("empty folder menu")
        };
        assert!(matches!(
            cut.action,
            Action::PrepareTreeBatch(_, crate::presentation::BatchCommand::Cut)
        ));
        assert!(matches!(
            delete.action,
            Action::PrepareTreeBatch(_, crate::presentation::BatchCommand::Delete)
        ));
        assert_eq!(rename.action, Action::RenameEntry(empty.id));
        assert_eq!(path.action, Action::OpenTreePathPicker(empty.id));
        assert_eq!(folder_paste.action, Action::PasteTreeFile(Some(empty.id)));
        assert_eq!(state.dispatch(path.action), Effect::Changed);
        assert_eq!(
            state.dispatch(Action::ChooseTreePath(FilePathKind::Relative)),
            Effect::Clipboard("empty".into())
        );
        assert!(state.tree_path_picker_model().is_none());
        let paste = commands
            .iter()
            .find_map(|entry| match entry {
                ProjectMenuEntry::Command(c)
                    if c.enabled
                        && c.action == Action::PasteTreeFile(Some(TreeId::Folder(empty_id))) =>
                {
                    Some(c.action)
                }
                _ => None,
            })
            .expect("paste into empty folder");
        action(&mut state, &repo, paste);
        assert_eq!(
            fs::read_to_string(game.join("empty/same.txt")).unwrap(),
            "source"
        );
        assert_eq!(fs::read_to_string(game.join("same.txt")).unwrap(), "source");
        assert!(
            state
                .model()
                .editor
                .tabs
                .iter()
                .any(|tab| tab.id == source_id)
        );
        action(&mut state, &repo, Action::SelectRoot(proxy_id));
        let epoch = state.model().project.unwrap().epoch;
        action(
            &mut state,
            &repo,
            Action::ClearTreeSelection(crate::workspace::TreePanel::Files, proxy_id, epoch),
        );
        let root_menu = project_background_menu(&state, None).unwrap();
        let [
            ProjectMenuEntry::Submenu { .. },
            ProjectMenuEntry::Separator,
            ProjectMenuEntry::Command(paste),
        ] = root_menu.as_slice()
        else {
            panic!("root targets")
        };
        assert!(paste.enabled);
        assert_eq!(paste.action, Action::PasteTreeFile(None));
        action(&mut state, &repo, paste.action);
        assert_eq!(
            fs::read_to_string(proxy.join("same.txt")).unwrap(),
            "source"
        );
        let epoch = state.model().project.unwrap().epoch;
        action(
            &mut state,
            &repo,
            Action::ClearTreeSelection(crate::workspace::TreePanel::Files, proxy_id, epoch),
        );
        let keys = state.tree_clipboard_actions(false, true);
        action(&mut state, &repo, keys[0]);
        assert!(matches!(
            state.project_status(),
            Some((Key::ProjectCopyExists, true))
        ));
        assert_eq!(
            fs::read_to_string(proxy.join("same.txt")).unwrap(),
            "source"
        );
        assert_eq!(repo.open(&project.id()).unwrap(), project);
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn tree_undo_modal_cancel_confirm_conflict_forget_and_import_barrier() {
        use crate::{
            localization::Key,
            presentation::{PanelId, UndoDecision},
        };
        let sandbox = Sandbox::new();
        let game = sandbox.0.join("game");
        fs::create_dir_all(game.join("dest")).unwrap();
        fs::write(game.join("x.txt"), "source").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project = repo.create("undo").unwrap();
        let project = repo.add_root(&project.id(), "Game", &game).unwrap();
        let root = project.roots()[0].id();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project.id()));
        let panel = state.model().project.unwrap();
        let file = panel
            .rows
            .iter()
            .find_map(|r| match r.id {
                TreeId::File(id) => Some(id),
                _ => None,
            })
            .unwrap();
        let folder = panel
            .rows
            .iter()
            .find_map(|r| match r.id {
                TreeId::Folder(id) => Some(id),
                _ => None,
            })
            .unwrap();
        action(
            &mut state,
            &repo,
            Action::SelectTreeNode(TreeId::File(file)),
        );
        action(&mut state, &repo, Action::CopyTreeFile(file));
        action(
            &mut state,
            &repo,
            Action::PasteTreeFile(Some(TreeId::Folder(folder))),
        );
        assert!(game.join("dest/x.txt").exists());
        action(&mut state, &repo, Action::FocusPanel(PanelId::Project));
        assert_eq!(state.dispatch(Action::UndoTreeFile), Effect::Changed);
        let dialog = state.undo_dialog_model().unwrap();
        assert_eq!(dialog.path, "dest/x.txt");
        assert!(dialog.error.is_none() && dialog.forget.is_none());
        assert_eq!(state.dispatch(Action::ManageProjects), Effect::None);
        assert!(state.import_target(panel.epoch, root, None).is_none());
        assert_eq!(state.dispatch(dialog.cancel), Effect::Changed);
        assert!(game.join("dest/x.txt").exists());
        state.dispatch(Action::UndoTreeFile);
        let dialog = state.undo_dialog_model().unwrap();
        let effect = state.dispatch(dialog.confirm);
        assert!(matches!(
            effect,
            Effect::Project(ProjectOperation::UndoFile(_))
        ));
        assert!(state.file_mutation_running());
        assert_eq!(
            state.dispatch(Action::Window(crate::presentation::WindowAction::Close)),
            Effect::None
        );
        complete(&mut state, &repo, effect);
        assert!(!game.join("dest/x.txt").exists());
        assert_eq!(fs::read_to_string(game.join("x.txt")).unwrap(), "source");
        assert_eq!(state.dispatch(Action::UndoTreeFile), Effect::Changed);
        assert!(matches!(
            state.project_status(),
            Some((Key::ProjectUndoEmpty, true))
        ));

        action(
            &mut state,
            &repo,
            Action::PasteTreeFile(Some(TreeId::Folder(folder))),
        );
        fs::write(game.join("dest/x.txt"), "external edit").unwrap();
        state.dispatch(Action::UndoTreeFile);
        let dialog = state.undo_dialog_model().unwrap();
        action(&mut state, &repo, dialog.confirm);
        let failed = state.undo_dialog_model().unwrap();
        assert!(matches!(failed.error, Some(Key::ProjectUndoChanged)));
        assert_eq!(
            fs::read_to_string(game.join("dest/x.txt")).unwrap(),
            "external edit"
        );
        assert_eq!(state.dispatch(failed.forget.unwrap()), Effect::Changed);
        assert!(state.undo_dialog_model().is_none());
        assert!(matches!(
            state.project_status(),
            Some((Key::ProjectUndoForgotten, true))
        ));

        fs::remove_file(game.join("dest/x.txt")).unwrap();
        action(
            &mut state,
            &repo,
            Action::PasteTreeFile(Some(TreeId::Folder(folder))),
        );
        let incoming = sandbox.0.join("external.txt");
        fs::write(&incoming, "import").unwrap();
        let target = state.import_target(panel.epoch, root, None).unwrap();
        let effect = state.import_dropped(target, vec![incoming]);
        complete(&mut state, &repo, effect);
        assert!(game.join("external.txt").exists());
        assert_eq!(state.dispatch(Action::UndoTreeFile), Effect::Changed);
        assert!(state.undo_dialog_model().is_none());
        assert!(matches!(
            state.project_status(),
            Some((Key::ProjectUndoEmpty, true))
        ));
        assert!(game.join("dest/x.txt").exists());
        assert_eq!(
            state.dispatch(Action::ResolveUndo(UndoDecision::Forget)),
            Effect::None
        );
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn undo_refused_external_collision_refreshes_tree_and_missing_root_repairs() {
        use crate::{localization::Key, presentation::PanelId};
        let sandbox = Sandbox::new();
        let game = sandbox.0.join("game");
        fs::create_dir_all(game.join("dest")).unwrap();
        fs::write(game.join("x.txt"), "source").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project = repo.create("undo").unwrap();
        let project = repo.add_root(&project.id(), "Game", &game).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project.id()));
        let initial = state.model().project.unwrap();
        let file = initial
            .rows
            .iter()
            .find_map(|r| match r.id {
                TreeId::File(id) => Some(id),
                _ => None,
            })
            .unwrap();
        let folder = initial
            .rows
            .iter()
            .find_map(|r| match r.id {
                TreeId::Folder(id) => Some(id),
                _ => None,
            })
            .unwrap();
        action(
            &mut state,
            &repo,
            Action::SelectTreeNode(TreeId::File(file)),
        );
        action(&mut state, &repo, Action::PrepareDelete(file));
        let confirm = state.delete_dialog_model().unwrap().confirm;
        action(&mut state, &repo, confirm);
        assert!(!game.join("x.txt").exists());
        fs::write(game.join("x.txt"), "external").unwrap();
        action(&mut state, &repo, Action::FocusPanel(PanelId::Project));
        state.dispatch(Action::UndoTreeFile);
        let confirm = state.undo_dialog_model().unwrap().confirm;
        action(&mut state, &repo, confirm);
        let refused = state.undo_dialog_model().unwrap();
        assert!(matches!(refused.error, Some(Key::ProjectUndoExists)));
        state.dispatch(refused.cancel);
        assert!(
            state
                .model()
                .project
                .unwrap()
                .rows
                .iter()
                .any(|r| r.label.as_ref() == "x.txt")
        );
        assert_eq!(fs::read_to_string(game.join("x.txt")).unwrap(), "external");
        let file = state
            .model()
            .project
            .unwrap()
            .rows
            .iter()
            .find_map(|r| match r.id {
                TreeId::File(id) => Some(id),
                _ => None,
            })
            .unwrap();
        action(&mut state, &repo, Action::CopyTreeFile(file));
        action(
            &mut state,
            &repo,
            Action::PasteTreeFile(Some(TreeId::Folder(folder))),
        );
        state.dispatch(Action::UndoTreeFile);
        let dialog = state.undo_dialog_model().unwrap();
        let moved = sandbox.0.join("relocated");
        fs::rename(&game, &moved).unwrap();
        action(&mut state, &repo, dialog.confirm);
        let refused = state.undo_dialog_model().unwrap();
        state.dispatch(refused.cancel);
        assert!(matches!(
            state.model().project.unwrap().repair.unwrap().1.health,
            Some(Key::ProjectRootMissing)
        ));
        assert_eq!(
            fs::read_to_string(moved.join("dest/x.txt")).unwrap(),
            "external"
        );
    }
}
