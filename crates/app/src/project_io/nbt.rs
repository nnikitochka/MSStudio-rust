//! Файловая часть сеанса NBT: проверка проекции и запись подтверждённого снимка.
use crate::domain::{
    nbt::NbtSnbtError,
    projects::{ProjectError, ProjectRepository, RecoveryRepository},
};

use crate::{
    localization::Key,
    workspace::{NbtJob, NbtOutcome, PreviewText, nbt_snbt_notice},
};

pub(super) fn execute(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    job: NbtJob,
) -> NbtOutcome {
    let text = job.text.text();
    if job.id.is_save() {
        let result = job.source.document().prepare_snbt(text);
        let prepared = match result {
            Ok(prepared) => prepared,
            Err(
                error @ (NbtSnbtError::Syntax(_)
                | NbtSnbtError::Limit
                | NbtSnbtError::InvalidNumber(_)
                | NbtSnbtError::MixedList(_)
                | NbtSnbtError::Encoding(_)
                | NbtSnbtError::Unrepresentable(_)),
            ) => {
                let (preview, validation) = PreviewText::for_snbt_snapshot(job.text, Some(error));
                return NbtOutcome::Analyzed(validation, preview);
            }
            Err(error) => return NbtOutcome::Failed(nbt_snbt_notice(error)),
        };
        // Читаем актуальную привязку корня внутри той же операции репозитория.
        match repository.and_then(|repo| {
            repo.with_project(&job.source.project(), |project| {
                // Проверяем журнал непосредственно перед записью. Прежний
                // текстовый черновик нельзя скрыть, перезаписать или удалять.
                project.check_binding(job.source.binding())?;
                if recovery
                    .map_err(|_| ProjectError::RecoveryConflict)?
                    .draft_lengths(project, job.source.source())
                    .map_err(|_| ProjectError::RecoveryConflict)?
                    .is_some()
                {
                    return Err(ProjectError::RecoveryConflict);
                }
                project.save_nbt(&job.source, prepared)
            })
        }) {
            Ok(source) => NbtOutcome::Saved(source),
            Err(
                ProjectError::SaveConflict
                | ProjectError::RootBindingChanged
                | ProjectError::RootNotFound
                | ProjectError::ProjectNotFound,
            ) => NbtOutcome::Failed(Key::NbtSaveConflict),
            Err(ProjectError::RecoveryConflict) => NbtOutcome::Failed(Key::NbtRecoveryBlocked),
            Err(ProjectError::SaveUnsupported) => NbtOutcome::Failed(Key::NbtSaveUnsupported),
            Err(_) => NbtOutcome::Failed(Key::NbtSaveFailed),
        }
    } else {
        let (preview, validation) = PreviewText::for_snbt_snapshot(job.text, None);
        NbtOutcome::Analyzed(validation, preview)
    }
}
