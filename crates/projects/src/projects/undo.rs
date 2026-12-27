//! Подтверждённая история файловых операций. Receipt не выполняет действие
//! при Drop: он только удерживает ограниченный набор inode/родителей.
use std::{path::PathBuf, sync::Arc};

use super::{
    DeleteFailure, DeleteRequest, EntryKind, FileDeletion, FileMovement, MoveFailure, MoveRequest,
    MovedFile, PrefixChange, Project, ProjectError, ProjectFileId, ProjectId, ProjectRepository,
    RecoveryRepository, RootBinding, TrashRepository,
};
#[cfg(any(target_os = "linux", windows))]
use super::{
    MAX_DELETE_ALIAS_CANDIDATES,
    file_entry::platform::{FileStamp, SourceStamp, physical_slot},
    movement::MoveStamp,
    trash::TrashReceipt,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UndoKind {
    Copy,
    Create,
    Move,
    Delete,
}

#[derive(Debug)]
pub struct UndoReceipt {
    expected: Arc<Project>,
    binding: RootBinding,
    // Copy/Move: нынешнее имя; Delete: отсутствующее первоначальное имя.
    file: ProjectFileId,
    original: Option<ProjectFileId>,
    kind: UndoKind,
    entry_kind: EntryKind,
    affected: Vec<ProjectFileId>,
    #[cfg(any(target_os = "linux", windows))]
    proof: Proof,
}

#[cfg(any(target_os = "linux", windows))]
#[derive(Debug)]
enum Proof {
    Copy(FileStamp),
    Move {
        before: SourceStamp,
        reverse: MoveStamp,
    },
    Delete(Box<TrashReceipt>),
}

impl UndoReceipt {
    pub fn project(&self) -> ProjectId {
        self.expected.id()
    }
    pub fn expected(&self) -> &Project {
        &self.expected
    }
    pub fn binding(&self) -> &RootBinding {
        &self.binding
    }
    pub fn file(&self) -> &ProjectFileId {
        &self.file
    }
    pub fn original(&self) -> Option<&ProjectFileId> {
        self.original.as_ref()
    }
    pub fn affected(&self) -> &[ProjectFileId] {
        &self.affected
    }
    pub fn kind(&self) -> UndoKind {
        self.kind
    }
    pub fn entry_kind(&self) -> EntryKind {
        self.entry_kind
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn share_expected(&mut self, expected: Arc<Project>) {
        self.expected = expected;
    }
    pub fn diagnostic_paths(&self) -> Vec<PathBuf> {
        let Some(root) = self
            .expected
            .roots()
            .iter()
            .find(|r| r.id() == self.binding.id())
        else {
            return Vec::new();
        };
        let mut paths = vec![root.path().join(self.file.relative_path())];
        if let Some(original) = &self.original {
            paths.push(root.path().join(original.relative_path()));
        }
        #[cfg(any(target_os = "linux", windows))]
        if let Proof::Delete(trash) = &self.proof {
            paths.push(trash.path().to_path_buf());
        }
        paths
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn copied(
        expected: Project,
        binding: RootBinding,
        file: ProjectFileId,
        stamp: FileStamp,
        affected: Vec<ProjectFileId>,
    ) -> Self {
        Self {
            expected: Arc::new(expected),
            binding,
            file,
            original: None,
            kind: UndoKind::Copy,
            entry_kind: EntryKind::File,
            affected,
            proof: Proof::Copy(stamp),
        }
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn created(
        expected: Project,
        binding: RootBinding,
        file: ProjectFileId,
        stamp: FileStamp,
        affected: Vec<ProjectFileId>,
    ) -> Self {
        let mut receipt = Self::copied(expected, binding, file, stamp, affected);
        receipt.kind = UndoKind::Create;
        receipt
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn moved(
        request: MoveRequest,
        entry_kind: EntryKind,
        before: SourceStamp,
        reverse: MoveStamp,
        affected: Vec<ProjectFileId>,
    ) -> Self {
        Self {
            expected: Arc::new(request.expected),
            binding: request.binding,
            file: request.destination,
            original: Some(request.source),
            kind: UndoKind::Move,
            entry_kind,
            affected,
            proof: Proof::Move { before, reverse },
        }
    }
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn deleted(
        request: DeleteRequest,
        trash: TrashReceipt,
        affected: Vec<ProjectFileId>,
    ) -> Self {
        Self {
            expected: Arc::new(request.expected),
            binding: request.binding,
            file: request.source,
            original: None,
            kind: UndoKind::Delete,
            entry_kind: trash.kind,
            affected,
            proof: Proof::Delete(Box::new(trash)),
        }
    }

    /// Verified inverse may change ctime of an earlier receipt's inode.
    /// Rebase only the *exact pre-forward stamp* (not merely equal inode/
    /// length/mtime). Never bless arbitrary external writes or replacements.
    pub fn rebase(&mut self, update: &UndoRebase) {
        #[cfg(any(target_os = "linux", windows))]
        {
            if self.project() != update.project
                || self.binding != update.binding
                || self.file != update.file
            {
                return;
            }
            let stamp = match &mut self.proof {
                Proof::Copy(stamp) => stamp,
                Proof::Move { reverse, .. } => &mut reverse.source,
                Proof::Delete(_) => return,
            };
            if stamp.stamp == update.before
                && update.before.parent == update.after.parent
                && update.before.file.matches_after_move(update.after.file)
            {
                stamp.stamp = update.after;
            }
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        let _ = update;
    }
}

#[derive(Debug)]
pub struct UndoRebase {
    #[cfg(any(target_os = "linux", windows))]
    project: ProjectId,
    #[cfg(any(target_os = "linux", windows))]
    binding: RootBinding,
    #[cfg(any(target_os = "linux", windows))]
    file: ProjectFileId,
    #[cfg(any(target_os = "linux", windows))]
    before: SourceStamp,
    #[cfg(any(target_os = "linux", windows))]
    after: SourceStamp,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UndoRequest {
    pub protected: Vec<ProjectFileId>,
    pub alias_candidates: Vec<ProjectFileId>,
}

#[derive(Debug)]
pub enum UndoChange {
    Removed(Vec<ProjectFileId>),
    Moved {
        destination: ProjectFileId,
        aliases: MovedFile,
    },
    MovedDirectory {
        destination: ProjectFileId,
        aliases: MovedFile,
        prefixes: Vec<PrefixChange>,
    },
    Restored {
        file: ProjectFileId,
        aliases: Vec<ProjectFileId>,
    },
}
#[derive(Debug)]
pub struct UndoOutcome {
    pub change: UndoChange,
    pub rebase: Option<UndoRebase>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum UndoFailure {
    Refused(ProjectError),
    Uncertain { additional: Option<PathBuf> },
}
impl From<ProjectError> for UndoFailure {
    fn from(error: ProjectError) -> Self {
        Self::Refused(error)
    }
}
impl From<DeleteFailure> for UndoFailure {
    fn from(error: DeleteFailure) -> Self {
        match error {
            DeleteFailure::Refused(error) => Self::Refused(error),
            DeleteFailure::Uncertain { trash_path } => Self::Uncertain {
                additional: Some(trash_path),
            },
            DeleteFailure::Unknown => Self::Uncertain { additional: None },
        }
    }
}
impl From<MoveFailure> for UndoFailure {
    fn from(error: MoveFailure) -> Self {
        match error {
            MoveFailure::Refused(error) => Self::Refused(error),
            MoveFailure::Uncertain => Self::Uncertain { additional: None },
        }
    }
}

pub struct FileUndo<'a> {
    projects: &'a ProjectRepository,
    recovery: &'a RecoveryRepository,
    trash: Option<&'a TrashRepository>,
}
impl<'a> FileUndo<'a> {
    pub fn new(
        projects: &'a ProjectRepository,
        recovery: &'a RecoveryRepository,
        trash: &'a TrashRepository,
    ) -> Self {
        Self::with_optional_trash(projects, recovery, Some(trash))
    }

    pub(super) fn with_optional_trash(
        projects: &'a ProjectRepository,
        recovery: &'a RecoveryRepository,
        trash: Option<&'a TrashRepository>,
    ) -> Self {
        Self {
            projects,
            recovery,
            trash,
        }
    }

    pub fn apply(
        &self,
        receipt: &UndoReceipt,
        request: &UndoRequest,
    ) -> Result<UndoOutcome, UndoFailure> {
        #[cfg(any(target_os = "linux", windows))]
        {
            self.projects
                .with_catalog_project_exclusive(&receipt.project(), |project, all| {
                    self.apply_locked(project, all, receipt, request)
                })
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (
                &self.projects,
                &self.recovery,
                &self.trash,
                receipt,
                request,
            );
            Err(ProjectError::UndoUnavailable.into())
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    fn delete_request(receipt: &UndoReceipt, request: &UndoRequest) -> DeleteRequest {
        DeleteRequest {
            expected: receipt.expected().clone(),
            binding: receipt.binding.clone(),
            source: receipt.file.clone(),
            protected: request.protected.clone(),
            alias_candidates: request.alias_candidates.clone(),
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    fn move_request(
        receipt: &UndoReceipt,
        request: &UndoRequest,
    ) -> Result<MoveRequest, ProjectError> {
        Ok(MoveRequest {
            expected: receipt.expected().clone(),
            binding: receipt.binding.clone(),
            source: receipt.file.clone(),
            destination: receipt.original.clone().ok_or(ProjectError::UndoChanged)?,
            protected: request.protected.clone(),
            alias_candidates: request.alias_candidates.clone(),
        })
    }

    /// Check every reverse mutation before committing the first one in a group.
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn preflight_locked(
        &self,
        project: &Project,
        all: &[Project],
        receipt: &UndoReceipt,
        request: &UndoRequest,
    ) -> Result<(), UndoFailure> {
        match &receipt.proof {
            Proof::Copy(stamp) => {
                let prepared = FileDeletion::new(
                    self.projects,
                    self.recovery,
                    self.trash.ok_or(ProjectError::UndoUnavailable)?,
                )
                .prepare_locked(
                    project,
                    all,
                    Self::delete_request(receipt, request),
                    EntryKind::File,
                )?;
                if &prepared.into_stamp() != stamp {
                    return Err(ProjectError::UndoChanged.into());
                }
            }
            Proof::Move { reverse, .. } => {
                let prepared = FileMovement::new(self.projects, self.recovery).prepare_locked(
                    project,
                    all,
                    Self::move_request(receipt, request)?,
                    receipt.entry_kind,
                )?;
                if &prepared.into_stamp() != reverse {
                    return Err(ProjectError::UndoChanged.into());
                }
            }
            Proof::Delete(trash) => {
                self.restore_preflight(project, all, receipt, request, trash)?;
            }
        }
        Ok(())
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn apply_locked(
        &self,
        project: &Project,
        all: &[Project],
        receipt: &UndoReceipt,
        request: &UndoRequest,
    ) -> Result<UndoOutcome, UndoFailure> {
        match &receipt.proof {
            Proof::Copy(stamp) => {
                let service = FileDeletion::new(
                    self.projects,
                    self.recovery,
                    self.trash.ok_or(ProjectError::UndoUnavailable)?,
                );
                let (aliases, _) = service.commit_locked(
                    project,
                    all,
                    &Self::delete_request(receipt, request),
                    stamp,
                    EntryKind::File,
                )?;
                Ok(UndoOutcome {
                    change: UndoChange::Removed(aliases),
                    rebase: None,
                })
            }
            Proof::Move { before, reverse } => {
                let movement = Self::move_request(receipt, request)?;
                let destination = movement.destination.clone();
                let service = FileMovement::new(self.projects, self.recovery);
                let (aliases, after, prefixes) =
                    service.commit_locked(project, all, &movement, reverse)?;
                let change = if receipt.entry_kind == EntryKind::Directory {
                    UndoChange::MovedDirectory {
                        destination: destination.clone(),
                        aliases,
                        prefixes,
                    }
                } else {
                    UndoChange::Moved {
                        destination: destination.clone(),
                        aliases,
                    }
                };
                Ok(UndoOutcome {
                    change,
                    rebase: Some(UndoRebase {
                        project: receipt.project(),
                        binding: receipt.binding.clone(),
                        file: destination,
                        before: *before,
                        after: after.source.stamp,
                    }),
                })
            }
            Proof::Delete(trash) => {
                let aliases = self.restore_preflight(project, all, receipt, request, trash)?;
                let root = project.edit_root(&receipt.file)?;
                let after = trash.restore(root, receipt.file.relative_path())?;
                Ok(UndoOutcome {
                    change: UndoChange::Restored {
                        file: receipt.file.clone(),
                        aliases,
                    },
                    rebase: Some(UndoRebase {
                        project: receipt.project(),
                        binding: receipt.binding.clone(),
                        file: receipt.file.clone(),
                        before: trash.before,
                        after,
                    }),
                })
            }
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    fn restore_preflight(
        &self,
        project: &Project,
        all: &[Project],
        receipt: &UndoReceipt,
        request: &UndoRequest,
        trash: &TrashReceipt,
    ) -> Result<Vec<ProjectFileId>, UndoFailure> {
        project.check_catalog_snapshot(receipt.expected())?;
        project.check_binding(&receipt.binding)?;
        project
            .check_root(&receipt.binding.id())
            .map_err(|error| match error {
                ProjectError::Io(kind) => ProjectError::RootUnavailable(kind),
                _ => error,
            })?;
        if request.alias_candidates.len() > MAX_DELETE_ALIAS_CANDIDATES {
            return Err(ProjectError::DeleteAliasLimit.into());
        }
        let root = project.edit_root(&receipt.file)?;
        trash.validate_restore(root, receipt.file.relative_path())?;
        let original = root.join(receipt.file.relative_path());
        let parent = trash.before.parent.physical();
        let inode = trash.before.file.identity.physical();
        let directory = (receipt.entry_kind == EntryKind::Directory).then(|| {
            super::naming::platform::NameGuard::directory(
                &original, &original, parent, parent, inode,
            )
        });
        if let Some(guard) = &directory {
            if guard.affects(original.parent().ok_or(ProjectError::UndoChanged)?, true)? {
                return Err(ProjectError::UndoChanged.into());
            }
            guard.protect_roots(all)?;
            guard.protect_storages(
                [self.projects.storage_path(), self.recovery.storage_path()],
                original.parent().ok_or(ProjectError::UndoChanged)?,
            )?;
        }
        let protects = |candidate_root: &std::path::Path,
                        candidate: &ProjectFileId|
         -> Result<bool, ProjectError> {
            if candidate_root.join(candidate.relative_path()) == original {
                return Ok(true);
            }
            if let Some(guard) = &directory {
                return guard
                    .affects(&candidate_root.join(candidate.relative_path()), false)
                    .map_err(|_| ProjectError::UndoDraftUnverifiable);
            }
            let (actual_parent, actual_file) =
                physical_slot(candidate_root, candidate.relative_path())
                    .map_err(|_| ProjectError::UndoDraftUnverifiable)?;
            Ok(actual_file == Some(inode)
                || (actual_parent == parent
                    && candidate
                        .relative_path()
                        .file_name()
                        .zip(receipt.file.relative_path().file_name())
                        .is_some_and(|(a, b)| super::file_entry::same_name(a, b))))
        };
        for draft in self.recovery.draft_locations(project)? {
            if (draft.project == project.id() && draft.file == receipt.file)
                || protects(&draft.root, &draft.file)?
            {
                return Err(ProjectError::UndoHasDraft.into());
            }
        }
        for file in &request.protected {
            if protects(
                project
                    .edit_root(file)
                    .map_err(|_| ProjectError::UndoDraftUnverifiable)?,
                file,
            )? {
                return Err(ProjectError::UndoHasDraft.into());
            }
        }
        let mut aliases = project.file_aliases(&receipt.file)?;
        for candidate in &request.alias_candidates {
            if !candidate
                .relative_path()
                .file_name()
                .zip(receipt.file.relative_path().file_name())
                .is_some_and(|(a, b)| super::file_entry::same_name(a, b))
                || aliases.contains(candidate)
            {
                continue;
            }
            if receipt.entry_kind == EntryKind::Directory {
                let root = project.edit_root(candidate)?;
                let relative_parent = candidate
                    .relative_path()
                    .parent()
                    .ok_or(ProjectError::UndoChanged)?;
                let actual = match super::file_entry::platform::directory_identity(
                    &root.join(relative_parent),
                ) {
                    Ok(id) => id.physical(),
                    Err(ProjectError::Io(std::io::ErrorKind::NotFound)) => continue,
                    Err(_) => return Err(ProjectError::UndoDraftUnverifiable.into()),
                };
                if actual != parent {
                    continue;
                }
                let alias = ProjectFileId::new(
                    candidate.root_id(),
                    relative_parent.join(
                        receipt
                            .file
                            .relative_path()
                            .file_name()
                            .ok_or(ProjectError::UndoChanged)?,
                    ),
                );
                if super::file_entry::platform::physical_slot_kind(
                    root,
                    alias.relative_path(),
                    EntryKind::Directory,
                )
                .ok()
                    != Some((actual, None))
                {
                    return Err(ProjectError::UndoDestinationExists.into());
                }
                if !aliases.contains(&alias) {
                    aliases.push(alias);
                }
            } else if project
                .edit_root(candidate)
                .and_then(|r| physical_slot(r, candidate.relative_path()))
                .is_ok_and(|(actual_parent, file)| actual_parent == parent && file.is_none())
            {
                aliases.push(candidate.clone());
            }
        }
        Ok(aliases)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use crate::projects::{CopyRequest, FileCopy, PasteRequest, tests::TestArea};
    use std::fs;
    #[test]
    fn windows_copy_and_undo_use_the_catalog_and_draft_guards() {
        let area = TestArea::new();
        let root = area.dir("root");
        let home = area.dir("home");
        let drafts = area.dir("drafts-parent").join("recovery");
        let repo = area.repo();
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "game", &root).unwrap();
        let binding = project.roots()[0].binding();
        let recovery = RecoveryRepository::new(drafts);
        let trash = TrashRepository::home_only(home);
        fs::create_dir(root.join("dest")).unwrap();
        fs::write(root.join("source.txt"), b"safe bytes").unwrap();
        let source = ProjectFileId::new(binding.id(), "source.txt".into());
        let copy = FileCopy::new(&repo, &recovery);
        let prepared = copy
            .prepare(CopyRequest {
                expected: project.clone(),
                binding: binding.clone(),
                source,
                protected: Vec::new(),
            })
            .unwrap();
        let request = PasteRequest {
            expected: project,
            binding,
            folder: Some("dest".into()),
            protected: Vec::new(),
            alias_candidates: Vec::new(),
        };
        let (_, receipt) = copy.paste_recorded(&prepared, &request).unwrap();
        assert_eq!(
            fs::read(root.join("dest/source.txt")).unwrap(),
            b"safe bytes"
        );
        let undo = FileUndo::new(&repo, &recovery, &trash);
        undo.apply(
            &receipt,
            &UndoRequest {
                protected: Vec::new(),
                alias_candidates: Vec::new(),
            },
        )
        .unwrap();
        assert!(!root.join("dest/source.txt").exists());
        assert_eq!(fs::read(root.join("source.txt")).unwrap(), b"safe bytes");
    }
}
