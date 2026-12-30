//! Общая локальная оснастка headless-редактора и операций проекта.
#[cfg(all(test, any(target_os = "linux", windows)))]
use super::documents::execute_save;
use super::{
    ProjectCompletion, ProjectError, ProjectOperation, ProjectRepository, RecoveryRepository,
    TrashRepository, read_large_window,
};
#[cfg(all(test, any(target_os = "linux", windows)))]
use crate::workspace::{SaveJob, Workspace};
use crate::{
    localization::Localization,
    presentation::{Action, Effect, Presentation, ProjectAction},
    workspace::TreeId,
};
use std::sync::atomic::Ordering;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::AtomicU64,
    time::{SystemTime, UNIX_EPOCH},
};
pub(super) fn execute_fixture(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    trash: Result<TrashRepository, ProjectError>,
    operation: ProjectOperation,
) -> ProjectCompletion {
    super::execute(
        repository,
        recovery,
        trash,
        operation,
        |_| panic!("unexpected native picker"),
        &|| {},
    )
}
pub(super) struct Sandbox(pub(super) PathBuf);
impl Sandbox {
    pub fn new() -> Self {
        static NEXT_SANDBOX: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "msstudio-project-ui-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_SANDBOX.fetch_add(1, Ordering::Relaxed)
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

pub(super) fn complete(state: &mut Presentation, repo: &ProjectRepository, effect: Effect) {
    if let Effect::Project(operation) = effect {
        let completion = execute_fixture(
            Ok(repo.clone()),
            Ok(RecoveryRepository::new(
                repo.storage_path().join("recovery-tests"),
            )),
            Ok(TrashRepository::home_only(
                repo.storage_path().to_path_buf(),
            )),
            operation,
        );
        // Законченный снимок для существующих тестов операций над
        // всеми сборками. Саму ленивую очередь проверяем ниже через
        // настоящие действия и запросы, без этой оснастки.
        let completion = match completion {
            ProjectCompletion::Opened(Ok((project, mut workspace))) => {
                for root in project
                    .roots()
                    .iter()
                    .filter(|root| {
                        workspace.root_health(root.id())
                            == Some(crate::workspace::RootHealth::Pending)
                    })
                    .map(|root| root.id())
                    .collect::<Vec<_>>()
                {
                    let tree = if workspace.can_index_root() {
                        project.scan_root(&root).map(Some)
                    } else {
                        project.check_root(&root).map(|()| None)
                    };
                    workspace.complete_pending_root(
                        root,
                        tree.as_ref()
                            .map(|tree| tree.as_ref())
                            .map_err(|error| *error),
                    );
                }
                ProjectCompletion::Opened(Ok((
                    repo.refresh_server_artifacts(project, None),
                    workspace,
                )))
            }
            other => other,
        };
        let effect = state.complete_project(completion);
        complete(state, repo, effect);
    }
    while let Some(request) = state.take_large_read_request() {
        let result = read_large_window(Ok(repo.clone()), &request);
        state.complete_large_read(request, result);
    }
}

pub fn project_action(state: &mut Presentation, repo: &ProjectRepository, action: ProjectAction) {
    let effect = state.dispatch_project(action);
    complete(state, repo, effect);
}

pub fn action(state: &mut Presentation, repo: &ProjectRepository, action: Action) {
    let effect = state.dispatch(action);
    complete(state, repo, effect);
}

#[cfg(any(target_os = "linux", windows))]
pub struct EditingFixture {
    _sandbox: Sandbox,
    pub root: PathBuf,
    pub repo: ProjectRepository,
    #[cfg(test)]
    pub(super) recovery: RecoveryRepository,
    pub project_id: crate::domain::projects::ProjectId,
    pub state: Presentation,
    pub file: crate::workspace::FileId,
}

#[cfg(any(target_os = "linux", windows))]
impl EditingFixture {
    pub fn config() -> Self {
        Self::for_file("config.yml", "\u{feff}value: old\r\n")
    }

    pub fn for_file(name: &str, content: &str) -> Self {
        let sandbox = Sandbox::new();
        let root = sandbox.0.join("root");
        fs::create_dir(&root).unwrap();
        fs::write(root.join(name), content).unwrap();
        let repo = ProjectRepository::new(sandbox.0.join("metadata"));
        #[cfg(test)]
        let recovery = RecoveryRepository::new(sandbox.0.join("drafts"));
        let project_id = repo.create("test").unwrap().id();
        repo.add_root(&project_id, "root", &root).unwrap();
        let mut state = Presentation::new(Localization::russian());
        action(&mut state, &repo, Action::ManageProjects);
        project_action(&mut state, &repo, ProjectAction::Open(project_id));
        let TreeId::File(file) = state.model().project.unwrap().rows[0].id else {
            panic!("expected file")
        };
        action(&mut state, &repo, Action::OpenFile(file));
        Self {
            _sandbox: sandbox,
            root,
            repo,
            #[cfg(test)]
            recovery,
            project_id,
            state,
            file,
        }
    }

    #[cfg(test)]
    pub(super) fn save(&mut self, job: SaveJob) -> Result<(), ProjectError> {
        let result = execute_save(Ok(self.repo.clone()), Ok(self.recovery.clone()), job);
        let status = result.result;
        assert!(self.state.finish_save(result));
        status
    }

    #[cfg(test)]
    pub(super) fn finish_hocon_analysis(&mut self) {
        self.state.sync_hocon_graph();
        let request = self
            .state
            .take_hocon_request()
            .expect("ожидается полный HOCON-снимок");
        let token = request.cancel.clone();
        let result =
            super::hocon_graph::execute(self.repo.clone(), request).expect("корень привязан");
        assert!(self.state.finish_hocon_graph(&token, result));
    }

    #[cfg(test)]
    pub(super) fn fresh(&self) -> Workspace {
        let completion = execute_fixture(
            Ok(self.repo.clone()),
            Ok(self.recovery.clone()),
            Ok(TrashRepository::home_only(
                self.repo.storage_path().to_path_buf(),
            )),
            ProjectOperation::Open {
                id: self.project_id,
                restore: None,
            },
        );
        let ProjectCompletion::Opened(Ok((_, workspace))) = completion else {
            panic!("open fixture")
        };
        workspace
    }
}
