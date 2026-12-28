use super::{
    java::{TestArea, open, setup},
    *,
};
use crate::domain::java_download::{
    ArchiveFormat, JavaCatalog, JavaCatalogFreshness as Freshness, JavaDownloadError, JavaKind,
    JavaPackage,
};
use crate::presentation::{JavaCatalogEvent, JavaCatalogRequest, ProjectOperation};

fn request(effect: Effect) -> JavaCatalogRequest {
    let Effect::Project(ProjectOperation::LoadJavaCatalog {
        task,
        kind,
        feature,
        force,
        signal,
    }) = effect
    else {
        panic!("ожидался отдельный запрос каталога");
    };
    JavaCatalogRequest {
        task,
        kind,
        feature,
        force,
        signal,
    }
}

fn open_download(
    state: &mut Presentation,
    root: crate::domain::projects::ServerRootId,
) -> JavaCatalogRequest {
    open(state, root);
    state.projects.run_settings.as_mut().unwrap().tab = RunSettingsTab::Java;
    request(state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Open)))
}

fn finish(
    state: &mut Presentation,
    request: JavaCatalogRequest,
    result: Result<JavaCatalog, JavaDownloadError>,
) -> Effect {
    state.complete_java_catalog_event(JavaCatalogEvent::Final {
        request,
        result: result.map(Box::new),
    })
}

fn preview(state: &mut Presentation, request: &JavaCatalogRequest, catalog: JavaCatalog) -> Effect {
    state.complete_java_catalog_event(JavaCatalogEvent::Preview {
        request: request.clone(),
        catalog: Box::new(catalog),
    })
}

fn package(kind: JavaKind, feature: u32, vendor: &str, digest: u8) -> JavaPackage {
    JavaPackage {
        kind,
        vendor: vendor.into(),
        version: format!("{feature}.0.1"),
        label: format!("{vendor} {feature}"),
        url: format!("https://github.com/example/{vendor}-{feature}.tar.gz"),
        format: ArchiveFormat::TarGz,
        archive_size: 100,
        unpacked_size: Some(200),
        sha256: [digest; 32],
        install_folder: format!("{vendor}-{feature}"),
        package_root_prefix: None,
        package_to_java_home_prefix: None,
        unpack_prefix_filter: None,
        feature,
        preview: false,
    }
}

fn snapshot(
    area: &TestArea,
    kind: JavaKind,
    freshness: Freshness,
    feature: u32,
    complete: bool,
    packages: Vec<JavaPackage>,
) -> JavaCatalog {
    JavaCatalog::test_snapshot(
        kind,
        freshness,
        complete,
        packages,
        vec![25, 21, 17],
        Some(feature),
        Some(area.path().join(".jdks")),
    )
}

#[test]
fn java_download_requires_explicit_form_and_cancel_does_not_change_runtime() {
    let area = TestArea::new();
    let (mut state, root) = setup(area.path());
    let task = open(&mut state, root);
    assert!(matches!(
        state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Open)),
        Effect::None
    ));
    state.projects.run_settings.as_mut().unwrap().tab = RunSettingsTab::Java;
    let query =
        request(state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Open)));
    assert_eq!(query.task, task);
    assert_eq!(query.kind, JavaKind::Jdk);
    assert_eq!(query.feature, None);
    assert!(!query.force);
    assert!(state.projects.busy.is_none());
    assert!(
        state
            .run_settings_model()
            .unwrap()
            .download
            .unwrap()
            .loading
    );
    assert!(matches!(
        state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Start)),
        Effect::None
    ));
    state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Cancel));
    assert!(query.signal.cancelled());
    assert!(state.run_settings_model().unwrap().download.is_none());
    assert!(matches!(
        finish(&mut state, query, Err(JavaDownloadError::Cancelled)),
        Effect::None
    ));
    assert_eq!(
        state.run_settings_model().unwrap().draft.java,
        JavaRuntime::Path
    );
}

#[test]
fn java_catalog_error_notifies_and_retries_without_download() {
    let area = TestArea::new();
    let (mut state, root) = setup(area.path());
    let query = open_download(&mut state, root);
    let task = query.task.clone();
    finish(&mut state, query, Err(JavaDownloadError::Network));
    let download = state.run_settings_model().unwrap().download.unwrap();
    assert!(download.notice == Some(Key::JavaDownloadNetwork));
    assert!(!download.can_start);
    assert!(
        state
            .notifications
            .model(false)
            .entries()
            .any(|entry| entry.detail == Key::JavaDownloadNetwork)
    );
    let retried = request(
        state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Retry)),
    );
    assert_eq!(retried.task, task);
    assert!(retried.force);
    assert!(state.projects.busy.is_none());
    assert_eq!(
        state.run_settings_model().unwrap().draft.java,
        JavaRuntime::Path
    );
}

#[test]
fn failed_java_jdk_catalog_does_not_block_independent_jre_request() {
    let area = TestArea::new();
    let (mut state, root) = setup(area.path());
    let query = open_download(&mut state, root);
    let task = query.task.clone();
    finish(&mut state, query, Err(JavaDownloadError::Dns));
    let model = state.run_settings_model().unwrap().download.unwrap();
    assert!(model.notice == Some(Key::JavaDownloadDns));
    assert!(!model.catalog_ready);
    assert!(!model.can_start);
    let next = request(state.dispatch_run_settings(RunSettingsAction::Download(
        JavaDownloadAction::Kind(JavaKind::Jre),
    )));
    assert_eq!(next.task, task);
    assert_eq!(next.kind, JavaKind::Jre);
    assert!(!next.force);
    assert_eq!(
        state.run_settings_model().unwrap().draft.java,
        JavaRuntime::Path
    );
}

#[test]
fn java_stale_preview_is_selectable_and_refresh_preserves_identity_and_path() {
    let area = TestArea::new();
    let (mut state, root) = setup(area.path());
    let query = open_download(&mut state, root);
    let a = package(JavaKind::Jdk, 21, "Alpha", 1);
    let b = package(JavaKind::Jdk, 21, "Beta", 2);
    preview(
        &mut state,
        &query,
        snapshot(
            &area,
            JavaKind::Jdk,
            Freshness::Expired,
            21,
            true,
            vec![a.clone(), b.clone()],
        ),
    );
    let model = state.run_settings_model().unwrap().download.unwrap();
    assert!(model.refreshing && !model.loading && model.catalog_ready && model.can_start);
    assert!(!model.catalog_stale);
    assert!(model.notice.is_none());
    assert!(state.projects.busy.is_none());
    let older_revision = model.catalog_revision;
    state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Package {
        index: 1,
        revision: older_revision,
    }));
    let custom = area.path().join("my-jdk").to_string_lossy().into_owned();
    state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Location(
        custom.clone(),
    )));
    // Другой, независимый проектный worker в этот момент имеет свою блокировку.
    state.projects.busy = Some(Key::RunSettingsDiscovering);
    finish(
        &mut state,
        query,
        Ok(snapshot(
            &area,
            JavaKind::Jdk,
            Freshness::Live,
            21,
            true,
            vec![b.clone(), a],
        )),
    );
    assert!(state.projects.busy == Some(Key::RunSettingsDiscovering));
    state.projects.busy = None;
    let model = state.run_settings_model().unwrap().download.unwrap();
    assert!(!model.refreshing && !model.loading && model.can_start);
    assert_eq!(model.selected, Some(0));
    assert_eq!(model.catalog.unwrap().packages[model.selected.unwrap()], b);
    assert_eq!(model.location, custom);
    assert_ne!(model.catalog_revision, older_revision);
    // Нажатие из старой ревизии popup не может выбрать соседа.
    state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Package {
        index: 1,
        revision: older_revision,
    }));
    assert_eq!(
        state
            .run_settings_model()
            .unwrap()
            .download
            .unwrap()
            .selected,
        Some(0)
    );
}

#[test]
fn java_refresh_removed_or_changed_package_requires_explicit_reselection() {
    for remove in [false, true] {
        let area = TestArea::new();
        let (mut state, root) = setup(area.path());
        let query = open_download(&mut state, root);
        let selected = package(JavaKind::Jdk, 21, "Alpha", 1);
        let other = package(JavaKind::Jdk, 21, "Beta", 2);
        preview(
            &mut state,
            &query,
            snapshot(
                &area,
                JavaKind::Jdk,
                Freshness::Expired,
                21,
                true,
                vec![selected.clone(), other.clone()],
            ),
        );
        let old_model = state.run_settings_model().unwrap().download.unwrap();
        assert_eq!(old_model.selected, Some(0));
        let previous = old_model.catalog_revision;
        let changed = package(JavaKind::Jdk, 21, "Alpha", 9);
        let packages = if remove {
            vec![other]
        } else {
            vec![changed, other]
        };
        finish(
            &mut state,
            query,
            Ok(snapshot(
                &area,
                JavaKind::Jdk,
                Freshness::Live,
                21,
                true,
                packages,
            )),
        );
        let model = state.run_settings_model().unwrap().download.unwrap();
        assert_eq!(model.selected, None);
        assert!(!model.can_start);
        assert!(model.notice == Some(Key::JavaDownloadSelectionChanged));
        let current = model.catalog_revision;
        state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Package {
            index: 0,
            revision: previous,
        }));
        assert!(
            !state
                .run_settings_model()
                .unwrap()
                .download
                .unwrap()
                .can_start
        );
        state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Package {
            index: 0,
            revision: current,
        }));
        assert!(
            state
                .run_settings_model()
                .unwrap()
                .download
                .unwrap()
                .can_start
        );
    }
}

#[test]
fn java_start_while_refreshing_captures_package_and_cancels_only_refresh() {
    let area = TestArea::new();
    let (mut state, root) = setup(area.path());
    let query = open_download(&mut state, root);
    let chosen = package(JavaKind::Jdk, 21, "Alpha", 1);
    preview(
        &mut state,
        &query,
        snapshot(
            &area,
            JavaKind::Jdk,
            Freshness::Expired,
            21,
            true,
            vec![chosen.clone()],
        ),
    );
    let model = state.run_settings_model().unwrap().download.unwrap();
    assert!(model.refreshing && model.can_start);
    let dest = area.path().join("custom");
    state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Location(
        dest.to_string_lossy().into_owned(),
    )));
    let Effect::Project(ProjectOperation::InstallDownloadedJava {
        package: selected_package,
        destination,
        signal,
        ..
    }) = state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Start))
    else {
        panic!("устаревший подтверждённый пакет должен устанавливаться по явной команде");
    };
    assert!(query.signal.cancelled());
    assert_eq!(*selected_package, chosen);
    assert_eq!(destination, dest);
    assert!(!signal.cancelled());
    let late = package(JavaKind::Jdk, 21, "Different", 8);
    assert!(matches!(
        finish(
            &mut state,
            query,
            Ok(snapshot(
                &area,
                JavaKind::Jdk,
                Freshness::Live,
                21,
                true,
                vec![late]
            ))
        ),
        Effect::None
    ));
    assert!(state.projects.busy == Some(Key::JavaDownloadInstalling));
    assert!(
        state
            .run_settings_model()
            .unwrap()
            .download
            .unwrap()
            .installing
    );
    assert!(!signal.cancelled());
}

#[test]
fn java_latest_query_wins_even_same_dialog_and_after_modal_reopen() {
    let area = TestArea::new();
    let (mut state, root) = setup(area.path());
    let jdk = open_download(&mut state, root);
    preview(
        &mut state,
        &jdk,
        snapshot(
            &area,
            JavaKind::Jdk,
            Freshness::Expired,
            21,
            true,
            vec![package(JavaKind::Jdk, 21, "JDK", 1)],
        ),
    );
    let jre = request(state.dispatch_run_settings(RunSettingsAction::Download(
        JavaDownloadAction::Kind(JavaKind::Jre),
    )));
    assert!(jdk.signal.cancelled());
    assert!(matches!(
        finish(&mut state, jdk, Err(JavaDownloadError::Dns)),
        Effect::None
    ));
    preview(
        &mut state,
        &jre,
        snapshot(&area, JavaKind::Jre, Freshness::Expired, 21, false, vec![]),
    );
    let model = state.run_settings_model().unwrap().download.unwrap();
    assert!(model.loading && !model.catalog_ready && !model.can_start);
    assert_eq!(model.catalog.unwrap().features, vec![25, 21, 17]);
    let new_jre = request(
        state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Feature(17))),
    );
    assert!(jre.signal.cancelled());
    assert!(matches!(
        finish(
            &mut state,
            jre,
            Ok(snapshot(
                &area,
                JavaKind::Jre,
                Freshness::Live,
                21,
                true,
                vec![package(JavaKind::Jre, 21, "Previous", 2)]
            ))
        ),
        Effect::None
    ));
    let last = snapshot(
        &area,
        JavaKind::Jre,
        Freshness::Live,
        17,
        true,
        vec![package(JavaKind::Jre, 17, "Current", 3)],
    );
    let same_task = new_jre.task.clone();
    state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Cancel));
    assert!(new_jre.signal.cancelled());
    let reopened =
        request(state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Open)));
    assert_eq!(reopened.task, same_task);
    assert!(matches!(
        finish(&mut state, new_jre, Ok(last)),
        Effect::None
    ));
    let model = state.run_settings_model().unwrap().download.unwrap();
    assert_eq!(model.kind, JavaKind::Jdk);
    assert!(model.loading);
    assert!(state.projects.busy.is_none());
}

#[test]
fn java_refresh_transient_keeps_stale_and_nontransient_keeps_display_without_install() {
    for (error, allowed) in [
        (JavaDownloadError::Dns, true),
        (JavaDownloadError::Tls, false),
    ] {
        let area = TestArea::new();
        let (mut state, root) = setup(area.path());
        let query = open_download(&mut state, root);
        let a = package(JavaKind::Jdk, 21, "Alpha", 1);
        preview(
            &mut state,
            &query,
            snapshot(
                &area,
                JavaKind::Jdk,
                Freshness::Expired,
                21,
                true,
                vec![a.clone()],
            ),
        );
        finish(&mut state, query, Err(error));
        let model = state.run_settings_model().unwrap().download.unwrap();
        assert!(model.catalog_stale);
        assert_eq!(model.catalog.unwrap().packages, vec![a]);
        assert_eq!(model.can_start, allowed);
        let refresh = request(
            state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Retry)),
        );
        assert!(refresh.force);
        assert!(state.projects.busy.is_none());
    }
}
