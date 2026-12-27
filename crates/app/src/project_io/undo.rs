//! Inverse worker: catalog-checked mutation, then separately re-read bounded roots.
use crate::domain::projects::{
    FileUndo, ProjectError, ProjectRepository, RecoveryRepository, TrashRepository, UndoFailure,
};
use crate::presentation::{ProjectCompletion, UndoTask, UndoUpdate};

pub(super) fn execute(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    trash: Result<TrashRepository, ProjectError>,
    task: Box<UndoTask>,
) -> ProjectCompletion {
    let result = std::panic::catch_unwind(|| {
        let service = FileUndo::new(
            repository.as_ref().map_err(|e| *e)?,
            recovery.as_ref().map_err(|e| *e)?,
            trash.as_ref().map_err(|e| *e)?,
        );
        service.apply(&task.receipt, &task.request)
    })
    .unwrap_or(Err(UndoFailure::Uncertain { additional: None }));
    let mut scan_failed = false;
    let mut trees = Vec::new();
    if matches!(
        result,
        Ok(_)
            | Err(UndoFailure::Uncertain { .. }
                | UndoFailure::Refused(
                    ProjectError::UndoChanged
                        | ProjectError::UndoDestinationExists
                        | ProjectError::MoveChanged
                        | ProjectError::MoveDestinationExists
                        | ProjectError::DeleteChanged
                ))
    ) {
        match repository.and_then(|repo| {
            repo.with_project(&task.receipt.project(), |project| {
                project.check_catalog_snapshot(task.receipt.expected())?;
                Ok(project
                    .roots()
                    .iter()
                    .filter(|root| task.loaded_roots.contains(&root.id()))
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
    ProjectCompletion::Undone(UndoUpdate {
        task,
        result,
        trees,
        scan_failed,
    })
}
