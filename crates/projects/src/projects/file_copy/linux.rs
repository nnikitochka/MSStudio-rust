//! Используем существующий staged import publisher; читаем только
//! подтверждённый fd источника, никогда повторно не передаём его pathname.
use super::*;
use crate::project_files::safe_open::{open_registered_root, valid_relative_path};
use crate::projects::{
    MAX_DELETE_ALIAS_CANDIDATES,
    file_entry::{
        PhysicalFile,
        platform::{
            FileStamp, FolderStamp, Identity, Revision, Source, SourceStamp, fd_stat, identity,
            named_stat, physical_slot,
        },
    },
    import::platform::{StagedFile, Stamp},
    is_build_cache_name,
};
use rustix::{
    fd::OwnedFd,
    fs::{self, Mode, OFlags},
};
use std::{fs::File, io, path::Path};

struct Slot<'a> {
    file: &'a ProjectFileId,
    root: &'a Path,
    parent: PhysicalFile,
    inode: Option<PhysicalFile>,
}
impl Slot<'_> {
    fn protects(
        &self,
        candidate: &ProjectFileId,
        candidate_root: &Path,
    ) -> Result<bool, ProjectError> {
        if self.root.join(self.file.relative_path())
            == candidate_root.join(candidate.relative_path())
        {
            return Ok(true);
        }
        let (parent, inode) = physical_slot(candidate_root, candidate.relative_path())
            .map_err(|_| ProjectError::CopyDraftUnverifiable)?;
        Ok(self.inode.is_some_and(|expected| inode == Some(expected))
            || (self.file.relative_path().file_name() == candidate.relative_path().file_name()
                && parent == self.parent))
    }
}
fn ensure_no_drafts(
    recovery: &RecoveryRepository,
    project: &Project,
    slots: &[Slot<'_>],
    protected: &[ProjectFileId],
) -> Result<(), ProjectError> {
    let drafts = recovery.draft_locations(project)?;
    for slot in slots {
        for draft in &drafts {
            if (draft.project == project.id() && draft.file == *slot.file)
                || slot.protects(&draft.file, &draft.root)?
            {
                return Err(ProjectError::CopyHasDraft);
            }
        }
        for file in protected {
            let root = project
                .edit_root(file)
                .map_err(|_| ProjectError::CopyDraftUnverifiable)?;
            if slot.protects(file, root)? {
                return Err(ProjectError::CopyHasDraft);
            }
        }
    }
    Ok(())
}
fn source_root<'a>(project: &'a Project, request: &CopyRequest) -> Result<&'a Path, ProjectError> {
    if request.source.root_id() != request.binding.id() {
        return Err(ProjectError::CopyInvalid);
    }
    project.check_catalog_snapshot(&request.expected)?;
    project.check_binding(&request.binding)?;
    let root = project.edit_root(&request.source)?;
    if root
        .join(request.source.relative_path())
        .components()
        .any(|c| is_build_cache_name(c.as_os_str()))
    {
        return Err(ProjectError::CopyInvalid);
    }
    Ok(root)
}
fn source_slot<'a>(request: &'a CopyRequest, root: &'a Path, stamp: &FileStamp) -> Slot<'a> {
    let physical = stamp.physical();
    Slot {
        file: &request.source,
        root,
        parent: physical.parent,
        inode: Some(physical.file),
    }
}
fn open_source<'a>(root: &Path, relative: &'a Path) -> Result<Source<'a>, ProjectError> {
    Source::open(root, relative).map_err(|error| match error {
        ProjectError::DeleteChanged => ProjectError::CopyChanged,
        _ => ProjectError::CopyInvalid,
    })
}

pub(super) fn prepare(
    recovery: &RecoveryRepository,
    project: &Project,
    request: CopyRequest,
) -> Result<PreparedCopy, ProjectError> {
    let root = source_root(project, &request)?;
    project
        .check_root(&request.binding.id())
        .map_err(|error| match error {
            ProjectError::Io(kind) => ProjectError::RootUnavailable(kind),
            _ => error,
        })?;
    let source = open_source(root, request.source.relative_path())?;
    if !source.unchanged() {
        return Err(ProjectError::CopyChanged);
    }
    let stamp = FileStamp {
        stamp: source.stamp,
        file_guard: source.file,
        parent_guard: source.parent,
    };
    ensure_no_drafts(
        recovery,
        project,
        &[source_slot(&request, root, &stamp)],
        &request.protected,
    )?;
    Ok(PreparedCopy { request, stamp })
}

fn absent(dir: &OwnedFd, name: &std::ffi::OsStr) -> Result<(), ProjectError> {
    match named_stat(dir, name) {
        Ok(_) => Err(ProjectError::CopyExists),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ProjectError::CopyUnavailable),
    }
}
fn parent_current(path: &Path, expected: Identity) -> bool {
    open_registered_root(path)
        .ok()
        .and_then(|fd| identity(&fd).ok())
        == Some(expected)
}

struct PastePlan<'a> {
    source: Source<'a>,
    target: OwnedFd,
    destination_identity: Identity,
    target_parent: PathBuf,
    destination: ProjectFileId,
    aliases: Vec<ProjectFileId>,
}

fn check_paste<'a>(
    recovery: &RecoveryRepository,
    project: &Project,
    source_request: &'a CopyRequest,
    expected: &FileStamp,
    request: &PasteRequest,
    target_proof: Option<&FolderStamp>,
) -> Result<PastePlan<'a>, ProjectError> {
    project.check_catalog_snapshot(&request.expected)?;
    project.check_binding(&request.binding)?;
    if request.alias_candidates.len() > MAX_DELETE_ALIAS_CANDIDATES {
        return Err(ProjectError::DeleteAliasLimit);
    }
    let root = source_root(project, source_request)?;
    let source = open_source(root, source_request.source.relative_path())
        .map_err(|_| ProjectError::CopyChanged)?;
    if source.stamp != expected.stamp || !expected.current() || !source.unchanged() {
        return Err(ProjectError::CopyChanged);
    }
    project
        .check_root(&request.binding.id())
        .map_err(|error| match error {
            ProjectError::Io(kind) => ProjectError::RootUnavailable(kind),
            _ => error,
        })?;
    let target_root = project.root(&request.binding.id())?.path();
    let folder = request.folder.as_deref().unwrap_or_else(|| Path::new(""));
    if request
        .folder
        .as_ref()
        .is_some_and(|p| !valid_relative_path(p))
        || target_root
            .join(folder)
            .components()
            .any(|c| is_build_cache_name(c.as_os_str()))
    {
        return Err(ProjectError::CopyInvalid);
    }
    let target_parent = target_root.join(folder);
    let target =
        open_registered_root(&target_parent).map_err(|_| ProjectError::ImportTargetInvalid)?;
    let destination_identity = identity(&target).map_err(|_| ProjectError::CopyUnavailable)?;
    if target_proof.is_some_and(|proof| {
        proof.identity != destination_identity || !proof.current(&target_parent)
    }) {
        return Err(ProjectError::ImportTargetInvalid);
    }
    let destination = ProjectFileId::new(request.binding.id(), folder.join(source.name));
    absent(&target, source.name)?;
    let source_slot = source_slot(source_request, root, expected);
    let target_slot = Slot {
        file: &destination,
        root: target_root,
        parent: destination_identity.physical(),
        inode: None,
    };
    ensure_no_drafts(
        recovery,
        project,
        &[source_slot, target_slot],
        &request.protected,
    )?;
    // Cached destination may be an absent name in a nested root or bind alias.
    let mut aliases = project.file_aliases(&destination)?;
    for candidate in &request.alias_candidates {
        if candidate.relative_path().file_name() == destination.relative_path().file_name()
            && !aliases.contains(candidate)
            && project
                .edit_root(candidate)
                .and_then(|r| physical_slot(r, candidate.relative_path()))
                .is_ok_and(|(parent, inode)| {
                    parent == destination_identity.physical() && inode.is_none()
                })
        {
            aliases.push(candidate.clone());
        }
    }
    Ok(PastePlan {
        source,
        target,
        destination_identity,
        target_parent,
        destination,
        aliases,
    })
}

pub(super) fn preflight(
    recovery: &RecoveryRepository,
    project: &Project,
    source_request: &CopyRequest,
    expected: &FileStamp,
    request: &PasteRequest,
    target_proof: Option<&FolderStamp>,
) -> Result<FolderStamp, ProjectError> {
    let plan = check_paste(
        recovery,
        project,
        source_request,
        expected,
        request,
        target_proof,
    )?;
    FolderStamp::from_open(plan.target)
}

pub(super) fn paste(
    recovery: &RecoveryRepository,
    project: &Project,
    source_request: &CopyRequest,
    expected: &FileStamp,
    request: &PasteRequest,
    target_proof: Option<&FolderStamp>,
) -> Result<(CopiedFile, FileStamp), ProjectError> {
    let PastePlan {
        source,
        target,
        destination_identity,
        target_parent,
        destination,
        aliases,
    } = check_paste(
        recovery,
        project,
        source_request,
        expected,
        request,
        target_proof,
    )?;
    // Read a descriptor obtained from the pinned parent; verify the exact
    // confirmed revision *before* reading and again after staging.
    let fd = fs::openat(
        &source.parent,
        source.name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| ProjectError::CopyInvalid)?;
    if fd_stat(&fd).ok().map(|s| Revision::of(&s)) != Some(expected.stamp.file)
        || !source.unchanged()
    {
        return Err(ProjectError::CopyChanged);
    }
    let stat = fs::fstat(&fd).map_err(io::Error::from)?;
    let mut input = File::from(fd);
    let mut staged = StagedFile::copy(&target, &mut input, &stat).map_err(|error| {
        if error == ProjectError::ImportSourceInvalid {
            ProjectError::CopyChanged
        } else {
            error
        }
    })?;
    if fd_stat(&input).ok().map(|s| Revision::of(&s)) != Some(expected.stamp.file)
        || !source.unchanged()
    {
        return Err(ProjectError::CopyChanged);
    }
    if !parent_current(&target_parent, destination_identity) {
        return Err(ProjectError::ImportTargetInvalid);
    }
    absent(&target, source.name)?;
    let published = staged
        .install_pinned(source.name, None, Stamp::of(&stat).permissions())
        .map_err(|error| {
            if error == ProjectError::ImportDestinationChanged {
                ProjectError::CopyExists
            } else {
                error
            }
        })?;
    if !parent_current(&target_parent, destination_identity) || fs::fsync(&target).is_err() {
        return Err(ProjectError::ImportRollbackFailed);
    }
    let copied_revision =
        Revision::of(&fd_stat(&published).map_err(|_| ProjectError::ImportRollbackFailed)?);
    if !staged.published_current(source.name, &published)
        || named_stat(&target, source.name)
            .ok()
            .map(|s| Revision::of(&s))
            != Some(copied_revision)
        || !parent_current(&target_parent, destination_identity)
    {
        return Err(ProjectError::ImportRollbackFailed);
    }
    drop(staged);
    let stamp = FileStamp {
        stamp: SourceStamp {
            parent: destination_identity,
            file: copied_revision,
        },
        parent_guard: target,
        file_guard: published,
    };
    Ok((
        CopiedFile {
            destination,
            aliases,
        },
        stamp,
    ))
}
