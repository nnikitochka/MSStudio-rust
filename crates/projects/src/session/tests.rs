use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::projects::{Project, ProjectRepository};

struct TestArea(PathBuf);

impl TestArea {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "msstudio-session-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(fs::canonicalize(path).unwrap()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("test directory: {error}"),
            }
        }
    }

    fn repo(&self) -> SessionRepository {
        SessionRepository::new(self.0.join("config"))
    }

    fn project_repo(&self) -> ProjectRepository {
        ProjectRepository::new(self.0.join("data"))
    }

    fn project(&self) -> Project {
        let projects = self.project_repo();
        let project = projects.create("Test").unwrap();
        let server = self.0.join("server");
        fs::create_dir(&server).unwrap();
        fs::write(server.join("config.yml"), b"secret: private-test-content").unwrap();
        projects.add_root(&project.id(), "Server", &server).unwrap()
    }
}

impl Drop for TestArea {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn example(project: &Project) -> SessionState {
    let server = project.roots()[0].id();
    let file = ProjectFileId::new(server, "config.yml".into());
    let other = ProjectFileId::new(server, "plugins/Plugin/config.yml".into());
    SessionState {
        appearance: crate::appearance::AppearanceSettings::default(),
        keymap: Default::default(),
        settings_window_size: Default::default(),
        settings_window_position: Default::default(),
        settings_sidebar_width: None,
        dialog_windows: Default::default(),
        color_preview: crate::appearance::ColorPreviewSettings::default(),
        server_console_ratio: ServerConsoleRatio::default(),
        disabled_extensions: Default::default(),
        resource_favorites: Vec::new(),
        color_presets: Default::default(),
        last_project: Some(project.id()),
        projects: vec![ProjectSessionState {
            project_id: project.id(),
            active_root: Some(server),
            project_root_expanded: false,
            expanded: vec![
                ProjectFileId::new(server, PathBuf::new()),
                ProjectFileId::new(server, "plugins/Plugin".into()),
            ],
            selected: Some(TreeSelection::Directory(ProjectFileId::new(
                server,
                "plugins".into(),
            ))),
            tabs: vec![
                TabState {
                    file,
                    background: false,
                    caret: (12, 4),
                    scroll: Some([10.0, 100.25]),
                },
                TabState {
                    file: other.clone(),
                    background: false,
                    caret: (2, 1),
                    scroll: None,
                },
            ],
            active: Some(other),
            tree_scroll: Some([8.0, 900.5]),
            tree_scroll_by_root: BTreeMap::new(),
            tree_selection_by_root: BTreeMap::new(),
            tree_groups_by_root: BTreeMap::new(),
            plugins_by_root: BTreeMap::new(),
            root_revisions: Default::default(),
            panels: PanelState {
                visible: [true, false, false],
                project_size: 190,
                ..PanelState::default()
            },
        }],
        panels: PanelState {
            visible: [false, true, true],
            project_size: 120,
            terminal_size: 5300,
            details_size: 190,
            logs: Default::default(),
            configuration: Default::default(),
            resources: Default::default(),
            resource_tab: Default::default(),
            plugins: Default::default(),
            problems: Default::default(),
            server: Default::default(),
            colors: default_colors_panel(),
            side_sizes_are_widths: true,
            maximized: Some(SessionPanel::Terminal),
            focus: Some(SessionPanel::Details),
            restore: Some(([true, false, true], Some(SessionPanel::Project))),
        },
        window: WindowState {
            inner_size: [1440.0, 960.0],
            outer_position: Some([-1200.0, 30.25]),
            maximized: true,
        },
    }
}

#[test]
fn missing_session_does_not_create_storage() {
    let area = TestArea::new();
    let repo = area.repo();
    assert_eq!(repo.load().unwrap(), SessionState::default());
    assert!(!repo.storage_path().exists());
}

#[test]
fn roundtrip_preserves_session_and_not_file_contents_or_catalog() {
    let area = TestArea::new();
    let project = area.project();
    let catalog = area.project_repo().storage_path().join("projects.json");
    let catalog_before = fs::read(&catalog).unwrap();
    let repo = area.repo();
    let state = example(&project);
    repo.save(&state).unwrap();
    let bytes = fs::read_to_string(repo.storage_path().join("session.json")).unwrap();
    assert!(!bytes.contains("private-test-content"));
    assert!(!bytes.contains(&area.0.to_string_lossy().to_string()));
    assert_eq!(area.repo().load().unwrap(), state);
    assert_eq!(fs::read(catalog).unwrap(), catalog_before);
    assert_eq!(area.project_repo().open(&project.id()).unwrap(), project);
    assert_eq!(fs::read_dir(area.0.join("server")).unwrap().count(), 1);
}

#[test]
fn global_console_ratio_defaults_old_files_and_rejects_invalid_values() {
    let area = TestArea::new();
    let mut state = example(&area.project());
    let repo = area.repo();
    let path = repo.storage_path().join("session.json");
    repo.save(&state).unwrap();
    let old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(old["state"].get("server_console_ratio").is_none());
    assert_eq!(
        repo.load().unwrap().server_console_ratio.basis_points(),
        6500
    );
    state.server_console_ratio = ServerConsoleRatio::from_basis_points(7450).unwrap();
    repo.save(&state).unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(json["state"]["server_console_ratio"], 7450);
    assert!(
        json["state"]["projects"][0]["panels"]
            .get("server_console_ratio")
            .is_none()
    );
    assert_eq!(area.repo().load().unwrap(), state);
    for invalid in [999, 9001] {
        assert!(ServerConsoleRatio::from_basis_points(invalid).is_none());
        json["state"]["server_console_ratio"] = serde_json::json!(invalid);
        fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        assert_eq!(repo.load(), Err(SessionError::InvalidState));
    }
}

#[test]
fn old_ratio_session_resolves_all_profiles_once_without_losing_state() {
    let area = TestArea::new();
    let project = area.project();
    let repo = area.repo();
    let mut existing = example(&project);
    let mut fixed =
        ProjectSessionState::new(serde_json::from_value(serde_json::json!(999)).unwrap());
    fixed.panels.project_size = 377;
    fixed.panels.details_size = 312;
    existing.projects.push(fixed.clone());
    repo.save(&existing).unwrap();
    let path = repo.storage_path().join("session.json");
    // Имитируем настоящий старый JSON, в котором отсутствует признак единиц.
    let mut raw: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let panels = &mut raw["state"]["panels"];
    panels
        .as_object_mut()
        .unwrap()
        .remove("side_sizes_are_widths");
    panels["project_size"] = serde_json::json!(2500);
    panels["details_size"] = serde_json::json!(1900);
    let old_project = &mut raw["state"]["projects"][0]["panels"];
    old_project
        .as_object_mut()
        .unwrap()
        .remove("side_sizes_are_widths");
    old_project["project_size"] = serde_json::json!(3500);
    old_project["details_size"] = serde_json::json!(2000);
    let bytes = serde_json::to_vec(&raw).unwrap();
    fs::write(&path, &bytes).unwrap();
    let mut state = repo.load().unwrap();
    assert!(!state.panels.side_sizes_are_widths && !state.projects[0].panels.side_sizes_are_widths);
    assert_eq!(state.projects[1], fixed);
    assert!(state.resolve_side_widths());
    // Нормальная ширина 1440 − 82 = 1358, даже при максимизации окна.
    assert_eq!(
        (state.panels.project_size, state.panels.details_size),
        (340, 258)
    );
    assert_eq!(
        (
            state.projects[0].panels.project_size,
            state.projects[0].panels.details_size
        ),
        (475, 272)
    );
    assert_eq!(state.panels.terminal_size, existing.panels.terminal_size);
    assert_eq!(
        state.projects[0].panels.terminal_size,
        existing.projects[0].panels.terminal_size
    );
    assert_eq!(state.projects[1], fixed);
    assert_eq!(state.projects[0].tabs, existing.projects[0].tabs);
    assert!(state.panels.side_sizes_are_widths && state.projects[0].panels.side_sizes_are_widths);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    state.window.inner_size[0] = 720.;
    assert!(!state.resolve_side_widths());
    assert_eq!(state.panels.project_size, 340);
    repo.save(&state).unwrap();
    assert_eq!(repo.load().unwrap(), state);
    let mut invalid = state.clone();
    invalid.panels.project_size = MAX_SIDE_WIDTH + 1;
    assert_eq!(repo.save(&invalid), Err(SessionError::InvalidState));
    let mut invalid = state.clone();
    invalid.panels.terminal_size = 10_001;
    assert_eq!(repo.save(&invalid), Err(SessionError::InvalidState));
    let mut invalid = state.clone();
    invalid.panels.side_sizes_are_widths = false;
    invalid.panels.project_size = 10_001;
    assert_eq!(repo.save(&invalid), Err(SessionError::InvalidState));
}

#[test]
fn invalid_or_unknown_format_is_reported_without_touching_projects() {
    let area = TestArea::new();
    let project = area.project();
    let state = example(&project);
    let repo = area.repo();
    repo.save(&state).unwrap();
    let file = repo.storage_path().join("session.json");
    for invalid in [b"broken".as_slice(), br#"{"version":123,"state":{}}"#] {
        fs::write(&file, invalid).unwrap();
        assert_eq!(repo.load(), Err(SessionError::InvalidState));
        assert_eq!(fs::read(&file).unwrap(), invalid);
        assert_eq!(area.project_repo().open(&project.id()).unwrap(), project);
    }
    // После нового намеренного снимка рабочая область снова загружается.
    repo.save(&state).unwrap();
    assert_eq!(repo.load().unwrap(), state);
}

#[test]
fn validates_identifiers_paths_sizes_uniqueness_and_active_tabs() {
    let area = TestArea::new();
    let project = area.project();
    let state = example(&project);
    let server = project.roots()[0].id();
    let repo = area.repo();
    repo.save(&state).unwrap();
    for path in ["../outside.yml", "/etc/passwd", ""] {
        let mut invalid = state.clone();
        invalid.projects[0].tabs[0].file = ProjectFileId::new(server, path.into());
        assert_eq!(repo.save(&invalid), Err(SessionError::InvalidState));
    }
    let mut invalid = state.clone();
    invalid.projects[0].active = Some(ProjectFileId::new(server, "not-open.yml".into()));
    assert_eq!(repo.save(&invalid), Err(SessionError::InvalidState));
    let mut invalid = state.clone();
    let duplicate = invalid.projects[0].tabs[0].clone();
    invalid.projects[0].tabs.push(duplicate);
    assert_eq!(repo.save(&invalid), Err(SessionError::InvalidState));
    let mut invalid = state.clone();
    invalid.window.inner_size[0] = f32::NAN;
    assert_eq!(repo.save(&invalid), Err(SessionError::InvalidState));
    let mut invalid = state.clone();
    invalid.projects[0].tabs[1].caret = (0, 1);
    assert_eq!(repo.save(&invalid), Err(SessionError::InvalidState));
    for offset in [[-1., 0.], [0., f32::INFINITY]] {
        let mut invalid = state.clone();
        invalid.projects[0]
            .tree_scroll_by_root
            .insert(server, offset);
        assert_eq!(repo.save(&invalid), Err(SessionError::InvalidState));
    }
    let mut invalid = state.clone();
    let invalid_root = serde_json::from_value(serde_json::json!(0)).unwrap();
    invalid.projects[0]
        .tree_scroll_by_root
        .insert(invalid_root, [1., 2.]);
    assert_eq!(repo.save(&invalid), Err(SessionError::InvalidState));
    assert_eq!(repo.load().unwrap(), state);
}

#[test]
fn limits_state_items_and_serialized_bytes_before_replacing_previous_file() {
    let area = TestArea::new();
    let project = area.project();
    let repo = area.repo();
    let state = example(&project);
    repo.save(&state).unwrap();
    let mut too_many = state.clone();
    too_many.projects[0].tabs = vec![state.projects[0].tabs[0].clone(); MAX_TABS + 1];
    assert_eq!(repo.save(&too_many), Err(SessionError::LimitExceeded));
    let mut too_many = state.clone();
    too_many.projects[0].tree_scroll_by_root = (1..=MAX_ROOTS + 1)
        .map(|id| {
            (
                serde_json::from_value(serde_json::json!(id)).unwrap(),
                [1., 2.],
            )
        })
        .collect();
    assert_eq!(repo.save(&too_many), Err(SessionError::LimitExceeded));
    let mut too_large = state.clone();
    let server = project.roots()[0].id();
    let segment = "x".repeat(240);
    too_large.projects[0].expanded = (0..1200)
        .map(|i| {
            let path = format!("{segment}/{segment}/{segment}/{segment}/{i}");
            ProjectFileId::new(server, path.into())
        })
        .collect();
    assert_eq!(repo.save(&too_large), Err(SessionError::StateTooLarge));
    assert_eq!(repo.load().unwrap(), state);
    let file = fs::File::create(repo.storage_path().join("session.json")).unwrap();
    file.set_len(MAX_STATE_BYTES as u64 + 1).unwrap();
    assert_eq!(repo.load(), Err(SessionError::StateTooLarge));
}

#[cfg(unix)]
#[test]
fn preserves_non_utf8_relative_id_without_lossy_conversion() {
    use std::os::unix::ffi::OsStrExt;
    let area = TestArea::new();
    let project = area.project();
    let mut state = example(&project);
    let path = std::ffi::OsStr::from_bytes(b"plugins/\xff/config.yml");
    let file = ProjectFileId::new(project.roots()[0].id(), path.into());
    state.projects[0].tabs[0].file = file.clone();
    state.projects[0].selected = Some(TreeSelection::File(file.clone()));
    area.repo().save(&state).unwrap();
    let reopened = area.repo().load().unwrap();
    assert_eq!(reopened, state);
    assert_eq!(reopened.projects[0].tabs[0].file, file);
}

#[test]
fn concurrent_readers_observe_only_complete_session_snapshots() {
    let area = TestArea::new();
    let repo = area.repo();
    repo.save(&SessionState::default()).unwrap();
    let reader = {
        let repo = repo.clone();
        std::thread::spawn(move || {
            for _ in 0..64 {
                let state = repo.load().unwrap();
                let [width, height] = state.window.inner_size;
                assert!(width == 1180.0 && height == 760.0 || width == height * 2.0);
                std::thread::yield_now();
            }
        })
    };
    let writers: Vec<_> = (0..8)
        .map(|i| {
            let repo = repo.clone();
            std::thread::spawn(move || {
                let height = (i + 400) as f32;
                let state = SessionState {
                    window: WindowState {
                        inner_size: [height * 2.0, height],
                        ..WindowState::default()
                    },
                    ..SessionState::default()
                };
                repo.save(&state).unwrap();
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }
    reader.join().unwrap();
    let state = repo.load().unwrap();
    assert_eq!(state.window.inner_size[0], state.window.inner_size[1] * 2.0);
    assert_eq!(fs::read_dir(repo.storage_path()).unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn failed_atomic_write_keeps_previous_session() {
    use std::os::unix::fs::PermissionsExt;
    let area = TestArea::new();
    let project = area.project();
    let repo = area.repo();
    let state = example(&project);
    repo.save(&state).unwrap();
    let file = repo.storage_path().join("session.json");
    let before = fs::read(&file).unwrap();
    fs::set_permissions(repo.storage_path(), fs::Permissions::from_mode(0o500)).unwrap();
    let denied = fs::File::create(repo.storage_path().join("probe")).is_err();
    let update = repo.save(&SessionState::default());
    fs::set_permissions(repo.storage_path(), fs::Permissions::from_mode(0o700)).unwrap();
    if denied {
        assert_eq!(
            update,
            Err(SessionError::Io(io::ErrorKind::PermissionDenied))
        );
        assert_eq!(fs::read(file).unwrap(), before);
        assert_eq!(repo.load().unwrap(), state);
    }
}

#[test]
fn old_session_json_without_active_root_is_still_loadable() {
    let area = TestArea::new();
    let repo = area.repo();
    let project = area.project();
    let state = example(&project);
    repo.save(&state).unwrap();
    let path = repo.storage_path().join("session.json");
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    json["state"]["projects"][0]
        .as_object_mut()
        .unwrap()
        .remove("active_root");
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    let mut expected = state;
    expected.projects[0].active_root = None;
    assert_eq!(repo.load().unwrap(), expected);
}

#[test]
fn logs_panel_is_independent_of_retired_details_and_roundtrips() {
    let mut state = SessionState::default();
    state.panels.visible = [false, false, true];
    state.panels.logs = SidePanelState {
        visible: true,
        width: 391,
        restore_visible: true,
    };
    state.panels.focus = Some(SessionPanel::Logs);
    state.panels.maximized = Some(SessionPanel::Logs);
    state.panels.restore = Some(([false, false, true], Some(SessionPanel::Logs)));
    state.retire_file_details();
    assert_eq!(state.panels.visible, [false, false, false]);
    assert!(state.panels.logs.visible);
    assert_eq!(state.panels.logs.width, 391);
    assert_eq!(
        state.panels.restore,
        Some(([false, false, false], Some(SessionPanel::Logs)))
    );
    assert_eq!(state.panels.focus, Some(SessionPanel::Logs));
    let bytes = serde_json::to_vec(&state).unwrap();
    assert_eq!(
        serde_json::from_slice::<SessionState>(&bytes).unwrap(),
        state
    );
    let mut legacy = serde_json::to_value(state).unwrap();
    legacy["panels"].as_object_mut().unwrap().remove("logs");
    let reopened: SessionState = serde_json::from_value(legacy).unwrap();
    assert!(!reopened.panels.logs.visible);
}

#[test]
fn configuration_session_is_optional_and_normalizes_right_panel_conflicts() {
    let mut json = serde_json::to_value(PanelState::default()).unwrap();
    json.as_object_mut().unwrap().remove("configuration");
    let mut state: PanelState = serde_json::from_value(json).unwrap();
    assert_eq!(state.configuration, SidePanelState::default());
    state.logs = SidePanelState {
        visible: true,
        width: 321,
        restore_visible: true,
    };
    state.configuration = SidePanelState {
        visible: true,
        width: 432,
        restore_visible: true,
    };
    state.focus = Some(SessionPanel::Configuration);
    state.maximized = Some(SessionPanel::Logs);
    state.restore = Some(([false, false, false], Some(SessionPanel::Logs)));
    assert!(state.retire_file_details());
    assert!(state.configuration.visible && !state.logs.visible);
    assert!(state.logs.restore_visible && !state.configuration.restore_visible);
    assert_eq!(state.focus, Some(SessionPanel::Configuration));
    assert_eq!(state.maximized, None);
    assert_eq!(state.configuration.width, 432);
    assert_eq!(state.logs.width, 321);
    let loaded: PanelState = serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
    assert_eq!(state, loaded);
    state.configuration.width = MAX_SIDE_WIDTH + 1;
    assert!(!state.valid_sizes());
}

#[test]
fn resources_right_island_restores_only_owner_and_keeps_old_profiles() {
    let mut old = serde_json::to_value(SessionState::default()).unwrap();
    let object = old["panels"].as_object_mut().unwrap();
    object.remove("resources");
    object.remove("resource_tab");
    old.as_object_mut().unwrap().remove("resource_favorites");
    let old: SessionState = serde_json::from_value(old).unwrap();
    assert_eq!(old.panels.resources, SidePanelState::default());
    assert_eq!(old.panels.resource_tab, ResourceTab::Sounds);
    assert!(old.resource_favorites.is_empty());

    let mut state = old;
    state.panels.resources = SidePanelState {
        visible: true,
        width: 437,
        restore_visible: true,
    };
    state.panels.configuration = SidePanelState {
        visible: true,
        width: 321,
        restore_visible: true,
    };
    state.panels.logs = SidePanelState {
        visible: true,
        width: 295,
        restore_visible: true,
    };
    state.panels.focus = Some(SessionPanel::Resources);
    state.panels.maximized = Some(SessionPanel::Resources);
    state.panels.resource_tab = ResourceTab::Favorites;
    state.panels.restore = Some(([false, false, false], Some(SessionPanel::Resources)));
    state.resource_favorites = vec![
        "minecraft:entity.generic.eat".into(),
        "minecraft:entity.generic.drink".into(),
    ];
    assert!(state.retire_file_details());
    assert!(state.panels.resources.visible && state.panels.resources.restore_visible);
    assert!(!state.panels.logs.visible && !state.panels.configuration.visible);
    assert!(!state.panels.logs.restore_visible && !state.panels.configuration.restore_visible);
    assert_eq!(state.panels.resources.width, 437);
    assert_eq!(state.panels.configuration.width, 321);
    assert_eq!(state.panels.logs.width, 295);
    assert!(state.validate().is_ok());
    let restored: SessionState =
        serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
    assert_eq!(restored, state);
    state.panels.resources.width = MAX_SIDE_WIDTH + 1;
    assert!(!state.panels.valid_sizes());
}

#[test]
fn old_session_without_problems_restores_terminal_and_default_hidden_problems() {
    let mut json = serde_json::to_value(SessionState::default()).unwrap();
    json["panels"].as_object_mut().unwrap().remove("problems");
    let loaded: SessionState = serde_json::from_value(json).unwrap();
    assert!(loaded.panels.visible[1]);
    assert!(!loaded.panels.problems.visible);
    assert_eq!(loaded.panels.problems.ratio, 3300);
}

#[test]
fn old_session_without_server_and_conflicting_bottom_panels_normalize() {
    let mut json = serde_json::to_value(PanelState::default()).unwrap();
    json.as_object_mut().unwrap().remove("server");
    let mut old: PanelState = serde_json::from_value(json).unwrap();
    assert_eq!(old.server, BottomPanelState::default());
    assert!(old.visible[1]);
    old.problems.visible = true;
    old.server.visible = true;
    old.focus = Some(SessionPanel::Server);
    old.maximized = Some(SessionPanel::Terminal);
    old.restore = Some(([false, true, false], Some(SessionPanel::Problems)));
    old.problems.restore_visible = true;
    old.server.restore_visible = true;
    old.server.ratio = 4600;
    assert!(old.retire_file_details());
    assert!(old.server.visible);
    assert!(!old.visible[1] && !old.problems.visible);
    assert_eq!(old.focus, Some(SessionPanel::Server));
    assert_eq!(old.maximized, None);
    assert_eq!(
        old.restore,
        Some(([false, false, false], Some(SessionPanel::Problems)))
    );
    assert!(old.problems.restore_visible && !old.server.restore_visible);
    let roundtrip: PanelState =
        serde_json::from_value(serde_json::to_value(&old).unwrap()).unwrap();
    assert_eq!(old, roundtrip);
    old.server.ratio = 10_001;
    assert!(!old.valid_sizes());
}

#[test]
fn color_preview_settings_are_optional_in_old_sessions_and_roundtrip() {
    use crate::appearance::{ColorPreviewFont, ColorPreviewSettings};

    let area = TestArea::new();
    let mut old = example(&area.project());
    let old_json = serde_json::to_value(&old).unwrap();
    assert!(old_json.get("color_preview").is_none());
    let restored: SessionState = serde_json::from_value(old_json).unwrap();
    assert_eq!(restored.color_preview, ColorPreviewSettings::default());

    let previous: ColorPreviewSettings =
        serde_json::from_value(serde_json::json!({"enabled": true, "font": "minecraft"})).unwrap();
    assert!(!previous.plain_values);
    assert!(previous.group_list_rows);
    assert!(previous.animate_obfuscated_text);
    old.color_preview = ColorPreviewSettings {
        enabled: true,
        plain_values: true,
        group_list_rows: false,
        animate_obfuscated_text: false,
        font: ColorPreviewFont::Custom(std::env::temp_dir().join("Шрифт.OTF")),
    };
    assert!(old.validate().is_ok());
    let encoded = serde_json::to_vec(&old).unwrap();
    let restored: SessionState = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(restored.color_preview, old.color_preview);
    old.color_preview.font = ColorPreviewFont::Custom(PathBuf::from("relative.ttf"));
    assert!(matches!(old.validate(), Err(SessionError::InvalidState)));
}

#[test]
fn extension_choices_are_persisted_by_id_and_old_profiles_default_enabled() {
    let area = TestArea::new();
    let repo = area.repo();
    let mut state = SessionState::default();
    repo.save(&state).unwrap();
    assert!(
        repo.load()
            .unwrap()
            .disabled_extensions
            .is_enabled("org.example.demo")
    );
    state
        .disabled_extensions
        .set_enabled("org.example.demo", false)
        .unwrap();
    repo.save(&state).unwrap();
    let mut read = repo.load().unwrap();
    assert!(!read.disabled_extensions.is_enabled("org.example.demo"));
    assert!(read.disabled_extensions.is_enabled("org.example.other"));
    read.disabled_extensions
        .set_enabled("org.example.demo", true)
        .unwrap();
    repo.save(&read).unwrap();
    assert!(repo.load().unwrap().disabled_extensions.is_empty());
}

#[test]
fn settings_window_size_uses_global_session_and_old_default() {
    let sandbox = TestArea::new();
    let repo = SessionRepository::new(sandbox.0.join("settings-size"));
    let mut state = SessionState::default();
    repo.save(&state).unwrap();
    let path = repo.storage_path().join("session.json");
    assert!(
        !fs::read_to_string(&path)
            .unwrap()
            .contains("settings_window_size")
    );
    assert_eq!(
        repo.load().unwrap().settings_window_size.points(),
        [700, 370]
    );

    state.settings_window_size = SettingsWindowSize::from_points([1040, 620]).unwrap();
    repo.save(&state).unwrap();
    assert_eq!(repo.load().unwrap(), state);
    let invalid = fs::read_to_string(&path).unwrap().replace("1040", "0");
    fs::write(path, invalid).unwrap();
    assert!(matches!(repo.load(), Err(SessionError::InvalidState)));
}

#[test]
fn settings_position_and_sidebar_are_optional_validated_global_preferences() {
    let area = TestArea::new();
    let repo = SessionRepository::new(area.0.join("settings-geometry"));
    let mut state = SessionState::default();
    repo.save(&state).unwrap();
    let path = repo.storage_path().join("session.json");
    let old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for field in ["settings_window_position", "settings_sidebar_width"] {
        assert!(old["state"].get(field).is_none());
    }
    assert_eq!(repo.load().unwrap(), state);
    state.settings_window_position =
        SettingsWindowPosition::from_basis_points([Some(9200), None]).unwrap();
    state.settings_sidebar_width = SettingsSidebarWidth::from_points(289);
    repo.save(&state).unwrap();
    assert_eq!(repo.load().unwrap(), state);
    let valid: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for (field, invalid) in [
        ("settings_window_position", serde_json::json!([10001, null])),
        ("settings_sidebar_width", serde_json::json!(87)),
        ("settings_sidebar_width", serde_json::json!(32769)),
    ] {
        let mut bad = valid.clone();
        bad["state"][field] = invalid;
        fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(matches!(repo.load(), Err(SessionError::InvalidState)));
    }
}

#[test]
fn process_window_remembers_even_minimum_size_without_weakening_other_windows() {
    let area = TestArea::new();
    let repo = SessionRepository::new(area.0.join("process-window"));
    let kind = DialogWindowKind::Processes;
    let minimum = kind.size_from_points([300, 100]).unwrap();
    assert!(kind.size_from_points([299, 100]).is_none());
    assert!(kind.size_from_points([300, 99]).is_none());
    assert!(kind.size_from_points([32_769, 100]).is_none());
    assert!(
        DialogWindowKind::RunSettings
            .size_from_points([300, 100])
            .is_none()
    );

    let mut state = SessionState::default();
    let geometry = kind.default_geometry();
    assert_eq!(geometry.size, minimum);
    assert_eq!(state.dialog_windows.saved(kind), None);
    assert!(state.dialog_windows.set(kind, geometry));
    assert!(!state.dialog_windows.set(kind, geometry));
    assert!(
        !state
            .dialog_windows
            .set(DialogWindowKind::Projects, geometry)
    );
    repo.save(&state).unwrap();
    assert_eq!(
        repo.load().unwrap().dialog_windows.saved(kind),
        Some(geometry)
    );

    let path = repo.storage_path().join("session.json");
    let valid: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for invalid in [
        serde_json::json!({"processes": {"size": [299, 100]}}),
        serde_json::json!({"run_settings": {"size": [300, 100]}}),
        serde_json::json!({"processes": {"size": [300, 100], "position": [10001, 0]}}),
    ] {
        let mut bad = valid.clone();
        bad["state"]["dialog_windows"] = invalid;
        fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(matches!(repo.load(), Err(SessionError::InvalidState)));
    }
}

#[test]
fn full_dialog_geometries_are_global_independent_and_legacy_safe() {
    let area = TestArea::new();
    let repo = SessionRepository::new(area.0.join("dialog-windows"));
    let mut state = SessionState::default();
    repo.save(&state).unwrap();
    let path = repo.storage_path().join("session.json");
    let old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(old["state"].get("dialog_windows").is_none());
    assert_eq!(repo.load().unwrap(), state);
    let kind = DialogWindowKind::RunSettings;
    let geometry = DialogWindowState {
        size: SettingsWindowSize::from_points([810, 475]).unwrap(),
        position: SettingsWindowPosition::from_basis_points([Some(7120), None]).unwrap(),
    };
    assert!(state.dialog_windows.set(kind, geometry));
    assert!(!state.dialog_windows.set(kind, geometry));
    assert!(
        !state
            .dialog_windows
            .set(DialogWindowKind::Settings, geometry)
    );
    assert_eq!(
        state.dialog_windows.get(DialogWindowKind::Materials),
        DialogWindowKind::Materials.default_geometry()
    );
    let child = DialogWindowKind::JavaDownload;
    let child_geometry = DialogWindowState {
        size: SettingsWindowSize::from_points([510, 318]).unwrap(),
        position: SettingsWindowPosition::from_basis_points([None, Some(3250)]).unwrap(),
    };
    assert!(state.dialog_windows.set(child, child_geometry));
    assert_eq!(state.dialog_windows.get(kind), geometry);
    repo.save(&state).unwrap();
    assert_eq!(repo.load().unwrap(), state);
    assert_eq!(
        repo.load().unwrap().dialog_windows.get(child),
        child_geometry
    );
    let valid: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for invalid in [
        serde_json::json!({"run_settings": {"size": [100, 100]}}),
        serde_json::json!({"projects": {"size": [600, 400], "position": [10001, null]}}),
        serde_json::json!({"settings": {"size": [700, 370]}}),
    ] {
        let mut bad = valid.clone();
        bad["state"]["dialog_windows"] = invalid;
        fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(matches!(repo.load(), Err(SessionError::InvalidState)));
    }
    assert!(state.dialog_windows.set(kind, kind.default_geometry()));
    assert_eq!(state.dialog_windows.get(child), child_geometry);
    assert!(state.dialog_windows.set(child, child.default_geometry()));
    repo.save(&state).unwrap();
    let reset: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(reset["state"].get("dialog_windows").is_none());
}
