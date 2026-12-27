//! Физический снимок имени и pinned inode для файловых мутаций.
use super::{PhysicalEntry, PhysicalFile, ProjectError};
use crate::project_files::safe_open::{open_registered_root, valid_relative_path};
use crate::projects::EntryKind;
use rustix::{
    fd::{AsFd, OwnedFd},
    fs::{self, AtFlags, FileType, Mode, OFlags, Statx, StatxFlags},
};
use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
};
const MASK: StatxFlags = StatxFlags::BASIC_STATS.union(StatxFlags::MNT_ID);
const NOFOLLOW: AtFlags = AtFlags::SYMLINK_NOFOLLOW;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::projects) struct Identity {
    pub(in crate::projects) device: (u32, u32),
    pub(in crate::projects) inode: u64,
    pub(in crate::projects) mount: u64,
}

impl Identity {
    pub(in crate::projects) fn physical(self) -> PhysicalFile {
        PhysicalFile::from_linux_parts(self.device, self.inode)
    }
    pub(in crate::projects) fn of(stat: &Statx) -> Self {
        Self {
            device: (stat.stx_dev_major, stat.stx_dev_minor),
            inode: stat.stx_ino,
            mount: stat.stx_mnt_id,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::projects) struct Revision {
    pub(in crate::projects) identity: Identity,
    pub(in crate::projects) mode: u16,
    pub(in crate::projects) uid: u32,
    pub(in crate::projects) gid: u32,
    pub(in crate::projects) links: u32,
    pub(in crate::projects) size: u64,
    pub(in crate::projects) modified: (i64, u32),
    pub(in crate::projects) changed: (i64, u32),
}

impl Revision {
    pub(in crate::projects) fn of(stat: &Statx) -> Self {
        Self {
            identity: Identity::of(stat),
            mode: stat.stx_mode,
            uid: stat.stx_uid,
            gid: stat.stx_gid,
            links: stat.stx_nlink,
            size: stat.stx_size,
            modified: (stat.stx_mtime.tv_sec, stat.stx_mtime.tv_nsec),
            changed: (stat.stx_ctime.tv_sec, stat.stx_ctime.tv_nsec),
        }
    }
    pub(in crate::projects) fn matches_after_move(self, current: Self) -> bool {
        Self {
            changed: current.changed,
            ..self
        } == current
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::projects) struct SourceStamp {
    pub(in crate::projects) parent: Identity,
    pub(in crate::projects) file: Revision,
}

/// Дескрипторы живут до кнопки подтверждения/отмены. Они не удерживают
/// блокировку, но не дают ОС повторно выдать тот же inode другого файла.
#[derive(Debug)]
pub(in crate::projects) struct FileStamp {
    pub(in crate::projects) stamp: SourceStamp,
    pub(in crate::projects) parent_guard: OwnedFd,
    pub(in crate::projects) file_guard: OwnedFd,
}
impl PartialEq for FileStamp {
    fn eq(&self, other: &Self) -> bool {
        self.stamp == other.stamp
    }
}
impl Eq for FileStamp {}

impl FileStamp {
    pub(in crate::projects) fn current(&self) -> bool {
        identity(&self.parent_guard).ok() == Some(self.stamp.parent)
            && fd_stat(&self.file_guard)
                .ok()
                .map(|stat| Revision::of(&stat))
                == Some(self.stamp.file)
    }

    pub(in crate::projects) fn physical(&self) -> PhysicalEntry {
        PhysicalEntry {
            file: self.stamp.file.identity.physical(),
            parent: self.stamp.parent.physical(),
        }
    }
}

pub(in crate::projects) fn physical_entry(
    root: &Path,
    relative: &Path,
) -> Result<PhysicalEntry, ProjectError> {
    if !valid_relative_path(relative) {
        return Err(ProjectError::DeleteInvalidFile);
    }
    let parent = open_registered_root(
        &root.join(relative.parent().ok_or(ProjectError::DeleteInvalidFile)?),
    )?;
    let name = relative
        .file_name()
        .ok_or(ProjectError::DeleteInvalidFile)?;
    let fd = fs::openat(
        &parent,
        name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    let info = fd_stat(&fd)?;
    if FileType::from_raw_mode(info.stx_mode.into()) != FileType::RegularFile
        || Identity::of(&info) != Identity::of(&named_stat(&parent, name)?)
    {
        return Err(ProjectError::DeleteInvalidFile);
    }
    Ok(PhysicalEntry {
        file: Identity::of(&info).physical(),
        parent: identity(&parent)?.physical(),
    })
}

pub(in crate::projects) fn stat(fd: impl AsFd, name: &OsStr, flags: AtFlags) -> io::Result<Statx> {
    let info = fs::statx(fd, name, flags, MASK)?;
    if !StatxFlags::from_bits_retain(info.stx_mask).contains(MASK) {
        return Err(io::Error::from(io::ErrorKind::Unsupported));
    }
    Ok(info)
}
pub(in crate::projects) fn fd_stat(fd: impl AsFd) -> io::Result<Statx> {
    stat(fd, OsStr::new(""), AtFlags::EMPTY_PATH | NOFOLLOW)
}
pub(in crate::projects) fn named_stat(fd: &OwnedFd, name: &OsStr) -> io::Result<Statx> {
    stat(fd, name, NOFOLLOW)
}
pub(in crate::projects) fn identity(fd: &OwnedFd) -> io::Result<Identity> {
    fd_stat(fd).map(|s| Identity::of(&s))
}
pub(in crate::projects) fn revision(fd: &OwnedFd, name: &OsStr) -> io::Result<Revision> {
    named_stat(fd, name).map(|s| Revision::of(&s))
}

pub(in crate::projects) struct Source<'a> {
    pub(in crate::projects) parent: OwnedFd,
    pub(in crate::projects) name: &'a OsStr,
    pub(in crate::projects) file: OwnedFd,
    pub(in crate::projects) stamp: SourceStamp,
    pub(in crate::projects) path: PathBuf,
}

impl<'a> Source<'a> {
    pub(in crate::projects) fn open(root: &Path, relative: &'a Path) -> Result<Self, ProjectError> {
        Self::open_kind(root, relative, FileType::RegularFile)
    }

    pub(in crate::projects) fn open_entry(
        root: &Path,
        relative: &'a Path,
        kind: EntryKind,
    ) -> Result<Self, ProjectError> {
        match kind {
            EntryKind::File => Self::open(root, relative),
            EntryKind::Directory => Self::open_directory(root, relative),
        }
    }

    pub(in crate::projects) fn open_directory(
        root: &Path,
        relative: &'a Path,
    ) -> Result<Self, ProjectError> {
        Self::open_kind(root, relative, FileType::Directory)
    }

    fn open_kind(root: &Path, relative: &'a Path, kind: FileType) -> Result<Self, ProjectError> {
        if !valid_relative_path(relative) {
            return Err(ProjectError::DeleteInvalidFile);
        }
        let parent_path = root.join(relative.parent().ok_or(ProjectError::DeleteInvalidFile)?);
        let parent =
            open_registered_root(&parent_path).map_err(|_| ProjectError::DeleteInvalidFile)?;
        let name = relative
            .file_name()
            .ok_or(ProjectError::DeleteInvalidFile)?;
        let before = named_stat(&parent, name).map_err(|_| ProjectError::DeleteInvalidFile)?;
        if FileType::from_raw_mode(before.stx_mode.into()) != kind
            || (kind == FileType::RegularFile && before.stx_nlink != 1)
        {
            return Err(ProjectError::DeleteInvalidFile);
        }
        // O_PATH удерживает именно этот inode, не читает контент и не
        // запускает/не блокирует FIFO при подмене между stat и open.
        let file = fs::openat(
            &parent,
            name,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| ProjectError::DeleteInvalidFile)?;
        let parent_identity =
            identity(&parent).map_err(|_| ProjectError::DeleteTrashUnavailable)?;
        let file_revision =
            Revision::of(&fd_stat(&file).map_err(|_| ProjectError::DeleteInvalidFile)?);
        if file_revision != Revision::of(&before)
            || file_revision.identity.mount != parent_identity.mount
        {
            return Err(ProjectError::DeleteChanged);
        }
        Ok(Self {
            parent,
            name,
            file,
            stamp: SourceStamp {
                parent: parent_identity,
                file: file_revision,
            },
            path: root.join(relative),
        })
    }

    pub(in crate::projects) fn pin(self) -> Result<FileStamp, ProjectError> {
        if !self.unchanged() {
            return Err(ProjectError::DeleteChanged);
        }
        Ok(FileStamp {
            stamp: self.stamp,
            parent_guard: self.parent,
            file_guard: self.file,
        })
    }

    pub(in crate::projects) fn parent_current(&self) -> bool {
        self.path
            .parent()
            .and_then(|path| open_registered_root(path).ok())
            .and_then(|dir| identity(&dir).ok())
            == Some(self.stamp.parent)
    }

    pub(in crate::projects) fn unchanged(&self) -> bool {
        self.parent_current()
            && fd_stat(&self.file).ok().map(|s| Revision::of(&s)) == Some(self.stamp.file)
            && revision(&self.parent, self.name).ok() == Some(self.stamp.file)
    }
}

/// Родитель и обычный файл (или доказанное отсутствие имени). Симлинки и
/// специальные объекты не считаем отсутствующими. Нативные имена сохраняются.
#[derive(Debug)]
pub(in crate::projects) struct FolderStamp {
    pub(in crate::projects) identity: Identity,
    guard: OwnedFd,
}
impl FolderStamp {
    pub(in crate::projects) fn from_open(guard: OwnedFd) -> Result<Self, ProjectError> {
        Ok(Self {
            identity: identity(&guard)?,
            guard,
        })
    }
    pub(in crate::projects) fn current(&self, path: &Path) -> bool {
        identity(&self.guard).ok() == Some(self.identity)
            && directory_identity(path).ok() == Some(self.identity)
    }
}
impl PartialEq for FolderStamp {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity
    }
}
impl Eq for FolderStamp {}

pub(in crate::projects) fn directory_identity(path: &Path) -> Result<Identity, ProjectError> {
    Ok(identity(&open_registered_root(path)?)?)
}

pub(in crate::projects) fn physical_slot(
    root: &Path,
    relative: &Path,
) -> Result<(PhysicalFile, Option<PhysicalFile>), ProjectError> {
    physical_slot_kind(root, relative, EntryKind::File)
}

pub(in crate::projects) fn physical_slot_kind(
    root: &Path,
    relative: &Path,
    kind: EntryKind,
) -> Result<(PhysicalFile, Option<PhysicalFile>), ProjectError> {
    if !valid_relative_path(relative) {
        return Err(ProjectError::InvalidFilePath);
    }
    let path = root.join(relative.parent().ok_or(ProjectError::InvalidFilePath)?);
    let parent = open_registered_root(&path)?;
    let parent_id = identity(&parent)?;
    let name = relative.file_name().ok_or(ProjectError::InvalidFilePath)?;
    let file = match fs::openat(
        &parent,
        name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => {
            let info = fd_stat(&fd)?;
            let expected = match kind {
                EntryKind::File => FileType::RegularFile,
                EntryKind::Directory => FileType::Directory,
            };
            if FileType::from_raw_mode(info.stx_mode.into()) != expected
                || Identity::of(&info) != Identity::of(&named_stat(&parent, name)?)
            {
                return Err(ProjectError::InvalidFilePath);
            }
            Some(Identity::of(&info).physical())
        }
        Err(rustix::io::Errno::NOENT)
            if named_stat(&parent, name).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            None
        }
        Err(e) => return Err(io::Error::from(e).into()),
    };
    if identity(&open_registered_root(&path)?)? != parent_id {
        return Err(ProjectError::MoveChanged);
    }
    Ok((parent_id.physical(), file))
}

#[path = "linux_mounts.rs"]
mod mounts;
pub(in crate::projects) use mounts::check_directory_mounts;
