//! Фоновая проекция для выбранного HOCON. Канал и поток создаются лишь
//! по новому запросу; отменённый поток заканчивается до старта следующего.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};

use super::hocon_load::HoconLoader;
use super::{IoHost, ProjectIo};
use crate::{
    domain::{
        hocon::resolver::{self, Load},
        projects::ProjectRepository,
    },
    presentation::{Presentation, hocon_graph::Request},
    workspace::PreviewText,
};

pub(super) struct Pending {
    token: Arc<AtomicBool>,
    receiver: Receiver<Option<PreviewText>>,
}

impl ProjectIo {
    pub fn poll_hocon_graph(&mut self, host: &IoHost, state: &mut Presentation) -> bool {
        if let Some(watcher) = &self.build_watch.watcher {
            watcher.set_hocon_inputs(state.watches_hocon_inputs());
        }
        self.poll_hocon_index(host, state);
        state.sync_hocon_graph();
        let mut changed = false;
        if let Some(pending) = &self.hocon_pending {
            match pending.receiver.try_recv() {
                Ok(Some(preview)) => changed |= state.finish_hocon_graph(&pending.token, preview),
                Ok(None) | Err(TryRecvError::Disconnected) => {
                    changed |= state.fail_hocon_worker(&pending.token)
                }
                Err(TryRecvError::Empty) => return changed,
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

pub(super) fn execute(repository: ProjectRepository, request: Request) -> Option<PreviewText> {
    execute_with_forward(repository, request, |_| {})
}

fn execute_with_forward(
    repository: ProjectRepository,
    request: Request,
    mut forward: impl FnMut(&PreviewText),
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
    // Короткая блокировка каталога только для получения актуальной привязки;
    // длительный обратный проход не задерживает сохранение других документов.
    let project = repository
        .with_project(&scope.project, |project| {
            project.check_binding(&scope.binding)?;
            Ok(project.clone())
        })
        .ok()?;
    let mut loader = HoconLoader::new(&scope.binding, overlays);
    let analysis = document.needs_hocon_forward_graph().then(|| {
        resolver::analyze_with_inspections(
            source.relative_path(),
            &document.text,
            request.inspect_unused,
            |path, remaining| {
                if cancel.load(Ordering::Relaxed) {
                    Load::Unknown
                } else {
                    loader.load(&project, path, remaining)
                }
            },
        )
    });
    let versions = loader.versions;
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let publish_forward = analysis.is_some() && document.has_hocon_declarations();
    let preview = document.clone().with_hocon_graph(analysis, versions);
    if publish_forward {
        forward(&preview);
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
    use crate::workspace::HoconDependencyVersion;
    use crate::{
        presentation::{Action, EditorInput, Effect},
        project_io::fixtures::{EditingFixture, action, complete},
    };
    use sha2::{Digest, Sha256};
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
    fn explicit_include_without_substitutions_opens_file_and_preserves_a_dirty_tab() {
        let source = "include required(file(\"packs/names.conf\"))\n";
        let mut f = EditingFixture::for_file("screen.conf", source);
        fs::create_dir(f.root.join("packs")).unwrap();
        fs::write(f.root.join("packs/names.conf"), "not_parsed = [").unwrap();
        let start = source.find("packs/names.conf").unwrap();
        let range = start..start + "packs/names.conf".len();
        let click = |f: &mut EditingFixture, range| {
            let (mut batch, _) = f.state.editor_input_target().unwrap();
            batch.commands = vec![EditorInput::NavigateReference { range }];
            f.state
                .apply_editor_batch_with_navigation(batch, Instant::now())
        };
        assert!(matches!(click(&mut f, range.clone()).1, Effect::None));
        resolve(&mut f);
        let origin = f.state.model().editor.document.unwrap();
        assert_eq!(origin.document.interactive_links(), &[range.clone()]);
        assert!(origin.document.include_link_stamp(&range).is_some());
        assert!(matches!(
            click(&mut f, start + 1..range.end).1,
            Effect::None
        ));
        let (feedback, effect) = click(&mut f, range.clone());
        assert!(matches!(effect, Effect::Project(_)));
        assert!(!feedback.changed && !feedback.text_changed);
        complete(&mut f.state, &f.repo, effect);
        let destination = f.state.model().editor.document.unwrap();
        let target = destination.id;
        assert_ne!(target, f.file);
        assert_eq!(&*destination.document.text, "not_parsed = [");

        let dirty = "# Несохранённое значение\nkey = 42\n";
        assert!(
            f.state
                .update_text(target, dirty.to_owned(), Instant::now())
        );
        let (mut batch, _) = f.state.editor_input_target().unwrap();
        let caret = dirty.find("key").unwrap();
        batch.commands = vec![EditorInput::SetCaret {
            byte: caret,
            extend: false,
        }];
        f.state.apply_editor_batch(batch, Instant::now());
        let origin = f.file;
        action(&mut f.state, &f.repo, Action::OpenFile(origin));
        resolve(&mut f);
        let (feedback, effect) = click(&mut f, range);
        assert!(matches!(effect, Effect::Changed));
        assert!(!feedback.changed && !feedback.text_changed);
        let destination = f.state.model().editor.document.unwrap();
        assert_eq!(destination.id, target);
        assert_eq!(&*destination.document.text, dirty);
        assert_eq!(destination.editor_buffer.unwrap().primary.head, caret);
        assert_eq!(
            fs::read_to_string(f.root.join("packs/names.conf")).unwrap(),
            "not_parsed = ["
        );
    }

    #[test]
    fn include_navigation_preserves_undo_after_autosave_of_an_open_tab() {
        let mut f = EditingFixture::for_file("screen.conf", "include \"saved.conf\"\n");
        let old = "# old\nkey=42\n";
        let saved = "# xold\nkey=42\n";
        let disk = f.root.join("saved.conf");
        fs::write(&disk, old).unwrap();
        resolve(&mut f);
        let (mut batch, _) = f.state.editor_input_target().unwrap();
        batch.commands = vec![EditorInput::NavigateReference { range: 9..19 }];
        let (_, effect) = f
            .state
            .apply_editor_batch_with_navigation(batch, Instant::now());
        complete(&mut f.state, &f.repo, effect);
        let target = f.state.model().editor.document.unwrap().id;
        assert_ne!(target, f.file);
        let (mut batch, _) = f.state.editor_input_target().unwrap();
        batch.commands = vec![
            EditorInput::SetCaret {
                byte: 2,
                extend: false,
            },
            EditorInput::Insert("x".into()),
        ];
        assert!(
            f.state
                .apply_editor_batch(batch, Instant::now())
                .text_changed
        );
        for phase in [
            crate::workspace::SavePhase::Record,
            crate::workspace::SavePhase::Commit,
        ] {
            let (job, _) = f.state.next_save(Instant::now(), true);
            let job = job.expect("автосохранение целевой вкладки");
            assert_eq!(job.phase, phase);
            f.save(job).unwrap();
        }
        assert_eq!(fs::read_to_string(&disk).unwrap(), saved);
        let before = f
            .state
            .model()
            .editor
            .document
            .unwrap()
            .editor_buffer
            .unwrap();

        let origin = f.file;
        action(&mut f.state, &f.repo, Action::OpenFile(origin));
        resolve(&mut f);
        let (mut batch, _) = f.state.editor_input_target().unwrap();
        batch.commands = vec![EditorInput::NavigateReference { range: 9..19 }];
        let (_, effect) = f
            .state
            .apply_editor_batch_with_navigation(batch, Instant::now());
        assert!(matches!(effect, Effect::Changed));
        let destination = f.state.model().editor.document.unwrap();
        assert_eq!(destination.id, target);
        assert_eq!(destination.editor_buffer.unwrap().primary, before.primary);
        let (mut batch, _) = f.state.editor_input_target().unwrap();
        batch.commands = vec![EditorInput::Undo];
        assert!(
            f.state
                .apply_editor_batch(batch, Instant::now())
                .text_changed
        );
        assert_eq!(
            &*f.state.model().editor.document.unwrap().document.text,
            old
        );
    }

    #[test]
    fn include_navigation_does_not_open_a_changed_disk_target() {
        let mut f = EditingFixture::for_file("screen.conf", "include \"base.json\"\n");
        fs::write(f.root.join("base.json"), "{\"old\": 1}").unwrap();
        resolve(&mut f);
        let (mut batch, _) = f.state.editor_input_target().unwrap();
        batch.commands = vec![EditorInput::NavigateReference { range: 9..18 }];
        let (_, effect) = f
            .state
            .apply_editor_batch_with_navigation(batch, Instant::now());
        assert!(matches!(effect, Effect::Project(_)));
        fs::write(f.root.join("base.json"), "{\"new\": 2}").unwrap();
        complete(&mut f.state, &f.repo, effect);
        let doc = f.state.model().editor.document.unwrap();
        assert_eq!(doc.id, f.file);
        assert!(doc.document.interactive_links().is_empty());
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

    fn graphed_document(f: &EditingFixture) -> PreviewText {
        f.state.model().editor.document.unwrap().document
    }

    fn edit(f: &mut EditingFixture, commands: Vec<EditorInput>) {
        let (mut batch, editable) = f.state.editor_input_target().unwrap();
        assert!(editable);
        batch.commands = commands;
        let result = f.state.apply_editor_batch(batch, Instant::now());
        assert!(result.text_changed && result.error.is_none());
    }

    fn replace(f: &mut EditingFixture, range: std::ops::Range<usize>, text: &str) {
        edit(
            f,
            vec![EditorInput::ReplaceRange {
                range,
                text: text.into(),
            }],
        );
    }

    fn analyze(f: &mut EditingFixture) {
        let (job, _) = f.state.next_save(Instant::now(), true);
        f.save(job.expect("текущая правка")).unwrap();
    }

    fn pending(f: &EditingFixture, range: std::ops::Range<usize>, line: usize, count: usize) {
        let doc = graphed_document(f);
        assert!(doc.hocon_usage_lenses().is_none());
        let labels = doc.pending_hocon_usage_labels().unwrap();
        assert_eq!(labels.len(), 1);
        assert_eq!(labels[0].range, range);
        assert_eq!((labels[0].line, labels[0].count), (line, count));
    }

    fn usages(f: &EditingFixture, name: &str, count: usize) {
        let doc = graphed_document(f);
        assert!(doc.pending_hocon_usage_labels().is_none());
        let snapshot = doc.hocon_usage_lenses().expect("снимок использований");
        let d = snapshot
            .declarations
            .iter()
            .find(|d| &doc.text[d.range.clone()] == name)
            .expect("объявление");
        assert_eq!(d.usages.len(), count);
    }

    const USAGE_SOURCE: &str =
        "label = \"Ready\"\none = ${label}\nliteral = \"${label}\"\nplain = \"x\"\n";

    #[test]
    fn unresolved_substitution_survives_own_save_and_usage_index_but_not_changed_import() {
        use crate::domain::projects::{HoconChanges, WatchEvent};
        use crate::workspace::SyntaxDiagnosticKind;
        use std::path::Path;

        let source = "include \"colors.conf\"\none = ${warmShade}\nother = ${warmShade}\n";
        let mut f = EditingFixture::for_file("screen.conf", source);
        let import = f.root.join("colors.conf");
        fs::write(&import, "warmShade = 1\n").unwrap();
        resolve(&mut f);
        let start = source.find("warmShade").unwrap();
        replace(&mut f, start + 4..start + 4, " ");
        analyze(&mut f);
        resolve(&mut f);

        let expected = start..start + "warm Shade".len();
        let other = source.rfind("warmShade").unwrap() + 1;
        let other = other..other + "warmShade".len();
        let verify = |f: &EditingFixture, stage: &str| {
            let doc = graphed_document(f);
            let analysis = doc.analysis().unwrap();
            let errors: Vec<_> = analysis
                .diagnostics()
                .filter(|d| d.kind.is_error())
                .map(|d| (d.kind, d.range.clone()))
                .collect();
            assert_eq!(
                errors,
                [(SyntaxDiagnosticKind::UnresolvedReference, expected.clone())],
                "{stage}"
            );
            assert_eq!(
                analysis.reference_declaration(&other).unwrap().0,
                Some(Path::new("colors.conf"))
            );
        };
        let (_, scope) = f.state.sync_build_watch().unwrap();
        let watch = |f: &mut EditingFixture, path: &str| {
            f.state.build_watch_event(WatchEvent {
                scope: scope.clone(),
                available: true,
                artifacts: false,
                hocon_only: true,
                hocon: HoconChanges::Paths(vec![path.into()]),
            });
            f.state.sync_hocon_graph();
        };
        verify(&f, "confirmed");
        watch(&mut f, "screen.conf");
        verify(&f, "own save");
        f.state.hocon_index_completed(&scope);
        verify(&f, "index ready");
        let request = f.state.take_hocon_request().unwrap();
        let token = request.cancel.clone();
        let stale = execute_with_forward(f.repo.clone(), request, |_| {
            panic!("повторный прямой разбор")
        })
        .unwrap();

        // Ещё один файл-потребитель отменяет результаты обратного поиска;
        // изменение настоящего импорта в этом промежутке должно снять и прямые ссылки.
        watch(&mut f, "another.conf");
        assert!(!f.state.finish_hocon_graph(&token, stale));
        verify(&f, "unrelated consumer");
        fs::write(&import, "warmShade = 1\n\"warm Shade\" = 2\n").unwrap();
        watch(&mut f, "colors.conf");
        assert!(
            graphed_document(&f)
                .analysis()
                .and_then(|analysis| analysis.reference_declaration(&other))
                .is_none()
        );
        resolve(&mut f);
        let doc = graphed_document(&f);
        let analysis = doc.analysis().unwrap();
        assert!(!analysis.diagnostics().any(|d| d.kind.is_error()));
        assert_eq!(
            analysis.reference_declaration(&expected).unwrap().0,
            Some(Path::new("colors.conf"))
        );
    }

    #[test]
    fn index_completion_retries_a_resource_limited_forward_graph() {
        use crate::workspace::SyntaxDiagnosticKind;
        let mut f = fixture();
        let import = f.root.join("packs/names.conf");
        fs::write(
            &import,
            "include file(\"packs/missing.conf\")\n".repeat(513),
        )
        .unwrap();
        resolve(&mut f);
        let doc = graphed_document(&f);
        assert!(
            doc.analysis()
                .unwrap()
                .diagnostics()
                .any(|d| d.kind == SyntaxDiagnosticKind::ResourceLimit)
        );

        let (_, scope) = f.state.sync_build_watch().unwrap();
        fs::write(&import, TARGET).unwrap();
        f.state.hocon_index_completed(&scope);
        resolve(&mut f);
        assert!(matches!(click(&mut f), Effect::Project(_)));
        assert!(!graphed_document(&f).hocon_forward_incomplete());
    }

    #[test]
    fn code_vision_keeps_geometry_through_record_and_forward_without_stale_navigation() {
        let source = format!("include file(\"side.conf\")\n{USAGE_SOURCE}");
        let mut f = EditingFixture::for_file("screen.conf", &source);
        fs::write(f.root.join("side.conf"), "external = 1\n").unwrap();
        resolve(&mut f);
        usages(&f, "label", 1);

        let doc = graphed_document(&f);
        let snap = doc.hocon_usage_lenses().unwrap();
        let start = source.find("label").unwrap();
        let nav = Action::OpenHoconUsage {
            file: f.file,
            snapshot: snap.stamp,
            declaration: snap
                .declarations
                .iter()
                .position(|d| d.range.start == start)
                .unwrap(),
            usage: 0,
        };
        let old_locations = Arc::downgrade(snap);
        drop(doc);
        let plain = source.rfind('x').unwrap();
        replace(&mut f, plain..plain + 1, "other");
        pending(&f, start..start + 5, 1, 1);
        assert!(old_locations.upgrade().is_none());
        assert_eq!(f.state.dispatch(nav), Effect::None);
        assert!(f.state.take_successful_hocon_usage_hint().is_none());

        analyze(&mut f);
        pending(&f, start..start + 5, 1, 1);
        let request = f.state.take_hocon_request().expect("новый снимок");
        let token = request.cancel.clone();
        let done = execute_with_forward(f.repo.clone(), request, |_| {
            // Прямой проход ещё не публикуется: доступны только прежние визуальные подписи.
            pending(&f, start..start + 5, 1, 1);
            assert!(graphed_document(&f).hocon_usage_lenses().is_none());
        })
        .unwrap();
        assert!(f.state.finish_hocon_graph(&token, done));
        usages(&f, "label", 1);
        assert_eq!(f.state.dispatch(nav), Effect::None);
    }

    #[test]
    fn code_vision_updates_real_counts_and_removes_confirmed_zero_not_quoted_literal() {
        let mut f = EditingFixture::for_file("screen.conf", USAGE_SOURCE);
        resolve(&mut f);
        usages(&f, "label", 1);
        replace(
            &mut f,
            USAGE_SOURCE.len()..USAGE_SOURCE.len(),
            "two = ${label}\n",
        );
        pending(&f, 0..5, 0, 1);
        analyze(&mut f);
        resolve(&mut f);
        usages(&f, "label", 2);

        let len = graphed_document(&f).text.len();
        replace(&mut f, USAGE_SOURCE.len()..len, "");
        pending(&f, 0..5, 0, 2);
        analyze(&mut f);
        resolve(&mut f);
        usages(&f, "label", 1);

        let start = USAGE_SOURCE.find("one").unwrap();
        let end = USAGE_SOURCE.find("literal").unwrap();
        replace(&mut f, start..end, "");
        pending(&f, 0..5, 0, 1);
        analyze(&mut f);
        resolve(&mut f);
        usages(&f, "label", 0);
    }

    #[test]
    fn code_vision_maps_each_edit_and_undo_but_never_keeps_a_renamed_key() {
        let mut f = EditingFixture::for_file("screen.conf", USAGE_SOURCE);
        resolve(&mut f);
        let prefix = "# Заголовок\n";
        replace(&mut f, 0..0, prefix);
        let start = prefix.len();
        pending(&f, start..start + 5, 1, 1);
        edit(&mut f, vec![EditorInput::Undo]);
        pending(&f, 0..5, 0, 1);
        for at in [0, 2, 5] {
            replace(&mut f, at..at, "X");
            let doc = graphed_document(&f);
            assert!(doc.pending_hocon_usage_labels().is_none());
            assert!(doc.hocon_usage_lenses().is_none());
            edit(&mut f, vec![EditorInput::Undo]);
            analyze(&mut f);
            resolve(&mut f);
            usages(&f, "label", 1);
        }
        let end = USAGE_SOURCE.find('\n').unwrap() + 1;
        replace(&mut f, 0..end, "");
        assert!(graphed_document(&f).pending_hocon_usage_labels().is_none());
    }

    #[test]
    fn code_vision_revalidates_anchors_after_a_whole_block_replacement() {
        use crate::workspace::editor_commands::Operation;
        let source = format!("# list\n{USAGE_SOURCE}end = 1\n");
        let mut f = EditingFixture::for_file("screen.conf", &source);
        resolve(&mut f);
        let before = source.find("label").unwrap();
        edit(
            &mut f,
            vec![
                EditorInput::SetSelection {
                    anchor: 0,
                    head: source.len(),
                },
                EditorInput::Operation(Operation::Indent),
            ],
        );
        let changed = graphed_document(&f);
        let after = changed.text.find("label").unwrap();
        assert!(after > before);
        // Indent пока посылает одну замену всего блока. Перенос
        // непроверенного якоря через неё намеренно запрещён.
        assert!(changed.pending_hocon_usage_labels().is_none());
        assert!(changed.hocon_usage_lenses().is_none());
        analyze(&mut f);
        resolve(&mut f);
        usages(&f, "label", 1);

        edit(&mut f, vec![EditorInput::Undo]);
        assert!(graphed_document(&f).pending_hocon_usage_labels().is_none());
        analyze(&mut f);
        resolve(&mut f);
        usages(&f, "label", 1);

        edit(&mut f, vec![EditorInput::Redo]);
        assert!(graphed_document(&f).pending_hocon_usage_labels().is_none());
        analyze(&mut f);
        resolve(&mut f);
        usages(&f, "label", 1);
    }

    #[test]
    fn code_vision_does_not_replace_projection_with_incomplete_parse_or_cancelled_analysis() {
        let mut f = EditingFixture::for_file("screen.conf", USAGE_SOURCE);
        resolve(&mut f);
        let end = USAGE_SOURCE.len();
        replace(&mut f, end..end, "broken = ${label");
        analyze(&mut f);
        pending(&f, 0..5, 0, 1);
        assert!(f.state.take_hocon_request().is_none());
        edit(&mut f, vec![EditorInput::Undo]);
        analyze(&mut f);
        let request = f.state.take_hocon_request().unwrap();
        let token = request.cancel.clone();
        let result = execute(f.repo.clone(), request).unwrap();
        replace(&mut f, end..end, "extra = 1\n");
        assert!(f.state.finish_hocon_graph(&token, result));
        assert!(graphed_document(&f).analysis().is_none());
        pending(&f, 0..5, 0, 1);
        analyze(&mut f);
        resolve(&mut f);
        usages(&f, "label", 1);
    }

    #[test]
    fn code_vision_never_delivers_a_late_result_to_another_tab() {
        let source = format!("{SOURCE}local = ${{label}}\n");
        let mut f = EditingFixture::for_file("screen.conf", &source);
        fs::create_dir(f.root.join("packs")).unwrap();
        fs::write(f.root.join("packs/names.conf"), TARGET).unwrap();
        resolve(&mut f);
        let move_to_other = click(&mut f);
        assert!(matches!(move_to_other, Effect::Project(_)));
        complete(&mut f.state, &f.repo, move_to_other);
        let other = f.state.model().editor.document.unwrap().id;
        assert_ne!(other, f.file);
        // Кадр другой вкладки вызывает тот же sync, что и poll_hocon_graph.
        f.state.sync_hocon_graph();
        action(&mut f.state, &f.repo, Action::OpenFile(f.file));
        resolve(&mut f);
        let start = source.find("label").unwrap();
        replace(&mut f, source.len()..source.len(), "extra = 1\n");
        pending(&f, start..start + 5, 1, 1);
        analyze(&mut f);

        let request = f.state.take_hocon_request().expect("новый снимок");
        let token = request.cancel.clone();
        let late = execute(f.repo.clone(), request).unwrap();
        action(&mut f.state, &f.repo, Action::OpenFile(other));
        assert!(!f.state.finish_hocon_graph(&token, late));
        let active = f.state.model().editor.document.unwrap();
        assert_eq!(active.id, other);
        assert!(active.document.pending_hocon_usage_labels().is_none());
        assert!(active.document.hocon_usage_lenses().is_none());
        action(&mut f.state, &f.repo, Action::OpenFile(f.file));
        assert!(graphed_document(&f).pending_hocon_usage_labels().is_none());
        resolve(&mut f);
        usages(&f, "label", 1);
    }

    #[test]
    fn code_vision_partial_search_must_prove_a_changed_count() {
        let mut f = EditingFixture::for_file("screen.conf", USAGE_SOURCE);
        resolve(&mut f);
        usages(&f, "label", 1);

        let start = USAGE_SOURCE.find("one").unwrap();
        let end = USAGE_SOURCE.find("literal").unwrap();
        replace(&mut f, start..end, "");
        analyze(&mut f);
        let mut request = f
            .state
            .take_hocon_request()
            .expect("частичный список файлов");
        request.inventory_complete = false;
        let token = request.cancel.clone();
        let partial = execute(f.repo.clone(), request).unwrap();
        assert!(f.state.finish_hocon_graph(&token, partial));
        let current = graphed_document(&f);
        let snapshot = current.hocon_usage_lenses().unwrap();
        assert!(!snapshot.complete);
        assert!(snapshot.declarations_complete);
        let declaration = &snapshot.declarations[0];
        assert!(!declaration.complete && declaration.usages.is_empty());
        assert_eq!(current.pending_hocon_usage_labels().unwrap()[0].count, 1);

        // Перенос после публикации неполного результата снова сохраняет
        // прежнюю подпись. Доказанное увеличение заменяет старое число.
        let before = current.text.len();
        drop(current);
        replace(
            &mut f,
            before..before,
            "first = ${label}\nsecond = ${label}\n",
        );
        pending(&f, 0..5, 0, 1);
        analyze(&mut f);
        let mut request = f
            .state
            .take_hocon_request()
            .expect("частичный список файлов");
        request.inventory_complete = false;
        let token = request.cancel.clone();
        let partial = execute(f.repo.clone(), request).unwrap();
        assert!(f.state.finish_hocon_graph(&token, partial));
        usages(&f, "label", 2);
        let current = graphed_document(&f);
        assert!(!current.hocon_usage_lenses().unwrap().complete);
        let end = current.text.len();
        drop(current);

        // Полный ноль действительно подтверждает отсутствие использований.
        replace(&mut f, before..end, "# комментарий\n");
        pending(&f, 0..5, 0, 2);
        analyze(&mut f);
        resolve(&mut f);
        usages(&f, "label", 0);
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
            declarations_complete: true,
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
    fn hocon_unused_include_reaches_problems_and_invalidates_with_dependency() {
        use crate::presentation::PanelId;
        let mut f = EditingFixture::for_file("screen.conf", "include \"defaults.conf\"\n");
        let dependency = f.root.join("defaults.conf");
        fs::write(&dependency, "# пусто\n").unwrap();
        resolve(&mut f);
        let status = f.state.model().editor.syntax().unwrap();
        assert_eq!((status.errors, status.warnings), (0, 1));
        f.state.dispatch(Action::ActivatePanel(PanelId::Problems));
        let problems = f.state.model().problems.unwrap().file.unwrap();
        assert_eq!(problems.rows.len(), 1);
        assert!(problems.rows[0].warning);
        assert!(problems.rows[0].message == crate::localization::Key::HoconEmptyInclude);
        assert_eq!(problems.rows[0].line, 1);
        assert_ne!(
            f.state
                .dispatch(problems.rows[0].action.expect("confirmed warning action")),
            Effect::None
        );
        let origin = "include \"defaults.conf\"\n";
        replace(&mut f, origin.len()..origin.len(), "# комментарий");
        analyze(&mut f);
        resolve(&mut f);
        f.state
            .dispatch(Action::ActivatePanel(PanelId::Notifications));
        let notices = f.state.model().notifications.unwrap();
        assert_eq!(
            notices
                .entries()
                .filter(|n| n.detail == crate::localization::Key::HoconUnusedInclude)
                .map(|n| n.count)
                .sum::<u32>(),
            1
        );
        f.state.dispatch(Action::HidePanel(PanelId::Project));
        f.state.dispatch(Action::HidePanel(PanelId::Notifications));
        let (_, scope) = f
            .state
            .sync_build_watch()
            .expect("редактор всё ещё использует include");
        fs::write(&dependency, "port=25565\n").unwrap();
        f.state
            .build_watch_event(crate::domain::projects::WatchEvent {
                scope,
                available: true,
                hocon_only: true,
                hocon: crate::domain::projects::HoconChanges::Paths(vec!["defaults.conf".into()]),
                artifacts: false,
            });
        assert_eq!(f.state.model().editor.syntax().unwrap().warnings, 0);
        resolve(&mut f);
        let status = f.state.model().editor.syntax().unwrap();
        assert_eq!((status.errors, status.warnings), (0, 0));
    }

    #[test]
    fn hidden_tree_hocon_watch_is_leased_only_for_include_and_survives_pending_edits() {
        use crate::presentation::PanelId;
        let src = "include \"defaults.conf\"\n";
        let mut f = EditingFixture::for_file("observed.conf", src);
        fs::write(f.root.join("defaults.conf"), "port = 25565\n").unwrap();
        resolve(&mut f);
        f.state.dispatch(Action::HidePanel(PanelId::Project));
        let scope = f.state.sync_build_watch();
        assert!(
            scope.is_some(),
            "даже у полезного include может измениться цель"
        );
        replace(&mut f, src.len()..src.len(), "# правка");
        assert_eq!(f.state.sync_build_watch(), scope);
        analyze(&mut f);
        resolve(&mut f);
        assert_eq!(f.state.sync_build_watch(), scope);
        replace(&mut f, 0..src.len(), "port = 25565\n");
        analyze(&mut f);
        assert!(f.state.sync_build_watch().is_none());
        let mut plain = EditingFixture::for_file("simple.properties", "port=25565");
        plain.state.dispatch(Action::HidePanel(PanelId::Project));
        assert!(plain.state.sync_build_watch().is_none());
    }

    #[test]
    fn hocon_unused_is_not_published_for_another_watched_root() {
        use crate::presentation::{Presentation, ProjectAction};
        use crate::project_io::fixtures::project_action;
        use crate::workspace::TreeId;
        let mut f = EditingFixture::for_file("screen.conf", "include \"defaults.conf\"\n");
        fs::write(f.root.join("defaults.conf"), "# empty").unwrap();
        let other_path = f.root.with_file_name("other-root");
        fs::create_dir(&other_path).unwrap();
        let project = f
            .repo
            .add_root(&f.project_id, "other", &other_path)
            .unwrap();
        let first = project.roots()[0].id();
        let second = project.roots()[1].id();
        f.state = Presentation::new(crate::localization::Localization::russian());
        action(&mut f.state, &f.repo, Action::ManageProjects);
        project_action(
            &mut f.state,
            &f.repo,
            ProjectAction::Open(f.project_id.clone()),
        );
        let rows = f.state.model().project.unwrap().rows;
        let TreeId::File(file) = rows
            .iter()
            .find(|row| row.label.as_ref() == "screen.conf")
            .unwrap()
            .id
        else {
            unreachable!()
        };
        f.file = file;
        action(&mut f.state, &f.repo, Action::OpenFile(file));
        resolve(&mut f);
        assert_eq!(f.state.model().editor.syntax().unwrap().warnings, 1);
        action(&mut f.state, &f.repo, Action::SelectRoot(second));
        assert_eq!(f.state.model().editor.document.unwrap().id, file);
        resolve(&mut f);
        assert_eq!(f.state.model().editor.syntax().unwrap().warnings, 0);
        let document = graphed_document(&f);
        let Some(crate::workspace::SyntaxAnalysis::Hocon(hocon)) = document.analysis() else {
            unreachable!()
        };
        assert_eq!(hocon.include_targets().len(), 1);
        action(&mut f.state, &f.repo, Action::SelectRoot(first));
        resolve(&mut f);
        assert_eq!(f.state.model().editor.syntax().unwrap().warnings, 1);
    }

    #[test]
    fn failed_graph_retries_once_then_reports_unavailable_until_new_input() {
        let mut f = fixture();
        f.state.sync_build_watch();
        let request = f.state.take_hocon_request().unwrap();
        assert!(!f.state.fail_hocon_worker(&request.cancel));
        let retry = f
            .state
            .take_hocon_request()
            .expect("одна повторная попытка");
        assert!(f.state.fail_hocon_worker(&retry.cancel));
        assert!(f.state.take_hocon_request().is_none());
        f.state.sync_hocon_graph();
        assert!(f.state.take_hocon_request().is_none());
        assert!(f.state.model().editor.syntax().unwrap().unavailable);
        replace(&mut f, SOURCE.len()..SOURCE.len(), "# changed");
        analyze(&mut f);
        resolve(&mut f);
        assert!(graphed_document(&f).diagnostics_current());
        assert!(!f.state.model().editor.syntax().unwrap().unavailable);
    }

    #[test]
    fn in_flight_graph_keeps_own_watch_but_rejects_changed_json_while_typing() {
        use crate::domain::projects::{HoconChanges, WatchEvent};
        let source = "include \"values.json\"\nref = ${missing}\n";
        let mut f = EditingFixture::for_file("screen.conf", source);
        fs::write(f.root.join("values.json"), "{}").unwrap();
        let (_, scope) = f.state.sync_build_watch().unwrap();
        let watch = |f: &mut EditingFixture, path: &str| {
            f.state.build_watch_event(WatchEvent {
                scope: scope.clone(),
                available: true,
                artifacts: false,
                hocon_only: true,
                hocon: HoconChanges::Paths(vec![path.into()]),
            });
            f.state.sync_hocon_graph();
        };
        let request = f.state.take_hocon_request().unwrap();
        let token = request.cancel.clone();
        let old = execute(f.repo.clone(), request).unwrap();
        watch(&mut f, "screen.conf");
        assert!(!token.load(Ordering::Relaxed));
        replace(&mut f, source.len()..source.len(), "# typed");
        fs::write(f.root.join("values.json"), "{\"missing\": 1}").unwrap();
        watch(&mut f, "values.json");
        assert!(token.load(Ordering::Relaxed));
        assert!(!f.state.finish_hocon_graph(&token, old));
        analyze(&mut f);
        resolve(&mut f);
        assert_eq!(f.state.model().editor.syntax().unwrap().errors, 0);
    }

    #[test]
    fn unavailable_backward_facts_do_not_hide_finished_local_diagnostics_or_prove_zero() {
        let base = "value = 1\nuse = ${value}\n";
        let mut f = EditingFixture::for_file("screen.conf", base);
        resolve(&mut f);
        usages(&f, "value", 1);
        replace(&mut f, base.len()..base.len(), "# edit");
        analyze(&mut f);
        let stage = graphed_document(&f);
        assert!(!stage.diagnostics_current());
        let complete = stage.with_hocon_usages(None);
        assert!(complete.diagnostics_current());
        assert_eq!(complete.published_counts().unwrap().errors, 0);
        assert!(complete.hocon_usage_lenses().is_none());
        let labels = complete.pending_hocon_usage_labels().unwrap();
        assert!(
            labels
                .iter()
                .any(|label| label.range == (0..5) && label.count == 1)
        );
    }

    #[test]
    fn held_hocon_input_publishes_completed_counts_without_stale_navigation_or_dropping_latest() {
        let base = "include \"defaults.conf\"\nlabel = 1\nfirst = ${label}\n";
        let mut f = EditingFixture::for_file("screen.conf", base);
        fs::write(f.root.join("defaults.conf"), "external = 3\n").unwrap();
        resolve(&mut f);
        usages(&f, "label", 1);
        let addition = "second = ${label}\n";
        replace(&mut f, base.len()..base.len(), addition);
        let (record, _) = f.state.next_save(Instant::now(), true);
        let end = base.len() + addition.len();
        replace(&mut f, end..end, "# a");
        f.save(record.unwrap()).unwrap();
        let request = f
            .state
            .take_hocon_request()
            .expect("завершённый, но не последний Record");
        let token = request.cancel.clone();
        let done = execute(f.repo.clone(), request).unwrap();
        // Второе изменение перед декларацией, первое после: общий
        // prefix/suffix не доказывает неизменность середины, история доказывает.
        replace(&mut f, 0..0, "#\n");
        assert!(f.state.finish_hocon_graph(&token, done));
        let current = graphed_document(&f);
        assert!(current.analysis().is_none());
        assert!(!current.diagnostics_current());
        assert!(current.hocon_usage_lenses().is_none());
        let start = base.find("label =").unwrap();
        pending(&f, start + 2..start + 7, 2, 2);
        analyze(&mut f);
        resolve(&mut f);
        usages(&f, "label", 2);
        assert!(graphed_document(&f).diagnostics_current());
    }

    #[test]
    fn latest_yaml_record_crossed_by_typing_updates_only_visual_diagnostics() {
        let base = "name: ok\n";
        let mut f = EditingFixture::for_file("screen.yml", base);
        let bad = "broken: [}\n";
        replace(&mut f, base.len()..base.len(), bad);
        let (job, _) = f.state.next_save(Instant::now(), true);
        let job = job.unwrap();
        let count = job.analyze().published_counts().unwrap().errors;
        assert!(count > 0);
        let end = base.len() + bad.len();
        replace(&mut f, end..end, "# unrelated");
        f.save(job).unwrap();
        let visual = graphed_document(&f);
        assert_eq!(visual.published_counts().unwrap().errors, count);
        assert!(visual.analysis().is_none());
        assert!(!visual.diagnostics_current());
        analyze(&mut f);
        assert!(graphed_document(&f).diagnostics_current());
    }

    #[test]
    fn project_without_hocon_never_requests_graph_or_disk_index() {
        let mut f = EditingFixture::for_file("settings.properties", "plain=on");
        assert!(f.state.take_hocon_index().is_none());
        assert!(f.state.take_hocon_request().is_none());
    }
}
