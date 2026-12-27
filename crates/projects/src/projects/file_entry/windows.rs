//! Windows: compare opened file identities, never accept reparse points.
use super::{PhysicalEntry, PhysicalFile, ProjectError};
use crate::project_files::safe_open::{
    valid_relative_path,
    windows::{FileOptions, PinnedDir, file_identity, valid_name},
};
use crate::projects::EntryKind;
use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io,
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Path, PathBuf},
};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{
    ExtendedFileIdType, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_128, FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileBasicInfo,
    GetFileInformationByHandleEx, GetFinalPathNameByHandleW, OpenFileById,
};

pub(in crate::projects) const SHARE_ALL: u32 =
    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::projects) struct Identity {
    pub volume: u64,
    pub id: [u8; 16],
}
impl Identity {
    pub(in crate::projects) fn physical(self) -> PhysicalFile {
        PhysicalFile::from_windows_id(self.volume, self.id)
    }
}

pub(in crate::projects) fn identity(file: &File) -> io::Result<Identity> {
    let id = file_identity(file)?;
    Ok(Identity {
        volume: id.volume,
        id: id.id,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::projects) struct Revision {
    pub identity: Identity,
    pub links: u32,
    pub size: u64,
    pub attributes: u32,
    modified: i64,
    changed: i64,
}
impl Revision {
    pub(in crate::projects) fn matches_after_move(self, current: Self) -> bool {
        Self {
            changed: current.changed,
            ..self
        } == current
    }
}

pub(in crate::projects) fn revision(file: &File) -> io::Result<Revision> {
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let id = file_identity(file)?;
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: File owns the live handle and basic is writable for exactly its size.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&mut basic as *mut FILE_BASIC_INFO).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(Revision {
        identity: Identity {
            volume: id.volume,
            id: id.id,
        },
        links: id.links,
        size: metadata.file_size(),
        attributes: basic.FileAttributes,
        modified: basic.LastWriteTime,
        changed: basic.ChangeTime,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::projects) struct SourceStamp {
    pub parent: Identity,
    pub file: Revision,
}
#[derive(Debug)]
pub(in crate::projects) struct FileStamp {
    pub stamp: SourceStamp,
    pub parent_guard: File,
    pub file_guard: File,
}
impl PartialEq for FileStamp {
    fn eq(&self, other: &Self) -> bool {
        self.stamp == other.stamp
    }
}
impl Eq for FileStamp {}
impl FileStamp {
    pub(in crate::projects) fn physical(&self) -> PhysicalEntry {
        PhysicalEntry {
            file: self.stamp.file.identity.physical(),
            parent: self.stamp.parent.physical(),
        }
    }
    pub(in crate::projects) fn current(&self) -> bool {
        identity(&self.parent_guard).ok() == Some(self.stamp.parent)
            && revision(&self.file_guard).ok() == Some(self.stamp.file)
    }
}

/// Only used for case-only rename, where reopening the former spelling
/// resolves the same NTFS entry. Ask the live handle for its exact spelling.
pub(in crate::projects) fn actual_name(file: &File) -> io::Result<OsString> {
    let mut buffer = vec![0u16; 32768];
    // SAFETY: valid owned handle, bounded writable UTF-16 output buffer.
    let length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    } as usize;
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    if length >= buffer.len() {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let path = PathBuf::from(OsString::from_wide(&buffer[..length]));
    path.file_name()
        .map(OsStr::to_owned)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
}

/// A pathname handle opened in a descendant blocks an NTFS directory rename
/// even when it shares DELETE. Open the already verified object by its ID for
/// modal proofs and bounded undo history instead: this retains the inode (no
/// ABA/reuse) without pinning its parent namespace. Actual mutations still use
/// short-lived pinned parent and checked pathname handles.
pub(in crate::projects) fn identity_guard(file: &File) -> io::Result<File> {
    let before = file_identity(file)?;
    let id = FILE_ID_DESCRIPTOR {
        dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: ExtendedFileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 {
            ExtendedFileId: FILE_ID_128 {
                Identifier: before.id,
            },
        },
    };
    // SAFETY: File is a live volume hint; descriptor is initialized and flags
    // forbid following a reparse point. API returns an independently owned handle.
    let raw = unsafe {
        OpenFileById(
            file.as_raw_handle(),
            &id,
            FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            std::ptr::null(),
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let guard = unsafe { File::from_raw_handle(raw) };
    if file_identity(&guard)? != before || file_identity(file)? != before {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    revision(&guard)?;
    Ok(guard)
}

pub(in crate::projects) fn metadata_handle(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(SHARE_ALL)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    revision(&file)?;
    identity_guard(&file)
}

pub(in crate::projects) fn named(dir: &PinnedDir, name: &OsStr) -> io::Result<Option<File>> {
    if !valid_name(name) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let mut options = FileOptions::new();
    options
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(SHARE_ALL);
    match dir.open_entry(name, &mut options, false) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => dir
            .open_entry(name, &mut options, true)
            .map(Some)
            .map_err(|_| error),
    }
}

pub(in crate::projects) struct Source<'a> {
    pub parent: PinnedDir,
    pub name: &'a OsStr,
    pub file: File,
    pub stamp: SourceStamp,
    pub path: PathBuf,
}
impl<'a> Source<'a> {
    pub(in crate::projects) fn open(root: &Path, relative: &'a Path) -> Result<Self, ProjectError> {
        Self::open_kind(root, relative, false)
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
        Self::open_kind(root, relative, true)
    }
    fn open_kind(root: &Path, relative: &'a Path, directory: bool) -> Result<Self, ProjectError> {
        if !valid_relative_path(relative) {
            return Err(ProjectError::DeleteInvalidFile);
        }
        let parent =
            PinnedDir::open(&root.join(relative.parent().ok_or(ProjectError::DeleteInvalidFile)?))?;
        let name = relative
            .file_name()
            .filter(|n| valid_name(n))
            .ok_or(ProjectError::DeleteInvalidFile)?;
        let file = named(&parent, name)?.ok_or(ProjectError::DeleteInvalidFile)?;
        let path = parent.path().join(name);
        let stamp = SourceStamp {
            parent: identity(parent.handle())?,
            file: revision(&file)?,
        };
        if (directory != file.metadata()?.is_dir())
            || (!directory && (!file.metadata()?.is_file() || stamp.file.links != 1))
            || stamp.parent.volume != stamp.file.identity.volume
        {
            return Err(ProjectError::DeleteInvalidFile);
        }
        let source = Self {
            parent,
            name,
            file,
            stamp,
            path,
        };
        if !source.unchanged() {
            return Err(ProjectError::DeleteChanged);
        }
        Ok(source)
    }
    pub(in crate::projects) fn unchanged(&self) -> bool {
        revision(&self.file).ok() == Some(self.stamp.file)
            && named(&self.parent, self.name)
                .ok()
                .flatten()
                .and_then(|f| revision(&f).ok())
                == Some(self.stamp.file)
    }
    pub(in crate::projects) fn pin(self) -> io::Result<FileStamp> {
        let parent_guard = identity_guard(self.parent.handle())?;
        let file_guard = identity_guard(&self.file)?;
        if identity(&parent_guard)? != self.stamp.parent
            || revision(&file_guard)? != self.stamp.file
            || !self.unchanged()
        {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(FileStamp {
            stamp: self.stamp,
            parent_guard,
            file_guard,
        })
    }
    pub(in crate::projects) fn mutation_handle(&self) -> io::Result<File> {
        // DELETE is bound to the exact opened object. Exclude concurrent write/delete
        // access until rename completes; prepared metadata handles don't block it.
        const DELETE: u32 = 0x10000;
        let file = self.parent.open_entry(
            self.name,
            FileOptions::new()
                .access_mode(DELETE | FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ),
            self.file.metadata()?.is_dir(),
        )?;
        if revision(&file)? != self.stamp.file {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(file)
    }
}

pub(in crate::projects) fn physical_entry(
    root: &Path,
    relative: &Path,
) -> Result<PhysicalEntry, ProjectError> {
    let (parent, file) = physical_slot(root, relative)?;
    Ok(PhysicalEntry {
        parent,
        file: file.ok_or(ProjectError::DeleteInvalidFile)?,
    })
}
#[derive(Debug)]
pub(in crate::projects) struct FolderStamp {
    pub(in crate::projects) identity: Identity,
    guard: File,
}
impl FolderStamp {
    pub(in crate::projects) fn from_open(dir: &PinnedDir) -> Result<Self, ProjectError> {
        let identity = identity(dir.handle())?;
        let guard = identity_guard(dir.handle())?;
        Ok(Self { identity, guard })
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
    Ok(identity(PinnedDir::open(path)?.handle())?)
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
    let parent =
        PinnedDir::open(&root.join(relative.parent().ok_or(ProjectError::InvalidFilePath)?))?;
    let file = named(
        &parent,
        relative.file_name().ok_or(ProjectError::InvalidFilePath)?,
    )?
    .map(|f| {
        let metadata = f.metadata()?;
        if !match kind {
            EntryKind::File => metadata.is_file(),
            EntryKind::Directory => metadata.is_dir(),
        } {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        PhysicalFile::from_file(&f)
    })
    .transpose()?;
    Ok((PhysicalFile::from_file(parent.handle())?, file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::tests::TestArea;
    use std::fs;
    #[test]
    fn windows_prepared_identity_does_not_pin_directory_name() {
        let area = TestArea::new();
        let root = area.dir("root");
        let parent = area.dir("root/parent");
        fs::write(parent.join("x"), b"safe").unwrap();
        let proof = Source::open(&root, Path::new("parent/x"))
            .unwrap()
            .pin()
            .unwrap();
        fs::rename(&parent, root.join("renamed")).unwrap();
        assert_eq!(fs::read(root.join("renamed/x")).unwrap(), b"safe");
        assert_eq!(identity(&proof.parent_guard).unwrap(), proof.stamp.parent);
        assert_eq!(
            identity(&proof.file_guard).unwrap(),
            proof.stamp.file.identity
        );
        assert!(Source::open(&root, Path::new("parent/x")).is_err());
        fs::rename(&root, root.with_file_name("moved-root")).unwrap();
        // Move back while by-ID guards are still alive, keeping TestArea cleanup local.
        fs::rename(root.with_file_name("moved-root"), &root).unwrap();
    }
}
