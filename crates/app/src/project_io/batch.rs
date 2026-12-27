//! Файловая транзакция выполняется вне UI, а корни перечитываются не чаще
//! одного раза после всей подтверждённой операции.
use crate::{
    domain::{
        project_files::ProjectTree,
        projects::{
            BatchError, Project, ProjectError, ProjectRepository, RecoveryRepository, ServerRootId,
            TrashRepository, TreeBatch, UndoFailure,
        },
    },
    presentation::{BatchCompletion, BatchInput, BatchWork, ProjectCompletion},
};
use std::sync::Arc;

type Trees = Vec<(ServerRootId, Result<ProjectTree, ProjectError>)>;

fn scan(
    repository: &ProjectRepository,
    expected: &Project,
    loaded: &[ServerRootId],
) -> (Trees, bool) {
    match repository.with_project(&expected.id(), |project| {
        project.check_catalog_snapshot(expected)?;
        Ok(project
            .roots()
            .iter()
            .filter(|root| loaded.contains(&root.id()))
            .map(|root| (root.id(), project.scan_root(&root.id())))
            .collect::<Vec<_>>())
    }) {
        Ok(trees) => {
            let failed = trees.iter().any(|(_, tree)| tree.is_err());
            (trees, failed)
        }
        Err(_) => (Vec::new(), true),
    }
}

pub(super) fn execute(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    trash: Result<TrashRepository, ProjectError>,
    work: Box<BatchWork>,
) -> ProjectCompletion {
    let (Ok(repository), Ok(recovery)) = (repository, recovery) else {
        return ProjectCompletion::Failed;
    };
    let service = TreeBatch::with_optional_trash(&repository, &recovery, trash.as_ref().ok());
    let completion = match *work {
        BatchWork::Clipboard {
            owner,
            request,
            operation,
        } => BatchCompletion::Clipboard(
            owner,
            service.prepare_entries(request, operation).map(Arc::new),
        ),
        BatchWork::Prepare {
            owner,
            input,
            target,
            protected,
            aliases,
        } => {
            let prepared = match input {
                BatchInput::New(request, operation) => {
                    service.prepare_entries(request, operation).map(Arc::new)
                }
                BatchInput::Clipboard(prepared) => Ok(prepared),
            };
            let result = prepared
                .and_then(|entries| service.prepare_batch(&entries, target, protected, aliases))
                .map(Box::new);
            BatchCompletion::Prepared(owner, result)
        }
        BatchWork::Commit {
            owner,
            prepared,
            protected,
            loaded_roots,
            expected,
        } => {
            let outcome = service.commit_batch(*prepared, protected);
            let needs_scan = !outcome.completed.is_empty()
                || outcome.failure.as_ref().is_some_and(|failure| {
                    matches!(
                        failure.error,
                        BatchError::Uncertain { .. }
                            | BatchError::Refused(
                                ProjectError::MoveChanged
                                    | ProjectError::DeleteChanged
                                    | ProjectError::CopyChanged
                            )
                    )
                });
            let (trees, failed) = if needs_scan {
                scan(&repository, &expected, &loaded_roots)
            } else {
                (Vec::new(), false)
            };
            BatchCompletion::Committed(owner, outcome, trees, failed)
        }
        BatchWork::Undo {
            owner,
            receipts,
            request,
            loaded_roots,
        } => {
            let Some(first) = receipts.0.first() else {
                return ProjectCompletion::Failed;
            };
            let outcome = service.undo_batch(&receipts.0, &request);
            let needs_scan = !outcome.completed.is_empty()
                || outcome.failure.as_ref().is_some_and(|failure| {
                    matches!(
                        failure.error,
                        UndoFailure::Uncertain { .. }
                            | UndoFailure::Refused(ProjectError::UndoChanged)
                    )
                });
            let (trees, failed) = if needs_scan {
                scan(&repository, first.expected(), &loaded_roots)
            } else {
                (Vec::new(), false)
            };
            BatchCompletion::Undone(owner, outcome, trees, failed)
        }
    };
    ProjectCompletion::Batch(completion)
}
