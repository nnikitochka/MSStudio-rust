//! Маршрутизация фоновых операций с проектом и ленивое открытие сборок.
use super::documents::{
    classify_file, is_large_draft, load_file, read_configuration, read_document, unavailable_root,
    validate_large_recovery,
};
use super::{ChooseDirectory, batch, deletion, file_copy, movement, naming, undo};
use crate::domain::projects::{
    JavaRuntime, MaterialCatalog, MaterialError, Project, ProjectError, ProjectFileId,
    ProjectRepository, RecoveryRepository, RootMaintenance, TrashRepository, validate_alias_java,
    validate_local_java,
};
use crate::presentation::{ProjectCompletion, ProjectOperation, RootChange, RootUpdate};
use crate::workspace::{LoadedDocument, Workspace};

pub(super) fn execute(
    repository: Result<ProjectRepository, ProjectError>,
    recovery: Result<RecoveryRepository, ProjectError>,
    trash: Result<TrashRepository, ProjectError>,
    operation: ProjectOperation,
    choose_directory: ChooseDirectory,
    wake: &dyn Fn(),
) -> ProjectCompletion {
    match operation {
        ProjectOperation::PrepareName(task) => naming::prepare(repository, recovery, task),
        ProjectOperation::CommitName(run) => naming::execute(repository, recovery, run),
        ProjectOperation::LoadRunSettings(task) => {
            let result =
                repository.and_then(|repo| repo.load_run_settings(task.project, &task.binding));
            // Переоткрытие настроек знает ровно один уже сохранённый путь.
            // Это не системное сканирование и не разрешение на запуск.
            let configured_java =
                result
                    .as_ref()
                    .ok()
                    .and_then(Option::as_ref)
                    .and_then(|settings| match &settings.java {
                        JavaRuntime::Local(path) => validate_local_java(path, task.binding.path())
                            .ok()
                            .filter(|candidate| candidate.path == *path),
                        JavaRuntime::Alias(path) => {
                            validate_alias_java(path, task.binding.path()).ok()
                        }
                        JavaRuntime::Path => None,
                    });
            ProjectCompletion::RunSettingsLoaded {
                task,
                result,
                configured_java,
            }
        }
        ProjectOperation::LoadJavaCatalog {
            task,
            kind,
            feature,
            signal,
        } => {
            let result = crate::domain::java_download::load_java_catalog(
                kind,
                feature,
                signal.cancel_token(),
            )
            .map(Box::new);
            ProjectCompletion::JavaCatalogLoaded { task, result }
        }
        ProjectOperation::ChooseJavaInstallLocation { task, title } => {
            ProjectCompletion::JavaInstallLocationPicked {
                task,
                result: choose_directory(title),
            }
        }
        ProjectOperation::InstallDownloadedJava {
            task,
            package,
            destination,
            signal,
        } => {
            use crate::domain::java_download::{JavaDownloadError, download_java};
            let result = repository
                .map_err(|_| JavaDownloadError::Destination)
                .and_then(|repo| {
                    repo.load_run_settings(task.project, &task.binding)
                        .map_err(|_| JavaDownloadError::Destination)?;
                    // Не устанавливаем даже в другой зарегистрированный сервер
                    // при выборе его каталога вместо папки Java.
                    let projects = repo.list().map_err(|_| JavaDownloadError::Destination)?;
                    if projects
                        .iter()
                        .flat_map(|project| project.roots())
                        .any(|root| {
                            destination.starts_with(root.path())
                                || root.path().starts_with(&destination)
                        })
                    {
                        return Err(JavaDownloadError::Destination);
                    }
                    download_java(
                        &package,
                        &destination,
                        task.binding.path(),
                        signal.cancel_token(),
                        &|progress| {
                            if signal.record(progress) {
                                wake();
                            }
                        },
                    )
                });
            ProjectCompletion::JavaInstalled { task, result }
        }
        ProjectOperation::DiscoverRunJava(task) => {
            let candidates = crate::domain::projects::discover_java(task.binding.path());
            ProjectCompletion::RunJavaDiscovered { task, candidates }
        }
        ProjectOperation::AddRunJavaPath { task, path } => {
            let result =
                crate::domain::projects::validate_local_java(&path, task.binding.path()).map(Some);
            ProjectCompletion::RunJavaPicked { task, result }
        }
        ProjectOperation::BrowseRunJava { task, title } => {
            let result = choose_directory(title)
                .map_err(|_| crate::domain::projects::RunSettingsError::Java)
                .and_then(|path| {
                    path.map(|path| {
                        crate::domain::projects::validate_local_java(&path, task.binding.path())
                    })
                    .transpose()
                });
            ProjectCompletion::RunJavaPicked { task, result }
        }
        ProjectOperation::SaveRunSettings {
            task,
            expected,
            settings,
        } => {
            let result = repository.and_then(|repo| {
                repo.save_run_settings(task.project, &task.binding, expected.as_ref(), settings)
            });
            ProjectCompletion::RunSettingsSaved { task, result }
        }
        ProjectOperation::LoadMaterials(task) => {
            let result = repository
                .map_err(MaterialError::Project)
                .and_then(|repo| MaterialCatalog::load(&repo, task.project, &task.binding));
            ProjectCompletion::MaterialsLoaded { task, result }
        }
        ProjectOperation::UndoFile(task) => undo::execute(repository, recovery, trash, task),
        ProjectOperation::Batch(work) => batch::execute(repository, recovery, trash, work),
        ProjectOperation::PrepareCopy(task) => file_copy::prepare(repository, recovery, task),
        ProjectOperation::PasteFile { clipboard, task } => {
            file_copy::paste(repository, recovery, clipboard, task)
        }
        ProjectOperation::PrepareMove(task) => movement::prepare(repository, recovery, task),
        ProjectOperation::MoveFile { task, prepared } => {
            movement::execute(repository, recovery, task, *prepared)
        }
        ProjectOperation::PrepareDelete(task) => {
            deletion::prepare(repository, recovery, trash, task)
        }
        ProjectOperation::MoveToTrash { task, prepared } => {
            deletion::execute(repository, recovery, trash, task, *prepared)
        }
        ProjectOperation::List => {
            ProjectCompletion::Listed(repository.and_then(|repo| repo.list()))
        }
        ProjectOperation::Open { id, restore } => {
            ProjectCompletion::Opened(repository.and_then(|repo| {
                repo.with_project(&id, |current| {
                    let mut project = current.clone();
                    project.clear_legacy_core();
                    let recovered = recovery
                        .as_ref()
                        .map_err(|error| *error)
                        .and_then(|store| store.list(&project));
                    let mut workspace = scan_open_project(
                        &project,
                        restore.as_deref(),
                        recovered.as_deref().unwrap_or(&[]),
                    );
                    if let Some(state) = restore {
                        workspace.restore_incomplete =
                            workspace.restore_session(&project, &state, |file| {
                                classify_file(
                                    &project,
                                    recovery.as_ref().map_err(|error| *error),
                                    file,
                                    true,
                                )
                            });
                    }
                    match recovered {
                        Ok(paths) => {
                            workspace.recovery_incomplete =
                                workspace.restore_recovery(&paths, |file| {
                                    let store = recovery.as_ref().map_err(|error| *error)?;
                                    if is_large_draft(store, &project, file)? {
                                        return Ok(None);
                                    }
                                    read_document(&project, Ok(store), file).map(Some)
                                });
                        }
                        Err(_) => workspace.recovery_incomplete = true,
                    }
                    Ok((project, workspace))
                })
            }))
        }
        ProjectOperation::Create(name) => ProjectCompletion::Created(repository.and_then(|repo| {
            let project = repo.create(&name)?;
            let workspace = Workspace::for_project(&project);
            Ok((project, workspace))
        })),
        ProjectOperation::AddRoot {
            expected,
            name,
            path,
        } => ProjectCompletion::Added(repository.and_then(|repo| {
            let project = repo.add_root_checked(&expected, &name, &path)?;
            let root_id = project
                .roots()
                .last()
                .ok_or(ProjectError::RootNotFound)?
                .id();
            repo.with_project(&project.id(), |current| {
                current.check_catalog_snapshot(&project)?;
                let mut project = repo.refresh_server_artifacts(current.clone(), Some(root_id));
                project.retain_artifact_snapshots(&expected);
                let root = project
                    .roots()
                    .last()
                    .cloned()
                    .ok_or(ProjectError::RootNotFound)?;
                let tree = project.scan_root(&root.id());
                Ok((project, root, tree))
            })
        })),
        ProjectOperation::ProbeRoot { project, binding } => ProjectCompletion::RootProbed {
            root: binding.id(),
            result: repository.and_then(|repo| {
                repo.with_project(&project, |current| {
                    current.check_binding(&binding)?;
                    current
                        .check_root(&binding.id())
                        .map_err(|error| match error {
                            ProjectError::Io(kind) => ProjectError::RootUnavailable(kind),
                            _ => error,
                        })
                })
            }),
        },
        ProjectOperation::MaintainRoot {
            expected,
            root,
            change,
        } => ProjectCompletion::RootMaintained(repository.and_then(|repo| {
            let project = match change {
                RootChange::Retry => expected.clone(),
                RootChange::Relink(path) => {
                    RootMaintenance::new(&repo, recovery.as_ref().map_err(|error| *error)?)
                        .relink(&expected, root, &path)?
                }
                RootChange::Remove => {
                    let project =
                        RootMaintenance::new(&repo, recovery.as_ref().map_err(|error| *error)?)
                            .remove(&expected, root)?;
                    return Ok(RootUpdate::Removed { project, root });
                }
            };
            // Проверяем весь свежий снимок, сканируем и обновляем кэш под
            // общим lock каталога; параллельный relink/remove не может
            // перенаправить работу в другую привязку между проверками.
            repo.with_project(&project.id(), |current| {
                current.check_catalog_snapshot(&project)?;
                let tree = current.scan_root(&root);
                // При явном Retry старый снимок нельзя выдавать за свежий,
                // даже если каталог недоступен и дерево не построилось.
                let mut project = repo.refresh_server_artifacts(current.clone(), Some(root));
                project.retain_artifact_snapshots(&expected);
                Ok(RootUpdate::Scanned {
                    project,
                    root,
                    tree,
                })
            })
        })),
        ProjectOperation::ReadConfiguration(request) => {
            ProjectCompletion::ConfigurationRead(read_configuration(repository, recovery, *request))
        }
        ProjectOperation::ReadFile {
            binding,
            project,
            id,
            source,
        } => ProjectCompletion::ReadFile {
            project,
            id,
            result: load_file(repository, recovery, project, &source, &binding),
        },
        ProjectOperation::ReadFullFile { id, handle, limit } => {
            let result = repository.and_then(|repo| {
                repo.with_project(&handle.project(), |project| {
                    let store = recovery.as_ref().map_err(|error| *error)?;
                    let source = handle.source();
                    let size =
                        usize::try_from(handle.size()).map_err(|_| ProjectError::FileTooLarge)?;
                    if size > limit || limit > crate::domain::projects::MAX_FULL_EDIT_BYTES {
                        return Err(ProjectError::FileTooLarge);
                    }
                    store.check_full_edit_capacity(project, source, size, limit)?;
                    let disk = project.read_full_large_text(&handle).map_err(|error| {
                        unavailable_root(project, source.root_id()).unwrap_or(error)
                    })?;
                    let draft = store.recover(project, source, Some(&disk))?;
                    if let Some(draft) = &draft {
                        validate_large_recovery(draft)?;
                    }
                    LoadedDocument::new_full(disk, Ok(draft), source.relative_path(), limit)
                        .map(Box::new)
                })
            });
            ProjectCompletion::FullFileRead { id, handle, result }
        }
        ProjectOperation::LoadImage {
            binding,
            project,
            id,
            source,
        } => ProjectCompletion::ImageLoaded {
            project,
            id,
            result: load_file(repository, recovery, project, &source, &binding),
        },
        ProjectOperation::BrowseDirectory(title) => {
            ProjectCompletion::Picked(choose_directory(title))
        }
        ProjectOperation::CheckImport {
            panel,
            binding,
            project,
            root,
            target,
            sources,
        } => {
            let result = repository.clone().and_then(|repo| {
                repo.with_project(&project, |project_data| {
                    project_data.check_binding(&binding)?;
                    project_data
                        .import_conflicts(root, target.as_deref(), &sources)
                        .map_err(|error| unavailable_root(project_data, root).unwrap_or(error))
                })
            });
            ProjectCompletion::ImportChecked {
                panel,
                binding,
                project,
                root,
                target,
                sources,
                result,
            }
        }
        ProjectOperation::Import {
            panel,
            binding,
            project,
            root,
            target,
            sources,
            mode,
        } => {
            let result = repository
                .as_ref()
                .map_err(|error| *error)
                .and_then(|repo| {
                    repo.with_project(&project, |project_data| {
                        project_data.check_binding(&binding)?;
                        project_data
                            .import_files(root, target.as_deref(), &sources, mode)
                            .map_err(|error| {
                                if error == ProjectError::ImportRollbackFailed {
                                    error
                                } else {
                                    unavailable_root(project_data, root).unwrap_or(error)
                                }
                            })
                    })
                });
            let tree = match result.as_ref() {
                Ok(_) | Err(ProjectError::ImportRollbackFailed) => {
                    repository.clone().and_then(|repo| {
                        repo.with_project(&project, |project| {
                            project.check_binding(&binding)?;
                            project.scan_root(&root)
                        })
                    })
                }
                Err(error) => Err(*error),
            };
            ProjectCompletion::Imported {
                panel,
                project,
                root,
                tree,
                result,
            }
        }
    }
}

fn scan_open_project(
    project: &Project,
    restore: Option<&crate::domain::session::ProjectSessionState>,
    recovered: &[ProjectFileId],
) -> Workspace {
    let mut workspace = Workspace::for_project(project);
    let valid_session = restore.filter(|state| state.project_id == project.id());
    let active = valid_session
        .and_then(|state| state.active_root)
        .filter(|id| project.roots().iter().any(|root| root.id() == *id))
        .or_else(|| project.roots().first().map(|root| root.id()));
    let mut required = Vec::new();
    if let Some(root) = active {
        required.push(root);
    }
    if let Some(state) = valid_session {
        let valid = |source: &ProjectFileId| {
            project.roots().iter().any(|root| {
                root.id() == source.root_id()
                    && root.binding().revision()
                        == state.root_revisions.get(&root.id()).copied().unwrap_or(0)
            })
        };
        if let Some(source) = state.active.as_ref().filter(|source| valid(source)) {
            required.push(source.root_id());
        }
        if let Some(
            crate::domain::session::TreeSelection::File(source)
            | crate::domain::session::TreeSelection::Directory(source),
        ) = &state.selected
            && valid(source)
        {
            required.push(source.root_id());
        }

        required.extend(
            state
                .tabs
                .iter()
                .take(crate::domain::session::MAX_TABS)
                .filter(|tab| valid(&tab.file))
                .map(|tab| tab.file.root_id()),
        );
    }
    required.extend(recovered.iter().map(ProjectFileId::root_id));
    let mut scanned = std::collections::HashSet::new();
    for id in required {
        if !scanned.insert(id) {
            continue;
        }
        let Some(root) = project.roots().iter().find(|root| root.id() == id) else {
            continue;
        };
        let tree = if workspace.can_index_root() {
            project.scan_root(&id).map(Some)
        } else {
            project.check_root(&id).map(|()| None)
        };
        workspace.append_root(
            root,
            tree.as_ref()
                .map(|tree| tree.as_ref())
                .map_err(|error| *error),
            false,
        );
    }
    for root in project
        .roots()
        .iter()
        .filter(|root| !scanned.contains(&root.id()))
    {
        workspace.append_pending_root(root, project.check_root(&root.id()));
    }
    workspace.order_roots(project);
    workspace
}
