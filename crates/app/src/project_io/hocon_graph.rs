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

use super::{IoHost, ProjectIo};
use crate::{
    domain::{
        hocon::resolver::{self, Load},
        projects::{ProjectError, ProjectFileId, ProjectRepository},
    },
    presentation::{Presentation, hocon_graph::Request},
    workspace::{HoconDependencyVersion, HoconVersions, PreviewText, TextEncoding},
};
use sha2::{Digest, Sha256};

pub(super) struct Pending {
    token: Arc<AtomicBool>,
    receiver: Receiver<Option<PreviewText>>,
}

impl ProjectIo {
    pub fn poll_hocon_graph(&mut self, host: &IoHost, state: &mut Presentation) -> bool {
        self.poll_hocon_index(host, state);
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
        let Some(request) = state.take_hocon_request() else {
            return changed;
        };
        let (sender, receiver) = mpsc::channel();
        self.hocon_pending = Some(Box::new(Pending {
            token: Arc::clone(&request.cancel),
            receiver,
        }));
        let repository = self.repository.clone();
        let wake = host.wake.clone();
        let spawn = std::thread::Builder::new()
            .name("msstudio-editor-hocon".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    execute(repository.ok()?, request)
                }))
                .ok()
                .flatten();
                let _ = sender.send(result);
                wake();
            });
        if spawn.is_err() {
            (host.wake)();
        }
        changed
    }
}

fn execute(repository: ProjectRepository, request: Request) -> Option<PreviewText> {
    let Request {
        scope,
        source,
        document,
        overlays,
        cancel,
    } = request;
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let mut versions = HoconVersions::new();
    // Отказ в UTF-8/ограничении размера тоже мог прочитать байты.
    let mut disk_left = 4 * 1024 * 1024;
    let analysis = repository
        .with_project(&scope.project, |project| {
            project.check_binding(&scope.binding)?;
            Ok(resolver::analyze(
                source.relative_path(),
                &document.text,
                |path, remaining| {
                    if cancel.load(Ordering::Relaxed) {
                        return Load::Unknown;
                    }
                    if let Some((version, text)) = overlays.get(path) {
                        if text.len() > remaining {
                            return Load::Unknown;
                        }
                        versions.insert(path.to_owned(), *version);
                        return Load::Text(Arc::from(text.as_ref()));
                    }
                    if let Some((hash, facts)) =
                        super::hocon_index::load(scope.binding.path(), path)
                    {
                        if facts.source_bytes() > remaining {
                            return Load::Unknown;
                        }
                        versions.insert(path.to_owned(), HoconDependencyVersion::Disk(hash));
                        return Load::Facts(Arc::new(facts));
                    }
                    let dep = ProjectFileId::new(source.root_id(), path.to_owned());
                    if disk_left == 0 {
                        return Load::Unknown;
                    }
                    let (result, consumed) =
                        project.read_text_limited_metered(&dep, remaining.min(disk_left));
                    disk_left = disk_left.saturating_sub(consumed);
                    match result {
                        Ok(raw) => {
                            let text = TextEncoding::detect(&raw).decode(raw.into());
                            let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
                            versions.insert(path.to_owned(), HoconDependencyVersion::Disk(digest));
                            Load::Text(text)
                        }
                        Err(ProjectError::Io(ErrorKind::NotFound)) => Load::Missing,
                        Err(_) => Load::Unknown,
                    }
                },
            ))
        })
        .ok()?;
    (!cancel.load(Ordering::Relaxed)).then(|| document.with_hocon_graph(analysis, versions))
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;
    use crate::{
        presentation::{Action, EditorInput, Effect},
        project_io::fixtures::{EditingFixture, action, complete},
    };
    use std::{fs, time::Instant};

    const SOURCE: &str = "include required(file(\"./packs/names.conf\"))\nlabel = ${supply}\n";
    const TARGET: &str = "# Первая\n\nsupply = 42\n";

    fn fixture() -> EditingFixture {
        let f = EditingFixture::for_file("screen.conf", SOURCE);
        fs::create_dir(f.root.join("packs")).unwrap();
        fs::write(
            f.root.join("packs/names.conf"),
            format!("\u{feff}{}", TARGET.replace('\n', "\r\n")),
        )
        .unwrap();
        f
    }

    fn resolve(f: &mut EditingFixture) {
        f.state.sync_hocon_graph();
        let request = f.state.take_hocon_request().expect("include + reference");
        let token = request.cancel.clone();
        let result = execute(f.repo.clone(), request).expect("bound graph");
        assert!(f.state.finish_hocon_graph(&token, result));
    }

    fn click(f: &mut EditingFixture) -> Effect {
        let (mut batch, _) = f.state.editor_input_target().unwrap();
        let start = SOURCE.find("${supply}").unwrap() + 2;
        batch.commands = vec![EditorInput::NavigateReference {
            range: start..start + "supply".len(),
        }];
        f.state
            .apply_editor_batch_with_navigation(batch, Instant::now())
            .1
    }

    #[test]
    fn include_navigation_verifies_disk_then_prefers_unsaved_text_from_other_tab() {
        let mut f = fixture();
        resolve(&mut f);
        let effect = click(&mut f);
        assert!(matches!(effect, Effect::Project(_)));
        complete(&mut f.state, &f.repo, effect);
        let dest = f.state.model().editor.document.unwrap();
        assert_ne!(dest.id, f.file);
        assert_eq!(&*dest.document.text, TARGET);
        let target_id = dest.id;
        assert_eq!(
            dest.document
                .line_index(dest.editor_buffer.unwrap().primary.head),
            2
        );
        let changed = "# Новый заголовок\n\n\n\nsupply = 17\n";
        assert!(
            f.state
                .update_text(target_id, changed.to_owned(), Instant::now())
        );
        let origin = f.file;
        action(&mut f.state, &f.repo, Action::OpenFile(origin));
        resolve(&mut f);
        assert!(matches!(click(&mut f), Effect::Changed));
        let dest = f.state.model().editor.document.unwrap();
        assert_eq!(dest.id, target_id);
        assert_eq!(
            dest.editor_buffer.unwrap().primary.head,
            changed.find("supply").unwrap()
        );
        assert_ne!(
            fs::read_to_string(f.root.join("packs/names.conf")).unwrap(),
            changed
        );
    }

    #[test]
    fn replacing_target_between_click_and_open_never_uses_old_offset() {
        let mut f = fixture();
        resolve(&mut f);
        let effect = click(&mut f);
        assert!(matches!(effect, Effect::Project(_)));
        fs::write(f.root.join("packs/names.conf"), "different = 1\nsupply = 8").unwrap();
        complete(&mut f.state, &f.repo, effect);
        assert_eq!(f.state.model().editor.document.unwrap().id, f.file);
        resolve(&mut f);
        let effect = click(&mut f);
        complete(&mut f.state, &f.repo, effect);
        let dest = f.state.model().editor.document.unwrap();
        assert_eq!(
            dest.editor_buffer.unwrap().primary.head,
            "different = 1\n".len()
        );
    }

    #[test]
    fn project_without_hocon_never_requests_graph_or_disk_index() {
        let mut f = EditingFixture::for_file("settings.properties", "plain=on");
        assert!(f.state.take_hocon_index().is_none());
        assert!(f.state.take_hocon_request().is_none());
    }
}
