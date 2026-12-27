//! Фоновые операции внутреннего буфера; обновление снимков после публикации.
use crate::domain::projects::{
    FileCopy, PreparedCopy, ProjectError, ProjectRepository, RecoveryRepository,
};
use crate::presentation::{CopyTask, PasteTask, PasteUpdate, ProjectCompletion};
use std::sync::Arc;

pub(super) fn prepare(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    task: Box<CopyTask>,
) -> ProjectCompletion {
    let result = (|| {
        let service = FileCopy::new(
            repository.as_ref().map_err(|e| *e)?,
            recovery.as_ref().map_err(|e| *e)?,
        );
        service.prepare(task.request.clone()).map(Arc::new)
    })();
    ProjectCompletion::CopyPrepared { task, result }
}

pub(super) fn paste(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    clipboard: Arc<PreparedCopy>,
    task: Box<PasteTask>,
) -> ProjectCompletion {
    let recorded = std::panic::catch_unwind(|| {
        let service = FileCopy::new(
            repository.as_ref().map_err(|e| *e)?,
            recovery.as_ref().map_err(|e| *e)?,
        );
        service.paste_recorded(&clipboard, &task.request)
    })
    .unwrap_or(Err(ProjectError::ImportRollbackFailed));
    let (result, receipt) = match recorded {
        Ok((value, receipt)) => (Ok(value), Some(receipt)),
        Err(error) => (Err(error), None),
    };

    let mut scan_failed = false;
    let mut trees = Vec::new();
    if matches!(
        result,
        Ok(_) | Err(ProjectError::CopyExists | ProjectError::ImportRollbackFailed)
    ) {
        match repository.and_then(|repo| {
            repo.with_project(&task.request.expected.id(), |project| {
                project.check_catalog_snapshot(&task.request.expected)?;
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
    ProjectCompletion::Pasted(PasteUpdate {
        receipt,
        task,
        result,
        trees,
        scan_failed,
    })
}
