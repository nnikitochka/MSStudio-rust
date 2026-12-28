use super::*;

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn opening_and_adding_roots_detects_and_persists_core_metadata() {
    use crate::domain::projects::{CoreDetection, ServerCoreKind};
    use std::{fs::File, io::Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    let area = Sandbox::new();
    let root = area.0.join("game");
    let proxy = area.0.join("proxy");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&proxy).unwrap();
    let repo = ProjectRepository::new(area.0.join("metadata"));
    let recovery = Ok(RecoveryRepository::new(area.0.join("drafts")));
    let id = repo.create("test").unwrap().id();
    repo.add_root(&id, "game", &root).unwrap();
    let jar_path = root.join("renamed.jar");
    let mut zip = ZipWriter::new(File::create(&jar_path).unwrap());
    zip.start_file("META-INF/MANIFEST.MF", SimpleFileOptions::default())
        .unwrap();
    write!(
        zip,
        "Manifest-Version: 1.0\r\nMain-Class: net.minecraft.server.Main\r\n\r\n"
    )
    .unwrap();
    zip.start_file(
        "net/minecraft/server/Main.class",
        SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"test class").unwrap();
    drop(zip.finish().unwrap());

    let plugins = root.join("plugins");
    fs::create_dir(&plugins).unwrap();
    let mut zip = ZipWriter::new(File::create(plugins.join("renamed.jar")).unwrap());
    zip.start_file("plugin.yml", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"name: DummyPlugin\nversion: '1.0'\nmain: demo.Plugin\n")
        .unwrap();
    drop(zip.finish().unwrap());

    let op = ProjectOperation::Open { id, restore: None };
    let ProjectCompletion::Opened(Ok((mut project, _))) = execute_fixture(
        Ok(repo.clone()),
        recovery.clone(),
        Ok(TrashRepository::home_only(
            repo.storage_path().to_path_buf(),
        )),
        op,
    ) else {
        panic!("expected successful open");
    };
    assert!(project.roots()[0].artifacts().is_none());
    assert!(!root.join(".msstudio/artifacts.json").exists());
    let scope = WatchScope {
        project: id,
        binding: project.roots()[0].binding(),
    };
    let result = repo
        .inspect_build_cancellable(
            &scope,
            crate::domain::projects::BuildTreeInspection::Skip,
            true,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
    assert!(result.tree.is_none());
    project.update_artifacts(&scope.binding, result.artifacts.unwrap());
    assert!(
        matches!(project.roots()[0].core(), Some(CoreDetection::Detected { core })
        if core.kind == ServerCoreKind::Vanilla)
    );
    assert!(repo.open(&id).unwrap().roots()[0].artifacts().is_none());
    let confirmed = project.roots()[0].confirmed_artifacts().unwrap().clone();
    assert!(project.invalidate_artifacts(&scope.binding));
    assert!(project.roots()[0].confirmed_artifacts().is_none());
    assert_eq!(project.roots()[0].artifacts(), Some(&confirmed));
    let mut restored = repo.open(&id).unwrap();
    restored.retain_artifact_snapshots(&project);
    assert!(restored.roots()[0].confirmed_artifacts().is_none());
    assert!(restored.update_artifacts(&scope.binding, confirmed));
    assert!(restored.roots()[0].confirmed_artifacts().is_some());
    assert!(project.update_artifacts(
        &scope.binding,
        restored.roots()[0].confirmed_artifacts().unwrap().clone()
    ));
    let artifacts = project.roots()[0].artifacts().unwrap();
    assert!(artifacts.plugins_complete());
    assert_eq!(artifacts.plugins()[0].manifests[0].name, "DummyPlugin");
    let store = fs::read_to_string(root.join(".msstudio/artifacts.json")).unwrap();
    assert!(store.contains("vanilla") && store.contains("DummyPlugin"));
    assert!(!store.contains(&*root.to_string_lossy()));
    let op = ProjectOperation::AddRoot {
        expected: project.clone(),
        name: "proxy".to_owned(),
        path: proxy,
    };
    let ProjectCompletion::Added(Ok((project, root, _))) = execute_fixture(
        Ok(repo.clone()),
        recovery.clone(),
        Ok(TrashRepository::home_only(
            repo.storage_path().to_path_buf(),
        )),
        op,
    ) else {
        panic!("expected successful add");
    };
    assert_eq!(root.core(), Some(&CoreDetection::Unknown));
    assert!(matches!(
        project.roots()[0].core(),
        Some(CoreDetection::Detected { .. })
    ));
    assert!(repo.open(&id).unwrap().roots()[0].artifacts().is_none());
    assert_eq!(project.roots()[0].artifacts(), Some(artifacts));

    fs::rename(jar_path.parent().unwrap(), area.0.join("game-moved")).unwrap();
    let unavailable = project.roots()[0].id();
    let op = ProjectOperation::MaintainRoot {
        expected: project.clone(),
        root: unavailable,
        change: RootChange::Retry,
    };
    let ProjectCompletion::RootMaintained(Ok(RootUpdate::Scanned {
        project,
        root: retried,
        tree,
    })) = execute_fixture(
        Ok(repo.clone()),
        recovery,
        Ok(TrashRepository::home_only(
            repo.storage_path().to_path_buf(),
        )),
        op,
    )
    else {
        panic!("expected retry result");
    };
    assert_eq!(retried, unavailable);
    assert!(tree.is_err());
    assert_eq!(project.roots()[0].core(), Some(&CoreDetection::Incomplete));
    assert_eq!(project.roots()[1].artifacts(), root.artifacts());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn project_picker_keeps_names_and_ids_while_active_artifact_snapshot_changes() {
    use std::{fs::File, io::Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    let area = Sandbox::new();
    let game = area.0.join("game");
    let other = area.0.join("other");
    fs::create_dir_all(game.join("plugins")).unwrap();
    fs::create_dir(&other).unwrap();
    let mut jar = ZipWriter::new(File::create(game.join("plugins/demo.jar")).unwrap());
    jar.start_file("plugin.yml", SimpleFileOptions::default())
        .unwrap();
    jar.write_all(b"name: DemoPlugin\nversion: '1.0'\nmain: demo.Plugin\n")
        .unwrap();
    drop(jar.finish().unwrap());

    let repo = ProjectRepository::new(area.0.join("metadata"));
    let a = repo.create("Zulu").unwrap().id();
    let b = repo.create("Alpha").unwrap().id();
    repo.add_root(&a, "game", &game).unwrap();
    repo.add_root(&b, "other", &other).unwrap();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    let check_list = |state: &Presentation| {
        let model = state.project_manager_model().unwrap();
        assert_eq!(
            model
                .projects
                .iter()
                .map(|entry| (entry.id(), entry.name()))
                .collect::<Vec<_>>(),
            [(b, "Alpha"), (a, "Zulu")]
        );
    };
    check_list(&state);

    project_action(&mut state, &repo, ProjectAction::Open(a));
    // Проверяем список сразу после remember, ещё до нового ответа каталога.
    let list = state.dispatch(Action::ManageProjects);
    check_list(&state);
    {
        let model = state.project_manager_model().unwrap();
        let active = model.active.unwrap();
        assert_eq!(active.id(), a);
        let artifacts = active.roots()[0].artifacts().unwrap();
        assert!(
            artifacts
                .plugins()
                .iter()
                .flat_map(|jar| &jar.manifests)
                .any(|plugin| plugin.name == "DemoPlugin")
        );
    }
    complete(&mut state, &repo, list);
    project_action(&mut state, &repo, ProjectAction::Open(b));
    let list = state.dispatch(Action::ManageProjects);
    check_list(&state);
    {
        let model = state.project_manager_model().unwrap();
        let active = model.active.unwrap();
        assert_eq!(active.id(), b);
        assert!(active.roots()[0].artifacts().unwrap().plugins().is_empty());
    }
    complete(&mut state, &repo, list);
    check_list(&state);
}

#[test]
fn plugins_panel_groups_actual_folders_metadata_and_names_and_switches_roots() {
    use crate::presentation::{PanelId, PluginRow};
    use std::{fs::File, io::Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    let area = Sandbox::new();
    let game = area.0.join("game");
    let proxy = area.0.join("proxy");
    for folder in ["ALPHA", "z-data", "b-unknown"] {
        fs::create_dir_all(game.join("plugins").join(folder)).unwrap();
    }
    fs::write(game.join("plugins/ALPHA/config.yml"), "value: yes").unwrap();
    fs::write(game.join("plugins/loose.yml"), "not a folder").unwrap();
    fs::create_dir_all(game.join("not-plugin")).unwrap();
    fs::create_dir_all(proxy.join("plugins/proxy-only")).unwrap();
    for (jar, name, version) in [
        ("unrelated.jar", "Alpha", "1.0"),
        ("renamed.jar", "NoFolder", "2"),
        ("conflicting.jar", "Conflicting", "3"),
    ] {
        let mut zip = ZipWriter::new(File::create(game.join("plugins").join(jar)).unwrap());
        for descriptor in ["plugin.yml", "paper-plugin.yml"] {
            zip.start_file(descriptor, SimpleFileOptions::default())
                .unwrap();
            let version = if name == "Conflicting" && descriptor == "paper-plugin.yml" {
                "4"
            } else {
                version
            };
            write!(
                zip,
                "name: {name}\nversion: '{version}'\nmain: demo.Plugin\n"
            )
            .unwrap();
        }
        drop(zip.finish().unwrap());
    }
    let repo = ProjectRepository::new(area.0.join("metadata"));
    let id = repo.create("Test").unwrap().id();
    let first = repo.add_root(&id, "game", &game).unwrap().roots()[0].id();
    let second = repo.add_root(&id, "proxy", &proxy).unwrap().roots()[1].id();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(id));
    action(&mut state, &repo, Action::SelectRoot(first));
    action(&mut state, &repo, Action::ActivatePanel(PanelId::Plugins));
    let summarize = |state: &Presentation| {
        let model = state.model();
        assert!(model.project.is_none());
        model
            .plugins
            .unwrap()
            .rows
            .iter()
            .map(|row| match row {
                PluginRow::Tree { row, version } => format!(
                    "{}:{}:{}",
                    row.depth,
                    row.label,
                    version.as_deref().unwrap_or("")
                ),
                PluginRow::Separator => "---".to_owned(),
                PluginRow::Name { name, version } => {
                    format!("plugin:{name}:{}", version.as_deref().unwrap_or(""))
                }
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        summarize(&state),
        [
            "0:ALPHA:1.0",
            "---",
            "0:b-unknown:",
            "0:z-data:",
            "---",
            "plugin:Conflicting:",
            "plugin:NoFolder:2"
        ]
    );
    let panel = state.model().plugins.unwrap();
    let PluginRow::Tree { row, .. } = &panel.rows[0] else {
        panic!("expected folder")
    };
    let disclosure = row.disclosure_action.unwrap();
    action(&mut state, &repo, disclosure);
    assert_eq!(summarize(&state)[1], "1:config.yml:");
    let panel = state.model().plugins.unwrap();
    let PluginRow::Tree { row, .. } = &panel.rows[1] else {
        panic!("expected file")
    };
    let select = row.select_action;
    let open = row.activate_action;
    action(&mut state, &repo, select);
    action(&mut state, &repo, open);
    assert!(
        state
            .model()
            .editor
            .tabs
            .iter()
            .any(|tab| tab.name.as_ref() == "config.yml")
    );
    action(&mut state, &repo, Action::SelectRoot(second));
    assert_eq!(summarize(&state), ["0:proxy-only:"]);
    // Команда, выпущенная старой панелью, не открывает файл другой сборки.
    assert_eq!(state.dispatch(open), Effect::None);
    action(&mut state, &repo, Action::SelectRoot(first));
    assert_eq!(summarize(&state)[1], "1:config.yml:");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn plugin_tree_operations_and_root_state_stay_with_the_initiating_panel() {
    use crate::domain::session::{SessionRepository, WindowState};
    use crate::presentation::{MoveDecision, PanelId, PluginRow, TreeMoveIntent};
    use crate::workspace::{TreePanel, TreeScrollRestore};

    let area = Sandbox::new();
    let game = area.0.join("game");
    let proxy = area.0.join("proxy");
    fs::create_dir_all(game.join("plugins/Alpha")).unwrap();
    fs::create_dir_all(game.join("plugins/Beta")).unwrap();
    fs::create_dir_all(proxy.join("plugins/Proxy")).unwrap();
    fs::write(game.join("plugins/Alpha/config.yml"), "value: yes").unwrap();
    fs::write(game.join("plugins/Beta/other.yml"), "value: no").unwrap();
    fs::write(game.join("marker.yml"), "marker: true").unwrap();
    fs::write(proxy.join("marker-proxy.yml"), "marker: false").unwrap();
    let external = area.0.join("external.yml");
    fs::write(&external, "outside: retained").unwrap();

    let repo = ProjectRepository::new(area.0.join("metadata"));
    let id = repo.create("test").unwrap().id();
    let first = repo.add_root(&id, "game", &game).unwrap().roots()[0].id();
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
    let marker = files(&state, "marker.yml").select_action;
    action(&mut state, &repo, marker);
    action(&mut state, &repo, Action::SetTreeScroll(first, 9, 41));
    action(&mut state, &repo, Action::ActivatePanel(PanelId::Plugins));
    let alpha = plugins(&state, "Alpha").disclosure_action.unwrap();
    action(&mut state, &repo, alpha);
    let source = plugins(&state, "config.yml");
    let beta = plugins(&state, "Beta");
    // Оба варианта строки панели плагинов используют тот же каскад,
    // а надпись и буфер сохраняют путь от корня сборки, не от plugins/.
    for (row, relative) in [
        (
            &source,
            std::path::Path::new("plugins")
                .join("Alpha")
                .join("config.yml"),
        ),
        (&beta, std::path::Path::new("plugins").join("Beta")),
    ] {
        use crate::{
            localization::Key,
            presentation::{ProjectMenuEntry, project_row_menu},
        };
        let expected = relative.to_str().unwrap();
        let menu = project_row_menu(&state, row);
        let Some(ProjectMenuEntry::Submenu {
            enabled: true,
            children,
            ..
        }) = menu.into_iter().find(|entry| {
            matches!(
                entry,
                ProjectMenuEntry::Submenu {
                    label: Key::TreeCopyPathReference,
                    ..
                }
            )
        })
        else {
            panic!("путь из панели плагинов должен быть каскадом");
        };
        let ProjectMenuEntry::Preview { command, text } = &children[3] else {
            panic!("относительный путь плагина");
        };
        assert_eq!(text, expected);
        assert_eq!(
            state.dispatch(command.action),
            Effect::Clipboard(expected.into())
        );
    }
    let (TreeId::File(file), TreeId::Folder(beta)) = (source.id, beta.id) else {
        panic!("expected actual file and folder");
    };
    action(&mut state, &repo, source.select_action);
    let seed = state.tree_move_seed_in(TreePanel::Plugins, file).unwrap();
    let intent = TreeMoveIntent {
        seed,
        folder: Some(beta),
    };
    let expanded = Action::ExpandTreeDropFolder(intent);
    action(&mut state, &repo, expanded);
    action(&mut state, &repo, expanded);
    assert!(plugins(&state, "config.yml").selected);
    assert!(matches!(
        plugins(&state, "Beta").item,
        crate::presentation::TreeItem::Folder { expanded: true, .. }
    ));
    assert!(!state.tree_move_target_valid(TreeMoveIntent { seed, folder: None }));
    action(
        &mut state,
        &repo,
        Action::PrepareMove(TreeMoveIntent {
            seed,
            folder: Some(beta),
        }),
    );
    assert!(state.move_dialog_model().is_some());
    action(&mut state, &repo, Action::ResolveMove(MoveDecision::Move));
    assert_eq!(
        fs::read_to_string(game.join("plugins/Beta/config.yml")).unwrap(),
        "value: yes"
    );
    assert!(!game.join("plugins/Alpha/config.yml").exists());
    assert!(plugins(&state, "config.yml").selected);
    let epoch = state.model().plugins.unwrap().epoch;
    action(
        &mut state,
        &repo,
        Action::ClearTreeSelection(TreePanel::Plugins, first, epoch),
    );
    assert!(state.rename_shortcut().is_none());

    // Архив или незарегистрированная точка не означают корень сервера.
    let model = state.model().plugins.unwrap();
    assert!(
        state
            .import_target_in(TreePanel::Plugins, model.epoch, first, None)
            .is_none()
    );
    let target = state
        .import_target_in(TreePanel::Plugins, model.epoch, first, model.folder)
        .unwrap();
    action(&mut state, &repo, Action::ActivatePanel(PanelId::Project));
    assert!(files(&state, "marker.yml").selected);
    assert!(state.import_target_current(&target));
    let effect = state.import_dropped(target, vec![external.clone()]);
    complete(&mut state, &repo, effect);
    assert_eq!(
        fs::read_to_string(game.join("plugins/external.yml")).unwrap(),
        "outside: retained"
    );
    assert!(external.is_file());
    assert!(!game.join("external.yml").exists());
    assert!(files(&state, "marker.yml").selected);

    action(&mut state, &repo, Action::SelectRoot(second));
    let marker = files(&state, "marker-proxy.yml").select_action;
    action(&mut state, &repo, marker);
    action(&mut state, &repo, Action::SetTreeScroll(second, 5, 65));
    action(&mut state, &repo, Action::ActivatePanel(PanelId::Plugins));
    let proxy_node = plugins(&state, "Proxy").select_action;
    action(&mut state, &repo, proxy_node);
    action(
        &mut state,
        &repo,
        Action::ClearTreeSelection(TreePanel::Plugins, first, epoch),
    );
    assert!(plugins(&state, "Proxy").selected);
    action(&mut state, &repo, Action::SetPluginsScroll(second, 2, 70));
    action(&mut state, &repo, Action::SelectRoot(first));
    let beta_node = plugins(&state, "Beta").select_action;
    action(&mut state, &repo, beta_node);
    action(&mut state, &repo, Action::SetPluginsScroll(first, 4, 33));
    action(&mut state, &repo, Action::SelectRoot(second));
    assert!(plugins(&state, "Proxy").selected);
    assert_eq!(state.model().plugins.unwrap().scroll, Some([2, 70]));
    action(&mut state, &repo, Action::SelectRoot(first));
    assert!(plugins(&state, "Beta").selected);
    assert_eq!(state.model().plugins.unwrap().scroll, Some([4, 33]));

    let session = SessionRepository::new(area.0.join("session"));
    session
        .save(&state.session_snapshot(WindowState::default()))
        .unwrap();
    fs::create_dir(game.join("plugins/000-before")).unwrap();
    let mut restarted = Presentation::new(Localization::russian());
    let effect = restarted.load_session(session.load().unwrap());
    complete(&mut restarted, &repo, effect);
    assert!(plugins(&restarted, "Beta").selected);
    let restored = restarted.model().plugins.unwrap();
    assert_eq!(restored.scroll, Some([4, 33]));
    assert!(matches!(
        restored.restore_scroll,
        Some(TreeScrollRestore::Session)
    ));
    action(
        &mut restarted,
        &repo,
        Action::ActivatePanel(PanelId::Project),
    );
    assert!(files(&restarted, "marker.yml").selected);
    assert_eq!(restarted.model().project.unwrap().scroll, Some([9, 41]));
    action(&mut restarted, &repo, Action::SelectRoot(second));
    assert!(files(&restarted, "marker-proxy.yml").selected);
    assert_eq!(restarted.model().project.unwrap().scroll, Some([5, 65]));
    action(
        &mut restarted,
        &repo,
        Action::ActivatePanel(PanelId::Plugins),
    );
    assert!(plugins(&restarted, "Proxy").selected);
    assert_eq!(restarted.model().plugins.unwrap().scroll, Some([2, 70]));
}

#[test]
fn plugins_panel_hides_only_known_service_roots_without_matching_manifests() {
    use crate::presentation::{PanelId, PluginRow};
    use std::{fs::File, io::Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    let area = Sandbox::new();
    let server = area.0.join("game");
    let proxy = area.0.join("proxy");
    let service = ".paper-remapped";
    let ordinary = [
        "Alpha",
        "bStats",
        "faststats",
        "PluginMetrics",
        ".private",
        ".paper-remapped-backup",
        "cache",
        "libraries",
        "spark",
        "update",
    ];
    for name in std::iter::once(service).chain(ordinary) {
        fs::create_dir_all(server.join("plugins").join(name)).unwrap();
    }
    // Тот же служебный шаблон внутри папки плагина — обычные его данные.
    fs::create_dir_all(server.join("plugins/Alpha/.paper-remapped")).unwrap();
    fs::write(
        server.join("plugins/Alpha/.paper-remapped/data.yml"),
        "keep",
    )
    .unwrap();
    fs::create_dir_all(proxy.join("plugins/.paper-remapped")).unwrap();
    let mut jar = ZipWriter::new(File::create(proxy.join("plugins/actual.jar")).unwrap());
    jar.start_file("plugin.yml", SimpleFileOptions::default())
        .unwrap();
    jar.write_all(b"name: .paper-remapped\nversion: '1'\nmain: demo.Plugin\n")
        .unwrap();
    drop(jar.finish().unwrap());

    let repo = ProjectRepository::new(area.0.join("metadata"));
    let id = repo.create("Services").unwrap().id();
    let first = repo.add_root(&id, "game", &server).unwrap().roots()[0].id();
    let second = repo.add_root(&id, "proxy", &proxy).unwrap().roots()[1].id();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(id));
    action(&mut state, &repo, Action::SelectRoot(first));
    action(&mut state, &repo, Action::ActivatePanel(PanelId::Plugins));
    let rows = |state: &Presentation| {
        state
            .model()
            .plugins
            .unwrap()
            .rows
            .into_iter()
            .filter_map(|row| match row {
                PluginRow::Tree { row, version } => Some((row, version)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let initial = rows(&state);
    assert_eq!(initial.len(), ordinary.len());
    for name in ordinary {
        assert!(
            initial.iter().any(|(row, _)| row.label.as_ref() == name),
            "{name}"
        );
    }
    let alpha = initial
        .iter()
        .find(|(row, _)| row.label.as_ref() == "Alpha")
        .unwrap();
    action(&mut state, &repo, alpha.0.disclosure_action.unwrap());
    assert!(
        rows(&state)
            .iter()
            .any(|(row, _)| row.depth == 1 && row.label.as_ref() == service)
    );

    // Файловое дерево по-прежнему содержит все настоящие каталоги.
    action(&mut state, &repo, Action::ActivatePanel(PanelId::Project));
    let plugins = state
        .model()
        .project
        .unwrap()
        .rows
        .into_iter()
        .find(|row| row.label.as_ref() == "plugins")
        .unwrap();
    action(&mut state, &repo, plugins.disclosure_action.unwrap());
    let files = state.model().project.unwrap().rows;
    assert!(
        files
            .iter()
            .any(|row| row.depth == 1 && row.label.as_ref() == service)
    );
    assert!(server.join("plugins").join(service).is_dir());
    // Настоящий манифест имеет приоритет над совпавшим служебным именем.
    action(&mut state, &repo, Action::SelectRoot(second));
    action(&mut state, &repo, Action::ActivatePanel(PanelId::Plugins));
    let proxy = rows(&state);
    assert_eq!(proxy.len(), 1);
    assert_eq!(proxy[0].0.label.as_ref(), service);
    assert_eq!(proxy[0].1.as_deref(), Some("1"));
}
