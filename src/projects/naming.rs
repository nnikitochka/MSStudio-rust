//! Создание одной записи и переименование в том же каталоге.
use std::path::{Path, PathBuf};

use super::{
    FileMovement, MoveFailure, MoveRequest, MovedFile, Project, ProjectError, ProjectFileId,
    ProjectRepository, RecoveryRepository, RootBinding, UndoReceipt,
};
use crate::project_files::safe_open::valid_relative_path;

#[cfg(target_os = "linux")]
#[path = "naming/linux.rs"]
pub(super) mod platform;
#[cfg(windows)]
#[path = "naming/windows.rs"]
pub(super) mod platform;
#[cfg(not(any(target_os = "linux", windows)))]
#[derive(Debug, Eq, PartialEq)]
struct NameProof;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EntryKind {
    File,
    Directory,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NameIntent {
    Create {
        parent: PathBuf,
        kind: EntryKind,
    },
    Rename {
        source: ProjectFileId,
        kind: EntryKind,
    },
}

impl NameIntent {
    pub fn parent(&self) -> &Path {
        match self {
            Self::Create { parent, .. } => parent,
            Self::Rename { source, .. } => source.relative_path().parent().unwrap_or(Path::new("")),
        }
    }
    pub fn kind(&self) -> EntryKind {
        match self {
            Self::Create { kind, .. } | Self::Rename { kind, .. } => *kind,
        }
    }
    pub fn source(&self) -> Option<&ProjectFileId> {
        match self {
            Self::Rename { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NameRequest {
    pub expected: Project,
    pub binding: RootBinding,
    pub intent: NameIntent,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NameInput {
    pub name: String,
    pub protected: Vec<ProjectFileId>,
    /// Снимок возможных физических алиасов двух имён, включая префиксы папок.
    pub alias_candidates: Vec<ProjectFileId>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct PreparedName {
    request: NameRequest,
    #[cfg(any(target_os = "linux", windows))]
    proof: platform::NameProof,
    #[cfg(not(any(target_os = "linux", windows)))]
    proof: NameProof,
}
impl PreparedName {
    pub fn request(&self) -> &NameRequest {
        &self.request
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrefixChange {
    pub source: Option<ProjectFileId>,
    pub destination: ProjectFileId,
}

#[derive(Debug)]
pub enum NameChange {
    RenamedFile(MovedFile),
    Prefixes(Vec<PrefixChange>),
}

#[derive(Debug)]
pub struct NamedEntry {
    pub destination: ProjectFileId,
    pub change: NameChange,
    pub receipt: Option<UndoReceipt>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NameFailure {
    Refused(ProjectError),
    Uncertain,
}
impl From<ProjectError> for NameFailure {
    fn from(error: ProjectError) -> Self {
        Self::Refused(error)
    }
}
impl From<MoveFailure> for NameFailure {
    fn from(error: MoveFailure) -> Self {
        match error {
            MoveFailure::Refused(error) => Self::Refused(error),
            MoveFailure::Uncertain => Self::Uncertain,
        }
    }
}

/// Один точный UTF-8 компонент. Не обрезаем и не подставляем расширение.
pub fn valid_entry_name(name: &str) -> bool {
    #[cfg(windows)]
    if !crate::project_files::safe_open::windows::valid_name(std::ffi::OsStr::new(name)) {
        return false;
    }
    !name.trim().is_empty()
        && name.len() <= 255
        && !matches!(name, "." | "..")
        && !name.eq_ignore_ascii_case(super::BUILD_CACHE_DIR)
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
        && valid_relative_path(Path::new(name))
}

pub struct NameEditing<'a> {
    projects: &'a ProjectRepository,
    recovery: &'a RecoveryRepository,
}
impl<'a> NameEditing<'a> {
    pub fn new(projects: &'a ProjectRepository, recovery: &'a RecoveryRepository) -> Self {
        Self { projects, recovery }
    }

    pub fn prepare(&self, request: NameRequest) -> Result<PreparedName, ProjectError> {
        #[cfg(any(target_os = "linux", windows))]
        {
            self.projects
                .with_project(&request.expected.id(), |project| {
                    let root = validate(project, &request)?;
                    let proof = platform::NameProof::prepare(root, &request.intent)?;
                    Ok(PreparedName { request, proof })
                })
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (&self.projects, &self.recovery, request);
            Err(ProjectError::NameUnavailable)
        }
    }

    pub fn commit(
        &self,
        prepared: &PreparedName,
        input: NameInput,
    ) -> Result<NamedEntry, NameFailure> {
        #[cfg(any(target_os = "linux", windows))]
        {
            let request = &prepared.request;
            if !valid_entry_name(&input.name) {
                return Err(ProjectError::NameInvalid.into());
            }
            if input.alias_candidates.len() > super::MAX_DELETE_ALIAS_CANDIDATES {
                return Err(ProjectError::DeleteAliasLimit.into());
            }
            let dest = ProjectFileId::new(
                request.binding.id(),
                request.intent.parent().join(&input.name),
            );
            if request.intent.source() == Some(&dest) {
                return Err(ProjectError::NameInvalid.into());
            }
            if let Some(source) = request.intent.source()
                && request.intent.kind() == EntryKind::File
            {
                // Проверяем тот самый inode, закреплённый до формы имени.
                // Movement повторит CAS, журнал, обе записи и pin перед rename.
                let move_request = MoveRequest {
                    expected: request.expected.clone(),
                    binding: request.binding.clone(),
                    source: source.clone(),
                    destination: dest.clone(),
                    protected: input.protected,
                    alias_candidates: input.alias_candidates,
                };
                let movement = FileMovement::new(self.projects, self.recovery);
                let candidate = movement.prepare(move_request)?;
                if !prepared
                    .proof
                    .source
                    .as_ref()
                    .is_some_and(|stamp| candidate.same_source(stamp))
                {
                    return Err(ProjectError::NameChanged.into());
                }
                let (aliases, receipt) = movement.commit_recorded(candidate)?;
                return Ok(NamedEntry {
                    destination: dest,
                    change: NameChange::RenamedFile(aliases),
                    receipt: Some(receipt),
                });
            }
            self.projects
                .with_catalog_project_exclusive(&request.expected.id(), |project, all| {
                    let root = validate(project, request)?;
                    prepared.proof.check(root, &request.intent)?;
                    let guard = platform::NameGuard::new(
                        root,
                        &prepared.proof,
                        &request.intent,
                        dest.relative_path(),
                    );
                    guard.protect_roots(all)?;
                    guard.protect_storages(
                        [self.projects.storage_path(), self.recovery.storage_path()],
                        &root.join(request.intent.parent()),
                    )?;
                    let drafts = self.recovery.draft_locations(project)?;
                    for draft in drafts {
                        if guard.affects(&draft.root.join(draft.file.relative_path()), false)? {
                            return Err(ProjectError::NameHasDraft.into());
                        }
                    }
                    for file in &input.protected {
                        if guard
                            .affects(&project.edit_root(file)?.join(file.relative_path()), false)?
                        {
                            return Err(ProjectError::NameHasDraft.into());
                        }
                    }
                    let aliases =
                        guard.aliases(project, request, &dest, &input.alias_candidates)?;
                    let stamp = platform::execute(
                        root,
                        &prepared.proof,
                        &request.intent,
                        dest.relative_path(),
                    )?;
                    let receipt = stamp.map(|stamp| {
                        UndoReceipt::created(
                            request.expected.clone(),
                            request.binding.clone(),
                            dest.clone(),
                            stamp,
                            aliases
                                .iter()
                                .map(|alias| alias.destination.clone())
                                .collect(),
                        )
                    });
                    Ok(NamedEntry {
                        destination: dest,
                        change: NameChange::Prefixes(aliases),
                        receipt,
                    })
                })
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (prepared, input);
            Err(ProjectError::NameUnavailable.into())
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
fn validate<'a>(project: &'a Project, request: &NameRequest) -> Result<&'a Path, ProjectError> {
    project.check_catalog_snapshot(&request.expected)?;
    project.check_binding(&request.binding)?;
    project
        .check_root(&request.binding.id())
        .map_err(|error| match error {
            ProjectError::Io(kind) => ProjectError::RootUnavailable(kind),
            other => other,
        })?;
    let root = project.root(&request.binding.id())?.path();
    let parent = request.intent.parent();
    if (!parent.as_os_str().is_empty() && !valid_relative_path(parent))
        || root
            .join(parent)
            .components()
            .any(|c| super::file_entry::cache_component(c.as_os_str()))
        || request.intent.source().is_some_and(|source| {
            source.root_id() != request.binding.id()
                || !valid_relative_path(source.relative_path())
                || source
                    .relative_path()
                    .components()
                    .any(|c| super::file_entry::cache_component(c.as_os_str()))
        })
    {
        return Err(ProjectError::NameInvalid);
    }
    Ok(root)
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
