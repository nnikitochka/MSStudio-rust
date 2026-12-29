use super::*;

#[cfg(any(target_os = "linux", windows))]
#[test]
fn configuration_form_preserves_bytes_undo_and_external_conflicts() {
    use crate::presentation::{
        ConfigurationChange, ConfigurationValue as V, EditorInput as E, PanelId,
    };
    let original = "\u{feff}# keep\r\nmax-players = 20\r\npvp=true\r\nmotd=untouched\r\n";
    let mut f = EditingFixture::for_file("server.properties", original);
    let path = f.root.join("server.properties");
    f.state
        .dispatch(Action::ActivatePanel(PanelId::Configuration));
    let effect = f.state.request_configuration();
    complete(&mut f.state, &f.repo, effect);
    let pane = f.state.model().configuration.unwrap();
    assert_eq!(pane.fields.len(), 2);
    let first = Action::SetConfiguration(ConfigurationChange::new(
        pane.fields[0].target.unwrap(),
        0,
        V::Integer(120),
    ));
    assert_eq!(f.state.dispatch(first), Effect::Changed);
    assert_eq!(f.state.dispatch(first), Effect::None);
    let pane = f.state.model().configuration.unwrap();
    assert_eq!(pane.fields[0].value, V::Integer(120));
    let second = Action::SetConfiguration(ConfigurationChange::new(
        pane.fields[1].target.unwrap(),
        6,
        V::Bool(false),
    ));
    assert_eq!(f.state.dispatch(second), Effect::Changed);
    assert_eq!(
        f.state.model().configuration.unwrap().fields[1].value,
        V::Bool(false)
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let now = std::time::Instant::now();
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    let changed = original
        .replace("= 20", "= 120")
        .replace("pvp=true", "pvp=false");
    assert_eq!(fs::read_to_string(&path).unwrap(), changed);
    for _ in 0..2 {
        let undo = editor_batch(&f.state, vec![E::Undo]);
        assert!(f.state.apply_editor_batch(undo, now).text_changed);
    }
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    let commit = f.state.next_save(now, true).0.unwrap();
    f.save(commit).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let pane = f.state.model().configuration.unwrap();
    let third = Action::SetConfiguration(ConfigurationChange::new(
        pane.fields[0].target.unwrap(),
        0,
        V::Integer(42),
    ));
    assert_eq!(f.state.dispatch(third), Effect::Changed);
    let record = f.state.next_save(now, true).0.unwrap();
    f.save(record).unwrap();
    let external = original.replace("= 20", "= 99");
    fs::write(&path, &external).unwrap();
    let commit = f.state.next_save(now, true).0.unwrap();
    assert_eq!(f.save(commit), Err(ProjectError::SaveConflict));
    assert_eq!(fs::read_to_string(&path).unwrap(), external);
    assert!(
        f.state
            .model()
            .configuration
            .unwrap()
            .fields
            .iter()
            .all(|row| !row.editable)
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn configuration_groups_aggregate_and_reject_stale_root_and_deleted_file() {
    use crate::presentation::{
        ConfigurationChange, ConfigurationFile as F, ConfigurationGroup as G,
        ConfigurationValue as V, PanelId,
    };
    let area = Sandbox::new();
    let game = area.0.join("game");
    let proxy = area.0.join("proxy");
    fs::create_dir_all(game.join("config")).unwrap();
    fs::create_dir_all(proxy.join("plugins/Other")).unwrap();
    fs::write(
        game.join("server.properties"),
        "max-players=20\nview-distance=8\n",
    )
    .unwrap();
    fs::write(
        game.join("config/paper-global.yml"),
        "misc:\n  max-joins-per-tick: 5\n",
    )
    .unwrap();
    fs::write(proxy.join("bukkit.yml"), "settings:\n  allow-end: true\n").unwrap();
    fs::write(
        proxy.join("plugins/Other/server.properties"),
        "max-players=10\n",
    )
    .unwrap();
    let repo = ProjectRepository::new(area.0.join("metadata"));
    let id = repo.create("test").unwrap().id();
    let first = repo.add_root(&id, "Game", &game).unwrap().roots()[0].id();
    let second = repo.add_root(&id, "Proxy", &proxy).unwrap().roots()[1].id();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(id));
    action(&mut state, &repo, Action::SelectRoot(first));
    action(
        &mut state,
        &repo,
        Action::ActivatePanel(PanelId::Configuration),
    );
    let effect = state.request_configuration();
    complete(&mut state, &repo, effect);
    assert!(state.model().editor.tabs.is_empty());
    action(
        &mut state,
        &repo,
        Action::SelectConfigurationGroup(G::Players),
    );
    let pane = state.model().configuration.unwrap();
    assert_eq!(
        pane.fields.iter().map(|row| row.kind).collect::<Vec<_>>(),
        vec![F::ServerProperties, F::PaperGlobal]
    );
    let old = pane.fields[0].target.unwrap();
    // Content changed before first actual edit: closed projection must
    // reject old proof and never overwrite or activate the file.
    fs::write(
        game.join("server.properties"),
        "max-players=99\nview-distance=8\n",
    )
    .unwrap();
    action(
        &mut state,
        &repo,
        Action::SetConfiguration(ConfigurationChange::new(old, 0, V::Integer(120))),
    );
    assert!(state.model().editor.tabs.is_empty());
    assert_eq!(
        fs::read_to_string(game.join("server.properties")).unwrap(),
        "max-players=99\nview-distance=8\n"
    );
    let pane = state.model().configuration.unwrap();
    assert_eq!(pane.fields[0].value, V::Integer(99));
    let old = pane.fields[0].target.unwrap();
    action(&mut state, &repo, Action::SelectRoot(second));
    assert_eq!(
        state.dispatch(Action::SetConfiguration(ConfigurationChange::new(
            old,
            0,
            V::Integer(999)
        ))),
        Effect::None
    );
    let effect = state.request_configuration();
    complete(&mut state, &repo, effect);
    let pane = state.model().configuration.unwrap();
    assert_eq!(pane.fields.len(), 1);
    assert_eq!(pane.fields[0].kind, F::Bukkit);
    assert_eq!(pane.fields[0].value, V::Bool(true));
    let old = pane.fields[0].target.unwrap();
    let field = pane.fields[0].index;
    fs::remove_file(proxy.join("bukkit.yml")).unwrap();
    let (_, scope) = state.sync_build_watch().unwrap();
    state.build_watch_event(WatchEvent {
        scope,
        available: true,
        hocon_only: false,
        hocon: Default::default(),
        artifacts: false,
    });
    let request = state.take_build_request().unwrap();
    let snapshot = repo.inspect_build(&request.scope, request.artifacts);
    assert!(state.complete_build(request, snapshot));
    assert!(state.model().configuration.unwrap().fields.is_empty());
    assert_eq!(
        state.dispatch(Action::SetConfiguration(ConfigurationChange::new(
            old,
            field,
            V::Bool(false)
        ))),
        Effect::None
    );
    assert!(!proxy.join("bukkit.yml").exists());
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn configuration_secrets_mask_reveal_edit_and_restore_without_activating() {
    use crate::presentation::{
        ConfigurationGroup as G, ConfigurationSecretInput, ConfigurationValue as V, PanelId,
    };
    let area = Sandbox::new();
    let root = area.0.join("server");
    fs::create_dir_all(root.join("config")).unwrap();
    let path = root.join("server.properties");
    let original =
        "# test\r\nmax-players=20\r\nrcon.password=synthetic-old\r\nenable-rcon=true\r\n";
    fs::write(&path, original).unwrap();
    fs::write(
        root.join("config/paper-global.yml"),
        "proxies:\n  velocity:\n    enabled: true\n    secret: 'synthetic-yaml'\n",
    )
    .unwrap();
    let repo = ProjectRepository::new(area.0.join("metadata"));
    let id = repo.create("test").unwrap().id();
    repo.add_root(&id, "Game", &root).unwrap();
    let mut state = Presentation::new(Localization::russian());
    action(&mut state, &repo, Action::ManageProjects);
    project_action(&mut state, &repo, ProjectAction::Open(id));
    action(
        &mut state,
        &repo,
        Action::ActivatePanel(PanelId::Configuration),
    );
    let effect = state.request_configuration();
    complete(&mut state, &repo, effect);
    action(
        &mut state,
        &repo,
        Action::SelectConfigurationGroup(G::Security),
    );
    let pane = state.model().configuration.unwrap();
    let secret = pane
        .fields
        .iter()
        .find(|row| {
            row.kind == crate::presentation::ConfigurationFile::ServerProperties
                && row.value == V::SecretPresent
        })
        .unwrap();
    let target = secret.target.unwrap();
    let field = secret.index;
    assert!(secret.secret.is_none());
    assert!(state.model().editor.tabs.is_empty());
    action(
        &mut state,
        &repo,
        Action::ToggleConfigurationSecret(target, field),
    );
    let pane = state.model().configuration.unwrap();
    assert!(
        pane.fields
            .iter()
            .filter_map(|row| row.secret.as_ref()?.revealed.as_deref())
            .eq(["synthetic-old"])
    );
    assert!(state.model().editor.tabs.is_empty());
    action(
        &mut state,
        &repo,
        Action::SelectConfigurationGroup(G::Players),
    );
    action(
        &mut state,
        &repo,
        Action::SelectConfigurationGroup(G::Security),
    );
    assert!(
        state
            .model()
            .configuration
            .unwrap()
            .fields
            .iter()
            .all(|row| row.secret.is_none())
    );
    action(
        &mut state,
        &repo,
        Action::BeginConfigurationSecretEdit(target, field),
    );
    let effect = state.dispatch_configuration_secret(ConfigurationSecretInput::Commit {
        target,
        field,
        text: "synthetic-new".into(),
    });
    complete(&mut state, &repo, effect);
    assert!(state.model().editor.document.is_none());
    assert_eq!(state.model().editor.tabs.len(), 1);
    let now = std::time::Instant::now();
    let recovery = RecoveryRepository::new(repo.storage_path().join("recovery-tests"));
    for _ in 0..2 {
        let job = state.next_save(now, true).0.unwrap();
        let result = execute_save(Ok(repo.clone()), Ok(recovery.clone()), job);
        assert!(result.result.is_ok());
        assert!(state.finish_save(result));
    }
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        original.replace("synthetic-old", "synthetic-new")
    );
    let saved = state.session_snapshot(crate::domain::session::WindowState::default());
    let project_session = saved
        .projects
        .iter()
        .find(|project| project.project_id == id)
        .unwrap();
    assert!(project_session.active.is_none());
    assert_eq!(project_session.tabs.len(), 1);
    assert!(project_session.tabs[0].background);
    let mut restored = Presentation::new(Localization::russian());
    let effect = restored.load_session(saved);
    complete(&mut restored, &repo, effect);
    assert!(restored.model().editor.document.is_none());
    assert_eq!(restored.model().editor.tabs.len(), 1);
    action(&mut restored, &repo, Action::NextFile);
    assert!(restored.model().editor.document.is_none());
    action(&mut restored, &repo, Action::ShowSwitcher(true));
    assert!(restored.model().editor.document.is_none());
}
