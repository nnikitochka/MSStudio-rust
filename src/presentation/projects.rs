//! Пользовательские намерения, форма и состояние операций над проектами.
//! Доступ к файловой системе выполняет отдельный адаптер project_io.

use std::{io::ErrorKind, path::PathBuf};

use msstudio::{
    image_preview::ImagePreviewError,
    project_files::ProjectTree,
    projects::{Project, ProjectError, ProjectFileId, ProjectId, ServerRoot},
    session::ProjectSessionState,
};

use crate::{
    localization::Key,
    workspace::{FileId, LoadedFile, Workspace},
};

use super::{Action, Effect, ExternalOpenTarget, FilePathKind, FocusTarget, PanelId, Presentation};

/// Внешний запуск не занимает очередь открытия проекта и автосохранения.
#[derive(Debug, PartialEq)]
pub(crate) struct ExternalOpenRequest {
    pub project: ProjectId,
    pub source: ProjectFileId,
    pub target: ExternalOpenTarget,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExternalOpenOutcome {
    Opened,
    #[cfg(target_os = "linux")]
    OpenedParent,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExternalOpenError {
    FileUnavailable,
    HandlerUnavailable,
    HandlerFailed,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum ImportResolution {
    Replace,
    Rename,
    Cancel,
}

pub(crate) struct ImportConflictModel {
    pub count: usize,
    pub replace: Action,
    pub rename: Action,
    pub cancel: Action,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ImportTarget {
    pub(crate) project: ProjectId,
    pub(crate) epoch: u64,
    pub(crate) root: msstudio::projects::ServerRootId,
    pub(crate) folder: Option<PathBuf>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum ProjectOperation {
    List,
    Create(String),
    Open {
        id: ProjectId,
        restore: Option<Box<ProjectSessionState>>,
    },
    AddRoot {
        project: ProjectId,
        name: String,
        path: PathBuf,
    },
    ReadFile {
        project: ProjectId,
        id: FileId,
        source: ProjectFileId,
    },
    LoadImage {
        project: ProjectId,
        id: FileId,
        source: ProjectFileId,
    },
    BrowseDirectory(&'static str),
    CheckImport {
        project: ProjectId,
        root: msstudio::projects::ServerRootId,
        target: Option<PathBuf>,
        sources: Vec<PathBuf>,
    },
    Import {
        project: ProjectId,
        root: msstudio::projects::ServerRootId,
        target: Option<PathBuf>,
        sources: Vec<PathBuf>,
        mode: msstudio::projects::ImportMode,
    },
}

pub(crate) enum ProjectCompletion {
    Listed(Result<Vec<Project>, ProjectError>),
    Opened(Result<(Project, Workspace), ProjectError>),
    Created(Result<(Project, Workspace), ProjectError>),
    Added(Result<(Project, ServerRoot, Option<ProjectTree>), ProjectError>),
    ReadFile {
        project: ProjectId,
        id: FileId,
        result: Result<LoadedFile, ImagePreviewError>,
    },
    ImageLoaded {
        project: ProjectId,
        id: FileId,
        result: Result<LoadedFile, ImagePreviewError>,
    },
    Picked(Result<Option<PathBuf>, ()>),
    ImportChecked {
        project: ProjectId,
        root: msstudio::projects::ServerRootId,
        target: Option<PathBuf>,
        sources: Vec<PathBuf>,
        result: Result<msstudio::projects::ImportConflicts, ProjectError>,
    },
    Imported {
        project: ProjectId,
        root: msstudio::projects::ServerRootId,
        tree: Result<ProjectTree, ProjectError>,
        result: Result<Vec<ProjectFileId>, ProjectError>,
    },
    Failed,
}

pub(crate) enum ProjectAction {
    EditProjectName(String),
    EditRootName(String),
    EditRootPath(String),
    Create,
    Open(ProjectId),
    AddRoot,
    Browse,
    Close,
}

#[derive(Default)]
pub(super) struct Projects {
    list: Vec<Project>,
    active: Option<Project>,
    pub(super) visible: bool,
    add_root_only: bool,
    project_name: String,
    root_name: String,
    root_path: String,
    picked_path: Option<PathBuf>,
    busy: Option<Key>,
    pending_read: Option<(FileId, bool)>,
    opening_external: Option<ProjectId>,
    external_notice: Option<(ProjectId, Key)>,
    pub(super) notice: Option<Key>,
}

pub(crate) struct ProjectManagerModel<'a> {
    pub add_root_only: bool,
    pub projects: &'a [Project],
    pub active: Option<&'a Project>,
    pub project_name: &'a str,
    pub root_name: &'a str,
    pub root_path: &'a str,
    pub busy: Option<Key>,
    pub notice: Option<Key>,
}

impl Projects {
    pub(super) fn active_project(&self) -> Option<&Project> {
        self.active.as_ref()
    }

    pub(super) fn request(&mut self, operation: ProjectOperation) -> Effect {
        if self.busy.is_some() {
            return Effect::None;
        }
        self.notice = None;
        self.busy = Some(match &operation {
            ProjectOperation::List => Key::ProjectsLoading,
            ProjectOperation::Open { .. } => Key::ProjectOpening,
            ProjectOperation::Create(_) => Key::ProjectCreating,
            ProjectOperation::AddRoot { .. } => Key::ProjectAddingRoot,
            ProjectOperation::ReadFile { .. } | ProjectOperation::LoadImage { .. } => {
                Key::ProjectReadingFile
            }
            ProjectOperation::BrowseDirectory(_) => Key::ProjectChoosingFolder,
            ProjectOperation::CheckImport { .. } => Key::ProjectImportChecking,
            ProjectOperation::Import { .. } => Key::ProjectImporting,
        });
        Effect::Project(operation)
    }

    fn remember(&mut self, project: Project) {
        self.list.retain(|entry| entry.id() != project.id());
        self.list.push(project.clone());
        self.list
            .sort_by_cached_key(|entry| (entry.name().to_lowercase(), entry.id()));
        self.active = Some(project);
    }
}

impl Presentation {
    pub(crate) fn import_target(
        &self,
        epoch: u64,
        root: msstudio::projects::ServerRootId,
        folder: Option<crate::workspace::FolderId>,
    ) -> Option<ImportTarget> {
        if self.workspace.epoch() != epoch
            || self.workspace.active_root() != Some(root)
            || self.project_is_modal()
            || self.search.is_some()
            || self.switcher.is_some()
            || self.show_menu
        {
            return None;
        }
        Some(ImportTarget {
            project: self.workspace.project_id()?,
            epoch,
            root,
            folder: match folder {
                Some(folder) => Some(self.workspace.folder_path(root, folder)?),
                None => None,
            },
        })
    }

    pub(crate) fn import_target_current(&self, target: &ImportTarget) -> bool {
        self.workspace.epoch() == target.epoch
            && self.workspace.project_id() == Some(target.project)
            && self
                .projects
                .active_project()
                .is_some_and(|project| project.roots().iter().any(|root| root.id() == target.root))
    }

    pub(crate) fn can_start_import(&self) -> bool {
        !self.project_busy()
            && !self.project_is_modal()
            && self.search.is_none()
            && self.switcher.is_none()
            && !self.show_menu
    }

    pub(crate) fn import_dropped(&mut self, target: ImportTarget, sources: Vec<PathBuf>) -> Effect {
        if !self.can_start_import() || !self.import_target_current(&target) || sources.is_empty() {
            return Effect::None;
        }
        self.projects.request(ProjectOperation::CheckImport {
            project: target.project,
            root: target.root,
            target: target.folder,
            sources,
        })
    }

    pub(crate) fn import_conflict_model(&self) -> Option<ImportConflictModel> {
        self.pending_import
            .as_ref()
            .map(|pending| ImportConflictModel {
                count: pending.conflicts.count(),
                replace: Action::ResolveImport(ImportResolution::Replace),
                rename: Action::ResolveImport(ImportResolution::Rename),
                cancel: Action::ResolveImport(ImportResolution::Cancel),
            })
    }

    pub(super) fn resolve_import(&mut self, resolution: ImportResolution) -> Effect {
        let Some(pending) = self.pending_import.take() else {
            return Effect::None;
        };
        let mode = match resolution {
            ImportResolution::Replace => msstudio::projects::ImportMode::Replace(pending.conflicts),
            ImportResolution::Rename => msstudio::projects::ImportMode::Rename,
            ImportResolution::Cancel => return Effect::Changed,
        };
        self.projects.request(ProjectOperation::Import {
            project: pending.project,
            root: pending.root,
            target: pending.target,
            sources: pending.sources,
            mode,
        })
    }
    pub(crate) fn project_manager_model(&self) -> Option<ProjectManagerModel<'_>> {
        let session = &self.projects;
        session.visible.then_some(ProjectManagerModel {
            add_root_only: session.add_root_only,
            projects: &session.list,
            active: session.active.as_ref(),
            project_name: &session.project_name,
            root_name: &session.root_name,
            root_path: &session.root_path,
            busy: session.busy,
            notice: session.notice,
        })
    }

    pub(crate) fn project_status(&self) -> Option<(Key, bool)> {
        let session = &self.projects;
        if session.visible {
            return None;
        }
        session
            .busy
            .map(|key| (key, false))
            .or_else(|| session.notice.map(|key| (key, true)))
            .or_else(|| self.external_notice().map(|key| (key, true)))
            .or_else(|| {
                session
                    .opening_external
                    .is_some_and(|id| self.workspace.project_id() == Some(id))
                    .then_some((Key::ProjectOpeningExternal, false))
            })
    }

    pub(super) fn project_is_modal(&self) -> bool {
        self.projects.visible || self.pending_import.is_some()
    }
    pub(super) fn project_busy(&self) -> bool {
        self.projects.busy.is_some()
    }

    pub(super) fn registered_file(
        &self,
        id: FileId,
    ) -> Option<(&Project, &ServerRoot, &ProjectFileId)> {
        let project = self.projects.active_project()?;
        let source = self.workspace.file(id)?.source.as_ref()?;
        let root = project
            .roots()
            .iter()
            .find(|root| root.id() == source.root_id())?;
        Some((project, root, source))
    }

    pub(super) fn copy_project_file_path(&mut self, file: FileId, kind: FilePathKind) -> Effect {
        let Some((_, root, source)) = self.registered_file(file) else {
            return Effect::None;
        };
        let relative = source.relative_path();
        let absolute;
        let path = match kind {
            FilePathKind::Name => relative.file_name(),
            FilePathKind::Relative => Some(relative.as_os_str()),
            FilePathKind::Absolute => {
                absolute = root.path().join(relative);
                Some(absolute.as_os_str())
            }
        };
        let Some(path) = path.and_then(std::ffi::OsStr::to_str) else {
            self.projects.notice = Some(Key::ProjectPathNotUnicode);
            return Effect::Changed;
        };
        Effect::Clipboard(path.to_owned())
    }

    pub(super) fn external_open_available(&self) -> bool {
        cfg!(any(
            target_os = "linux",
            target_os = "macos",
            target_os = "windows"
        )) && !self.project_is_modal()
            && self.projects.opening_external.is_none()
    }

    pub(super) fn request_external_open(
        &mut self,
        file: FileId,
        target: ExternalOpenTarget,
    ) -> Effect {
        if !self.external_open_available() {
            return Effect::None;
        }
        let Some((project, _, source)) = self.registered_file(file) else {
            return Effect::None;
        };
        let request = ExternalOpenRequest {
            project: project.id(),
            source: source.clone(),
            target,
        };
        self.projects.opening_external = Some(request.project);
        self.projects.external_notice = None;
        Effect::OpenExternal(request)
    }

    pub(crate) fn complete_external_open(
        &mut self,
        result: Result<ExternalOpenOutcome, ExternalOpenError>,
    ) {
        let Some(project) = self.projects.opening_external.take() else {
            return;
        };
        if self.workspace.project_id() != Some(project) {
            return;
        }
        let notice = match result {
            Ok(ExternalOpenOutcome::Opened) => return,
            #[cfg(target_os = "linux")]
            Ok(ExternalOpenOutcome::OpenedParent) => Key::ProjectExternalOpenedParent,
            Err(ExternalOpenError::FileUnavailable) => Key::ProjectExternalFileUnavailable,
            Err(ExternalOpenError::HandlerUnavailable) => Key::ProjectExternalHandlerUnavailable,
            Err(ExternalOpenError::HandlerFailed) => Key::ProjectExternalHandlerFailed,
        };
        self.projects.external_notice = Some((project, notice));
    }

    fn external_notice(&self) -> Option<Key> {
        let (project, key) = self.projects.external_notice?;
        (self.workspace.project_id() == Some(project)).then_some(key)
    }

    pub(crate) fn open_project_manager(&mut self) -> Effect {
        if self.project_is_modal() {
            return Effect::None;
        }
        self.close_search();
        self.switcher = None;
        self.show_menu = false;
        self.projects.visible = true;
        self.projects.add_root_only = false;
        if self.projects.busy.is_some() {
            Effect::Changed
        } else {
            self.projects.request(ProjectOperation::List)
        }
    }

    pub(super) fn open_add_root(&mut self) -> Effect {
        if self.projects.visible || self.project_busy() || self.projects.active_project().is_none()
        {
            return Effect::None;
        }
        self.close_search();
        self.switcher = None;
        self.show_menu = false;
        self.projects.visible = true;
        self.projects.add_root_only = true;
        self.projects.notice = None;
        self.projects.root_name.clear();
        self.projects.root_path.clear();
        self.projects.picked_path = None;
        Effect::Changed
    }

    pub(super) fn dismiss_project_notice(&mut self) -> Effect {
        if self.projects.notice.take().is_some() {
            Effect::Changed
        } else if self.external_notice().is_some() {
            self.projects.external_notice = None;
            Effect::Changed
        } else {
            Effect::None
        }
    }

    pub(super) fn request_file(&mut self, id: FileId) -> Effect {
        if self.project_busy() {
            return Effect::None;
        }
        if !self.workspace.can_open_tab(id) {
            self.projects.notice = Some(Key::ProjectTabLimit);
            return Effect::Changed;
        }
        let Some(project) = self.workspace.project_id() else {
            return Effect::None;
        };
        let Some(source) = self.workspace.file(id).and_then(|meta| meta.source.clone()) else {
            return Effect::None;
        };
        let was_open = self.workspace.open_files().contains(&id);
        let effect = self.projects.request(ProjectOperation::ReadFile {
            project,
            id,
            source,
        });
        if matches!(&effect, Effect::Project(ProjectOperation::ReadFile { .. })) {
            self.projects.pending_read = Some((id, was_open));
            self.workspace.begin_deferred_load(id);
        }
        effect
    }

    /// Загружаем вытесненную вкладку только в ответ на её активацию.
    /// Pending меняется на Loading до отправки задания; ошибка ждёт повтора.
    pub(crate) fn request_active_deferred(&mut self) -> Effect {
        if self.project_busy() || self.project_is_modal() {
            return Effect::None;
        }
        let Some(id) = self.workspace.active_file() else {
            return Effect::None;
        };
        if self
            .workspace
            .deferred_tab(id)
            .is_some_and(|tab| tab.state == crate::workspace::DeferredState::Pending)
        {
            self.request_file(id)
        } else {
            Effect::None
        }
    }

    /// Восстановленная или вновь выбранная вкладка изображения получает
    /// пиксели только когда она активна. Никакого фонового предчтения.
    pub(crate) fn request_active_image(&mut self) -> Effect {
        if self.project_busy() || self.project_is_modal() {
            return Effect::None;
        }
        let Some(id) = self.workspace.active_file() else {
            return Effect::None;
        };
        let Some(project) = self.workspace.project_id() else {
            return Effect::None;
        };
        let Some(source) = self.workspace.file(id).and_then(|meta| meta.source.clone()) else {
            return Effect::None;
        };
        if !self.workspace.begin_image_load(id) {
            return Effect::None;
        }
        self.projects.request(ProjectOperation::LoadImage {
            project,
            id,
            source,
        })
    }

    pub(crate) fn dispatch_project(&mut self, action: ProjectAction) -> Effect {
        if self.projects.visible
            && !self.project_busy()
            && matches!(action, ProjectAction::Open(_) | ProjectAction::Create)
        {
            self.remember_workspace_session();
        }
        let restore = match &action {
            ProjectAction::Open(id) => self.saved_project_session(*id).cloned().map(Box::new),
            _ => None,
        };
        let session = &mut self.projects;
        if !session.visible || session.busy.is_some() {
            return Effect::None;
        }
        match action {
            ProjectAction::EditProjectName(value) => session.project_name = value,
            ProjectAction::EditRootName(value) => session.root_name = value,
            ProjectAction::EditRootPath(value) => {
                session.root_path = value;
                session.picked_path = None;
            }
            ProjectAction::Create => {
                let name = session.project_name.trim();
                if name.is_empty() {
                    return Effect::None;
                }
                return session.request(ProjectOperation::Create(name.into()));
            }
            ProjectAction::Open(id) if session.list.iter().any(|entry| entry.id() == id) => {
                self.set_pending_panel_layout(restore.as_ref().map(|state| state.panels.clone()));
                return self
                    .projects
                    .request(ProjectOperation::Open { id, restore });
            }
            ProjectAction::Open(_) => return Effect::None,
            ProjectAction::AddRoot => {
                let Some(project) = session.active.as_ref().map(Project::id) else {
                    return Effect::None;
                };
                if session.root_name.trim().is_empty() || session.root_path.is_empty() {
                    return Effect::None;
                }
                let path = session
                    .picked_path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from(&session.root_path));
                if !path.is_absolute() {
                    session.notice = Some(Key::ProjectAbsolutePath);
                } else {
                    return session.request(ProjectOperation::AddRoot {
                        project,
                        name: session.root_name.trim().into(),
                        path,
                    });
                }
            }
            ProjectAction::Browse => {
                return session.request(ProjectOperation::BrowseDirectory(
                    self.localization.text(Key::ProjectChooserTitle),
                ));
            }
            ProjectAction::Close => {
                session.visible = false;
                session.add_root_only = false;
                session.notice = None;
                return Effect::Changed;
            }
        }
        Effect::Changed
    }

    pub(crate) fn complete_project(&mut self, completion: ProjectCompletion) -> Effect {
        if self.projects.busy.take().is_none() {
            return Effect::None; // Результат вне активной операции не меняет рабочую область.
        }
        let pending_read = self.projects.pending_read.take();
        let opening = matches!(
            completion,
            ProjectCompletion::Opened(_) | ProjectCompletion::Failed
        );
        let automatic = opening && self.finish_startup_restore();
        let pending_layout = if opening {
            self.take_pending_panel_layout()
        } else {
            None
        };
        let changed = matches!(
            &completion,
            ProjectCompletion::Opened(Ok(_))
                | ProjectCompletion::Created(Ok(_))
                | ProjectCompletion::Added(Ok(_))
                | ProjectCompletion::ReadFile { result: Ok(_), .. }
                | ProjectCompletion::Imported { result: Ok(_), .. }
        );
        let session = &mut self.projects;
        let pending_caret = self.pending_caret.take();
        match completion {
            ProjectCompletion::Listed(Ok(list)) => session.list = list,
            ProjectCompletion::Opened(Ok((project, workspace))) => {
                session.remember(project);
                session.visible = false;
                session.notice = if workspace.recovery_incomplete {
                    Some(Key::EditorRecoveryMissing)
                } else if workspace.restore_incomplete {
                    Some(Key::SessionFilesSkipped)
                } else {
                    (workspace.partial_roots() != 0).then_some(Key::ProjectPartialScan)
                };
                self.workspace = workspace;
                self.workspace
                    .configure_experimental_editor(self.experimental_editor);
                self.switcher = None;
                self.search = None;
                self.search_worker.cancel();
                self.reveal_caret = None;
                if let Some(layout) = pending_layout {
                    self.apply_panel_session(&layout);
                } else if !automatic {
                    self.visible[PanelId::Project.index()] = true;
                    self.restore_panels = None;
                    self.maximized_panel = None;
                    self.focus = FocusTarget::Panel(PanelId::Project);
                }
            }
            ProjectCompletion::Created(Ok((project, workspace))) => {
                session.remember(project);
                session.project_name.clear();
                session.root_name.clear();
                session.root_path.clear();
                session.picked_path = None;
                session.notice = Some(Key::ProjectCreated);
                self.workspace = workspace;
                self.workspace
                    .configure_experimental_editor(self.experimental_editor);
                self.switcher = None;
                self.search = None;
                self.search_worker.cancel();
                self.reveal_caret = None;
                self.visible[PanelId::Project.index()] = true;
                self.restore_panels = None;
                self.maximized_panel = None;
                self.focus = FocusTarget::Panel(PanelId::Project);
            }
            ProjectCompletion::Added(Ok((mut project, root, tree))) => {
                if self.workspace.project_id() != Some(project.id()) {
                    return Effect::None;
                }
                if let Some(previous) = &session.active {
                    project.retain_artifact_snapshots(previous);
                }
                let previous_partial = self.workspace.partial_roots();
                self.workspace.append_root(&root, tree.as_ref(), true);
                session.remember(project);
                session.root_name.clear();
                session.root_path.clear();
                session.picked_path = None;
                session.visible = false;
                session.add_root_only = false;
                session.notice = if self.workspace.partial_roots() > previous_partial {
                    Some(Key::ProjectPartialScan)
                } else {
                    Some(Key::ProjectRootAdded)
                };
                self.search = None;
                self.search_worker.cancel();
                self.reveal_caret = None;
                self.switcher = None;
                self.visible[PanelId::Project.index()] = true;
                self.focus = FocusTarget::Panel(PanelId::Project);
            }
            ProjectCompletion::ReadFile {
                project,
                id,
                result: Ok(preview),
            } => {
                if self.workspace.project_id() != Some(project) {
                    return Effect::None;
                }
                if pending_read == Some((id, true)) && !self.workspace.open_files().contains(&id) {
                    // Пользователь закрыл отложенную вкладку во время чтения.
                    // Не воскрешаем её результатом фоновой операции.
                } else if self.workspace.accept_loaded_file(id, preview) {
                    self.focus = FocusTarget::Editor;
                    if let Some((file, line, column)) = pending_caret
                        && file == id
                        && self.workspace.has_preview(id)
                    {
                        self.jump_to_caret(file, line, column);
                    }
                } else {
                    self.workspace
                        .fail_deferred_load(id, crate::workspace::DeferredError::CacheFull);
                    session.notice = Some(Key::ProjectPreviewLimit);
                }
            }
            ProjectCompletion::ImageLoaded {
                project,
                id,
                result,
            } => {
                // Вкладку можно закрыть во время декодирования.
                // Поздний результат не воскрешает закрытую вкладку.
                if self.workspace.project_id() != Some(project) || !self.workspace.image_loading(id)
                {
                    return Effect::Changed;
                }
                match result {
                    Ok(file) => {
                        if !self.workspace.accept_loaded_file(id, file) {
                            self.workspace.fail_image_load(
                                id,
                                ImagePreviewError::Project(ProjectError::FileTooLarge),
                            );
                            session.notice = Some(Key::ProjectPreviewLimit);
                        }
                    }
                    Err(error) => self.workspace.fail_image_load(id, error),
                }
            }
            ProjectCompletion::Picked(Ok(Some(path))) => {
                session.root_path = path.to_string_lossy().into_owned();
                session.picked_path = Some(path);
            }
            ProjectCompletion::Picked(Ok(None)) => {}
            ProjectCompletion::Picked(Err(())) => {
                session.notice = Some(Key::ProjectPickerUnavailable)
            }
            ProjectCompletion::ImportChecked {
                project,
                root,
                target,
                sources,
                result: Ok(conflicts),
            } => {
                // Назначение было выбрано при drop. Смена видимой сборки
                // пока шла проверка не переносит файлы в другой корень.
                if self.workspace.project_id() != Some(project) {
                    return Effect::None;
                }
                if conflicts.count() == 0 {
                    return session.request(ProjectOperation::Import {
                        project,
                        root,
                        target,
                        sources,
                        mode: msstudio::projects::ImportMode::NoReplace,
                    });
                }
                self.pending_import = Some(super::PendingImport {
                    project,
                    root,
                    target,
                    sources,
                    conflicts,
                });
            }
            ProjectCompletion::ImportChecked {
                result: Err(error), ..
            } => session.notice = Some(error_key(error)),
            ProjectCompletion::Imported {
                project,
                root,
                tree,
                result: Ok(files),
            } => {
                if self.workspace.project_id() != Some(project) {
                    return Effect::None;
                }
                self.workspace.refresh_imported_files(&files);
                session.notice = match tree {
                    Ok(tree) if self.workspace.replace_root(root, &tree) => {
                        (self.workspace.partial_roots() != 0).then_some(Key::ProjectPartialScan)
                    }
                    _ => Some(Key::ProjectImportScanFailed),
                };
            }
            ProjectCompletion::Imported {
                project,
                root,
                tree,
                result: Err(ProjectError::ImportRollbackFailed),
            } => {
                if self.workspace.project_id() != Some(project) {
                    return Effect::None;
                }
                self.workspace.refresh_import_root(root);
                if let Ok(tree) = tree {
                    self.workspace.replace_root(root, &tree);
                }
                session.notice = Some(Key::ProjectImportRollbackFailed);
            }
            ProjectCompletion::Imported {
                result: Err(error), ..
            } => session.notice = Some(error_key(error)),
            ProjectCompletion::Opened(Err(_)) if automatic => {
                self.clear_startup_project();
                let effect = self.open_project_manager();
                self.projects.notice = Some(Key::SessionProjectUnavailable);
                self.session_changed();
                return effect;
            }
            ProjectCompletion::Failed if automatic => {
                self.clear_startup_project();
                let effect = self.open_project_manager();
                self.projects.notice = Some(Key::SessionProjectUnavailable);
                self.session_changed();
                return effect;
            }
            ProjectCompletion::Listed(Err(error))
            | ProjectCompletion::Opened(Err(error))
            | ProjectCompletion::Created(Err(error))
            | ProjectCompletion::Added(Err(error)) => session.notice = Some(error_key(error)),
            ProjectCompletion::ReadFile {
                project,
                id,
                result: Err(error),
            } => {
                if self.workspace.project_id() == Some(project)
                    && (pending_read != Some((id, true))
                        || self.workspace.open_files().contains(&id))
                {
                    self.workspace
                        .fail_deferred_load(id, crate::workspace::DeferredError::Read(error));
                    session.notice = Some(image_error_key(&error));
                }
            }
            ProjectCompletion::Failed => {
                if let Some((id, _)) = pending_read {
                    self.workspace.fail_deferred_load(
                        id,
                        crate::workspace::DeferredError::Read(ImagePreviewError::Project(
                            ProjectError::Io(ErrorKind::Other),
                        )),
                    );
                }
                if let Some(id) = self.workspace.active_file() {
                    self.workspace.fail_image_load(
                        id,
                        ImagePreviewError::Project(ProjectError::Io(ErrorKind::Other)),
                    );
                }
                session.notice = Some(Key::ProjectIoError);
            }
        }
        if changed {
            self.session_changed();
        }
        match self.request_active_deferred() {
            Effect::None => Effect::Changed,
            effect => effect,
        }
    }
}

pub(super) fn image_error_key(error: &ImagePreviewError) -> Key {
    match error {
        ImagePreviewError::Project(error) => error_key(*error),
        ImagePreviewError::UnsupportedFormat => Key::ImageUnsupported,
        ImagePreviewError::InputTooLarge => Key::ImageInputLimit,
        ImagePreviewError::DimensionsTooLarge => Key::ImageDimensionsLimit,
        ImagePreviewError::DecodeFailed => Key::ImageDecodeFailed,
    }
}

fn error_key(error: ProjectError) -> Key {
    match error {
        ProjectError::Io(ErrorKind::NotFound)
        | ProjectError::ProjectNotFound
        | ProjectError::RootNotFound => Key::ProjectNotFound,
        ProjectError::Io(ErrorKind::PermissionDenied) => Key::ProjectPermissionError,
        ProjectError::StorageUnavailable
        | ProjectError::InvalidMetadata
        | ProjectError::MetadataTooLarge
        | ProjectError::IdExhausted => Key::ProjectStorageError,
        ProjectError::InvalidName => Key::ProjectInvalidName,
        ProjectError::DuplicateProjectName => Key::ProjectDuplicateName,
        ProjectError::DuplicateRootName => Key::ProjectDuplicateRootName,
        ProjectError::DuplicateRootPath => Key::ProjectDuplicateRootPath,
        ProjectError::RootLimit => Key::ProjectRootLimit,
        ProjectError::RootOverlapsStorage => Key::ProjectRootOverlapsStorage,
        ProjectError::InvalidRoot => Key::ProjectInvalidRoot,
        ProjectError::InvalidFilePath => Key::ProjectInvalidFilePath,
        ProjectError::FileTooLarge => Key::ProjectFileTooLarge,
        ProjectError::InvalidText => Key::ProjectInvalidText,
        ProjectError::Io(_) => Key::ProjectIoError,
        ProjectError::SaveConflict => Key::EditorSaveConflict,
        ProjectError::SaveUnsupported => Key::EditorReadOnly,
        ProjectError::RecoveryConflict | ProjectError::RecoveryLimit => Key::EditorRecoveryError,
        ProjectError::ImportSourceInvalid
        | ProjectError::ImportTargetInvalid
        | ProjectError::ImportDestinationInvalid => Key::ProjectImportInvalid,
        ProjectError::ImportDestinationChanged => Key::ProjectImportChanged,
        ProjectError::ImportRollbackFailed => Key::ProjectImportRollbackFailed,
        ProjectError::ImportUnsupported => Key::ProjectImportUnsupported,
    }
}
