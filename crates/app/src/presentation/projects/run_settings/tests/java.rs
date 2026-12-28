use super::*;
use crate::{
    domain::projects::ServerRootId,
    presentation::{ProjectCompletion, ProjectOperation},
    workspace::Workspace,
};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub(in super::super) struct TestArea(PathBuf);

impl TestArea {
    pub(in super::super) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "msstudio-java-dialog-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    pub(in super::super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestArea {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(in super::super) fn setup(area: &std::path::Path) -> (Presentation, ServerRootId) {
    let server = area.join("server");
    fs::create_dir(&server).unwrap();
    let repo = ProjectRepository::new(area.join("metadata"));
    let project = repo.create("Probe").unwrap();
    let project = repo.add_root(&project.id(), "Game", &server).unwrap();
    let project = repo.refresh_server_artifacts(project, None);
    let root = project.roots()[0].id();
    let tree = project.scan_root(&root).unwrap();
    let mut state = Presentation::new(crate::localization::Localization::russian());
    state.workspace = Workspace::for_project(&project);
    state
        .workspace
        .append_root(&project.roots()[0], Ok(Some(&tree)), true);
    state.projects.active = Some(project);
    (state, root)
}

pub(in super::super) fn open(state: &mut Presentation, root: ServerRootId) -> RunSettingsTask {
    let Effect::Project(ProjectOperation::LoadRunSettings(task)) =
        state.dispatch(Action::OpenRunSettings(root))
    else {
        panic!("открытие не загрузило настройки");
    };
    state.complete_project(ProjectCompletion::RunSettingsLoaded {
        task: task.clone(),
        result: Ok(None),
        configured_java: None,
    });
    task
}

pub(in super::super) fn found(path: PathBuf, label: &str) -> JavaCandidate {
    JavaCandidate {
        path,
        label: label.to_owned(),
        release: None,
        alias: false,
    }
}

#[test]
fn java_scan_is_lazy_and_reopening_reuses_only_fresh_matching_snapshot() {
    let area = TestArea::new();
    let (mut state, root) = setup(area.path());
    let first = open(&mut state, root);
    assert!(state.run_settings_model().unwrap().candidates.is_none());
    assert!(state.projects.java_cache.is_none());
    assert!(matches!(
        state.dispatch_run_settings(RunSettingsAction::Tab(RunSettingsTab::Program)),
        Effect::Changed
    ));
    assert!(state.projects.java_cache.is_none());
    let Effect::Project(ProjectOperation::DiscoverRunJava(task)) =
        state.dispatch_run_settings(RunSettingsAction::Tab(RunSettingsTab::Java))
    else {
        panic!("первый вход на Java должен начать поиск");
    };
    assert_eq!(task, first);
    let candidate = found(area.path().join("detected/bin/java"), "Java 21");
    state.complete_project(ProjectCompletion::RunJavaDiscovered {
        task,
        candidates: vec![candidate.clone()],
    });
    assert!(matches!(
        state.run_settings_model().unwrap().draft.java,
        JavaRuntime::Path
    ));
    let cached = Arc::clone(&state.projects.java_cache.as_ref().unwrap().candidates);

    state.dispatch_run_settings(RunSettingsAction::Cancel);
    let second = open(&mut state, root);
    assert_ne!(first.serial, second.serial);
    state.complete_run_java(first, Vec::new());
    assert!(state.run_settings_model().unwrap().candidates.is_none());
    assert!(matches!(
        state.dispatch_run_settings(RunSettingsAction::Tab(RunSettingsTab::Java)),
        Effect::Changed
    ));
    let visible = &state.projects.run_settings.as_ref().unwrap().candidates;
    assert!(Arc::ptr_eq(visible.as_ref().unwrap(), &cached));
    state.projects.java_cache.as_mut().unwrap().completed_at = Instant::now() - JAVA_DISCOVERY_TTL;
    state.dispatch_run_settings(RunSettingsAction::Tab(RunSettingsTab::Jvm));
    assert!(matches!(
        state.dispatch_run_settings(RunSettingsAction::Tab(RunSettingsTab::Java)),
        Effect::Project(ProjectOperation::DiscoverRunJava(task)) if task == second
    ));
}

#[test]
fn java_refresh_preserves_explicit_selection_without_reintroducing_missing_installation() {
    let area = TestArea::new();
    let (mut state, root) = setup(area.path());
    let task = open(&mut state, root);
    state.dispatch_run_settings(RunSettingsAction::Tab(RunSettingsTab::Java));
    let old = found(area.path().join("old/bin/java"), "Java 17");
    let newer = found(area.path().join("new/bin/java"), "Java 25");
    state.complete_project(ProjectCompletion::RunJavaDiscovered {
        task: task.clone(),
        candidates: vec![old.clone()],
    });
    state.dispatch_run_settings(RunSettingsAction::SelectJava(JavaRuntime::Local(
        old.path.clone(),
    )));
    assert!(matches!(
        state.dispatch_run_settings(RunSettingsAction::RefreshJava),
        Effect::Project(ProjectOperation::DiscoverRunJava(ref current)) if current == &task
    ));
    state.complete_project(ProjectCompletion::RunJavaDiscovered {
        task: task.clone(),
        candidates: vec![newer.clone()],
    });
    let model = state.run_settings_model().unwrap();
    assert_eq!(model.candidates, Some(std::slice::from_ref(&newer)));
    assert_eq!(model.draft.java, JavaRuntime::Local(old.path.clone()));
    assert!(model.manually_added.is_empty());

    let explicit = found(area.path().join("manual/bin/java"), "manual (?)");
    state.dispatch_run_settings(RunSettingsAction::JavaPath(
        explicit.path.to_string_lossy().into(),
    ));
    assert!(matches!(
        state.dispatch_run_settings(RunSettingsAction::AddJavaPath),
        Effect::Project(ProjectOperation::AddRunJavaPath { .. })
    ));
    state.complete_project(ProjectCompletion::RunJavaPicked {
        task,
        result: Ok(Some(explicit.clone())),
    });
    let model = state.run_settings_model().unwrap();
    assert_eq!(model.candidates, Some(std::slice::from_ref(&newer)));
    assert_eq!(model.manually_added, std::slice::from_ref(&explicit));
    assert_eq!(model.draft.java, JavaRuntime::Local(explicit.path));
}

#[test]
fn java_alias_choice_is_typed_and_does_not_change_on_refresh() {
    let area = TestArea::new();
    let (mut state, root) = setup(area.path());
    let task = open(&mut state, root);
    state.dispatch_run_settings(RunSettingsAction::Tab(RunSettingsTab::Java));
    let mut alias = found(area.path().join("current/bin/java"), "Java 21");
    alias.alias = true;
    state.complete_project(ProjectCompletion::RunJavaDiscovered {
        task: task.clone(),
        candidates: vec![alias.clone()],
    });
    state.dispatch_run_settings(RunSettingsAction::SelectJava(JavaRuntime::Local(
        alias.path.clone(),
    )));
    assert_eq!(
        state.run_settings_model().unwrap().draft.java,
        JavaRuntime::Path
    );
    let selection = JavaRuntime::Alias(alias.path.clone());
    state.dispatch_run_settings(RunSettingsAction::SelectJava(selection.clone()));
    assert_eq!(state.run_settings_model().unwrap().draft.java, selection);

    state.dispatch_run_settings(RunSettingsAction::RefreshJava);
    alias.label = "Java 25".to_owned();
    state.complete_project(ProjectCompletion::RunJavaDiscovered {
        task,
        candidates: vec![alias],
    });
    let Effect::Project(ProjectOperation::SaveRunSettings { settings, .. }) =
        state.dispatch_run_settings(RunSettingsAction::Save)
    else {
        panic!("сохранение должно передать выбранную ссылку");
    };
    assert_eq!(settings.java, selection);
}

#[test]
fn saved_java_remains_selectable_even_outside_scan_or_if_missing() {
    let area = TestArea::new();
    let (mut state, root) = setup(area.path());
    let path = area.path().join("custom/bin/java");
    for (alias, available) in [(false, true), (false, false), (true, true), (true, false)] {
        let selection = if alias {
            JavaRuntime::Alias(path.clone())
        } else {
            JavaRuntime::Local(path.clone())
        };
        let Effect::Project(ProjectOperation::LoadRunSettings(task)) =
            state.dispatch(Action::OpenRunSettings(root))
        else {
            panic!("переоткрытие должно прочитать сохранённый выбор");
        };
        let configured_java = available.then(|| {
            let mut candidate = found(path.clone(), "Stored VM");
            candidate.alias = alias;
            candidate
        });
        state.complete_project(ProjectCompletion::RunSettingsLoaded {
            task: task.clone(),
            result: Ok(Some(ServerRunSettings {
                java: selection.clone(),
                ..Default::default()
            })),
            configured_java,
        });
        state.dispatch_run_settings(RunSettingsAction::Tab(RunSettingsTab::Java));
        state.complete_project(ProjectCompletion::RunJavaDiscovered {
            task,
            candidates: Vec::new(),
        });
        let model = state.run_settings_model().unwrap();
        assert_eq!(model.draft.java, selection);
        assert!(model.candidates.unwrap().is_empty());
        assert_eq!(model.manually_added.len(), 1);
        assert!(selection.matches_candidate(&model.manually_added[0]));
        assert_eq!(model.manually_added[0].label == "Stored VM", available);
        state.dispatch_run_settings(RunSettingsAction::SelectJava(JavaRuntime::Path));
        state.dispatch_run_settings(RunSettingsAction::SelectJava(selection.clone()));
        assert_eq!(state.run_settings_model().unwrap().draft.java, selection);
        state.dispatch_run_settings(RunSettingsAction::Cancel);
    }
}
