//! Linux: nofollow pin, exclusive namespace changes, never overwrite/unlink.
use super::{EntryKind, NameFailure, NameIntent, NameRequest, PrefixChange};
use crate::project_files::safe_open::open_registered_root;
use crate::projects::{
    Project, ProjectError, ProjectFileId,
    file_entry::{
        PhysicalFile,
        platform::{
            FileStamp, Identity, Revision, Source, SourceStamp, fd_stat, identity, named_stat,
            revision,
        },
    },
};
use rustix::{
    fd::OwnedFd,
    fs::{self, FileType, Mode, OFlags, RenameFlags},
};
use std::{
    ffi::OsStr,
    io,
    path::{Component, Path, PathBuf},
};

#[derive(Debug)]
pub(super) struct NameProof {
    parent: Identity,
    parent_guard: OwnedFd,
    pub(super) source: Option<FileStamp>,
}
impl PartialEq for NameProof {
    fn eq(&self, other: &Self) -> bool {
        self.parent == other.parent && self.source == other.source
    }
}
impl Eq for NameProof {}

fn open_parent(root: &Path, parent: &Path) -> Result<OwnedFd, ProjectError> {
    open_registered_root(&root.join(parent)).map_err(|_| ProjectError::NameChanged)
}

fn source_open<'a>(
    root: &Path,
    relative: &'a Path,
    kind: EntryKind,
) -> Result<Source<'a>, ProjectError> {
    let source = match kind {
        EntryKind::File => Source::open(root, relative),
        EntryKind::Directory => Source::open_directory(root, relative),
    };
    source.map_err(|_| ProjectError::NameChanged)
}

impl NameProof {
    pub(super) fn prepare(root: &Path, intent: &NameIntent) -> Result<Self, ProjectError> {
        let parent_guard = open_parent(root, intent.parent())?;
        let parent = identity(&parent_guard)?;
        let source = intent
            .source()
            .map(|source| {
                let opened = source_open(root, source.relative_path(), intent.kind())?;
                if opened.stamp.parent != parent || !opened.unchanged() {
                    return Err(ProjectError::NameChanged);
                }
                Ok(FileStamp {
                    stamp: opened.stamp,
                    parent_guard: opened.parent,
                    file_guard: opened.file,
                })
            })
            .transpose()?;
        Ok(Self {
            parent,
            parent_guard,
            source,
        })
    }

    pub(super) fn check(&self, root: &Path, intent: &NameIntent) -> Result<(), ProjectError> {
        if identity(&self.parent_guard).ok() != Some(self.parent)
            || identity(&open_parent(root, intent.parent())?).ok() != Some(self.parent)
        {
            return Err(ProjectError::NameChanged);
        }
        if let (Some(source), Some(stamp)) = (intent.source(), &self.source) {
            let current = source_open(root, source.relative_path(), intent.kind())?;
            if current.stamp != stamp.stamp
                || !current.unchanged()
                || fd_stat(&stamp.file_guard).ok().map(|s| Revision::of(&s))
                    != Some(stamp.stamp.file)
                || identity(&stamp.parent_guard).ok() != Some(stamp.stamp.parent)
            {
                return Err(ProjectError::NameChanged);
            }
        }
        Ok(())
    }
}

pub(in crate::projects) struct NameGuard {
    source: Option<PathBuf>,
    destination: PathBuf,
    source_parent: PhysicalFile,
    destination_parent: PhysicalFile,
    source_directory: Option<PhysicalFile>,
}
impl NameGuard {
    pub(super) fn new(
        root: &Path,
        proof: &NameProof,
        intent: &NameIntent,
        destination: &Path,
    ) -> Self {
        Self {
            source: intent
                .source()
                .map(|source| root.join(source.relative_path())),
            destination: root.join(destination),
            source_parent: proof.parent.physical(),
            destination_parent: proof.parent.physical(),
            source_directory: (intent.kind() == EntryKind::Directory)
                .then(|| proof.source.as_ref().map(|stamp| stamp.physical().file))
                .flatten(),
        }
    }

    fn from_file_move(source: &Path, destination: &Path, parent: PhysicalFile) -> Self {
        Self {
            source: Some(source.into()),
            destination: destination.into(),
            source_parent: parent,
            destination_parent: parent,
            source_directory: None,
        }
    }

    /// Two separately pinned namespace slots and the directory object.
    /// The same guard protects a move, delete (same slot twice), or restore.
    pub(in crate::projects) fn directory(
        source: &Path,
        destination: &Path,
        source_parent: PhysicalFile,
        destination_parent: PhysicalFile,
        directory: PhysicalFile,
    ) -> Self {
        Self {
            source: Some(source.into()),
            destination: destination.into(),
            source_parent,
            destination_parent,
            source_directory: Some(directory),
        }
    }

    fn slot_matches(&self, current: PhysicalFile, name: &OsStr) -> bool {
        (current == self.source_parent
            && self.source.as_ref().and_then(|path| path.file_name()) == Some(name))
            || (current == self.destination_parent && self.destination.file_name() == Some(name))
    }

    /// Проверяем только известные имена из каталога/журнала/вкладок.
    /// До попытки открыть компонент проверяем слот по физическому parent,
    /// поэтому даже отсутствующий путь под новым именем защищён.
    pub(in crate::projects) fn affects(
        &self,
        path: &Path,
        last_directory: bool,
    ) -> Result<bool, ProjectError> {
        if self
            .source
            .as_ref()
            .is_some_and(|source| path.starts_with(source))
            || path.starts_with(&self.destination)
        {
            return Ok(true);
        }
        let mut components = path.components().peekable();
        if components.next() != Some(Component::RootDir) {
            return Err(ProjectError::NameUnverifiable);
        }
        let mut directory =
            open_registered_root(Path::new("/")).map_err(|_| ProjectError::NameUnverifiable)?;
        while let Some(component) = components.next() {
            let Component::Normal(name) = component else {
                return Err(ProjectError::NameUnverifiable);
            };
            let current = identity(&directory)
                .map_err(|_| ProjectError::NameUnverifiable)?
                .physical();
            if self.source_directory == Some(current) || self.slot_matches(current, name) {
                return Ok(true);
            }
            if components.peek().is_none() && !last_directory {
                return Ok(false);
            }
            directory = match fs::openat(
                &directory,
                name,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                // До отсутствующего компонента проверен именно физический слот.
                Err(rustix::io::Errno::NOENT) => return Ok(false),
                Err(_) => return Err(ProjectError::NameUnverifiable),
            };
        }
        Ok(self.source_directory
            == Some(
                identity(&directory)
                    .map_err(|_| ProjectError::NameUnverifiable)?
                    .physical(),
            ))
    }
    pub(in crate::projects) fn protect_roots(
        &self,
        projects: &[Project],
    ) -> Result<(), ProjectError> {
        for root in projects.iter().flat_map(Project::roots) {
            if self.affects(root.path(), true)? {
                return Err(ProjectError::NameRegisteredRoot);
            }
        }
        Ok(())
    }

    pub(in crate::projects) fn protect_storages(
        &self,
        storages: [&Path; 2],
        mutation_parent: &Path,
    ) -> Result<(), ProjectError> {
        let parent = identity(&open_registered_root(mutation_parent)?)?;
        let mut ambiguous_mount = false;
        for storage in storages {
            if self.affects(storage, true)? || mutation_parent.starts_with(storage) {
                return Err(ProjectError::NamePrivateStorage);
            }
            let storage_fd = match open_registered_root(storage) {
                Ok(fd) => fd,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => return Err(ProjectError::NameUnverifiable),
            };
            let protected = identity(&storage_fd)?;
            for ancestor in mutation_parent.ancestors() {
                if identity(&open_registered_root(ancestor)?)?.physical() == protected.physical() {
                    return Err(ProjectError::NamePrivateStorage);
                }
            }
            // Прямой bind глубоко внутри служебного каталога может скрыть
            // его предка. Без обхода приватного содержимого не доказываем
            // независимость двух mount одного устройства. Сначала ищем
            // конкретное пересечение с любым из известных хранилищ.
            ambiguous_mount |= parent.device == protected.device && parent.mount != protected.mount;
        }
        if ambiguous_mount {
            Err(ProjectError::NameUnverifiable)
        } else {
            Ok(())
        }
    }

    pub(super) fn aliases(
        &self,
        project: &Project,
        request: &NameRequest,
        dest: &ProjectFileId,
        candidates: &[ProjectFileId],
    ) -> Result<Vec<PrefixChange>, ProjectError> {
        let mut aliases = Vec::new();
        let old_name = request
            .intent
            .source()
            .and_then(|source| source.relative_path().file_name());
        let new_name = dest
            .relative_path()
            .file_name()
            .ok_or(ProjectError::NameInvalid)?;
        let make_alias = |id: &ProjectFileId| -> Result<PrefixChange, ProjectError> {
            let parent = id
                .relative_path()
                .parent()
                .ok_or(ProjectError::NameInvalid)?;
            Ok(PrefixChange {
                source: old_name.map(|old| ProjectFileId::new(id.root_id(), parent.join(old))),
                destination: ProjectFileId::new(id.root_id(), parent.join(new_name)),
            })
        };
        for alias in project.file_aliases(dest)? {
            aliases.push(make_alias(&alias)?);
        }
        for candidate in candidates {
            let name = candidate
                .relative_path()
                .file_name()
                .ok_or(ProjectError::NameInvalid)?;
            if name != new_name && Some(name) != old_name {
                continue;
            }
            let parent = match open_registered_root(
                &project.edit_root(candidate)?.join(
                    candidate
                        .relative_path()
                        .parent()
                        .ok_or(ProjectError::NameInvalid)?,
                ),
            ) {
                Ok(parent) => parent,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => return Err(ProjectError::NameUnverifiable),
            };
            if identity(&parent)?.physical() != self.source_parent {
                continue;
            }
            // Не подменяем независимый mount над одноимённой записью.
            if let (Some(old), Some(source)) = (old_name, self.source_directory)
                && revision(&parent, old).ok().map(|r| r.identity.physical()) != Some(source)
            {
                return Err(ProjectError::NameUnverifiable);
            }
            absent(&parent, new_name)?;
            let alias = make_alias(candidate)?;
            if !aliases.contains(&alias) {
                aliases.push(alias);
            }
        }
        Ok(aliases)
    }
}

pub(in crate::projects) fn protect_rename_roots(
    projects: &[Project],
    source: &Path,
    destination: &Path,
    parent: PhysicalFile,
    storage: [&Path; 2],
) -> Result<(), ProjectError> {
    let guard = NameGuard::from_file_move(source, destination, parent);
    guard.protect_roots(projects)?;
    let parent_path = source.parent().ok_or(ProjectError::NameInvalid)?;
    guard.protect_storages(storage, parent_path)
}

fn absent(parent: &OwnedFd, name: &OsStr) -> Result<(), ProjectError> {
    match named_stat(parent, name) {
        Ok(_) => Err(ProjectError::NameExists),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ProjectError::NameUnavailable),
    }
}

pub(super) fn execute(
    root: &Path,
    proof: &NameProof,
    intent: &NameIntent,
    destination: &Path,
) -> Result<Option<FileStamp>, NameFailure> {
    proof.check(root, intent)?;
    let parent = open_parent(root, intent.parent())?;
    let name = destination.file_name().ok_or(ProjectError::NameInvalid)?;
    let parent_current = || {
        identity(&parent).ok() == Some(proof.parent)
            && open_parent(root, intent.parent())
                .ok()
                .and_then(|dir| identity(&dir).ok())
                == Some(proof.parent)
    };
    if !parent_current() {
        return Err(ProjectError::NameChanged.into());
    }
    absent(&parent, name)?;
    match intent {
        NameIntent::Rename {
            source,
            kind: EntryKind::Directory,
        } => {
            let original = source
                .relative_path()
                .file_name()
                .ok_or(ProjectError::NameInvalid)?;
            let stamp = proof.source.as_ref().ok_or(ProjectError::NameChanged)?;
            // Два явных имени, один закреплённый родитель.
            if let Err(error) =
                fs::renameat_with(&parent, original, &parent, name, RenameFlags::NOREPLACE)
            {
                if proof.check(root, intent).is_ok() && parent_current() {
                    if absent(&parent, name).is_ok() {
                        return Err(ProjectError::NameUnavailable.into());
                    }
                    if error == rustix::io::Errno::EXIST {
                        return Err(ProjectError::NameExists.into());
                    }
                }
                return Err(NameFailure::Uncertain);
            }
            let moved = revision(&parent, name).ok();
            if !parent_current()
                || absent(&parent, original).is_err()
                || !moved.is_some_and(|r| {
                    stamp.stamp.file.matches_after_move(r)
                        && fd_stat(&stamp.file_guard).ok().map(|s| Revision::of(&s)) == Some(r)
                })
                || fs::fsync(&parent).is_err()
            {
                return Err(NameFailure::Uncertain);
            }
            Ok(None)
        }
        NameIntent::Create {
            kind: EntryKind::File,
            ..
        } => {
            let file = match fs::openat(
                &parent,
                name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_bits_truncate(0o666),
            ) {
                Ok(fd) => fd,
                Err(error) => return Err(create_error(error, &parent, name, parent_current())),
            };
            let info = fd_stat(&file).map_err(|_| NameFailure::Uncertain)?;
            let pinned = Revision::of(&info);
            if FileType::from_raw_mode(info.stx_mode.into()) != FileType::RegularFile
                || info.stx_nlink != 1
                || pinned.size != 0
                || pinned.identity.mount != proof.parent.mount
                || revision(&parent, name).ok() != Some(pinned)
                || !parent_current()
                || fs::fsync(&file).is_err()
                || fs::fsync(&parent).is_err()
                || revision(&parent, name).ok() != Some(pinned)
                || !parent_current()
            {
                return Err(NameFailure::Uncertain);
            }
            Ok(Some(FileStamp {
                stamp: SourceStamp {
                    parent: proof.parent,
                    file: pinned,
                },
                parent_guard: parent,
                file_guard: file,
            }))
        }
        NameIntent::Create {
            kind: EntryKind::Directory,
            ..
        } => {
            if let Err(error) = fs::mkdirat(&parent, name, Mode::from_bits_truncate(0o777)) {
                return Err(create_error(error, &parent, name, parent_current()));
            }
            let dir = fs::openat(
                &parent,
                name,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| NameFailure::Uncertain)?;
            let pinned = identity(&dir).map_err(|_| NameFailure::Uncertain)?;
            if pinned.mount != proof.parent.mount
                || named_stat(&parent, name).ok().map(|s| Identity::of(&s)) != Some(pinned)
                || !parent_current()
                || fs::fsync(&parent).is_err()
                || named_stat(&parent, name).ok().map(|s| Identity::of(&s)) != Some(pinned)
                || !parent_current()
            {
                return Err(NameFailure::Uncertain);
            }
            Ok(None)
        }
        NameIntent::Rename {
            kind: EntryKind::File,
            ..
        } => unreachable!("file rename via FileMovement"),
    }
}

fn create_error(
    error: rustix::io::Errno,
    parent: &OwnedFd,
    name: &OsStr,
    parent_current: bool,
) -> NameFailure {
    if parent_current && error == rustix::io::Errno::EXIST {
        ProjectError::NameExists.into()
    } else if parent_current && absent(parent, name).is_ok() {
        ProjectError::NameUnavailable.into()
    } else {
        NameFailure::Uncertain
    }
}
