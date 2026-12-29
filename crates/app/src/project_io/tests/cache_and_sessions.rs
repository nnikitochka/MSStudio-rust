use super::*;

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
    for (root, expected, rows_count) in [(roots[0], "port=25565", 2), (roots[1], "port=25566", 1)] {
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
