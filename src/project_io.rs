//! Одноразовые фоновые операции. Файловая система не вызывается рендерами,
//! завершение будит egui ровно один раз; нет постоянного сканера/таймера.

use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
};

use eframe::egui::Context;
use msstudio::projects::{Project, ProjectError, ProjectRepository};

use crate::{
    presentation::{ProjectCompletion, ProjectOperation},
    workspace::{PreviewText, Workspace},
};

pub(crate) struct ProjectIo {
    repository: Result<ProjectRepository, ProjectError>,
    pending: Option<Receiver<ProjectCompletion>>,
}

impl ProjectIo {
    pub(crate) fn new(repository: Result<ProjectRepository, ProjectError>) -> Self {
        Self {
            repository,
            pending: None,
        }
    }

    pub(crate) fn submit(&mut self, context: &Context, operation: ProjectOperation) {
        // Presentation не разрешает вторую операцию одновременно.
        debug_assert!(self.pending.is_none());
        let (sender, receiver) = mpsc::channel();
        self.pending = Some(receiver);
        let repository = self.repository.clone();
        let wake = context.clone();
        if std::thread::Builder::new()
            .name("msstudio-project-io".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    execute(repository, operation)
                }))
                .unwrap_or(ProjectCompletion::Failed);
                if sender.send(result).is_ok() {
                    wake.request_repaint();
                }
            })
            .is_err()
        {
            context.request_repaint();
        }
    }

    pub(crate) fn take_completed(&mut self) -> Option<ProjectCompletion> {
        match self.pending.as_ref()?.try_recv() {
            Ok(result) => {
                self.pending = None;
                Some(result)
            }
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                Some(ProjectCompletion::Failed)
            }
            Err(TryRecvError::Empty) => None,
        }
    }
}

fn execute(
    repository: Result<ProjectRepository, ProjectError>,
    operation: ProjectOperation,
) -> ProjectCompletion {
    match operation {
        ProjectOperation::List => {
            ProjectCompletion::Listed(repository.and_then(|repo| repo.list()))
        }
        ProjectOperation::Open { id, restore } => {
            ProjectCompletion::Opened(repository.and_then(|repo| {
                let project = repo.open(&id)?;
                let mut workspace = scan_project(&project);
                if let Some(state) = restore {
                    workspace.restore_incomplete = workspace.restore_session(&project, &state);
                }
                Ok((project, workspace))
            }))
        }
        ProjectOperation::Create(name) => ProjectCompletion::Created(repository.and_then(|repo| {
            let project = repo.create(&name)?;
            let workspace = Workspace::for_project(&project);
            Ok((project, workspace))
        })),
        ProjectOperation::AddRoot {
            project,
            name,
            path,
        } => ProjectCompletion::Added(repository.and_then(|repo| {
            let project = repo.add_root(&project, &name, &path)?;
            let root = project
                .roots()
                .last()
                .cloned()
                .ok_or(ProjectError::RootNotFound)?;
            let tree = project.scan_root(&root.id()).ok();
            Ok((project, root, tree))
        })),
        ProjectOperation::ReadFile {
            project,
            id,
            source,
        } => ProjectCompletion::ReadFile {
            project,
            id,
            result: repository
                .and_then(|repo| repo.open(&project)?.read_text(&source))
                .map(|text| PreviewText::for_path(text, source.relative_path())),
        },
        ProjectOperation::BrowseDirectory(title) => {
            ProjectCompletion::Picked(choose_directory(title))
        }
    }
}

fn scan_project(project: &Project) -> Workspace {
    let mut workspace = Workspace::for_project(project);
    for root in project.roots() {
        let tree = if workspace.can_index_root() {
            project.scan_root(&root.id()).ok()
        } else {
            None
        };
        workspace.append_root(root, tree.as_ref(), false);
    }
    workspace
}

/// На Linux при наличии системного Zenity можно выбрать папку нативным
/// диалогом. Без него всегда остаётся ручной ввод абсолютного пути.
/// Запускается только в ответ на нажатие «Выбрать», без оболочки и команд
/// из пользовательского текста.
fn choose_directory(title: &str) -> Result<Option<PathBuf>, ()> {
    #[cfg(target_os = "linux")]
    {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt, process::Command};
        let output = Command::new("zenity")
            .args(["--file-selection", "--directory"])
            .arg("--title")
            .arg(title)
            .output()
            .map_err(|_| ())?;
        if !output.status.success() {
            return if output.status.code() == Some(1) {
                Ok(None)
            } else {
                Err(())
            };
        }
        let mut bytes = output.stdout;
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        let path = PathBuf::from(OsString::from_vec(bytes));
        path.is_absolute().then_some(Some(path)).ok_or(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = title;
        Err(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        localization::Localization,
        presentation::{Action, Effect, Presentation, ProjectAction, SearchAction},
        workspace::TreeId,
    };
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    struct Sandbox(PathBuf);
    impl Sandbox {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "msstudio-project-ui-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn complete(state: &mut Presentation, repo: &ProjectRepository, effect: Effect) {
        let Effect::Project(operation) = effect else {
            return;
        };
        let effect = state.complete_project(execute(Ok(repo.clone()), operation));
        complete(state, repo, effect);
    }

    fn project_action(state: &mut Presentation, repo: &ProjectRepository, action: ProjectAction) {
        let effect = state.dispatch_project(action);
        complete(state, repo, effect);
    }

    fn action(state: &mut Presentation, repo: &ProjectRepository, action: Action) {
        let effect = state.dispatch(action);
        complete(state, repo, effect);
    }

    #[test]
    fn yaml_preview_cache_is_bound_to_the_loaded_text_and_restores_fresh_analysis() {
        use msstudio::yaml::YamlDiagnosticKind;

        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        let good = "ключ: \"Привет 🚀\"\r\ncount: 2 # текст\r\n";
        let broken = "list: [1,\n";
        fs::write(root.join("good.YML"), good).unwrap();
        fs::write(root.join("broken.yaml"), broken).unwrap();
        fs::write(root.join("server.properties"), "port=25565\n").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project_id = repo.create("test").unwrap().id();
        repo.add_root(&project_id, "root", &root).unwrap();

        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        let file = |name| {
            state
                .model()
                .project
                .unwrap()
                .rows
                .iter()
                .find_map(|row| match row.id {
                    TreeId::File(id) if row.label.as_ref() == name => Some(id),
                    _ => None,
                })
                .unwrap()
        };
        let (good_id, broken_id, properties_id) = (
            file("good.YML"),
            file("broken.yaml"),
            file("server.properties"),
        );

        action(&mut state, &repo, Action::OpenFile(good_id));
        let doc = state.model().editor.document.unwrap().document;
        assert_eq!(&*doc.text, good);
        let analysis = doc.yaml().unwrap();
        assert!(!analysis.highlights.is_empty());
        assert!(analysis.diagnostics.is_empty());
        assert!(doc.bytes() > PreviewText::new(good.into()).bytes());
        assert_eq!(doc.line(0), "ключ: \"Привет 🚀\"");
        assert_eq!(doc.line_column(good.find('🚀').unwrap()), (1, 15));
        assert_eq!(doc.line_column(good.find("count").unwrap()), (2, 1));
        assert_eq!(state.model().status.yaml.unwrap().errors, 0);

        action(&mut state, &repo, Action::OpenFile(broken_id));
        let invalid = state.model().editor.document.unwrap().document;
        assert!(
            invalid
                .yaml()
                .unwrap()
                .diagnostics
                .iter()
                .any(|d| d.kind == YamlDiagnosticKind::Syntax)
        );
        assert_eq!(state.model().status.yaml.unwrap().errors, 1);
        action(&mut state, &repo, Action::OpenFile(properties_id));
        assert!(state.model().status.yaml.is_none());
        assert!(
            state
                .model()
                .editor
                .document
                .unwrap()
                .document
                .yaml()
                .is_none()
        );

        // Выбор существующей вкладки не запускает парсер и сохраняет тот же Arc.
        action(&mut state, &repo, Action::OpenFile(good_id));
        let selected = state.model().editor.document.unwrap().document;
        assert!(std::ptr::eq(analysis, selected.yaml().unwrap()));

        let snapshot = state.session_snapshot(Default::default());
        fs::write(root.join("good.YML"), broken).unwrap();
        let mut restored = Presentation::new(Localization::russian());
        let effect = restored.load_session(snapshot);
        complete(&mut restored, &repo, effect);
        let active = restored.model().editor.document.unwrap().document;
        assert_eq!(&*active.text, broken);
        assert!(
            active
                .yaml()
                .unwrap()
                .diagnostics
                .iter()
                .any(|d| d.kind == YamlDiagnosticKind::Syntax)
        );
        assert!(!std::ptr::eq(analysis, active.yaml().unwrap()));
        assert_eq!(restored.model().status.yaml.unwrap().errors, 1);
        assert_eq!(fs::read_to_string(root.join("good.YML")).unwrap(), broken);
        assert_eq!(
            fs::read_to_string(root.join("broken.yaml")).unwrap(),
            broken
        );
        assert_eq!(fs::read_dir(root).unwrap().count(), 3);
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
        for (root, expected, rows_count) in
            [(roots[0], "port=25565", 2), (roots[1], "port=25566", 1)]
        {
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
        assert_eq!(fs::read_dir(&game).unwrap().count(), 2);

        // Пропавший каталог не прячет остальные сборки.
        fs::remove_dir_all(&proxy).unwrap();
        action(&mut reopened, &repo, Action::ManageProjects);
        project_action(&mut reopened, &repo, ProjectAction::Open(id));
        assert!(reopened.project_status().is_some());
        assert_eq!(reopened.model().toolbar.project.as_ref(), "TerraTest");
    }

    #[test]
    fn session_reopens_stable_tabs_tree_and_per_project_layout() {
        use crate::presentation::PanelId;
        use msstudio::session::{SessionRepository, SessionState, WindowState};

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
        state.dispatch(Action::SelectRoot(roots[1]));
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
        state.dispatch(Action::SelectRoot(roots[0]));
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
        state.dispatch(Action::SelectTreeNode(TreeId::File(game_file)));
        state.dispatch(Action::SetTreeScroll(Some(roots[0]), 7, 42));
        assert_eq!(
            state.dispatch(Action::SetTreeScroll(Some(roots[1]), 20, 20)),
            Effect::None
        );
        state.dispatch(Action::ResizePanel(PanelId::Project, 3500));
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
        assert_eq!(project.tree_scroll, Some([7., 42.]));
        assert_eq!(project.panels.visible, [true, false, false]);
        assert_eq!(project.panels.project_size, 3500);

        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(other_id));
        state.dispatch(Action::ResizePanel(PanelId::Project, 1700));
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
        assert!(model.project.as_ref().unwrap().restore_scroll);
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
    fn old_or_stale_session_root_falls_back_to_first_registered_root() {
        use msstudio::session::{ProjectSessionState, SessionState};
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
        for root in [None, Some(foreign)] {
            let mut profile = ProjectSessionState::new(project_id);
            profile.active_root = root;
            profile.tree_scroll = Some([500., 200.]);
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
            assert_eq!(tree.scroll, Some([0, 0]));
            assert_eq!(tree.rows.len(), 1);
            assert_eq!(tree.rows[0].label.as_ref(), "a.yml");
        }
    }

    #[test]
    fn unavailable_or_failed_startup_restore_returns_to_picker() {
        use msstudio::session::SessionState;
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

    #[test]
    fn preview_open_errors_are_reported_without_tabs() {
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("plugin.jar"), "binary").unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        let project = repo.create("test").unwrap();
        repo.add_root(&project.id(), "root", &root).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project.id()));
        let rows = state.model().project.unwrap().rows;
        let file = rows
            .iter()
            .find_map(|row| match row.id {
                TreeId::File(id) => Some(id),
                _ => None,
            })
            .unwrap();
        action(&mut state, &repo, Action::OpenFile(file));
        assert!(state.model().editor.tabs.is_empty());
        assert!(state.project_status().is_some());
    }
}
