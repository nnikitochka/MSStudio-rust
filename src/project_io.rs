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
        ProjectOperation::Open(id) => ProjectCompletion::Opened(repository.and_then(|repo| {
            let project = repo.open(&id)?;
            let workspace = scan_project(&project);
            Ok((project, workspace))
        })),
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
                .map(PreviewText::new),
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
        workspace.append_root(root, tree.as_ref(), project.roots().len() == 1);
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
        presentation::{Action, Effect, Presentation, ProjectAction, SearchAction, TreeItem},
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
        state.complete_project(execute(Ok(repo.clone()), operation));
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
                action(&mut state, &repo, Action::ManageProjects);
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
        let model = state.model();
        let ids = model
            .project
            .unwrap()
            .rows
            .iter()
            .filter_map(|row| match row.id {
                TreeId::File(id)
                    if matches!(row.item, TreeItem::File(_))
                        && row.label.as_ref() == "server.properties" =>
                {
                    Some(id)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
        for (&file, expected) in ids.iter().zip(["port=25565", "port=25566"]) {
            action(&mut state, &repo, Action::OpenFile(file));
            assert_eq!(
                state.model().editor.document.unwrap().document.line(0),
                expected
            );
        }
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
