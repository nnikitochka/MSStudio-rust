//! Чтение и классификация документов, восстановление черновика и его запись.
use crate::domain::{
    image_preview::ImagePreviewError,
    projects::{
        Project, ProjectError, ProjectFileId, ProjectRepository, RecoveryRepository, RootBinding,
    },
};
use crate::presentation::LargeReadRequest;
use crate::workspace::{LoadedDocument, LoadedFile, RestoredFile, SaveJob, SavePhase, SaveResult};
use std::sync::Arc;

pub(super) fn unavailable_root(
    project: &Project,
    root: crate::domain::projects::ServerRootId,
) -> Option<ProjectError> {
    match project.check_root(&root) {
        Err(ProjectError::Io(kind)) => Some(ProjectError::RootUnavailable(kind)),
        _ => None,
    }
}

/// Для доказанного двоичного/изобразительного формата не скрываем
/// существующую текстовую страховочную копию. При недоступности всего
/// хранилища сохраняем прежний безопасный read-only маршрут.
fn protected_nontext(
    project: &Project,
    recovery: Result<&RecoveryRepository, ProjectError>,
    source: &ProjectFileId,
) -> Result<Option<RestoredFile>, ProjectError> {
    if let Ok(store) = recovery
        && let Some(draft) = store.recover(project, source, None)?
    {
        validate_large_recovery(&draft)?;
        return Ok(Some(RestoredFile::Text(Box::new(
            LoadedDocument::conflict(draft, source.relative_path()),
        ))));
    }
    Ok(None)
}

/// Проверяем сигнатуру только у явно открытого файла или сохранённой вкладки.
/// Черновик текста сохраняет приоритет, даже если исходник заменили картинкой.
pub(super) fn classify_file(
    project: &Project,
    recovery: Result<&RecoveryRepository, ProjectError>,
    source: &ProjectFileId,
    restoring: bool,
) -> Result<RestoredFile, ProjectError> {
    if restoring
        && let Ok(store) = recovery
        && is_large_draft(store, project, source)?
    {
        return Ok(RestoredFile::DeferredRecovery);
    }
    if let Ok(Some(format)) = project.probe_image(source) {
        if let Some(protected) = protected_nontext(project, recovery, source)? {
            return Ok(protected);
        }
        return Ok(RestoredFile::Image(format));
    }
    if project.probe_nbt(source).unwrap_or(false) {
        let explicit = crate::domain::nbt::explicit_path(source.relative_path());
        // Явное двоичное расширение проверяем на черновик до доступа к
        // исходнику: его исчезновение не должно скрывать пользовательский текст.
        if explicit && let Some(protected) = protected_nontext(project, recovery, source)? {
            return Ok(protected);
        }
        let parsed = match project.open_nbt(source) {
            Ok(parsed) => parsed,
            Err(error) => {
                // Между пробой заголовка и открытием обычный .dat мог
                // исчезнуть. В первую очередь сохраняем защиту черновика.
                if let Some(protected) = protected_nontext(project, recovery, source)? {
                    return Ok(protected);
                }
                return Err(error);
            }
        };
        // Невалидный .dat не превращается в NBT-вкладку только из-за
        // расширения/похожего заголовка; прежний текстовый путь сохраняется.
        if parsed.is_ok() || explicit {
            if !explicit && let Some(protected) = protected_nontext(project, recovery, source)? {
                return Ok(protected);
            }
            return Ok(RestoredFile::Nbt(match parsed {
                Ok(snapshot) => {
                    crate::workspace::NbtState::from_snapshot(snapshot, recovery.is_ok())
                }
                Err(error) => crate::workspace::NbtState::Failed(error),
            }));
        }
    }
    match read_document(project, recovery, source) {
        Ok(document) => Ok(RestoredFile::Text(Box::new(document))),
        Err(ProjectError::FileTooLarge) => {
            // A malformed/oversized legacy draft can produce the same error.
            // Never replace a protected recovery tab by the ordinary disk
            // page unless the journal confirms there is no draft at all.
            if recovery?.draft_lengths(project, source)?.is_some() {
                return Err(ProjectError::RecoveryConflict);
            }
            project
                .inspect_large_text(source)
                .map(Arc::new)
                .map(RestoredFile::LargeText)
        }
        Err(error) => Err(error),
    }
}

pub(super) fn read_configuration(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    request: crate::presentation::ConfigurationRead,
) -> crate::presentation::ConfigurationReadResult {
    use crate::presentation::ConfigurationReadData;
    let read = repository.and_then(|repo| {
        repo.with_project(&request.scope.project, |project| {
            project.check_binding(&request.scope.binding)?;
            let store = recovery.as_ref().map_err(|error| *error)?;
            Ok(request
                .sources
                .iter()
                .map(|(id, source)| {
                    let result = (|| {
                        if source.root_id() != request.scope.root
                            || crate::configuration::ConfigurationFile::for_path(
                                source.relative_path(),
                            )
                            .is_none()
                        {
                            return Err(ProjectError::InvalidFilePath);
                        }
                        // Ограничиваем и исходный текст, и уже существующий черновик.
                        let disk = project.read_text(source)?;
                        if disk.len() > crate::configuration::MAX_CONFIG_BYTES
                            || store
                                .draft_lengths(project, source)?
                                .is_some_and(|(base, raw)| {
                                    base.max(raw) > crate::configuration::MAX_CONFIG_BYTES
                                })
                        {
                            return Err(ProjectError::FileTooLarge);
                        }
                        let draft = store.recover(project, source, Some(&disk))?;
                        let document = LoadedDocument::new(disk, Ok(draft), source.relative_path());
                        if request.document {
                            Ok(ConfigurationReadData::Document(Box::new(document)))
                        } else {
                            Ok(ConfigurationReadData::Projection(
                                document.configuration_projection(),
                            ))
                        }
                    })();
                    (*id, result)
                })
                .collect())
        })
    });
    let files = read.unwrap_or_else(|error| {
        request
            .sources
            .iter()
            .map(|(id, _)| (*id, Err(error)))
            .collect()
    });
    crate::presentation::ConfigurationReadResult { request, files }
}

pub(super) fn load_file(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    project: crate::domain::projects::ProjectId,
    source: &ProjectFileId,
    binding: &RootBinding,
) -> Result<LoadedFile, ImagePreviewError> {
    let recovery = recovery.as_ref().map_err(|error| *error);
    repository
        .and_then(|repo| {
            repo.with_project(&project, |project| {
                project.check_binding(binding)?;
                let result = load_bound_file(project, recovery, source);
                if result.is_err()
                    && let Some(error) = unavailable_root(project, source.root_id())
                {
                    return Err(error);
                }
                Ok(result)
            })
        })
        .map_err(ImagePreviewError::Project)?
}

pub(super) fn read_large_window(
    repository: Result<ProjectRepository, ProjectError>,
    request: &LargeReadRequest,
) -> Result<crate::domain::projects::LargeTextPage, ProjectError> {
    repository.and_then(|repo| {
        repo.with_project(&request.handle.project(), |project| {
            project
                .read_large_text_window(&request.handle, request.position)
                .map_err(|error| {
                    unavailable_root(project, request.handle.source().root_id()).unwrap_or(error)
                })
        })
    })
}

fn load_bound_file(
    project: &Project,
    recovery: Result<&RecoveryRepository, ProjectError>,
    source: &ProjectFileId,
) -> Result<LoadedFile, ImagePreviewError> {
    match classify_file(project, recovery, source, false).map_err(ImagePreviewError::Project)? {
        RestoredFile::Text(document) => Ok(LoadedFile::Text(document)),
        RestoredFile::Nbt(state) => Ok(LoadedFile::Nbt(state)),
        RestoredFile::DeferredRecovery => {
            Err(ImagePreviewError::Project(ProjectError::RecoveryConflict))
        }
        RestoredFile::LargeText(handle) => {
            let page = if handle.needs_confirmation() {
                None
            } else {
                Some(
                    project
                        .read_large_text_window(
                            &handle,
                            crate::domain::projects::LargeWindowPosition::Seek(0),
                        )
                        .map_err(ImagePreviewError::Project)?,
                )
            };
            Ok(LoadedFile::LargeText(handle, page))
        }
        RestoredFile::Image(_) => match project.read_image(source) {
            Ok(image) => Ok(LoadedFile::Image(image)),
            // Сигнатура BMP/GIF может встретиться и в текстовом файле;
            // кроме того, файл мог измениться между проверкой и чтением.
            Err(image_error) => read_document(project, recovery, source)
                .map(Box::new)
                .map(LoadedFile::Text)
                .map_err(|_| image_error),
        },
    }
}

pub(super) fn is_large_draft(
    store: &RecoveryRepository,
    project: &Project,
    source: &ProjectFileId,
) -> Result<bool, ProjectError> {
    Ok(store
        .draft_lengths(project, source)?
        .is_some_and(|(base, text)| {
            base.max(text) as u64 > crate::domain::projects::MAX_FILE_BYTES
        }))
}

pub(super) fn validate_large_recovery(
    draft: &crate::domain::projects::RecoveryDraft,
) -> Result<(), ProjectError> {
    for text in [&draft.baseline, &draft.text] {
        if text.len() as u64 > crate::domain::projects::MAX_FILE_BYTES {
            crate::domain::projects::validate_large_editor_shape(text)
                .map_err(|_| ProjectError::RecoveryConflict)?;
        }
    }
    Ok(())
}

fn restore_large_document(
    project: &Project,
    store: &RecoveryRepository,
    source: &ProjectFileId,
    disk: String,
    draft: crate::domain::projects::RecoveryDraft,
) -> Result<LoadedDocument, ProjectError> {
    validate_large_recovery(&draft)?;
    let limit = crate::workspace::recovery_full_limit(draft.baseline.len().max(draft.text.len()))
        .filter(|&limit| {
            draft.baseline == disk
                && store
                    .check_full_edit_capacity(project, source, disk.len(), limit)
                    .is_ok()
        });
    let mut document =
        LoadedDocument::new_large_recovered(disk, draft, source.relative_path(), limit);
    document.prepare_buffer();
    Ok(document)
}

pub(super) fn read_document(
    project: &Project,
    recovery: Result<&RecoveryRepository, ProjectError>,
    source: &ProjectFileId,
) -> Result<LoadedDocument, ProjectError> {
    match project.read_text(source) {
        Ok(disk) => {
            let draft = recovery.and_then(|store| store.recover(project, source, Some(&disk)));
            match draft {
                Ok(Some(draft))
                    if draft.baseline.len().max(draft.text.len()) as u64
                        > crate::domain::projects::MAX_FILE_BYTES =>
                {
                    restore_large_document(project, recovery?, source, disk, draft)
                }
                draft => Ok(LoadedDocument::new(disk, draft, source.relative_path())),
            }
        }
        Err(error) => {
            let store = recovery?;
            let Some(draft) = store.recover(project, source, None)? else {
                return Err(error);
            };
            validate_large_recovery(&draft)?;
            if error == ProjectError::FileTooLarge
                && draft.baseline.len().max(draft.text.len()) as u64
                    > crate::domain::projects::MAX_FILE_BYTES
                && let Ok(disk) = project.read_editor_text(source)
            {
                let recovered = if disk == draft.text {
                    store.recover(project, source, Some(&disk))?
                } else {
                    Some(draft)
                };
                let Some(recovered) = recovered else {
                    // The already saved draft was synchronized and removed.
                    // Ordinary reopening is once again economical, not a
                    // silently restored heavy full buffer.
                    return Err(ProjectError::FileTooLarge);
                };
                return restore_large_document(project, store, source, disk, recovered);
            }
            let mut document = LoadedDocument::conflict(draft, source.relative_path());
            document.prepare_buffer();
            Ok(document)
        }
    }
}

pub(super) fn execute_save(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    job: SaveJob,
) -> SaveResult {
    let encoded = job.encoded();
    let result = repository.and_then(|repository| {
        repository.with_project(&job.project, |project| {
            project.check_binding(&job.binding)?;
            let recovery = recovery?;
            let raw = encoded.as_deref().ok_or(ProjectError::InvalidText)?;
            match job.phase {
                SavePhase::Record => recovery.record_draft(
                    project,
                    &job.source,
                    &job.baseline,
                    raw,
                    job.previous.as_deref(),
                ),
                SavePhase::Commit => {
                    recovery.commit_draft(project, &job.source, &job.baseline, raw)
                }
            }
        })
    });
    let analysis = (job.phase == SavePhase::Record
        && job.full_limit.is_none()
        && crate::extensions::languages::matching(job.source.relative_path()).is_none())
    .then(|| job.analyze());
    SaveResult {
        job,
        result,
        analysis,
        encoded,
    }
}
