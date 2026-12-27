//! Фоновая подготовка/выполнение и отдельный bounded scan после мутации.
use crate::domain::projects::{
    FileMovement, MoveFailure, PreparedMove, ProjectError, ProjectRepository, RecoveryRepository,
};
use crate::presentation::{MoveTask, MoveUpdate, ProjectCompletion};

pub(super) fn prepare(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    task: Box<MoveTask>,
) -> ProjectCompletion {
    let result = (|| {
        let service = FileMovement::new(
            repository.as_ref().map_err(|e| *e)?,
            recovery.as_ref().map_err(|e| *e)?,
        );
        service.prepare(task.request.clone()).map(Box::new)
    })();
    ProjectCompletion::MovePrepared { task, result }
}

pub(super) fn execute(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    task: Box<MoveTask>,
    prepared: PreparedMove,
) -> ProjectCompletion {
    let prepared_aliases = prepared.aliases().clone();
    let recorded = std::panic::catch_unwind(|| {
        if prepared.request() != &task.request {
            return Err(ProjectError::MoveChanged.into());
        }
        let service = FileMovement::new(
            repository.as_ref().map_err(|e| *e)?,
            recovery.as_ref().map_err(|e| *e)?,
        );
        service.commit_recorded(prepared)
    })
    .unwrap_or(Err(MoveFailure::Uncertain));
    let (result, receipt) = match recorded {
        Ok((value, receipt)) => (Ok(value), Some(receipt)),
        Err(error) => (Err(error), None),
    };

    let mut scan_failed = false;
    let mut trees = Vec::new();
    if matches!(
        &result,
        Ok(_)
            | Err(MoveFailure::Uncertain
                | MoveFailure::Refused(
                    ProjectError::MoveChanged | ProjectError::MoveDestinationExists
                ))
    ) {
        // Не угадываем набор bind-алиасов папки назначения по имени папки.
        // Перечитываем не больше зарегистрированного набора корней, вне
        // эксклюзивной транзакции. Старую привязку не подменяем новой.
        match repository.and_then(|repo| {
            repo.with_project(&task.request.project(), |project| {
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
    ProjectCompletion::Moved(MoveUpdate {
        receipt,
        task,
        result,
        prepared_aliases,
        trees,
        scan_failed,
    })
}
