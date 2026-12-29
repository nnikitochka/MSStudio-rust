use super::*;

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
    assert!(io.submit_server_preflight(&host, 19, older.clone(), LaunchWarning::default(), false));
    assert!(!io.submit_server_preflight(&host, 20, older, LaunchWarning::default(), false));
    completions.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        io.take_server_preflight(),
        Some((19, Err(ProjectError::RunSettingsChanged)))
    );
    assert!(io.submit_server_preflight(
        &host,
        21,
        launch(Some(settings)),
        LaunchWarning::default(),
        false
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
        hocon_only: false,
        hocon: Default::default(),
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
        hocon_only: false,
        hocon: Default::default(),
        artifacts: false,
    });
    let live = state.take_build_request().unwrap();
    assert!(
        !live.artifacts,
        "ordinary tree events must not re-read JARs"
    );
    let result =
        repo.inspect_build_cancellable(&live.scope, live.tree_mode, live.artifacts, &live.cancel);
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
