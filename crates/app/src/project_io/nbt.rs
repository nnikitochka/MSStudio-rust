//! Файловая часть сеанса NBT: проверка проекции и запись подтверждённого снимка.
use crate::domain::{
    editor_engine::DocumentSnapshot,
    nbt::{NbtChoices, NbtDocument},
    projects::{ProjectError, ProjectRepository, RecoveryRepository},
};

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
        analyze(job.source.document(), job.text, job.choices.as_ref())
    }
}

/// Диагностика JSON и вывод типов NBT — разные результаты одной ревизии.
/// Незавершённый JSON не имеет корректной типизации, но редактору нужны
/// точные ошибки, подсветка и структурная информация именно этого снимка.
fn analyze(
    document: &NbtDocument,
    text: DocumentSnapshot,
    choices: Option<&NbtChoices>,
) -> NbtOutcome {
    let analysis = document.analyze_json(text.text(), choices);
    let preview = PreviewText::for_engine_snapshot(text, nbt_json_path());
    NbtOutcome::Analyzed(analysis, preview)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        editor_engine::{EditorBuffer, TextLimit},
        nbt::MAX_JSON_BYTES,
    };
    use crate::workspace::{SyntaxFormat, TextSource};

    fn preview(source: &str, document: &NbtDocument) -> NbtOutcome {
        let buffer =
            EditorBuffer::new(source.into(), TextLimit::new(MAX_JSON_BYTES, false, false)).unwrap();
        analyze(document, buffer.view().clone(), None)
    }

    #[test]
    fn invalid_nbt_projection_publishes_the_same_json_diagnostics_as_a_config() {
        // Compound { x: Int(1) }, никакого доступа к реальным файлам.
        let document =
            crate::domain::nbt::decode(vec![10, 0, 0, 3, 0, 1, b'x', 0, 0, 0, 1, 0]).unwrap();
        for malformed in [
            "{\n  \"x\": 1\n  \"y\": 2\n}",
            r#"{"x":"unfinished"#,
            r#"{"x":[1,2}"#,
            r#"{"x":"\q"}"#,
        ] {
            let NbtOutcome::Analyzed(Err(_), actual) = preview(malformed, &document) else {
                panic!("неполный JSON обязан иметь точную синтаксическую диагностику");
            };
            let ordinary =
                PreviewText::for_path(malformed.into(), std::path::Path::new("settings.json"));
            assert_eq!(actual.text.as_ref(), malformed);
            assert!(matches!(&actual.text, TextSource::Buffer(_)));
            assert_eq!(actual.syntax_format(), Some(SyntaxFormat::Json));
            let actual_error = actual.first_error().unwrap();
            let expected_error = ordinary.first_error().unwrap();
            assert_eq!(
                (actual_error.kind, actual_error.line, actual_error.column),
                (
                    expected_error.kind,
                    expected_error.line,
                    expected_error.column
                )
            );
            let ranges = |text: &PreviewText| {
                text.analysis()
                    .unwrap()
                    .diagnostics()
                    .map(|d| (d.range.clone(), d.kind))
                    .collect::<Vec<_>>()
            };
            assert_eq!(ranges(&actual), ranges(&ordinary));
        }
        let NbtOutcome::Analyzed(Ok(analysis), repaired) = preview(r#"{"x":2}"#, &document) else {
            panic!("исправленный JSON должен пройти обе проверки");
        };
        assert!(analysis.unresolved.is_empty());
        assert!(repaired.first_error().is_none());
        assert!(repaired.analysis().unwrap().diagnostics().next().is_none());
    }

    #[test]
    fn valid_json_with_nbt_type_error_or_choice_remains_syntax_clean() {
        let document = crate::domain::nbt::decode(vec![10, 0, 0, 0]).unwrap();
        let NbtOutcome::Analyzed(Err(_), unsupported) = preview(r#"{"x":null}"#, &document) else {
            panic!("JSON null не имеет типа NBT");
        };
        assert!(unsupported.first_error().is_none());
        assert!(
            unsupported
                .analysis()
                .unwrap()
                .diagnostics()
                .next()
                .is_none()
        );
        let NbtOutcome::Analyzed(Ok(analysis), unresolved) = preview(r#"{"x":1}"#, &document)
        else {
            panic!("новое число ожидает выбора типа NBT");
        };
        assert_eq!(analysis.unresolved.len(), 1);
        assert!(unresolved.first_error().is_none());
        assert!(
            unresolved
                .analysis()
                .unwrap()
                .diagnostics()
                .next()
                .is_none()
        );
    }
}
