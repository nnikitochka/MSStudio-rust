//! Сценарий удаления: типизированное намерение, проверка фактической
//! привязки/черновика и передача одной подтверждённой версии файла в корзину.
use std::path::{Path, PathBuf};

use super::{
    EntryKind, Project, ProjectError, ProjectFileId, ProjectId, ProjectRepository,
    RecoveryRepository, RootBinding, TrashRepository, file_entry::FileStamp,
};

pub const MAX_DELETE_ALIAS_CANDIDATES: usize = 4096;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeleteRequest {
    pub expected: Project,
    pub binding: RootBinding,
    pub source: ProjectFileId,
    pub protected: Vec<ProjectFileId>,
    pub alias_candidates: Vec<ProjectFileId>,
}

impl DeleteRequest {
    pub fn project(&self) -> ProjectId {
        self.expected.id()
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct PreparedDelete {
    request: DeleteRequest,
    absolute: PathBuf,
    stamp: FileStamp,
    kind: EntryKind,
    aliases: Vec<ProjectFileId>,
}

impl PreparedDelete {
    pub fn request(&self) -> &DeleteRequest {
        &self.request
    }
    pub fn aliases(&self) -> &[ProjectFileId] {
        &self.aliases
    }
    pub fn path(&self) -> &Path {
        &self.absolute
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn into_stamp(self) -> FileStamp {
        self.stamp
    }
}

/// Ошибка после попытки переноса отличается от обычного отказа: запись могла
/// остаться в корзине при невозможности безопасного обратного перемещения.
#[derive(Debug, Eq, PartialEq)]
pub enum DeleteFailure {
    Refused(ProjectError),
    Uncertain { trash_path: PathBuf },
    Unknown,
}

impl From<ProjectError> for DeleteFailure {
    fn from(error: ProjectError) -> Self {
        Self::Refused(error)
    }
}

#[cfg(windows)]
impl From<std::io::Error> for DeleteFailure {
    fn from(error: std::io::Error) -> Self {
        Self::Refused(error.into())
    }
}

pub struct FileDeletion<'a> {
    projects: &'a ProjectRepository,
    recovery: &'a RecoveryRepository,
    trash: &'a TrashRepository,
}

impl<'a> FileDeletion<'a> {
    pub fn new(
        projects: &'a ProjectRepository,
        recovery: &'a RecoveryRepository,
        trash: &'a TrashRepository,
    ) -> Self {
        Self {
            projects,
            recovery,
            trash,
        }
    }

    pub fn prepare(&self, request: DeleteRequest) -> Result<PreparedDelete, ProjectError> {
        self.projects
            .with_catalog_project_exclusive(&request.project(), |project, all| {
                self.prepare_locked(project, all, request, EntryKind::File)
            })
    }

    pub(super) fn prepare_locked(
        &self,
        project: &Project,
        all: &[Project],
        request: DeleteRequest,
        kind: EntryKind,
    ) -> Result<PreparedDelete, ProjectError> {
        let root = self.validate(project, &request)?;
        self.check_root(project, &request)?;
        let stamp = self
            .trash
            .prepare_kind(root, request.source.relative_path(), project, kind)?;
        self.protect_namespace(project, all, &request, stamp.physical(), kind)?;
        let aliases = self.aliases(project, &request, stamp.physical(), kind)?;
        let absolute = root.join(request.source.relative_path());
        Ok(PreparedDelete {
            request,
            absolute,
            stamp,
            kind,
            aliases,
        })
    }

    pub fn commit(&self, prepared: PreparedDelete) -> Result<Vec<ProjectFileId>, DeleteFailure> {
        self.commit_recorded(prepared).map(|(files, _)| files)
    }

    pub fn commit_recorded(
        &self,
        prepared: PreparedDelete,
    ) -> Result<(Vec<ProjectFileId>, Option<super::UndoReceipt>), DeleteFailure> {
        let (aliases, receipt) =
            self.commit_stamped_kind(&prepared.request, &prepared.stamp, prepared.kind)?;
        #[cfg(any(target_os = "linux", windows))]
        let receipt = receipt
            .map(|trash| super::UndoReceipt::deleted(prepared.request, trash, aliases.clone()));
        #[cfg(not(any(target_os = "linux", windows)))]
        let receipt = {
            let _ = receipt;
            None
        };
        Ok((aliases, receipt))
    }

    fn commit_stamped_kind(
        &self,
        request: &DeleteRequest,
        stamp: &FileStamp,
        kind: EntryKind,
    ) -> Result<(Vec<ProjectFileId>, Option<super::trash::TrashReceipt>), DeleteFailure> {
        self.projects
            .with_catalog_project_exclusive(&request.project(), |project, all| {
                self.commit_locked(project, all, request, stamp, kind)
            })
    }

    pub(super) fn commit_locked(
        &self,
        project: &Project,
        all: &[Project],
        request: &DeleteRequest,
        stamp: &FileStamp,
        kind: EntryKind,
    ) -> Result<(Vec<ProjectFileId>, Option<super::trash::TrashReceipt>), DeleteFailure> {
        let root = self.validate(project, request)?;
        self.check_root(project, request)?;
        self.protect_namespace(project, all, request, stamp.physical(), kind)?;
        let aliases = self.aliases(project, request, stamp.physical(), kind)?;
        let receipt =
            self.trash
                .move_kind(root, request.source.relative_path(), stamp, project, kind)?;
        Ok((aliases, receipt))
    }

    fn check_root(&self, project: &Project, request: &DeleteRequest) -> Result<(), ProjectError> {
        project
            .check_root(&request.binding.id())
            .map_err(|error| match error {
                ProjectError::Io(kind) => ProjectError::RootUnavailable(kind),
                _ => error,
            })
    }

    fn protect_namespace(
        &self,
        project: &Project,
        all: &[Project],
        request: &DeleteRequest,
        target: super::file_entry::PhysicalEntry,
        kind: EntryKind,
    ) -> Result<(), ProjectError> {
        if kind == EntryKind::File {
            return self.ensure_no_drafts(project, request, target.file);
        }
        #[cfg(any(target_os = "linux", windows))]
        {
            let path = project
                .edit_root(&request.source)?
                .join(request.source.relative_path());
            let parent = path.parent().ok_or(ProjectError::DeleteInvalidFile)?;
            let guard = super::naming::platform::NameGuard::directory(
                &path,
                &path,
                target.parent,
                target.parent,
                target.file,
            );
            guard.protect_roots(all)?;
            guard.protect_storages(
                [self.projects.storage_path(), self.recovery.storage_path()],
                parent,
            )?;
            if guard.affects(self.trash.storage_path(), true)? {
                return Err(ProjectError::DeleteTrashUnavailable);
            }
            for draft in self.recovery.draft_locations(project)? {
                if guard
                    .affects(&draft.root.join(draft.file.relative_path()), false)
                    .map_err(|_| ProjectError::DeleteDraftUnverifiable)?
                {
                    return Err(ProjectError::DeleteHasDraft);
                }
            }
            for file in &request.protected {
                let root = project
                    .edit_root(file)
                    .map_err(|_| ProjectError::DeleteDraftUnverifiable)?;
                if guard
                    .affects(&root.join(file.relative_path()), false)
                    .map_err(|_| ProjectError::DeleteDraftUnverifiable)?
                {
                    return Err(ProjectError::DeleteHasDraft);
                }
            }
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = all;
            Err(ProjectError::DeleteUnsupported)
        }
    }

    fn validate<'p>(
        &self,
        project: &'p Project,
        request: &DeleteRequest,
    ) -> Result<&'p Path, ProjectError> {
        if request.alias_candidates.len() > MAX_DELETE_ALIAS_CANDIDATES {
            return Err(ProjectError::DeleteAliasLimit);
        }
        if request.binding.id() != request.source.root_id() {
            return Err(ProjectError::DeleteInvalidFile);
        }
        project.check_catalog_snapshot(&request.expected)?;
        project.check_binding(&request.binding)?;
        let root = project.edit_root(&request.source)?;
        if root
            .join(request.source.relative_path())
            .components()
            .any(|c| super::is_build_cache_name(c.as_os_str()))
        {
            return Err(ProjectError::DeleteInvalidFile);
        }
        Ok(root)
    }

    fn ensure_no_drafts(
        &self,
        project: &Project,
        request: &DeleteRequest,
        target: super::file_entry::PhysicalFile,
    ) -> Result<(), ProjectError> {
        let source_path = project
            .edit_root(&request.source)?
            .join(request.source.relative_path());
        let drafts = self.recovery.draft_locations(project)?;
        if drafts.iter().any(|draft| {
            draft.root.join(draft.file.relative_path()) == source_path
                || (draft.project == project.id() && draft.file == request.source)
        }) {
            return Err(ProjectError::DeleteHasDraft);
        }
        // Физическая защита alias остаётся в сценарии мутации, а не
        // в репозитории журнала. Недоступный черновик — отказ.
        for draft in drafts {
            match super::file_entry::physical_entry(&draft.root, draft.file.relative_path()) {
                Ok(entry) if entry.file != target => {}
                Ok(_) => return Err(ProjectError::DeleteHasDraft),
                Err(_) => return Err(ProjectError::DeleteDraftUnverifiable),
            }
        }
        for source in &request.protected {
            let physical = project
                .edit_root(source)
                .and_then(|root| super::file_entry::physical_entry(root, source.relative_path()));
            match physical {
                Ok(entry) if entry.file != target => {}
                Ok(_) => return Err(ProjectError::DeleteHasDraft),
                Err(_) => return Err(ProjectError::DeleteDraftUnverifiable),
            }
        }
        Ok(())
    }

    fn aliases(
        &self,
        project: &Project,
        request: &DeleteRequest,
        target: super::file_entry::PhysicalEntry,
        kind: EntryKind,
    ) -> Result<Vec<ProjectFileId>, ProjectError> {
        let mut aliases = project.file_aliases(&request.source)?;
        #[cfg(any(target_os = "linux", windows))]
        if kind == EntryKind::Directory {
            let name = request
                .source
                .relative_path()
                .file_name()
                .ok_or(ProjectError::DeleteInvalidFile)?;
            for candidate in &request.alias_candidates {
                if !candidate
                    .relative_path()
                    .file_name()
                    .is_some_and(|candidate| super::file_entry::same_name(candidate, name))
                {
                    continue;
                }
                let root = project.edit_root(candidate)?;
                let parent = candidate
                    .relative_path()
                    .parent()
                    .ok_or(ProjectError::DeleteInvalidFile)?;
                let identity =
                    match super::file_entry::platform::directory_identity(&root.join(parent)) {
                        Ok(id) => id.physical(),
                        Err(ProjectError::Io(std::io::ErrorKind::NotFound)) => continue,
                        Err(_) => return Err(ProjectError::DeleteDraftUnverifiable),
                    };
                if identity != target.parent {
                    continue;
                }
                let alias = ProjectFileId::new(candidate.root_id(), parent.join(name));
                if super::file_entry::platform::physical_slot_kind(
                    root,
                    alias.relative_path(),
                    kind,
                )
                .ok()
                    != Some((identity, Some(target.file)))
                {
                    return Err(ProjectError::DeleteChanged);
                }
                if !aliases.contains(&alias) {
                    aliases.push(alias);
                }
            }
            return Ok(aliases);
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        let _ = kind;
        for candidate in &request.alias_candidates {
            if !candidate
                .relative_path()
                .file_name()
                .zip(request.source.relative_path().file_name())
                .is_some_and(|(a, b)| super::file_entry::same_name(a, b))
                || aliases.contains(candidate)
            {
                continue;
            }
            // Bind-mounted file at a different parent remains a live entry
            // after moving the original name. Only directory aliases share
            // both the original parent and the file identity.
            if project
                .edit_root(candidate)
                .and_then(|root| super::file_entry::physical_entry(root, candidate.relative_path()))
                .is_ok_and(|entry| entry == target)
            {
                aliases.push(candidate.clone());
            }
        }
        Ok(aliases)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
