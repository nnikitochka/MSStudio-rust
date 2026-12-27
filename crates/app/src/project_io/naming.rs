//! Фоновая работа с именем, отдельно от UI и bounded scan после результата.
use crate::domain::projects::{
    NameEditing, NameFailure, ProjectError, ProjectRepository, RecoveryRepository,
};
use crate::presentation::{NameRun, NameTask, NameUpdate, ProjectCompletion};
use std::sync::Arc;

pub(super) fn prepare(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    task: Box<NameTask>,
) -> ProjectCompletion {
    let result = (|| {
        let service = NameEditing::new(
            repository.as_ref().map_err(|error| *error)?,
            recovery.as_ref().map_err(|error| *error)?,
        );
        service.prepare(task.request.clone()).map(Arc::new)
    })();
    ProjectCompletion::NamePrepared { task, result }
}

pub(super) fn execute(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    run: Box<NameRun>,
) -> ProjectCompletion {
    let result = std::panic::catch_unwind(|| {
        let service = NameEditing::new(
            repository.as_ref().map_err(|error| *error)?,
            recovery.as_ref().map_err(|error| *error)?,
        );
        service.commit(&run.prepared, run.input.clone())
    })
    .unwrap_or(Err(NameFailure::Uncertain));
    let mut trees = Vec::new();
    let mut scan_failed = false;
    if matches!(
        result,
        Ok(_)
            | Err(NameFailure::Uncertain
                | NameFailure::Refused(
                    ProjectError::NameExists
                        | ProjectError::NameChanged
                        | ProjectError::MoveDestinationExists
                        | ProjectError::MoveChanged
                ))
    ) {
        match repository.and_then(|repo| {
            repo.with_project(&run.task.request.expected.id(), |project| {
                project.check_catalog_snapshot(&run.task.request.expected)?;
                Ok(project
                    .roots()
                    .iter()
                    .filter(|root| run.task.loaded_roots.contains(&root.id()))
                    .map(|root| (root.id(), project.scan_root(&root.id())))
                    .collect::<Vec<_>>())
            })
        }) {
            Ok(scanned) => {
                scan_failed = scanned.iter().any(|(_, tree)| tree.is_err());
                trees = scanned;
            }
            Err(_) => scan_failed = true,
        }
    }
    ProjectCompletion::Named(NameUpdate {
        run,
        result,
        trees,
        scan_failed,
    })
}
