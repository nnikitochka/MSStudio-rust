//! Тот же scoped filesystem watcher/инвентарь, что у дерева проекта.
//! Один worker/IPC на активный контекст. В очереди максимум один запрос,
//! во время печати диск не перечитывается. По закрытии вкладок worker завершается.
mod store;
use super::{IoHost, ProjectIo};
use crate::{
    domain::projects::{ProjectError, ProjectRepository, WatchScope},
    extensions::languages::Provider,
    localization::Key,
    presentation::{NotificationSource, Presentation, language::ActiveDocument},
    workspace::{
        FileId, HoconDependencyVersion, RootHealth, TextSource, Workspace,
        language_inventory::{DiskChanges, MAX_FILES},
    },
};
use msstudio_extensions::language as wire;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
};

#[derive(Clone)]
pub(crate) struct WorkspaceFile {
    pub symbols: Arc<wire::DocumentSymbols>,
    pub version: HoconDependencyVersion,
}

pub(crate) struct WorkspaceSymbols {
    pub generation: u64,
    pub documents: BTreeMap<Arc<Path>, WorkspaceFile>,
    pub complete: bool,
}

type Overlay = (FileId, PathBuf, HoconDependencyVersion, TextSource);

struct Batch {
    serial: u64,
    changes: Option<DiskChanges>,
    overlays: Vec<Overlay>,
    active_static: Option<(Arc<Path>, TextSource)>,
    all_overlays: bool,
}

struct Job {
    cancel: Arc<AtomicBool>,
    send: SyncSender<Batch>,
    recv: Receiver<Result<WorkspaceSymbols, ProjectError>>,
    busy: bool,
    failed: bool,
    scope: WatchScope,
    epoch: u64,
    provider: &'static Provider,
    artifacts: Option<Arc<crate::domain::projects::BuildArtifacts>>,
    inputs: Option<Inputs>,
    ready: Option<Arc<WorkspaceSymbols>>,
}

impl Job {
    fn accepts(&self, active: &ActiveDocument) -> bool {
        self.epoch == active.epoch
            && self.scope.binding.id() == active.root
            && self.scope.binding.revision() == active.binding_revision
            && std::ptr::eq(self.provider, active.provider)
            && match (&self.artifacts, &active.artifacts) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

struct Inputs {
    inventory: u64,
    health: RootHealth,
    pins: Vec<(FileId, HoconDependencyVersion)>,
    /// Активный статический preview (до создания редактируемого буфера).
    file: FileId,
    path: Arc<Path>,
    generation: u64,
    text: TextSource,
}

impl Inputs {
    fn matches(
        &self,
        inventory: u64,
        health: RootHealth,
        active: &ActiveDocument,
        workspace: &Workspace,
    ) -> bool {
        self.inventory == inventory
            && self.health == health
            && self.file == active.file
            && self.path == active.path
            && self.generation == active.generation
            && self.text.same_identity(&active.preview.text)
            && self
                .pins
                .iter()
                .copied()
                .eq(workspace.script_pins(active.root).take(MAX_FILES + 1))
    }
}

#[derive(Default)]
pub(crate) struct WorkspaceIo {
    job: Option<Box<Job>>,
    serial: u64,
}

impl WorkspaceIo {
    pub(crate) fn snapshot(&self, active: &ActiveDocument) -> Option<Arc<WorkspaceSymbols>> {
        let job = self.job.as_ref()?;
        let owner = job.inputs.as_ref()?;
        (job.accepts(active)
            && owner.file == active.file
            && owner.path == active.path
            && owner.generation == active.generation
            && owner.text.same_identity(&active.preview.text))
        .then(|| job.ready.clone())
        .flatten()
    }

    /// Индекс ещё строится для этого владельца, а не отсутствует окончательно.
    pub(crate) fn awaiting(&self, active: &ActiveDocument) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| !job.failed && job.accepts(active))
            && self.snapshot(active).is_none()
    }

    fn clear(&mut self) -> bool {
        self.job.take().is_some()
    }
}

impl ProjectIo {
    pub(super) fn poll_language_workspace(
        &mut self,
        host: &IoHost,
        state: &mut Presentation,
    ) -> bool {
        let io = &mut self.language_workspace;
        let Some(active) = state.active_language_document().filter(|a| {
            a.provider.supports_workspace()
                && crate::domain::projects::document_index::is_enabled_skript(&a.path)
                && state.script_observed(a.root)
        }) else {
            return io.clear();
        };
        let workspace = state.script_inputs();
        let Some((project, binding, inventory, health)) = workspace.script_scope(active.root)
        else {
            return io.clear();
        };
        let mut changed = false;
        if io.job.as_ref().is_none_or(|j| {
            j.scope.project != project || &j.scope.binding != binding || !j.accepts(&active)
        }) {
            io.clear();
            let scope = WatchScope {
                project,
                binding: binding.clone(),
            };
            let cancel = Arc::new(AtomicBool::new(false));
            let (send, requests) = mpsc::sync_channel(1);
            let (replies, recv) = mpsc::sync_channel(1);
            let provider = active.provider;
            let artifacts = active.artifacts.clone();
            let repository = self.repository.clone();
            let wake = host.wake.clone();
            let worker_scope = scope.clone();
            let stopping = cancel.clone();
            // При отказе ОС сохраняем failed до смены контекста, а не пытаемся
            // создать новый процесс/поток на каждом кадре.
            let failed = std::thread::Builder::new()
                .name("msstudio-script-index".into())
                .spawn(move || {
                    let profile = artifacts
                        .as_deref()
                        .and_then(|a| provider.plugin_profile(a));
                    worker(
                        requests,
                        replies,
                        repository,
                        worker_scope,
                        provider,
                        profile,
                        stopping,
                        wake,
                    );
                })
                .is_err();
            io.job = Some(Box::new(Job {
                cancel,
                send,
                recv,
                busy: false,
                failed,
                epoch: active.epoch,
                provider,
                artifacts: active.artifacts.clone(),
                scope,
                inputs: None,
                ready: None,
            }));
            if failed {
                state.notify_error(
                    NotificationSource::Extensions,
                    Key::LanguageProviderUnavailable,
                );
            }
            // Новому worker ещё не хватает снимка; отправить на следующем кадре.
            (host.wake)();
            return true;
        }
        let job = io.job.as_mut().expect("scope установлен");
        if job.failed {
            return changed;
        }
        let current = job
            .inputs
            .as_ref()
            .is_some_and(|p| p.matches(inventory, health, &active, workspace));
        if !current {
            changed |= job.ready.take().is_some();
        }
        if job.busy {
            match job.recv.try_recv() {
                Ok(Ok(answer)) => {
                    job.busy = false;
                    if current {
                        job.ready = Some(Arc::new(answer));
                        return true;
                    }
                }
                Ok(Err(_)) | Err(TryRecvError::Disconnected) => {
                    job.failed = true;
                    job.ready = None;
                    state.notify_error(
                        NotificationSource::Extensions,
                        Key::LanguageProviderUnavailable,
                    );
                    return true;
                }
                Err(TryRecvError::Empty) => return changed,
            }
        }
        if current {
            return changed;
        }
        let force = job.inputs.as_ref().is_none_or(|old| old.health != health);
        let changes = workspace.take_script_changes(active.root, force);
        let pins: Vec<_> = workspace
            .script_pins(active.root)
            .take(MAX_FILES + 1)
            .collect();
        let overlays = workspace.script_overlays(active.root);
        let all_overlays = pins.len() == overlays.len();
        let active_static = match &active.preview.text {
            TextSource::Static(_) => Some((active.path.clone(), active.preview.text.clone())),
            TextSource::Buffer(_) => None,
        };
        io.serial = io.serial.wrapping_add(1);
        let batch = Batch {
            serial: io.serial,
            changes,
            overlays,
            active_static,
            all_overlays,
        };
        job.inputs = Some(Inputs {
            inventory,
            health,
            pins,
            file: active.file,
            path: active.path.clone(),
            generation: active.generation,
            text: active.preview.text.clone(),
        });
        if job.send.try_send(batch).is_err() {
            job.failed = true;
            state.notify_error(
                NotificationSource::Extensions,
                Key::LanguageProviderUnavailable,
            );
            return true;
        }
        job.busy = true;
        changed
    }
}

#[allow(clippy::too_many_arguments)]
fn worker(
    requests: Receiver<Batch>,
    replies: SyncSender<Result<WorkspaceSymbols, ProjectError>>,
    repository: Result<ProjectRepository, ProjectError>,
    scope: WatchScope,
    provider: &'static Provider,
    profile: Option<wire::InstalledProfile>,
    stop: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let identity = serde_json::to_string(&profile).expect("serializable profile");
    let mut store = store::Store::new(provider.workspace_fingerprint(), &identity);
    let mut session = crate::extensions::languages::IndexSession::new(provider, profile);
    while let Ok(batch) = requests.recv() {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if batch.changes.is_some() {
                repository
                    .as_ref()
                    .map_err(Clone::clone)?
                    .with_project(&scope.project, |project| {
                        project.check_binding(&scope.binding)
                    })?;
            }
            store.apply(scope.binding.path(), batch, &stop, |text| {
                session.index(text, &stop)
            })
        }))
        .unwrap_or(Err(ProjectError::InvalidMetadata));
        let terminal = result.is_err();
        if replies.send(result).is_err() {
            break;
        }
        wake();
        if terminal {
            break;
        }
    }
}
