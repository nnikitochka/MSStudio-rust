//! Одноразовые фоновые операции. Файловая система не вызывается рендерами,
//! завершение будит egui ровно один раз; нет постоянного сканера/таймера.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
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
use crate::domain::projects::{
    BuildSnapshot, DirectoryWatcher, LaunchWarning, ProjectError, ProjectRepository,
    RecoveryRepository, ServerLaunch, ServerPreflight, TrashRepository, WatchDirectory, WatchEvent,
    WatchScope,
};
use crate::{
    presentation::{
        BuildRequest, DisplayLogPage, ExternalOpenError, ExternalOpenOutcome, ExternalOpenRequest,
        JavaCatalogEvent, JavaCatalogRequest, LargeReadRequest, LogOperation, LogRequest,
        LogResult, ProjectCompletion, ProjectOperation,
    },
    workspace::{NbtJob, NbtJobId, NbtOutcome, SaveJob, SaveResult},
};

mod batch;
mod deletion;
mod documents;
mod file_copy;
mod hocon_graph;
mod hocon_index;
pub(crate) mod hocon_load;
mod hocon_usages;
mod java_catalog;
mod language;
pub(crate) mod language_workspace;
mod movement;
mod naming;
mod nbt;
mod operations;
mod plugin_board;
mod storage;
mod undo;

#[cfg(any(test, feature = "test-support"))]
pub mod fixtures;
#[cfg(test)]
mod tests;

use documents::read_large_window;
use operations::execute;

pub struct ProjectIo {
    repository: Result<ProjectRepository, ProjectError>,
    pending: Option<Receiver<ProjectCompletion>>,
    java_catalog: java_catalog::CatalogIo,
    storage: storage::StorageIo,
    server_preflight_pending: Option<ServerPreflightJob>,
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
    plugin_board_pending: Option<plugin_board::Job>,
    language: language::LanguageIo,
    language_workspace: language_workspace::WorkspaceIo,
    hocon_pending: Option<Box<hocon_graph::Pending>>,
    hocon_index: Option<Box<hocon_index::Pending>>,
    opening_external: Option<Receiver<Result<ExternalOpenOutcome, ExternalOpenError>>>,
    recovery: Result<RecoveryRepository, ProjectError>,
    trash: Result<TrashRepository, ProjectError>,
    saving: Option<(SaveJob, Receiver<SaveResult>)>,
    nbt_pending: Option<(NbtJobId, Receiver<NbtOutcome>)>,
    queued: Option<ProjectOperation>,
}

struct ServerPreflightJob {
    id: u64,
    receiver: Receiver<Result<ServerPreflight, ProjectError>>,
    cancel: Arc<AtomicBool>,
}

impl Drop for ServerPreflightJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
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
                    Ok(mut watcher) => {
                        if directory == WatchDirectory::Build
                            && crate::extensions::languages::matching(std::path::Path::new(
                                "plugins/Skript/scripts/entry.sk",
                            ))
                            .is_some_and(|provider| provider.supports_workspace())
                        {
                            watcher.enable_script_inputs();
                        }
                        self.watcher = Some(watcher);
                    }
                    Err(_) => {
                        return scope.map(|(_, scope)| WatchEvent {
                            scope,
                            available: false,
                            hocon_only: false,
                            hocon: crate::domain::projects::HoconChanges::Rescan,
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
            java_catalog: java_catalog::CatalogIo::default(),
            storage: storage::StorageIo::default(),
            server_preflight_pending: None,
            completion_pending: None,
            large_pending: None,
            log_pending: None,
            log_watch: DirectorySubscription::default(),
            build_watch: DirectorySubscription::default(),
            build_pending: None,
            plugin_board_pending: None,
            language: language::LanguageIo::default(),
            language_workspace: Default::default(),
            hocon_pending: None,
            hocon_index: None,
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
        check_plugins: bool,
    ) -> bool {
        if self.server_preflight_pending.is_some() {
            return false;
        }
        let (sender, receiver) = mpsc::channel();
        let wake = context.wake.clone();
        let repository = self.repository.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        if std::thread::Builder::new()
            .name("msstudio-project-preflight".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    repository?.probe_server_launch(
                        &launch,
                        &approval,
                        check_plugins,
                        &worker_cancel,
                    )
                })
                .unwrap_or(Err(ProjectError::Io(std::io::ErrorKind::Other)));
                let _ = sender.send(result);
                wake();
            })
            .is_err()
        {
            return false;
        }
        self.server_preflight_pending = Some(ServerPreflightJob {
            id,
            receiver,
            cancel,
        });
        true
    }

    pub fn cancel_server_preflight(&self) {
        if let Some(job) = &self.server_preflight_pending {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn take_server_preflight(
        &mut self,
    ) -> Option<(u64, Result<ServerPreflight, ProjectError>)> {
        let job = self.server_preflight_pending.as_ref()?;
        let result = match job.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(ProjectError::Io(std::io::ErrorKind::Other)),
            Err(TryRecvError::Empty) => return None,
        };
        let id = job.id;
        self.server_preflight_pending = None;
        Some((id, result))
    }

    pub fn submit(&mut self, context: &IoHost, operation: ProjectOperation) {
        let operation = match operation {
            ProjectOperation::LoadJavaCatalog {
                task,
                kind,
                feature,
                force,
                signal,
            } => {
                self.java_catalog.submit(
                    context,
                    JavaCatalogRequest {
                        task,
                        kind,
                        feature,
                        force,
                        signal,
                    },
                );
                return;
            }
            operation => operation,
        };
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
                        wake.wake.as_ref(),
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

    pub fn java_catalog_pending(&self) -> bool {
        self.java_catalog.busy()
    }

    pub fn storage_pending(&self) -> bool {
        self.storage.pending()
    }

    pub fn submit_storage(
        &mut self,
        context: &IoHost,
        request: crate::presentation::StorageRequest,
    ) {
        self.storage.submit(context, request);
    }

    pub fn take_storage_completed(&mut self) -> Option<(u64, crate::presentation::StorageOutcome)> {
        self.storage.take_completed()
    }

    pub fn take_java_catalog_completed(&mut self, context: &IoHost) -> Option<JavaCatalogEvent> {
        self.java_catalog.take_completed(context)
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
        self.completion_pending.is_some() || self.language_completion_pending()
    }

    pub fn submit_key_completion(
        &mut self,
        context: &IoHost,
        request: crate::presentation::CompletionRequest,
    ) {
        debug_assert!(!self.completion_pending());
        if let Some((provider, preview)) = request.language_document() {
            self.submit_language_completion(context, provider, preview, request.target);
            return;
        }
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
        if self.language_completion_pending() {
            return self.take_language_completion();
        }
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
        // Анализ SNBT — только чтение снимка и барьер не удерживает.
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
                publish_save(sender, wake.wake, || {
                    documents::execute_save(repository, recovery, job)
                });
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

/// При панике освобождаем отправитель *до* пробуждения. UI получит ту же
/// ошибку разрыва канала, что при отказе запуска потока, и снимет барьер записи.
fn publish_save(
    sender: mpsc::Sender<SaveResult>,
    wake: Arc<dyn Fn() + Send + Sync>,
    work: impl FnOnce() -> SaveResult + std::panic::UnwindSafe,
) {
    if let Ok(value) = std::panic::catch_unwind(work)
        && sender.send(value).is_err()
    {
        return;
    }
    drop(sender);
    wake();
}
