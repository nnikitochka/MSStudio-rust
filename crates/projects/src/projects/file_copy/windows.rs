//! Windows: share the staged importer for internal copy.
use super::*;
use crate::project_files::safe_open::{
    valid_relative_path,
    windows::{FileOptions, PinnedDir},
};
use crate::projects::{
    MAX_DELETE_ALIAS_CANDIDATES,
    file_entry::{
        PhysicalFile,
        platform::{
            FileStamp, FolderStamp, Identity, Source, SourceStamp, identity, metadata_handle,
            named, physical_slot, revision,
        },
        same_name,
    },
    import::platform::StagedFile,
    is_build_cache_name,
};
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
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
            || (self
                .file
                .relative_path()
                .file_name()
                .zip(candidate.relative_path().file_name())
                .is_some_and(|(a, b)| same_name(a, b))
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
    let stamp = source.pin()?;
    ensure_no_drafts(
        recovery,
        project,
        &[source_slot(&request, root, &stamp)],
        &request.protected,
    )?;
    Ok(PreparedCopy { request, stamp })
}

fn absent(dir: &PinnedDir, name: &std::ffi::OsStr) -> Result<(), ProjectError> {
    match named(dir, name) {
        Ok(None) => Ok(()),
        Ok(Some(_)) => Err(ProjectError::CopyExists),
        Err(_) => Err(ProjectError::CopyUnavailable),
    }
}
struct PastePlan<'a> {
    source: Source<'a>,
    target: PinnedDir,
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
    let target = PinnedDir::open(&target_parent).map_err(|_| ProjectError::ImportTargetInvalid)?;
    let destination_identity =
        identity(target.handle()).map_err(|_| ProjectError::CopyUnavailable)?;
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
        if candidate
            .relative_path()
            .file_name()
            .zip(destination.relative_path().file_name())
            .is_some_and(|(a, b)| same_name(a, b))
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
    FolderStamp::from_open(&plan.target)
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
    if target_proof.is_some_and(|proof| !proof.current(&target_parent)) {
        return Err(ProjectError::ImportTargetInvalid);
    }
    let mut input = source
        .parent
        .open_file(
            source.name,
            FileOptions::new().read(true).share_mode(FILE_SHARE_READ),
        )
        .map_err(|_| ProjectError::CopyInvalid)?;
    if revision(&input)? != expected.stamp.file || !source.unchanged() {
        return Err(ProjectError::CopyChanged);
    }
    let mut staged =
        StagedFile::copy(&target, &mut input, &expected.stamp.file).map_err(|error| {
            if error == ProjectError::ImportSourceInvalid {
                ProjectError::CopyChanged
            } else {
                error
            }
        })?;
    if revision(&input)? != expected.stamp.file || !source.unchanged() {
        return Err(ProjectError::CopyChanged);
    }
    absent(&target, source.name)?;
    staged.install(source.name, None).map_err(|error| {
        if error == ProjectError::ImportDestinationChanged {
            ProjectError::CopyExists
        } else {
            error
        }
    })?;
    let copied_revision = staged.published_stamp();
    let file_guard = staged
        .published_guard(source.name)
        .map_err(|_| ProjectError::ImportRollbackFailed)?;
    let parent_guard =
        metadata_handle(target.path()).map_err(|_| ProjectError::ImportRollbackFailed)?;
    if identity(target.handle()).ok() != Some(destination_identity)
        || identity(&parent_guard).ok() != Some(destination_identity)
        || revision(&file_guard).ok() != Some(copied_revision)
        || named(&target, source.name)
            .ok()
            .flatten()
            .and_then(|file| revision(&file).ok())
            != Some(copied_revision)
    {
        return Err(ProjectError::ImportRollbackFailed);
    }
    drop(staged);
    let stamp = FileStamp {
        stamp: SourceStamp {
            parent: destination_identity,
            file: copied_revision,
        },
        parent_guard,
        file_guard,
    };
    Ok((
        CopiedFile {
            destination,
            aliases,
        },
        stamp,
    ))
}
