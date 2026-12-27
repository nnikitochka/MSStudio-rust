//! Адаптер фоновых операций удаления. После подтверждённого/неизвестного
//! результата перечитываем только затронутые сборки по прежней привязке.
use std::collections::BTreeSet;

use crate::domain::projects::{
    DeleteFailure, FileDeletion, PreparedDelete, ProjectError, ProjectRepository,
    RecoveryRepository, TrashRepository,
};

use crate::presentation::{DeleteTask, DeleteUpdate, ProjectCompletion};

pub(super) fn prepare(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    trash: Result<TrashRepository, ProjectError>,
    task: Box<DeleteTask>,
) -> ProjectCompletion {
    let result = (|| {
        let service = FileDeletion::new(
            repository.as_ref().map_err(|e| *e)?,
            recovery.as_ref().map_err(|e| *e)?,
            trash.as_ref().map_err(|e| *e)?,
        );
        service.prepare(task.request.clone()).map(Box::new)
    })();
    ProjectCompletion::DeletePrepared { task, result }
}

pub(super) fn execute(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    trash: Result<TrashRepository, ProjectError>,
    task: Box<DeleteTask>,
    prepared: PreparedDelete,
) -> ProjectCompletion {
    let aliases = prepared.aliases().to_vec();
    let recorded = std::panic::catch_unwind(|| {
        if prepared.request() != &task.request {
            return Err(ProjectError::DeleteChanged.into());
        }
        let service = FileDeletion::new(
            repository.as_ref().map_err(|e| *e)?,
            recovery.as_ref().map_err(|e| *e)?,
            trash.as_ref().map_err(|e| *e)?,
        );
        service.commit_recorded(prepared)
    })
    .unwrap_or(Err(DeleteFailure::Unknown));
    let (result, receipt) = match recorded {
        Ok((value, receipt)) => (Ok(value), receipt),
        Err(error) => (Err(error), None),
    };

    let needs_scan = matches!(
        &result,
        Ok(_)
            | Err(DeleteFailure::Uncertain { .. }
                | DeleteFailure::Unknown
                | DeleteFailure::Refused(ProjectError::DeleteChanged))
    );
    let mut scan_failed = false;
    let mut trees = Vec::new();
    if needs_scan {
        let affected: BTreeSet<_> = aliases
            .iter()
            .chain(result.as_ref().ok().into_iter().flatten())
            .map(|file| file.root_id())
            .collect();
        // Отдельная read-транзакция. Если за время между move и scan другую
        // сборку перепривязали, не подмешиваем новый снимок в старую область.
        match repository.and_then(|repo| {
            repo.with_project(&task.request.project(), |current| {
                current.check_catalog_snapshot(&task.request.expected)?;
                Ok(affected
                    .into_iter()
                    .filter(|root| task.loaded_roots.contains(root))
                    .map(|root| (root, current.scan_root(&root)))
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
    ProjectCompletion::Deleted(DeleteUpdate {
        receipt,
        task,
        result,
        trees,
        aliases,
        scan_failed,
    })
}
