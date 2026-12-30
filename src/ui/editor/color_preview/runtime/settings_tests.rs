//! Проверка настроек и живой проекции при двух привязках сборки.
use super::*;

#[test]
fn settings_routes_and_other_build_results_keep_the_live_preview() {
    use crate::presentation::{Action, Effect, ProjectAction, ProjectCompletion, SettingsAction};
    use crate::workspace::{LoadedDocument, LoadedFile, Workspace};
    use msstudio::projects::ProjectRepository;
    use std::{fs, io::Write, time::SystemTime};

    struct TestArea(PathBuf);
    impl Drop for TestArea {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let path = std::env::temp_dir().join(format!(
        "msstudio-font-settings-{}-{}",
        std::process::id(),
        SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    fs::create_dir(&path).unwrap();
    let area = TestArea(path);
    let files = [
        ("sample.yml", "msg: '&aHello Ю'"),
        ("sample.toml", "msg = '&aHello Ю'"),
        ("sample.conf", "msg = \"&aHello Ю\""),
        ("sample.json", r#"{"msg":"&aHello Ю"}"#),
        ("sample.properties", "msg=&aHello Ю"),
    ];
    let repo = ProjectRepository::new(area.0.join("metadata"));
    let id = repo.create("test").unwrap().id();
    for (index, version) in ["26.2", "1.21.4"].into_iter().enumerate() {
        let root = area.0.join(version);
        fs::create_dir(&root).unwrap();
        let mut jar = zip::ZipWriter::new(fs::File::create(root.join("server.jar")).unwrap());
        let manifest = "Manifest-Version: 1.0\r\nMain-Class: net.minecraft.bundler.Main\r\n\r\n";
        let versions = format!(
            "{}\t{version}\t{version}/server-{version}.jar\n",
            "0".repeat(64)
        );
        for (name, data) in [
            ("META-INF/MANIFEST.MF", manifest),
            ("net/minecraft/bundler/Main.class", "test class"),
            ("META-INF/versions.list", versions.as_str()),
            ("META-INF/main-class", "net.minecraft.server.Main"),
        ] {
            jar.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            jar.write_all(data.as_bytes()).unwrap();
        }
        jar.finish().unwrap();
        if index == 0 {
            for (file, source) in files {
                fs::write(root.join(file), source).unwrap();
            }
        }
        repo.add_root(&id, version, &root).unwrap();
    }
    let project = repo.refresh_server_artifacts(repo.open(&id).unwrap(), None);

    for (name, source) in files {
        let mut workspace = Workspace::for_project(&project);
        for (index, root) in project.roots().iter().enumerate() {
            let tree = project.scan_root(&root.id()).unwrap();
            workspace.append_root(root, Ok(Some(&tree)), index == 1);
        }
        let file = workspace
            .file_ids()
            .iter()
            .copied()
            .find(|&file| {
                workspace
                    .file(file)
                    .is_some_and(|meta| meta.name.as_ref() == name)
            })
            .unwrap();
        assert!(workspace.accept_loaded_file(
            file,
            LoadedFile::Text(Box::new(LoadedDocument::new(
                source.into(),
                Ok(None),
                Path::new(name)
            ))),
        ));
        let mut state = Presentation::new(Localization::russian());
        state.dispatch(Action::ManageProjects);
        state.complete_project(ProjectCompletion::Listed(Ok(vec![project.clone()])));
        state.dispatch_project(ProjectAction::Open(id));
        state.complete_project(ProjectCompletion::Opened(Ok((project.clone(), workspace))));
        assert_eq!(state.editor_minecraft_version(), Some("26.2"), "{name}");
        assert_eq!(state.settings_minecraft_version(), Some("1.21.4"), "{name}");

        state.dispatch(Action::OpenSettings);
        state.dispatch_settings(SettingsAction::ColorPreviewEnabled(true));
        state.dispatch_settings(SettingsAction::ColorPreviewFont(
            ColorPreviewFont::Minecraft,
        ));
        state.dispatch_settings(SettingsAction::Ok);
        let ctx = Context::default();
        let bundle = |version: &str| FontBundle {
            version: version.into(),
            partial: false,
            needs_legacy_upgrade: false,
            obfuscation: Default::default(),
            providers: Vec::new(),
        };
        let live = Arc::new(bundle("26.2"));
        let mut runtime = Runtime {
            target_version: Some("26.2".into()),
            checked: true,
            // Фикстура имитирует уже проверенный и опубликованный архив.
            status: Status::Ready,
            bundle: Some(Arc::clone(&live)),
            ..Default::default()
        };
        runtime.sync(&ctx, &mut state);
        // Виртуальная вкладка не форматирует скрытый файл, но не
        // освобождает общий готовый шрифт при возвращении к тому же файлу.
        let graph_root = project.roots()[1].id();
        assert_eq!(
            state.dispatch(Action::OpenPluginDependencies(graph_root)),
            Effect::Changed
        );
        assert!(state.color_preview_target().is_none());
        assert_eq!(state.editor_minecraft_version(), Some("26.2"));
        runtime.sync(&ctx, &mut state);
        assert!(Arc::ptr_eq(runtime.bundle.as_ref().unwrap(), &live));
        assert_eq!(state.dispatch(Action::OpenFile(file)), Effect::Changed);
        state.dispatch(Action::PluginBoard(
            graph_root,
            crate::presentation::PluginBoardAction::Close,
        ));
        runtime.sync(&ctx, &mut state);
        assert!(Arc::ptr_eq(runtime.bundle.as_ref().unwrap(), &live));
        assert!(state.color_preview_target().is_some());
        let generation = runtime.revision;
        let document = state.model().editor.document.unwrap();
        super::super::begin(&ctx, &document, false);
        assert!(!super::super::prepare_visible(&ctx, &document, 0..1));
        let batch = take_request(&ctx).unwrap();
        let mut row = prepare_row(&batch.document, 0, false);
        assert_eq!(row.values.len(), 1, "{name}");
        let prepared = row.values.pop().unwrap();
        publish_rows(
            &ctx,
            &batch,
            vec![(
                0,
                Row {
                    list: None,
                    raw: row.raw,
                    values: vec![Value {
                        range: prepared.range,
                        interior: prepared.interior,
                        styled: prepared.styled,
                        boundaries: prepared.boundaries,
                        bitmap: None,
                    }],
                },
            )],
        );
        let projection = super::super::row(&ctx, &document, 0).unwrap().0;

        for group in [false, true] {
            state.dispatch(Action::OpenSettings);
            state.dispatch_settings(SettingsAction::ColorPreviewGroupListRows(group));
            state.dispatch_settings(SettingsAction::Ok);
            runtime.sync(&ctx, &mut state);
            assert_eq!(super::super::group_list_rows(&ctx), group);
            assert_eq!(runtime.revision, generation);
            assert!(Arc::ptr_eq(
                &projection,
                &super::super::row(&ctx, &document, 0).unwrap().0
            ));
        }

        state.dispatch(Action::OpenSettings);
        runtime.sync(&ctx, &mut state);
        let (probe_tx, probe_rx) = mpsc::channel();
        runtime.settings_probe = Some(CacheProbe {
            revision: runtime.settings_revision,
            rx: probe_rx,
        });
        probe_tx.send(Ok(FontCacheStatus::Cached)).unwrap();
        runtime.sync(&ctx, &mut state);
        assert_eq!(
            state.settings_model().unwrap().minecraft_font_status,
            Status::Cached
        );
        for action in [
            SettingsAction::Page(SettingsPage::ColorPreview),
            SettingsAction::Page(SettingsPage::Extensions),
            SettingsAction::Page(SettingsPage::Appearance),
            SettingsAction::Search("Парсер цветов".into()),
            SettingsAction::Search("Несуществующее".into()),
            SettingsAction::ResetSearch,
            SettingsAction::ColorPreviewFont(ColorPreviewFont::Ide),
            SettingsAction::ColorPreviewEnabled(false),
            SettingsAction::Cancel,
        ] {
            state.dispatch_settings(action);
            runtime.sync(&ctx, &mut state);
            let frame = super::super::config(&ctx);
            assert_eq!(frame.generation, generation, "{name}");
            assert!(
                frame.enabled && frame.mode == PreviewMode::Minecraft,
                "{name}"
            );
            assert!(
                Arc::ptr_eq(runtime.bundle.as_ref().unwrap(), &live),
                "{name}"
            );
            assert!(
                super::super::prepare_visible(&ctx, &document, 0..1),
                "{name}"
            );
            assert!(Arc::ptr_eq(
                &projection,
                &super::super::row(&ctx, &document, 0).unwrap().0
            ));
            assert!(take_request(&ctx).is_none());
        }

        // Позднее завершение загрузки для выбранной, но не открытой сборки.
        state.dispatch(Action::OpenSettings);
        runtime.sync(&ctx, &mut state);
        let (tx_probe, rx_probe) = mpsc::channel();
        runtime.settings_probe = Some(CacheProbe {
            revision: runtime.settings_revision,
            rx: rx_probe,
        });
        tx_probe.send(Ok(FontCacheStatus::NeedsUpgrade)).unwrap();
        state.dispatch_settings(SettingsAction::Page(SettingsPage::ColorPreview));
        runtime.sync(&ctx, &mut state);
        assert_eq!(
            state.settings_model().unwrap().minecraft_font_status,
            Status::NeedsUpgrade
        );
        let Effect::DownloadMinecraftFonts(version) =
            state.dispatch_settings(SettingsAction::DownloadMinecraftFonts)
        else {
            panic!("архив выбранной сборки должен проверяться по явной команде");
        };
        assert_eq!(version, "1.21.4");
        assert_eq!(
            state.dispatch_settings(SettingsAction::DownloadMinecraftFonts),
            Effect::None
        );
        runtime.download(&ctx, version);
        assert_eq!(runtime.queued_download.take().as_deref(), Some("1.21.4"));
        state.dispatch_settings(SettingsAction::Page(SettingsPage::Appearance));
        let (tx, rx) = mpsc::channel();
        runtime.download_resource = Some(ResourceJob {
            version: "1.21.4".into(),
            cancel: Arc::default(),
            rx,
        });
        tx.send(Ok(Some(bundle("1.21.4")))).unwrap();
        runtime.sync(&ctx, &mut state);
        assert_eq!(
            state.settings_model().unwrap().minecraft_font_status,
            Status::Ready
        );
        assert!(Arc::ptr_eq(runtime.bundle.as_ref().unwrap(), &live));
        assert_eq!(runtime.revision, generation);

        // Старое чтение файла не опровергает уже подтверждённый архив.
        let (tx, rx) = mpsc::channel();
        runtime.resource = Some(ResourceJob {
            version: "26.2".into(),
            cancel: Arc::default(),
            rx,
        });
        tx.send(Err(FontError::Integrity)).unwrap();
        runtime.sync(&ctx, &mut state);
        assert!(state.model().rails.notification_unread.is_none());
        assert_eq!(runtime.resource_status(), Status::Ready);
        assert!(Arc::ptr_eq(runtime.bundle.as_ref().unwrap(), &live));
        assert_eq!(runtime.revision, generation);

        state.dispatch_settings(SettingsAction::ColorPreviewFont(ColorPreviewFont::Ide));
        assert_eq!(
            state.dispatch_settings(SettingsAction::Apply),
            Effect::AppearanceChanged
        );
        runtime.sync(&ctx, &mut state);
        assert!(runtime.mode == PreviewMode::Ide);
        assert!(runtime.bundle.is_none());
        assert_eq!(runtime.revision, generation + 1);
        state.dispatch_settings(SettingsAction::ColorPreviewFont(
            ColorPreviewFont::Minecraft,
        ));
        assert_eq!(
            state.dispatch_settings(SettingsAction::Ok),
            Effect::AppearanceChanged
        );
        let (tx, rx) = mpsc::channel();
        runtime.resource = Some(ResourceJob {
            version: "26.2".into(),
            cancel: Arc::default(),
            rx,
        });
        tx.send(Ok(Some(bundle("26.2")))).unwrap();
        runtime.sync(&ctx, &mut state);
        assert!(runtime.mode == PreviewMode::Minecraft);
        assert_eq!(runtime.bundle.as_ref().unwrap().version, "26.2");
        assert_eq!(runtime.revision, generation + 2);
    }
}
#[test]
fn old_settings_probe_cannot_publish_after_returning_to_the_same_version() {
    let ctx = Context::default();
    let mut state = Presentation::new(Localization::russian());
    let mut runtime = Runtime::default();
    runtime.set_settings_version(Some("26.2"));
    let (tx, rx) = mpsc::channel();
    runtime.settings_probe = Some(CacheProbe {
        revision: runtime.settings_revision,
        rx,
    });
    runtime.set_settings_version(Some("1.21.4"));
    runtime.set_settings_version(Some("26.2"));
    tx.send(Ok(FontCacheStatus::Cached)).unwrap();
    runtime.sync_settings_resource(&ctx, &mut state, false);
    assert!(runtime.settings_resource.as_ref().unwrap().status.is_none());
    assert!(runtime.settings_probe.is_none());
}
