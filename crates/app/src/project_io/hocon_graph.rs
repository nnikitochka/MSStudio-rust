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
    workspace::{HoconDependencyVersion, HoconVersions, PreviewText, SyntaxAnalysis, TextEncoding},
};
use sha2::{Digest, Sha256};

pub(super) struct Pending {
    token: Arc<AtomicBool>,
    receiver: Receiver<Response>,
}

enum Response {
    Forward(PreviewText),
    Complete(Option<PreviewText>),
}

impl ProjectIo {
    pub fn poll_hocon_graph(&mut self, host: &IoHost, state: &mut Presentation) -> bool {
        self.poll_hocon_index(host, state);
        state.sync_hocon_graph();
        let mut changed = false;
        if let Some(pending) = &self.hocon_pending {
            loop {
                match pending.receiver.try_recv() {
                    Ok(Response::Forward(preview)) => {
                        changed |= state.finish_hocon_graph(&pending.token, preview);
                    }
                    Ok(Response::Complete(preview)) => {
                        if let Some(preview) = preview {
                            changed |= state.finish_hocon_graph(&pending.token, preview);
                        }
                        break;
                    }
                    Err(TryRecvError::Disconnected) => break,
                    Err(TryRecvError::Empty) => return changed,
                }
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
                    execute_with_forward(repository.ok()?, request, |preview| {
                        let _ = sender.send(Response::Forward(preview));
                        wake();
                    })
                }))
                .ok()
                .flatten();
                let _ = sender.send(Response::Complete(result));
                wake();
            });
        if spawn.is_err() {
            (host.wake)();
        }
        changed
    }
}

#[cfg(test)]
fn execute(repository: ProjectRepository, request: Request) -> Option<PreviewText> {
    execute_with_forward(repository, request, |_| {})
}

fn execute_with_forward(
    repository: ProjectRepository,
    request: Request,
    mut forward: impl FnMut(PreviewText),
) -> Option<PreviewText> {
    let Request {
        scope,
        source,
        document,
        overlays,
        cancel,
        ..
    } = &request;
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let mut versions = HoconVersions::new();
    // Отказ в UTF-8/ограничении размера тоже мог прочитать байты.
    let mut disk_left = 4 * 1024 * 1024;
    // Короткая блокировка каталога только для получения актуальной привязки;
    // длительный обратный проход не задерживает сохранение других документов.
    let project = repository
        .with_project(&scope.project, |project| {
            project.check_binding(&scope.binding)?;
            Ok(project.clone())
        })
        .ok()?;
    let analysis =
        matches!(document.analysis(), Some(SyntaxAnalysis::Hocon(hocon)) if hocon.needs_graph())
            .then(|| {
                resolver::analyze(source.relative_path(), &document.text, |path, remaining| {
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
                })
            });
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let publish_forward = analysis.is_some() && document.has_hocon_declarations();
    let preview = document.clone().with_hocon_graph(analysis, versions);
    if publish_forward {
        forward(preview.clone());
    }
    let usages = if document.has_hocon_declarations() && !cancel.load(Ordering::Relaxed) {
        super::hocon_usages::build(&project, &request)
    } else {
        None
    };
    (!cancel.load(Ordering::Relaxed)).then(|| preview.with_hocon_usages(usages))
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
    fn code_vision_local_usage_opens_exact_reference_and_rejects_stale_click() {
        let source = "alpha = 1\nlabel = ${alpha}\n";
        let mut f = EditingFixture::for_file("definition.conf", source);
        resolve(&mut f);
        let doc = f.state.model().editor.document.unwrap();
        let lenses = doc.document.hocon_usage_lenses().unwrap().clone();
        let declaration = lenses
            .declarations
            .iter()
            .position(|d| d.range.start == 0)
            .unwrap();
        let site = &lenses.declarations[declaration].usages[0];
        let offset = source.rfind("alpha").unwrap();
        assert_eq!(site.range.start, offset);
        let action = Action::OpenHoconUsage {
            file: f.file,
            snapshot: lenses.stamp,
            declaration,
            usage: 0,
        };
        assert_eq!(f.state.dispatch(action), Effect::Changed);
        assert_eq!(
            f.state.take_successful_hocon_usage_hint(),
            Some((f.file, offset, 1))
        );
        assert!(
            f.state
                .update_text(f.file, source.replace("label", "another"), Instant::now())
        );
        assert_eq!(f.state.dispatch(action), Effect::None);
        assert!(f.state.take_successful_hocon_usage_hint().is_none());
    }

    fn inject_external_usage(
        f: &mut EditingFixture,
        text: &str,
        stamp: u64,
    ) -> (Action, crate::domain::projects::WatchScope) {
        use crate::workspace::{HoconUsageDeclaration, HoconUsageLenses, HoconUsageSite};
        use std::path::Path;
        f.state.sync_hocon_graph();
        let request = f.state.take_hocon_request().expect("definition");
        let offset = text.rfind("alpha").unwrap();
        let snapshot = HoconUsageLenses {
            stamp,
            path: Arc::from(Path::new("definition.conf")),
            complete: true,
            declarations: vec![HoconUsageDeclaration {
                complete: true,
                range: 0..5,
                line: 0,
                usages: vec![HoconUsageSite {
                    path: Arc::from(Path::new("usage.conf")),
                    range: offset..offset + 5,
                    line: text[..offset].bytes().filter(|&b| b == b'\n').count(),
                    column: 0,
                    preview: Arc::from("label = ${alpha}"),
                    preview_match: 10..15,
                    version: HoconDependencyVersion::Disk(Sha256::digest(text).into()),
                }],
            }],
        };
        let preview = request.document.with_hocon_usages(Some(snapshot));
        assert!(f.state.finish_hocon_graph(&request.cancel, preview));
        (
            Action::OpenHoconUsage {
                file: f.file,
                snapshot: stamp,
                declaration: 0,
                usage: 0,
            },
            request.scope,
        )
    }

    #[test]
    fn code_vision_external_jump_checks_exact_disk_version_and_watcher_snapshot() {
        let mut f = EditingFixture::for_file("definition.conf", "alpha=1");
        let first = "include \"definition.conf\"\nlabel = ${alpha}\n";
        let path = f.root.join("usage.conf");
        fs::write(&path, first).unwrap();
        let (action, _) = inject_external_usage(&mut f, first, 17);
        let effect = f.state.dispatch(action);
        assert!(matches!(effect, Effect::Project(_)));
        let changed = format!("# new heading\n{first}");
        fs::write(&path, &changed).unwrap();
        complete(&mut f.state, &f.repo, effect);
        assert_eq!(f.state.model().editor.document.unwrap().id, f.file);
        assert!(f.state.take_successful_hocon_usage_hint().is_none());

        let (action, scope) = inject_external_usage(&mut f, &changed, 18);
        f.state
            .hocon_files_changed(&scope, Some(&["another.conf".into()]));
        assert_eq!(f.state.dispatch(action), Effect::None);
        let (action, _) = inject_external_usage(&mut f, &changed, 19);
        let effect = f.state.dispatch(action);
        complete(&mut f.state, &f.repo, effect);
        let dest = f.state.model().editor.document.unwrap();
        assert_ne!(dest.id, f.file);
        assert_eq!(
            dest.editor_buffer.unwrap().primary.head,
            changed.rfind("alpha").unwrap()
        );
    }

    #[test]
    fn project_without_hocon_never_requests_graph_or_disk_index() {
        let mut f = EditingFixture::for_file("settings.properties", "plain=on");
        assert!(f.state.take_hocon_index().is_none());
        assert!(f.state.take_hocon_request().is_none());
    }
}
