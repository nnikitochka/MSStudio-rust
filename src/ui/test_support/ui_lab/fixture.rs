//! Real views with synthetic data; no real repository or server actions.
use super::registry::CaseRun;
use crate::{
    localization::{Key, Localization},
    presentation::{
        Action, DeleteDialogModel, DeleteUncertainModel, ImportConflictModel, LargeDialogModel,
        LogsModel, MaterialDialogModel, MaterialDialogState, MoveDialogModel, MoveUncertainModel,
        NameModel, PanelId, Presentation, ProjectListEntry, ProjectManagerModel, RootDialog,
        RunSettingsModel, RunSettingsTab, RunSettingsTask, SettingsModel, UndoDialogModel,
        UndoUncertainModel,
    },
    ui::Studio,
};
use eframe::egui::{self, Ui};
use msstudio::{
    appearance::{AppearanceScale, AppearanceSettings},
    projects::{JavaCandidate, ServerRoot, ServerRunSettings},
};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

fn write_fixture(path: PathBuf, bytes: impl AsRef<[u8]>) {
    super::new_output(&path)
        .unwrap()
        .write_all(bytes.as_ref())
        .unwrap();
}

// Production-shaped fixture: the ordinary registered-project and file paths,
// with generated data in this request's own artifact directory.
fn server_fixture(
    variant: &str,
    run_root: &Path,
) -> &'static (
    msstudio::projects::ProjectRepository,
    msstudio::projects::Project,
) {
    use msstudio::projects::ProjectRepository;
    use std::{fs, io::Write, sync::OnceLock};
    type Fixture = (ProjectRepository, msstudio::projects::Project);
    static NORMAL: OnceLock<Fixture> = OnceLock::new();
    static MANY: OnceLock<Fixture> = OnceLock::new();
    static MINIMAL: OnceLock<Fixture> = OnceLock::new();
    let many = variant.starts_with("server-many");
    let minimal = variant == "server-minimal";
    let sample = if many {
        &MANY
    } else if minimal {
        &MINIMAL
    } else {
        &NORMAL
    };
    sample.get_or_init(|| {
        let dir = run_root.join(if many { "fixture-workbench-many" } else if minimal { "fixture-workbench-minimal" } else { "fixture-workbench" });
        fs::create_dir(&dir).unwrap();
        let root = dir.join("server");
        let proxy = dir.join("proxy");
        fs::create_dir(&root).unwrap();
        let repo = ProjectRepository::new(dir.join("metadata"));
        let project = repo.create(if many { "UI Lab very large sample project" } else { "UI Lab" }).unwrap();
        let mut project = repo.add_root(&project.id(), "Server 1", &root).unwrap();
        if minimal {
            write_fixture(root.join("server.properties"), "motd=Minimal fixture\n");
            return (repo, project);
        }
        fs::create_dir_all(root.join("plugins/ExamplePlugin")).unwrap();
        fs::create_dir_all(root.join("logs")).unwrap();
        fs::create_dir_all(root.join("world")).unwrap();
        fs::create_dir_all(&proxy).unwrap();
        for (file, content) in [
            ("server.properties", "# Minecraft server configuration\nmotd=UI Lab\nmax-players=20\nview-distance=10\nonline-mode=true\n"),
            ("bukkit.yml", "settings:\n  allow-end: true\n  warn-on-overload: true\n"),
            ("paper.yml", "settings:\n  velocity-support: false\n"),
            ("start.bat", "java -Xms2G -Xmx4G -jar server.jar nogui\n"),
            ("eula.txt", "eula=false\n"),
            ("plugins/ExamplePlugin/config.yml", "enabled: true\nmessage: Hello\n"),
            ("logs/latest.log", "[12:00:00 INFO]: Starting server\n[12:01:00 WARN]: Fixture warning\n[12:02:00 ERROR]: Fixture error\n[12:05:06 INFO]: Finished\n"),
            ("logs/2026-12-26-1.log", "[10:00:00 INFO]: Starting server\n[10:01:00 WARN]: Fixture warning\n[11:00:00 INFO]: Stopped\n"),
        ] { write_fixture(root.join(file), content); }
        write_fixture(proxy.join("velocity.toml"), "bind = \"127.0.0.1:25577\"\n");
        project = repo.add_root(&project.id(), "Proxy", &proxy).unwrap();
        // ZIPs contain descriptors only, never executable classes. No Java runs.
        for i in 0..if many { 24 } else { 1 } {
            let name = format!("ExamplePlugin{i:02}");
            let plugin_dir = root.join("plugins").join(&name);
            fs::create_dir_all(&plugin_dir).unwrap();
            write_fixture(plugin_dir.join("config.yml"), "enabled: true\n");
            let file = super::new_output(&root.join("plugins").join(format!("{name}.jar"))).unwrap();
            let mut jar = zip::ZipWriter::new(file);
            jar.start_file("plugin.yml", zip::write::SimpleFileOptions::default()).unwrap();
            jar.write_all(format!("name: {name}\nversion: 1.0.{i}\nmain: fixture.NoExecutableClass\napi-version: '1.21'\n").as_bytes()).unwrap();
            jar.finish().unwrap();
        }
        if many {
            for i in 0..12 {
                let other = dir.join(format!("extra-{i:02}")); fs::create_dir(&other).unwrap();
                write_fixture(other.join("server.properties"), "motd=Extra fixture\n");
                project = repo.add_root(&project.id(), &format!("Very long server name {i:02}"), &other).unwrap();
            }
            for i in 0..100 { write_fixture(root.join(format!("very-long-configuration-file-name-{i:03}.yml")), format!("fixture: {i}\n")); }
            for i in 1..=24 { write_fixture(root.join("logs").join(format!("2026-12-{:02}-2.log", 26-i)), format!("[00:00:00 INFO]: start\n{}[{:02}:05:06 ERROR]: end\n", "[00:01:00 WARN]: fixture warning\n".repeat(i*15), i%24)); }
        }
        let project = repo.refresh_server_artifacts(project, None);
        (repo, project)
    })
}

fn server_state(t: Localization, variant: &str, run_root: &Path) -> Presentation {
    use crate::{
        presentation::{ProjectAction, ProjectCompletion},
        workspace::{LoadedDocument, LoadedFile, Workspace},
    };
    let (repo, project) = server_fixture(variant, run_root);
    let mut workspace = Workspace::for_project(project);
    for (index, root) in project.roots().iter().enumerate() {
        let tree = project.scan_root(&root.id()).unwrap();
        workspace.append_root(root, Ok(Some(&tree)), index == 0);
    }
    let mut selected = None;
    let mut names: Vec<String> = if variant == "server-minimal" {
        vec!["server.properties".into()]
    } else {
        ["bukkit.yml", "server.properties", "start.bat"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    };
    if variant.starts_with("server-many") {
        names.extend((0..12).map(|i| format!("very-long-configuration-file-name-{i:03}.yml")));
    }
    for name in names {
        let file = workspace
            .file_ids()
            .iter()
            .copied()
            .find(|&id| {
                workspace
                    .file(id)
                    .is_some_and(|meta| meta.name.as_ref() == name)
            })
            .unwrap();
        let path = workspace
            .file(file)
            .unwrap()
            .source
            .as_ref()
            .unwrap()
            .relative_path()
            .to_owned();
        let source = std::fs::read_to_string(project.roots()[0].path().join(&path)).unwrap();
        assert!(workspace.accept_loaded_file(
            file,
            LoadedFile::Text(Box::new(LoadedDocument::new(source, Ok(None), &path)))
        ));
        if name
            == if matches!(variant, "editor" | "server-minimal") {
                "server.properties"
            } else {
                "start.bat"
            }
        {
            selected = Some(file);
        }
    }
    let file = selected.unwrap();
    workspace.open(file);
    workspace.reveal_file(file);
    let mut state = Presentation::new(t);
    state.open_project_manager();
    state.complete_project(ProjectCompletion::Listed(Ok(vec![project.clone()])));
    state.dispatch_project(ProjectAction::Open(project.id()));
    state.complete_project(ProjectCompletion::Opened(Ok((project.clone(), workspace))));
    if matches!(variant, "logs" | "server-many-logs") {
        state.dispatch(Action::ActivatePanel(PanelId::Logs));
        state.ui_lab_seed_registered_logs(repo);
    }
    state
}

pub fn prepare(ctx: &egui::Context, run: &CaseRun, run_root: &Path) -> Studio {
    use crate::project_io::ProjectIo;
    let t = Localization::russian();
    // Keep an explicit demo scenario and an empty plugins state for regression
    // coverage, but default workbench/chrome use real registered server roots.
    let real = run.case == "chrome"
        || (run.case == "workbench"
            && !matches!(run.variant.as_str(), "empty" | "demo" | "plugins"));
    let mut studio = if real || (run.case == "workbench" && run.variant == "empty") {
        Studio::with_state(
            ctx,
            t,
            true,
            true,
            false,
            if real {
                server_state(t, &run.variant, run_root)
            } else {
                Presentation::new(t)
            },
            ProjectIo::new(Err(msstudio::projects::ProjectError::StorageUnavailable)),
        )
    } else {
        Studio::demo(ctx, t, true, true, false)
    };
    let scale = AppearanceScale::ALL
        .into_iter()
        .find(|s| s.percent() == run.dpi)
        .expect("validated scale");
    let _ = studio.presentation.change_interface_scale(scale);
    if run.case == "workbench" {
        let action = match run.variant.as_str() {
            "terminal" => Some(Action::ActivatePanel(PanelId::Terminal)),
            "server-console" | "server-metrics" => Some(Action::ActivatePanel(PanelId::Server)),
            "plugins" | "server-plugins" | "server-many-plugins" => {
                Some(Action::ActivatePanel(PanelId::Plugins))
            }
            "settings" => Some(Action::OpenSettings),
            "search" => Some(Action::OpenSearch),
            "menu" => Some(Action::ToggleMenu),
            "switcher" => Some(Action::ShowSwitcher(true)),
            _ => None,
        };
        if run.variant == "server-metrics" {
            studio.terminal.lab_metrics = Some(msstudio::terminal::ServerMetrics {
                cpu_percent: Some(37.5),
                resident_bytes: Some(768 * 1024 * 1024),
                heap_max_bytes: Some(1024 * 1024 * 1024),
                port: Some(25571),
                uptime: std::time::Duration::from_secs(3723),
            });
        }
        // Apply only synthetic in-memory state, never real Project/Server effects.
        if let Some(action) = action {
            let _ = studio.presentation.dispatch(action);
        }
    }
    if run.case == "dialog.save" {
        studio.ui_lab_pending_exit(ctx, run.variant == "timeout");
    }
    if run.case == "dialog.terminal" {
        studio.terminal.confirm = Some(crate::ui::terminal::Close::Window);
    }
    studio
}

pub fn draw(studio: &mut Studio, ui: &mut Ui, run: &CaseRun, run_root: &Path) {
    match run.case.as_str() {
        "workbench" => {
            ui.painter().rect_filled(
                ui.max_rect(),
                0.,
                crate::ui::widgets::color(studio.palette.window),
            );
            studio.workbench(ui);
        }
        "project.manager" => {
            let project: msstudio::projects::Project=serde_json::from_value(serde_json::json!({
                "id":1,"name":"Проект UI Lab","roots":[{"id":1,"name":"Сервер 1","path":"/ui-lab/example-server"}]
            })).unwrap();
            let active = (run.variant != "empty").then_some(&project);
            let saved = active
                .map(ProjectListEntry::from_project)
                .into_iter()
                .collect::<Vec<_>>();
            let root_dialog =
                matches!(run.variant.as_str(), "relink" | "remove").then(|| RootDialog {
                    root: project.roots()[0].id(),
                    remove: run.variant == "remove",
                });
            let _ = studio.project_manager(
                ui,
                ProjectManagerModel {
                    add_root_only: matches!(run.variant.as_str(), "add" | "filled"),
                    root_dialog,
                    root_management_enabled: true,
                    projects: &saved,
                    active,
                    project_name: "",
                    root_name: if run.variant == "filled" {
                        "Fixture server"
                    } else {
                        ""
                    },
                    root_path: if matches!(run.variant.as_str(), "filled" | "relink") {
                        if cfg!(windows) {
                            "C:/ui-lab/example-server"
                        } else {
                            "/ui-lab/example-server"
                        }
                    } else {
                        ""
                    },
                    busy: (run.variant == "busy").then_some(Key::ProjectsLoading),
                    notice: (run.variant == "error").then_some(Key::ProjectStorageError),
                },
            );
        }
        "dialog.name" => {
            let name = "server.properties";
            let _ = studio.name_modal(
                ui,
                NameModel::Editing {
                    title: Key::ProjectRenameFileTitle,
                    context: "plugins/config".into(),
                    name,
                    select_end: 6,
                    enabled: run.variant != "error",
                    error: (run.variant == "error").then_some(Key::ProjectEntryNameInvalid),
                    folder_barrier: false,
                    original: Some("old.properties"),
                },
            );
        }
        "dialog.delete" if run.variant == "uncertain" => studio.delete_uncertain_modal(
            ui,
            DeleteUncertainModel {
                original: "plugins/config.yml".into(),
                trash_path: Some("fixture/trash/config.yml".into()),
                close: Action::Unavailable,
            },
        ),
        "dialog.move" if run.variant == "uncertain" => studio.move_uncertain_modal(
            ui,
            MoveUncertainModel {
                source: "plugins/config.yml".into(),
                destination: "plugins/archive/config.yml".into(),
                close: Action::Unavailable,
            },
        ),
        "dialog.undo" if run.variant == "uncertain" => studio.undo_uncertain_modal(
            ui,
            UndoUncertainModel {
                paths: vec![
                    "plugins/config.yml".into(),
                    "plugins/archive/config.yml".into(),
                ],
                close: Action::Unavailable,
            },
        ),
        "materials" => {
            use msstudio::projects::{
                MaterialCatalog, MaterialSource, MaterialSourceKind, ServerCoreKind,
            };
            let mut catalog = MaterialCatalog {
                minecraft_version: Some("1.21.1".into()),
                core: ServerCoreKind::Paper,
                source: MaterialSource {
                    kind: MaterialSourceKind::Core,
                    jar: PathBuf::from("fixture/paper.jar"),
                    api_version: Some("1.21".into()),
                },
                names: [
                    "STONE",
                    "DIAMOND_BLOCK",
                    "OAK_PLANKS",
                    "SAND",
                    "WATER",
                    "IRON_ORE",
                    "AIR",
                    "BEDROCK",
                    "LEGACY_STONE",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            };
            // Ensure the list really overflows at every supported viewport,
            // including the largest window at 90%. Keep the other fixtures stable.
            if run.variant == "scrolled" {
                catalog.names = (0..150)
                    .map(|i| format!("FIXTURE_MATERIAL_{i:03}"))
                    .collect();
            }
            let rows = match run.variant.as_str() {
                "scrolled" => (0..catalog.names.len()).collect(),
                "empty" => vec![],
                "legacy" => vec![8],
                _ => (0..8).collect(),
            };
            let state = match run.variant.as_str() {
                "loading" => MaterialDialogState::Loading,
                "unavailable" => MaterialDialogState::Unavailable(Key::MaterialsNoSource),
                _ => MaterialDialogState::Ready {
                    catalog: &catalog,
                    source: Key::MaterialsSourceCore,
                    source_path: "fixture/paper.jar",
                    rows: &rows,
                    copied: (run.variant == "copied").then_some(0),
                },
            };
            let _ = studio.material_modal(
                ui,
                MaterialDialogModel {
                    root_name: "Fixture server",
                    query: if run.variant == "empty" {
                        "NO_MATCH"
                    } else {
                        ""
                    },
                    legacy: run.variant == "legacy",
                    state,
                },
            );
        }
        "dialog.delete" => studio.delete_modal(
            ui,
            DeleteDialogModel {
                path: "plugins/example/config.yml".into(),
                root: "Сервер 1".into(),
                confirm: Action::Unavailable,
                cancel: Action::Unavailable,
            },
        ),
        "dialog.move" => studio.move_modal(
            ui,
            MoveDialogModel {
                source: "plugins/example/config.yml".into(),
                destination: "plugins/archive/config.yml".into(),
                confirm: Action::Unavailable,
                cancel: Action::Unavailable,
            },
        ),
        "dialog.undo" => studio.undo_modal(
            ui,
            UndoDialogModel {
                root: "Сервер 1".into(),
                path: "plugins/config.yml".into(),
                destination: Some("plugins/archive/config.yml".into()),
                body: Key::ProjectUndoMoveBody,
                error: None,
                confirm: Action::Unavailable,
                cancel: Action::Unavailable,
                forget: None,
            },
        ),
        "dialog.import" => studio.import_conflict_modal(
            ui,
            ImportConflictModel {
                count: 3,
                replace: Action::Unavailable,
                rename: Action::Unavailable,
                cancel: Action::Unavailable,
            },
        ),
        "dialog.large" => studio.large_text_modal(
            ui,
            LargeDialogModel {
                serial: 1,
                path: "logs/large.txt".into(),
                size: 64 * 1024 * 1024,
                full_limit: (run.variant == "full").then_some(128 * 1024 * 1024),
                confirm: Action::Unavailable,
                cancel: Action::Unavailable,
            },
        ),
        "dialog.save" => studio.edit_exit_modal(ui),
        "dialog.terminal" => studio.terminal.modal(ui, Localization::russian()),
        "settings" => {
            let extension_page = matches!(
                run.variant.as_str(),
                "extensions" | "extensions-disabled" | "extensions-inactive"
            );
            let extensions = [crate::presentation::InstalledExtension {
                id: "org.example.demo".to_owned(),
                target: "plugins/ExamplePlugin/config.yml".to_owned(),
                active: run.variant != "extensions-inactive",
                managed: None,
            }];
            let mut extension_draft = crate::presentation::DisabledExtensions::default();
            if matches!(
                run.variant.as_str(),
                "extensions-disabled" | "extensions-inactive"
            ) {
                extension_draft
                    .set_enabled("org.example.demo", false)
                    .unwrap();
            }
            let _ = studio.settings_modal(
                ui,
                SettingsModel {
                    window_size: Default::default(),
                    window_position: Default::default(),
                    sidebar_width: None,
                    query: if run.variant == "no-results" {
                        "несуществующий раздел"
                    } else {
                        ""
                    },
                    draft: AppearanceSettings {
                        scale: match run.dpi {
                            90 => AppearanceScale::Percent90,
                            110 => AppearanceScale::Percent110,
                            125 => AppearanceScale::Percent125,
                            150 => AppearanceScale::Percent150,
                            _ => AppearanceScale::Percent100,
                        },
                        ..Default::default()
                    },
                    color_draft: &msstudio::appearance::ColorPreviewSettings::default(),
                    dirty: matches!(run.variant.as_str(), "dirty" | "extensions-disabled"),
                    page: (run.variant != "no-results").then_some(if extension_page {
                        crate::presentation::SettingsPage::Extensions
                    } else {
                        crate::presentation::SettingsPage::Appearance
                    }),
                    matches_appearance: run.variant != "no-results",
                    matches_color_preview: run.variant != "no-results",
                    matches_extensions: run.variant != "no-results",
                    matches_keymap: run.variant != "no-results",
                    matches_storage: run.variant != "no-results",
                    storage: crate::presentation::StorageSettingsModel {
                        phase: crate::presentation::StoragePhase::Idle,
                        rows: &[],
                        cache_bytes: 0,
                        cache_total_complete: false,
                        clear_all: false,
                        notice: None,
                        confirmation: None,
                        cancelling: false,
                        result: None,
                    },
                    keymap_draft: &msstudio::keymap::Keymap::default(),
                    keymap_issue: None,
                    extensions: if extension_page { &extensions } else { &[] },
                    extension_draft: &extension_draft,
                    extension_packages: Default::default(),
                    extensions_restart_required: run.variant == "extensions-disabled",
                    minecraft_version: None,
                    minecraft_font_status: crate::presentation::ColorPreviewResourceStatus::Missing,
                    choosing_custom_font: false,
                    custom_font_error: false,
                    focus_search: false,
                },
            );
        }
        "run.jvm" | "run.program" | "run.java" => {
            let root: ServerRoot = serde_json::from_value(
                serde_json::json!({"id":1,"name":"Сервер 1","path":"ui-lab-fixture"}),
            )
            .unwrap();
            let task = RunSettingsTask {
                project: serde_json::from_value(serde_json::json!(1)).unwrap(),
                binding: root.binding(),
                epoch: 1,
                serial: 1,
            };
            let mut draft = ServerRunSettings::default();
            if run.variant == "populated" {
                draft.initial.enabled = true;
                draft.maximum.enabled = true;
                draft.jvm = vec!["-XX:+UseG1GC".into(), "-Dfile.encoding=UTF-8".into()];
                draft.program = vec!["nogui".into(), "--port=25565".into()];
            }
            let candidate = PathBuf::from(
                "/ui-lab/Java/very-long-plausible-path-with-many-segments/jdk-21/bin/java",
            );
            let candidates = [JavaCandidate {
                path: candidate.clone(),
                label: "JDK 21 (fixture)".into(),
                release: None,
                alias: false,
            }];
            let java_path = if run.variant == "long-path" {
                draft.java = msstudio::projects::JavaRuntime::Local(candidate);
                "/ui-lab/Java/very-long-plausible-path-with-many-segments/jdk-21/bin/java"
            } else {
                ""
            };
            let tab = match run.case.as_str() {
                "run.jvm" => RunSettingsTab::Jvm,
                "run.program" => RunSettingsTab::Program,
                _ => RunSettingsTab::Java,
            };
            let _ = studio.run_settings_modal(
                ui,
                RunSettingsModel {
                    download: None,
                    target: &task,
                    name: "Сервер 1",
                    loaded: run.variant != "loading",
                    can_save: !matches!(run.variant.as_str(), "loading" | "invalid"),
                    draft: &draft,
                    tab,
                    selected: [None, None],
                    candidates: Some(&candidates),
                    manually_added: &[],
                    java_path,
                    busy: (run.variant == "loading").then_some(Key::RunSettingsLoading),
                    notice: (run.variant == "invalid").then_some(Key::RunSettingsInvalidMemory),
                    focus_row: None,
                },
            );
        }
        "logs" => {
            let model = LogsModel::ui_lab_fixture(
                if run.variant == "query" { "latest" } else { "" },
                run.variant == "empty",
                run_root,
            );
            let body = ui.max_rect().shrink(12.);
            let width = body.width().min(if run.viewport == "compact" {
                230.
            } else {
                320.
            });
            studio.logs_panel(
                ui,
                body.with_max_x(body.left() + width),
                &model,
                &mut Vec::new(),
                &mut Vec::new(),
            );
        }
        "chrome" => {
            let model = studio.presentation.model();
            let rect = ui
                .max_rect()
                .with_max_y(ui.max_rect().top() + crate::theme::metrics::HEADER_HEIGHT);
            studio.toolbar(ui, rect, &model.toolbar, &mut Vec::new());
        }
        _ => unreachable!("validated case"),
    }
}

pub fn expected_search(run: &CaseRun) -> Option<(&'static str, &'static str)> {
    let t = Localization::russian();
    match run.case.as_str() {
        "settings" => Some((
            "settings.search",
            if run.variant == "no-results" {
                "несуществующий раздел"
            } else {
                t.text(Key::SettingsSearch)
            },
        )),
        "logs" => Some((
            "logs.search",
            if run.variant == "query" {
                "latest"
            } else {
                t.text(Key::LogsFilter)
            },
        )),
        _ => None,
    }
}
