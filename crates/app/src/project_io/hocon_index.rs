//! Дисковый индекс строится после публикации дерева, независимо от открытия
//! редактора. Без путей HOCON рабочее задание и хранилище не создаются.
use std::{
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

use super::{IoHost, ProjectIo};
use crate::{
    domain::{
        hocon::resolver::{DocumentFacts, FACTS_VERSION, parse_facts},
        projects::{ProjectError, ProjectRepository, WatchScope, hocon_index},
    },
    localization::Key,
    presentation::{NotificationSource, Presentation},
    workspace::{IndexRequest, TextEncoding},
};
use sha2::{Digest, Sha256};

type Record = ([u8; 32], DocumentFacts);

pub(super) fn parse(raw: &str) -> Option<Record> {
    let normalized = TextEncoding::detect(raw).decode_view(raw);
    let facts = parse_facts(&normalized)?;
    Some((Sha256::digest(normalized.as_bytes()).into(), facts))
}

pub(super) fn load(root: &Path, path: &Path) -> Option<Record> {
    hocon_index::load(root, path, FACTS_VERSION).ok().flatten()
}

pub(super) struct Pending {
    epoch: u64,
    scope: WatchScope,
    cancel: Arc<AtomicBool>,
    receiver: Receiver<Result<(), ProjectError>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn update(
    repository: ProjectRepository,
    request: IndexRequest,
    cancel: &AtomicBool,
) -> Result<(), ProjectError> {
    let cancelled = || cancel.load(Ordering::Relaxed);
    if cancelled() {
        return Ok(());
    }
    // Не удерживаем блокировку каталога проектов во время всего низкоприоритетного
    // batch. Передаваемый путь/привязка неизменяемы, отмена проверяется на каждом файле.
    repository.with_project(&request.scope.project, |project| {
        project.check_binding(&request.scope.binding)
    })?;
    let root = request.scope.binding.path();
    match request.inventory {
        Some(complete) => hocon_index::refresh_paths(
            root,
            &request.paths,
            complete,
            FACTS_VERSION,
            parse,
            cancelled,
        ),
        None => hocon_index::update_paths(root, &request.paths, FACTS_VERSION, parse, cancelled),
    }
    .map(|_| ())
    .map_err(|error| ProjectError::Io(error.kind()))
}

impl ProjectIo {
    pub(super) fn poll_hocon_index(&mut self, host: &IoHost, state: &mut Presentation) {
        if let Some(job) = &self.hocon_index {
            let current = state.hocon_scope_current(job.epoch, &job.scope);
            if !current {
                job.cancel.store(true, Ordering::Relaxed);
            }
            match job.receiver.try_recv() {
                Ok(Ok(())) if current => state.hocon_index_completed(&job.scope),
                Ok(Ok(())) => {}
                Ok(Err(ProjectError::Io(io::ErrorKind::Interrupted))) => {}
                Ok(Err(_)) | Err(TryRecvError::Disconnected) if current => {
                    state.notify_error(NotificationSource::Files, Key::ProjectIoError);
                }
                Err(TryRecvError::Empty) => return,
                _ => {}
            }
            self.hocon_index = None;
        }
        let Some(request) = state.take_hocon_index() else {
            return;
        };
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.hocon_index = Some(Box::new(Pending {
            epoch: request.epoch,
            scope: request.scope.clone(),
            cancel: cancel.clone(),
            receiver,
        }));
        let repository = self.repository.clone();
        let wake = host.wake.clone();
        let outcome = std::thread::Builder::new()
            .name("msstudio-hocon-index".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    update(repository?, request, &cancel)
                }))
                .unwrap_or(Err(ProjectError::InvalidMetadata));
                let _ = sender.send(result);
                wake();
            });
        if outcome.is_err() {
            (host.wake)();
        }
    }
}
