//! Поздняя публикация сборки не становится новым открытием редактора.
use super::*;
use crate::{
    presentation::{
        Action, Effect, JavaDownloadAction, PanelId, ProjectAction, ProjectCompletion,
        ProjectOperation, RunSettingsAction, RunSettingsTab, SettingsAction,
    },
    ui::{Studio, test_support::HeadlessContextExt},
    workspace::{LoadedDocument, LoadedFile, Workspace},
};
use eframe::egui::{RawInput, Rect, Shape, pos2, vec2};
use msstudio::projects::{ProjectRepository, WatchEvent};
use std::{fs, io::Write, time::SystemTime};

struct TestArea(PathBuf);

impl Drop for TestArea {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn jar(path: &Path, entries: &[(&str, &str)]) {
    let mut jar = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, data) in entries {
        jar.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        jar.write_all(data.as_bytes()).unwrap();
    }
    jar.finish().unwrap();
}

fn write_core(path: &Path) {
    let versions = format!("{}\t26.2\t26.2/server-26.2.jar\n", "0".repeat(64));
    jar(
        path,
        &[
            (
                "META-INF/MANIFEST.MF",
                "Manifest-Version: 1.0\r\nMain-Class: net.minecraft.bundler.Main\r\n\r\n",
            ),
            ("net/minecraft/bundler/Main.class", "fixture"),
            ("META-INF/versions.list", &versions),
            ("META-INF/main-class", "net.minecraft.server.Main"),
        ],
    );
}

fn render(ctx: &Context, studio: &Studio, state: &Presentation) -> String {
    fn collect(shape: &Shape, out: &mut String) {
        match shape {
            Shape::Text(text) => out.push_str(text.galley.text()),
            Shape::Vec(group) => group.iter().for_each(|shape| collect(shape, out)),
            _ => {}
        }
    }

    let document = state.model().editor.document.unwrap();
    let rect = Rect::from_min_size(pos2(0., 0.), vec2(680., 420.));
    let frame = ctx.run_headless_ui(
        RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        },
        |ui| {
            if state.run_settings_model().is_some() {
                // Тот же disabled scope, что draw_frozen_workbench: внешний
                // диалог запрещает ввод, но оставляет содержимое читаемым.
                ui.scope_builder(egui::UiBuilder::new().disabled(), |ui| {
                    ui.set_opacity(1.);
                    studio.virtual_document(ui, rect, &document, true, &mut Vec::new());
                });
            } else {
                studio.virtual_document(ui, rect, &document, true, &mut Vec::new());
            }
            release_unseen(ctx);
        },
    );
    let mut text = String::new();
    for shape in &frame.shapes {
        collect(&shape.shape, &mut text);
    }
    frame.drop_without_applying_deltas();
    text
}

fn publish_prepared(runtime: &mut Runtime, ctx: &Context, state: &mut Presentation, batch: Batch) {
    let (tx, rx) = mpsc::channel();
    tx.send(PreparedBatch {
        rows: batch
            .rows
            .iter()
            .map(|&line| {
                (
                    line,
                    prepare_row(&batch.document, line, runtime.include_plain),
                )
            })
            .collect(),
        summaries: batch
            .long_lists
            .iter()
            .map(|&list| {
                (
                    list.start as u32,
                    prepare_list_summary(&batch.document, list, runtime.include_plain),
                )
            })
            .collect(),
    })
    .unwrap();
    runtime.preview = Some(PreviewJob { batch, rx });
    runtime.sync(ctx, state);
}

#[test]
fn ready_plugins_and_font_replacement_keep_the_same_rendered_editor() {
    let area = TestArea(std::env::temp_dir().join(format!(
        "msstudio-plugins-preview-{}-{}",
        std::process::id(),
        SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    )));
    let root = area.0.join("server");
    fs::create_dir_all(root.join("plugins")).unwrap();
    write_core(&root.join("server.jar"));
    jar(
        &root.join("plugins/sample.jar"),
        &[(
            "plugin.yml",
            "name: Sample\nmain: example.Plugin\nversion: '1.0'\n",
        )],
    );
    let file_name = "restored.yml";
    let source = "green: '&aGreen marker'\nplain: Unchanged neighbor\n";
    fs::write(root.join(file_name), source).unwrap();
    let repo = ProjectRepository::new(area.0.join("metadata"));
    let project_id = repo.create("test").unwrap().id();
    repo.add_root(&project_id, "server", &root).unwrap();

    let mut state = Presentation::new(Localization::russian());
    state.dispatch(Action::OpenSettings);
    state.dispatch_settings(SettingsAction::ColorPreviewEnabled(true));
    state.dispatch_settings(SettingsAction::ColorPreviewFont(
        ColorPreviewFont::Minecraft,
    ));
    state.dispatch_settings(SettingsAction::ColorPreviewPlainValues(true));
    state.dispatch_settings(SettingsAction::Ok);

    let project = repo.open(&project_id).unwrap();
    let root_binding = project.roots().first().unwrap();
    let root_id = root_binding.id();
    let mut workspace = Workspace::for_project(&project);
    let tree = project.scan_root(&root_binding.id()).unwrap();
    workspace.append_root(root_binding, Ok(Some(&tree)), true);
    let file = workspace
        .file_ids()
        .iter()
        .copied()
        .find(|&id| workspace.file(id).unwrap().name.as_ref() == file_name)
        .unwrap();
    assert!(workspace.accept_loaded_file(
        file,
        LoadedFile::Text(Box::new(LoadedDocument::new(
            source.into(),
            Ok(None),
            Path::new(file_name),
        ))),
    ));
    state.dispatch(Action::ManageProjects);
    state.complete_project(ProjectCompletion::Listed(Ok(vec![project.clone()])));
    state.dispatch_project(ProjectAction::Open(project_id));
    state.complete_project(ProjectCompletion::Opened(Ok((project, workspace))));
    state.dispatch(Action::ActivatePanel(PanelId::Plugins));
    let target = state.color_preview_target().unwrap();
    assert_eq!(state.editor_minecraft_version(), None);
    assert!(!state.model().plugins.unwrap().ready);
    let (_, scope) = state.sync_build_watch().unwrap();
    state.build_watch_event(WatchEvent {
        scope: scope.clone(),
        available: true,
        hocon_only: false,
        hocon: Default::default(),
        artifacts: true,
    });
    let request = state.take_build_request().unwrap();

    let ctx = Context::default();
    let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let mut runtime = Runtime::default();
    runtime.sync(&ctx, &mut state);
    assert_eq!(render(&ctx, &studio, &state), "");
    let first = take_request(&ctx).unwrap();
    publish_prepared(&mut runtime, &ctx, &mut state, first.clone());
    let displayed = render(&ctx, &studio, &state);
    assert!(
        displayed.contains("Green marker")
            && displayed.contains("Unchanged neighbor")
            && !displayed.contains("&aGreen"),
        "{displayed:?}"
    );
    let first_generation = runtime.revision;
    let document = state.model().editor.document.unwrap();
    let original = super::super::row(&ctx, &document, 0).unwrap().0;

    // Результат проверки публикуется именно после готового кадра.
    assert!(state.complete_build(request, repo.inspect_build(&scope, true)));
    assert!(state.model().plugins.unwrap().ready);
    assert_eq!(state.editor_minecraft_version(), Some("26.2"));
    assert_eq!(state.color_preview_target(), Some(target));

    // Завершение локального чтения управляется каналом, а не таймером.
    let (font_tx, font_rx) = mpsc::channel();
    runtime.resource = Some(ResourceJob {
        version: "26.2".into(),
        cancel: Arc::default(),
        rx: font_rx,
    });
    runtime.sync(&ctx, &mut state);
    assert!(super::super::config(&ctx).resources_pending);
    assert_eq!(runtime.revision, first_generation);
    assert_eq!(render(&ctx, &studio, &state), displayed);
    assert!(take_request(&ctx).is_none());
    font_tx.send(Ok(None)).unwrap();
    runtime.sync(&ctx, &mut state);
    assert_eq!(runtime.revision, first_generation);
    assert_eq!(render(&ctx, &studio, &state), displayed);
    assert!(take_request(&ctx).is_none());
    assert!(Arc::ptr_eq(
        &original,
        &super::super::row(&ctx, &document, 0).unwrap().0
    ));

    // Действительно ставший доступным ресурс обновляет весь пакет.
    // До его публикации показываются прежние строки, а не пустое полотно.
    let (font_tx, font_rx) = mpsc::channel();
    runtime.download_resource = Some(ResourceJob {
        version: "26.2".into(),
        cancel: Arc::default(),
        rx: font_rx,
    });
    font_tx
        .send(Ok(Some(FontBundle {
            version: "26.2".into(),
            partial: false,
            providers: Vec::new(),
        })))
        .unwrap();
    runtime.sync(&ctx, &mut state);
    assert_eq!(runtime.revision, first_generation + 1);
    assert!(!accepts_batch(&ctx, &first));
    assert_eq!(render(&ctx, &studio, &state), displayed);
    let replacement = take_request(&ctx).unwrap();
    assert_eq!(replacement.rows.iter().copied().collect::<Vec<_>>(), [0, 1]);
    // Получение параметров запуска блокирует редактирование, но не
    // меняет адресата и не выбрасывает готовые строки/публикацию шрифта.
    let Effect::Project(ProjectOperation::LoadRunSettings(task)) =
        state.dispatch(Action::OpenRunSettings(root_id))
    else {
        panic!("не открылись параметры запуска");
    };
    let assert_painted = |state: &Presentation, worker_busy: bool| {
        let active = state.model().editor.document.unwrap();
        assert!(active.document_editable);
        assert_eq!(active.editable, !worker_busy);
        assert_eq!(state.color_preview_target(), Some(target));
        assert!(active.document.text.same_identity(&document.document.text));
        assert_eq!(active.caret, document.caret);
        assert_eq!(active.scroll, document.scroll);
        let painted = render(&ctx, &studio, state);
        assert!(
            painted.contains("Green marker")
                && painted.contains("Unchanged neighbor")
                && !painted.contains("&aGreen"),
            "{painted:?}"
        );
        painted
    };
    runtime.sync(&ctx, &mut state);
    assert_eq!(assert_painted(&state, true), displayed);
    assert!(Arc::ptr_eq(
        &original,
        &super::super::row(&ctx, &document, 0).unwrap().0
    ));
    assert!(accepts_batch(&ctx, &replacement));
    publish_prepared(&mut runtime, &ctx, &mut state, replacement);
    let ready = assert_painted(&state, true);
    assert!(super::super::row(&ctx, &document, 1).is_some());
    let replacement_row = super::super::row(&ctx, &document, 0).unwrap().0;
    assert!(!Arc::ptr_eq(&original, &replacement_row));
    assert!(take_request(&ctx).is_none());

    state.complete_project(ProjectCompletion::RunSettingsLoaded {
        task: task.clone(),
        result: Ok(None),
        configured_java: None,
    });
    state.dispatch_run_settings(RunSettingsAction::Tab(RunSettingsTab::Java));
    assert!(matches!(
        state.dispatch_run_settings(RunSettingsAction::OpenJavaChoices),
        Effect::Project(ProjectOperation::DiscoverRunJava(_))
    ));
    runtime.sync(&ctx, &mut state);
    assert_eq!(assert_painted(&state, true), ready);
    assert!(Arc::ptr_eq(
        &replacement_row,
        &super::super::row(&ctx, &document, 0).unwrap().0
    ));
    state.complete_project(ProjectCompletion::RunJavaDiscovered {
        task: task.clone(),
        candidates: Vec::new(),
    });
    let Effect::Project(ProjectOperation::LoadJavaCatalog {
        task,
        kind,
        feature,
        force,
        signal,
    }) = state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Open))
    else {
        panic!("не открыт каталог Java");
    };
    runtime.sync(&ctx, &mut state);
    assert_eq!(assert_painted(&state, false), ready);
    assert!(Arc::ptr_eq(
        &replacement_row,
        &super::super::row(&ctx, &document, 0).unwrap().0
    ));
    assert!(take_request(&ctx).is_none());
    state.complete_java_catalog_event(crate::presentation::JavaCatalogEvent::Final {
        request: crate::presentation::JavaCatalogRequest {
            task,
            kind,
            feature,
            force,
            signal,
        },
        result: Err(msstudio::java_download::JavaDownloadError::Network),
    });
    state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Cancel));
    state.dispatch_run_settings(RunSettingsAction::Cancel);
    assert!(state.run_settings_model().is_none());
    assert!(state.model().editor.document.unwrap().editable);
    assert_eq!(render(&ctx, &studio, &state), ready);
    assert_eq!(fs::read_to_string(root.join(file_name)).unwrap(), source);

    // Удаление подтверждённого ядра меняет настоящий источник шрифта.
    // Старое plain-оформление снимается только вместе с новой публикацией.
    fs::remove_file(root.join("server.jar")).unwrap();
    state.build_watch_event(WatchEvent {
        scope: scope.clone(),
        available: true,
        hocon_only: false,
        hocon: Default::default(),
        artifacts: true,
    });
    let request = state.take_build_request().unwrap();
    assert!(state.complete_build(request, repo.inspect_build(&scope, true)));
    assert_eq!(state.color_preview_target(), Some(target));
    assert_eq!(state.editor_minecraft_version(), None);
    runtime.sync(&ctx, &mut state);
    assert!(render(&ctx, &studio, &state).contains("Unchanged neighbor"));
    assert!(super::super::row(&ctx, &document, 1).is_some());
    let fallback = take_request(&ctx).unwrap();
    assert_eq!(fallback.rows.iter().copied().collect::<Vec<_>>(), [0]);
    publish_prepared(&mut runtime, &ctx, &mut state, fallback);
    assert_eq!(render(&ctx, &studio, &state), displayed);
    assert!(super::super::row(&ctx, &document, 1).is_none());
    assert!(take_request(&ctx).is_none());
}
