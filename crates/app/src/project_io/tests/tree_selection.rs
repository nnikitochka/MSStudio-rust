use super::*;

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
    let apply_until =
        |io: &mut ProjectIo, state: &mut Presentation, expected: &dyn Fn(&Presentation) -> bool| {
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
        hocon_only: false,
        hocon: Default::default(),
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
