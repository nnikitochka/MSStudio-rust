//! Файловая часть сеанса NBT: проверка проекции и запись подтверждённого снимка.
use msstudio::projects::{ProjectError, ProjectRepository, RecoveryRepository};

use crate::{
    localization::Key,
    workspace::{NbtJob, NbtOutcome, PreviewText, nbt_json_notice, nbt_json_path},
};

pub(super) fn execute(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    job: NbtJob,
) -> NbtOutcome {
    let text = job.text.text();
    if job.id.is_save() {
        let result = job
            .source
            .document()
            .prepare_json(text, job.choices.as_ref());
        let prepared = match result {
            Ok(prepared) => prepared,
            Err(error) => return NbtOutcome::Failed(nbt_json_notice(error)),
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
        let analysis = job
            .source
            .document()
            .analyze_json(text, job.choices.as_ref());
        NbtOutcome::Analyzed(analysis.map(|analysis| {
            (
                analysis,
                PreviewText::for_engine_snapshot(job.text, nbt_json_path()),
            )
        }))
    }
}
