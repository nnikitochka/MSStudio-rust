//! Сценарий перемещения одной записи внутри сборки. Каталог и recovery
//! координируются отдельно от платформенной операции переименования.
use std::path::{Path, PathBuf};

#[cfg(any(target_os = "linux", windows))]
use super::{
    MAX_DELETE_ALIAS_CANDIDATES,
    file_entry::{PhysicalFile, same_name},
};
use super::{
    Project, ProjectError, ProjectFileId, ProjectId, ProjectRepository, RecoveryRepository,
    RootBinding,
};

#[cfg(target_os = "linux")]
#[path = "movement/linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "movement/windows.rs"]
mod platform;
#[cfg(any(target_os = "linux", windows))]
pub(super) use platform::MoveStamp;
#[cfg(not(any(target_os = "linux", windows)))]
#[derive(Debug, Eq, PartialEq)]
struct MoveStamp;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MoveRequest {
    pub expected: Project,
    pub binding: RootBinding,
    pub source: ProjectFileId,
    pub destination: ProjectFileId,
    pub protected: Vec<ProjectFileId>,
    pub alias_candidates: Vec<ProjectFileId>,
}
impl MoveRequest {
    pub fn project(&self) -> ProjectId {
        self.expected.id()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MovedFile {
    pub source_aliases: Vec<ProjectFileId>,
    pub destination_aliases: Vec<ProjectFileId>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct PreparedMove {
    request: MoveRequest,
    source: PathBuf,
    destination: PathBuf,
    stamp: MoveStamp,
    aliases: MovedFile,
}
impl PreparedMove {
    pub fn request(&self) -> &MoveRequest {
        &self.request
    }
    pub fn source(&self) -> &Path {
        &self.source
    }
    pub fn destination(&self) -> &Path {
        &self.destination
    }
    pub fn aliases(&self) -> &MovedFile {
        &self.aliases
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn same_source(&self, stamp: &super::file_entry::platform::FileStamp) -> bool {
        &self.stamp.source == stamp
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum MoveFailure {
    Refused(ProjectError),
    // После syscall нельзя всегда доказать, в каком имени сохранились байты.
    Uncertain,
}
impl From<ProjectError> for MoveFailure {
    fn from(error: ProjectError) -> Self {
        Self::Refused(error)
    }
}

/// Физическая защита обеих записей, даже если назначения пока нет.
/// Идентичность родителя + исходные байты basename переживают bind aliases.
#[cfg(any(target_os = "linux", windows))]
struct MoveGuard<'a> {
    pub source_path: &'a Path,
    pub destination_path: &'a Path,
    pub source_parent: PhysicalFile,
    pub destination_parent: PhysicalFile,
    pub source_file: PhysicalFile,
}

#[cfg(any(target_os = "linux", windows))]
impl MoveGuard<'_> {
    fn protects(&self, root: &Path, relative: &Path) -> Result<bool, ProjectError> {
        let path = root.join(relative);
        if path == self.source_path || path == self.destination_path {
            return Ok(true);
        }
        let (parent, file) = super::file_entry::platform::physical_slot(root, relative)
            .map_err(|_| ProjectError::MoveDraftUnverifiable)?;
        Ok(file == Some(self.source_file)
            || (relative
                .file_name()
                .zip(self.source_path.file_name())
                .is_some_and(|(a, b)| same_name(a, b))
                && parent == self.source_parent)
            || (relative
                .file_name()
                .zip(self.destination_path.file_name())
                .is_some_and(|(a, b)| same_name(a, b))
                && parent == self.destination_parent))
    }

    fn aliases(&self, project: &Project, request: &MoveRequest) -> Result<MovedFile, ProjectError> {
        let mut result = MovedFile {
            source_aliases: project.file_aliases(&request.source)?,
            destination_aliases: project.file_aliases(&request.destination)?,
        };
        for candidate in &request.alias_candidates {
            let name = candidate.relative_path().file_name();
            if name != request.source.relative_path().file_name()
                && name != request.destination.relative_path().file_name()
            {
                continue;
            }
            if let Ok((parent, file)) = project.edit_root(candidate).and_then(|root| {
                super::file_entry::platform::physical_slot(root, candidate.relative_path())
            }) {
                let aliases = if name == request.source.relative_path().file_name()
                    && parent == self.source_parent
                    && file == Some(self.source_file)
                {
                    &mut result.source_aliases
                } else if name == request.destination.relative_path().file_name()
                    && parent == self.destination_parent
                    && file.is_none()
                {
                    &mut result.destination_aliases
                } else {
                    continue;
                };
                if !aliases.contains(candidate) {
                    aliases.push(candidate.clone());
                }
            }
        }
        Ok(result)
    }
}

pub struct FileMovement<'a> {
    projects: &'a ProjectRepository,
    recovery: &'a RecoveryRepository,
}
impl<'a> FileMovement<'a> {
    pub fn new(projects: &'a ProjectRepository, recovery: &'a RecoveryRepository) -> Self {
        Self { projects, recovery }
    }

    pub fn prepare(&self, request: MoveRequest) -> Result<PreparedMove, ProjectError> {
        #[cfg(any(target_os = "linux", windows))]
        {
            self.projects.with_project(&request.project(), |project| {
                let root = self.validate(project, &request)?;
                let stamp = platform::prepare(
                    root,
                    request.source.relative_path(),
                    request.destination.relative_path(),
                )?;
                let source = root.join(request.source.relative_path());
                let destination = root.join(request.destination.relative_path());
                let guard = stamp.guard(&source, &destination);
                self.ensure_no_drafts(project, &request, &guard)?;
                let aliases = guard.aliases(project, &request)?;
                Ok(PreparedMove {
                    request,
                    source,
                    destination,
                    stamp,
                    aliases,
                })
            })
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (&self.projects, &self.recovery, request);
            Err(ProjectError::MoveUnavailable)
        }
    }

    pub fn commit(&self, prepared: PreparedMove) -> Result<MovedFile, MoveFailure> {
        self.commit_recorded(prepared).map(|(files, _)| files)
    }

    pub fn commit_recorded(
        &self,
        prepared: PreparedMove,
    ) -> Result<(MovedFile, super::UndoReceipt), MoveFailure> {
        #[cfg(any(target_os = "linux", windows))]
        {
            let before = prepared.stamp.source.stamp;
            let (aliases, reverse) = self.commit_stamped(&prepared.request, &prepared.stamp)?;
            let affected = aliases
                .source_aliases
                .iter()
                .chain(&aliases.destination_aliases)
                .cloned()
                .collect();
            let receipt = super::UndoReceipt::moved(prepared.request, before, reverse, affected);
            Ok((aliases, receipt))
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = prepared;
            Err(ProjectError::MoveUnavailable.into())
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn commit_stamped(
        &self,
        request: &MoveRequest,
        stamp: &MoveStamp,
    ) -> Result<(MovedFile, MoveStamp), MoveFailure> {
        self.projects
            .with_catalog_project_exclusive(&request.project(), |project, all| {
                let root = self.validate(project, request)?;
                let source = root.join(request.source.relative_path());
                let destination = root.join(request.destination.relative_path());
                let guard = stamp.guard(&source, &destination);
                if source.file_name() != destination.file_name() {
                    super::naming::platform::protect_rename_roots(
                        all,
                        &source,
                        &destination,
                        guard.source_parent,
                        [self.projects.storage_path(), self.recovery.storage_path()],
                    )?;
                }
                self.ensure_no_drafts(project, request, &guard)?;
                let aliases = guard.aliases(project, request)?;
                let reverse = platform::execute(
                    root,
                    request.source.relative_path(),
                    request.destination.relative_path(),
                    stamp,
                )?;
                Ok((aliases, reverse))
            })
    }

    #[cfg(any(target_os = "linux", windows))]
    fn validate<'p>(
        &self,
        project: &'p Project,
        request: &MoveRequest,
    ) -> Result<&'p Path, ProjectError> {
        if request.alias_candidates.len() > MAX_DELETE_ALIAS_CANDIDATES {
            return Err(ProjectError::DeleteAliasLimit);
        }
        if request.source.root_id() != request.destination.root_id()
            || request.source.root_id() != request.binding.id()
            || request.source == request.destination
            || (request.source.relative_path().file_name()
                != request.destination.relative_path().file_name()
                && request.source.relative_path().parent()
                    != request.destination.relative_path().parent())
        {
            return Err(ProjectError::MoveInvalid);
        }
        project.check_catalog_snapshot(&request.expected)?;
        project.check_binding(&request.binding)?;
        let root = project.edit_root(&request.source)?;
        project.edit_root(&request.destination)?;
        if [&request.source, &request.destination]
            .into_iter()
            .any(|file| {
                root.join(file.relative_path())
                    .components()
                    .any(|c| super::file_entry::cache_component(c.as_os_str()))
            })
        {
            return Err(ProjectError::MoveInvalid);
        }
        project
            .check_root(&request.binding.id())
            .map_err(|error| match error {
                ProjectError::Io(kind) => ProjectError::RootUnavailable(kind),
                _ => error,
            })?;
        Ok(root)
    }

    #[cfg(any(target_os = "linux", windows))]
    fn ensure_no_drafts(
        &self,
        project: &Project,
        request: &MoveRequest,
        guard: &MoveGuard<'_>,
    ) -> Result<(), ProjectError> {
        let drafts = self.recovery.draft_locations(project)?;
        if drafts.iter().any(|draft| {
            draft.project == project.id()
                && (draft.file == request.source || draft.file == request.destination)
                || draft.root.join(draft.file.relative_path()) == guard.source_path
                || draft.root.join(draft.file.relative_path()) == guard.destination_path
        }) {
            return Err(ProjectError::MoveHasDraft);
        }
        for draft in drafts {
            if guard.protects(&draft.root, draft.file.relative_path())? {
                return Err(ProjectError::MoveHasDraft);
            }
        }
        for file in &request.protected {
            let root = project
                .edit_root(file)
                .map_err(|_| ProjectError::MoveDraftUnverifiable)?;
            if guard.protects(root, file.relative_path())? {
                return Err(ProjectError::MoveHasDraft);
            }
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
