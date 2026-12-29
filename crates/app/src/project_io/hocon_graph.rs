//! Фоновая проекция для выбранного HOCON. Канал и поток создаются лишь
//! по новому запросу; отменённый поток заканчивается до старта следующего.
use std::{
    io::ErrorKind,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

use crate::{
    domain::{
        hocon::resolver::{self, Load},
        projects::{ProjectError, ProjectFileId, ProjectRepository},
    },
    presentation::{Presentation, hocon_graph::Request},
    workspace::{HoconDependencyVersion, HoconVersions, PreviewText, TextEncoding},
};
use super::{IoHost, ProjectIo};
use sha2::{Digest, Sha256};

pub(super) struct Pending {
    token: Arc<AtomicBool>,
    receiver: Receiver<Option<PreviewText>>,
}

impl ProjectIo {
    pub fn poll_hocon_graph(&mut self, host: &IoHost, state: &mut Presentation) -> bool {
        state.sync_hocon_graph();
        let mut changed = false;
        if let Some(pending) = &self.hocon_pending {
            let response = match pending.receiver.try_recv() {
                Ok(response) => response,
                Err(TryRecvError::Disconnected) => None,
                Err(TryRecvError::Empty) => return false,
            };
            if let Some(preview) = response {
                changed = state.finish_hocon_graph(&pending.token, preview);
            }
            self.hocon_pending = None;
        }
        let Some(request) = state.take_hocon_request() else { return changed };
        let (sender, receiver) = mpsc::channel();
        self.hocon_pending = Some(Box::new(Pending { token: Arc::clone(&request.cancel), receiver }));
        let repository = self.repository.clone();
        let wake = host.wake.clone();
        let spawn = std::thread::Builder::new().name("msstudio-editor-hocon".into()).spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                execute(repository.ok()?, request)
            })).ok().flatten();
            let _ = sender.send(result);
            wake();
        });
        if spawn.is_err() { (host.wake)(); }
        changed
    }
}

fn execute(repository: ProjectRepository, request: Request) -> Option<PreviewText> {
    let Request { scope, source, document, overlays, cancel } = request;
    if cancel.load(Ordering::Relaxed) { return None }
    let mut versions = HoconVersions::new();
    let analysis = repository.with_project(&scope.project, |project| {
        project.check_binding(&scope.binding)?;
        Ok(resolver::analyze(source.relative_path(), &document.text, |path, remaining| {
            if cancel.load(Ordering::Relaxed) { return Load::Unknown }
            if let Some((version, text)) = overlays.get(path) {
                if text.len() > remaining { return Load::Unknown }
                versions.insert(path.to_owned(), version.clone());
                return Load::Text(Arc::from(text.as_ref()));
            }
            let dep = ProjectFileId::new(source.root_id(), path.to_owned());
            match project.read_text_limited(&dep, remaining) {
                Ok(raw) => {
                    let text = TextEncoding::detect(&raw).decode(raw.into());
                    let digest: [u8;32] = Sha256::digest(text.as_bytes()).into();
                    versions.insert(path.to_owned(), HoconDependencyVersion::Disk(digest));
                    Load::Text(text)
                }
                Err(ProjectError::Io(ErrorKind::NotFound)) => Load::Missing,
                Err(_) => Load::Unknown,
            }
        }))
    }).ok()?;
    (!cancel.load(Ordering::Relaxed)).then(|| document.with_hocon_graph(analysis, versions))
}
