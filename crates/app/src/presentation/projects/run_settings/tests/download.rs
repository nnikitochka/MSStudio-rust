use super::{
    java::{TestArea, open, setup},
    *,
};
use crate::domain::java_download::{JavaDownloadError, JavaKind};
use crate::presentation::{ProjectCompletion, ProjectOperation};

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
    let Effect::Project(ProjectOperation::LoadJavaCatalog {
        task: requested,
        kind,
        feature,
        force,
        signal,
    }) = state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Open))
    else {
        panic!("форма должна загружать только каталог");
    };
    assert_eq!(requested, task);
    assert_eq!(kind, JavaKind::Jdk);
    assert_eq!(feature, None);
    assert!(!force);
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
    assert!(signal.cancelled());
    state.complete_project(ProjectCompletion::JavaCatalogLoaded {
        task,
        result: Err(JavaDownloadError::Cancelled),
    });
    let model = state.run_settings_model().unwrap();
    assert!(model.download.is_none());
    assert_eq!(model.draft.java, JavaRuntime::Path);
}

#[test]
fn java_catalog_error_notifies_and_retries_without_download() {
    let area = TestArea::new();
    let (mut state, root) = setup(area.path());
    let task = open(&mut state, root);
    state.projects.run_settings.as_mut().unwrap().tab = RunSettingsTab::Java;
    state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Open));
    state.complete_project(ProjectCompletion::JavaCatalogLoaded {
        task: task.clone(),
        result: Err(JavaDownloadError::Network),
    });
    let model = state.run_settings_model().unwrap();
    let download = model.download.unwrap();
    assert!(download.notice == Some(Key::JavaDownloadNetwork));
    assert!(!download.can_start);
    assert!(
        state
            .notifications
            .model(false)
            .entries()
            .any(|entry| entry.detail == Key::JavaDownloadNetwork)
    );
    assert!(matches!(
        state.dispatch_run_settings(RunSettingsAction::Download(JavaDownloadAction::Retry)),
        Effect::Project(ProjectOperation::LoadJavaCatalog { task: current, force: true, .. }) if current == task
    ));
    assert_eq!(
        state.run_settings_model().unwrap().draft.java,
        JavaRuntime::Path
    );
}
