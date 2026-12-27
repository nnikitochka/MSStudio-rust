//! Атомарная замена обычного файла Windows. Все имена защищены PinnedDir;
//! исходный файл удерживается без FILE_SHARE_WRITE, а временный — эксклюзивно.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::mem::{offset_of, size_of};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Wdk::Storage::FileSystem::{
    FILE_EA_INFORMATION, FileEaInformation, NtQueryInformationFile,
};
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, RtlNtStatusToDosError};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_NORMAL, FILE_BASIC_INFO,
    FILE_FLAG_WRITE_THROUGH, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_STREAM_INFO, FileBasicInfo, FileStreamInfo,
    GetFileInformationByHandleEx, SetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use crate::project_files::safe_open::windows::{
    FileIdentity, FileOptions, PinnedDir, file_identity, remove_file, rename_file,
};
use crate::projects::{MAX_FILE_BYTES, ProjectError};

pub(in crate::projects) mod security;
use security::SecuritySnapshot;

fn destination_error(error: io::Error) -> ProjectError {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::InvalidInput => {
            ProjectError::SaveConflict
        }
        // Sharing / byte-range lock violations mean another process owns the file.
        _ if matches!(error.raw_os_error(), Some(32 | 33)) => ProjectError::SaveConflict,
        // PinnedDir's explicit rejection of a reparse ancestor (not OS denial).
        io::ErrorKind::PermissionDenied if error.raw_os_error().is_none() => {
            ProjectError::SaveConflict
        }
        _ => error.into(),
    }
}

fn parent<'a>(root: &Path, relative: &'a Path) -> io::Result<(PinnedDir, &'a OsStr)> {
    let mut directory = PinnedDir::open(root)?;
    let mut parts = relative.iter().peekable();
    while let Some(name) = parts.next() {
        if parts.peek().is_none() {
            return Ok((directory, name));
        }
        directory = directory.child(name)?;
    }
    Err(io::Error::from(io::ErrorKind::InvalidInput))
}

#[derive(Debug, Eq, PartialEq)]
struct Revision {
    identity: FileIdentity,
    size: u64,
    created: i64,
    written: i64,
    changed: i64,
    attributes: u32,
}

fn revision(file: &File) -> io::Result<Revision> {
    let identity = file_identity(file)?;
    let size = file.metadata()?.len();
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: валидный HANDLE и буфер фиксированного размера.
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
        identity,
        size,
        created: basic.CreationTime,
        written: basic.LastWriteTime,
        changed: basic.ChangeTime,
        attributes: basic.FileAttributes,
    })
}

fn check_bytes(file: &File, expected: &str) -> Result<Revision, ProjectError> {
    let before = revision(file)?;
    if before.size != expected.len() as u64 {
        return Err(ProjectError::SaveConflict);
    }
    let mut handle = file;
    handle.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    handle.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    let after = revision(file)?;
    if bytes != expected.as_bytes() || before != after {
        return Err(ProjectError::SaveConflict);
    }
    Ok(after)
}

fn plain_file(file: &File, revision: &Revision) -> Result<(), ProjectError> {
    // Reject links, readonly/hidden/system flags, encryption/compression,
    // sparse/recall and all unknown attributes instead of silently losing them.
    if revision.identity.links != 1
        || revision.attributes & !(FILE_ATTRIBUTE_NORMAL | FILE_ATTRIBUTE_ARCHIVE) != 0
    {
        return Err(ProjectError::SaveUnsupported);
    }
    // Only the default unnamed NTFS data stream is representable by this editor.
    // A small fixed buffer suffices for exactly that case; any failure fails closed.
    let mut buffer = [0u64; 64];
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStreamInfo,
            buffer.as_mut_ptr().cast(),
            size_of::<[u64; 64]>() as u32,
        )
    } == 0
    {
        return Err(ProjectError::SaveUnsupported);
    }
    let info = unsafe { &*buffer.as_ptr().cast::<FILE_STREAM_INFO>() };
    let expected: Vec<u16> = "::$DATA".encode_utf16().collect();
    if info.NextEntryOffset != 0 || info.StreamNameLength != (expected.len() * 2) as u32 {
        return Err(ProjectError::SaveUnsupported);
    }
    // SAFETY: the exact name length above fits within the 512-byte buffer.
    let actual = unsafe {
        std::slice::from_raw_parts(
            buffer
                .as_ptr()
                .cast::<u8>()
                .add(offset_of!(FILE_STREAM_INFO, StreamName))
                .cast::<u16>(),
            expected.len(),
        )
    };
    if actual != expected {
        return Err(ProjectError::SaveUnsupported);
    }
    let mut status = IO_STATUS_BLOCK::default();
    let mut ea = FILE_EA_INFORMATION::default();
    // SAFETY: synchronous regular file handle and fixed-size output buffers.
    let result = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle(),
            &mut status,
            (&mut ea as *mut FILE_EA_INFORMATION).cast(),
            size_of::<FILE_EA_INFORMATION>() as u32,
            FileEaInformation,
        )
    };
    if result < 0 {
        let error = unsafe { RtlNtStatusToDosError(result) };
        return Err(io::Error::from_raw_os_error(error as i32).into());
    }
    if ea.EaSize != 0 {
        return Err(ProjectError::SaveUnsupported);
    }
    Ok(())
}

// Recovery entries need the same single-stream, single-link file shape.
pub(in crate::projects) fn check_shape(file: &File) -> Result<(), ProjectError> {
    plain_file(file, &revision(file)?)
}

fn verify_name(dir: &PinnedDir, name: &OsStr, expected: FileIdentity) -> Result<(), ProjectError> {
    // No read of a second handle while the original mandatory byte-range lock
    // is held. Query identity with READ_ATTRIBUTES; file bytes use original.
    let current = dir
        .open_file(
            name,
            FileOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE),
        )
        .map_err(destination_error)?;
    if file_identity(&current)? != expected {
        return Err(ProjectError::SaveConflict);
    }
    Ok(())
}

pub(super) fn replace_text(
    root: &Path,
    relative: &Path,
    expected: &str,
    updated: &str,
) -> Result<(), ProjectError> {
    let (dir, name) = parent(root, relative).map_err(destination_error)?;
    let original = dir
        .open_file(
            name,
            FileOptions::new()
                .read(true)
                .write(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE),
        )
        .map_err(destination_error)?;
    original
        .try_lock()
        .map_err(|_| ProjectError::SaveConflict)?;
    let before = check_bytes(&original, expected)?;
    if expected == updated {
        original.sync_all()?;
        if check_bytes(&original, expected)? != before {
            return Err(ProjectError::SaveConflict);
        }
        return verify_name(&dir, name, before.identity);
    }
    plain_file(&original, &before)?;
    let security = SecuritySnapshot::read(&original)?;

    let mut temp = TemporaryFile::create(&dir)?;
    let temp_revision = revision(&temp.file)?;
    plain_file(&temp.file, &temp_revision)?;
    // The temp inherits the parent ACL. Only replace when all observable
    // owner/group/DACL/integrity/resource/trust metadata actually agree.
    // No write to a temp with different access rights or unverified shape.
    if SecuritySnapshot::read(&temp.file)? != security {
        return Err(ProjectError::SaveUnsupported);
    }
    temp.file.write_all(updated.as_bytes())?;
    // Preserve creation time and the supported DOS attributes. Last-write
    // time records the save, and ChangeTime is maintained by NTFS.
    let basic = FILE_BASIC_INFO {
        CreationTime: before.created,
        FileAttributes: before.attributes,
        ..Default::default()
    };
    if unsafe {
        SetFileInformationByHandle(
            temp.file.as_raw_handle(),
            FileBasicInfo,
            (&basic as *const FILE_BASIC_INFO).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    temp.seal()?;
    let prepared = revision(&temp.file)?;
    plain_file(&temp.file, &prepared)?;
    if prepared.created != before.created
        || prepared.attributes != before.attributes
        || SecuritySnapshot::read(&temp.file)? != security
    {
        return Err(ProjectError::SaveUnsupported);
    }
    if check_bytes(&original, expected)? != before || SecuritySnapshot::read(&original)? != security
    {
        return Err(ProjectError::SaveConflict);
    }
    plain_file(&original, &before)?;
    verify_name(&dir, name, before.identity)?;
    // FILE_SHARE_DELETE is required for NTFS replacement while the original
    // handle remains open. As in Linux, there is no namespace CAS against a
    // hostile external rename between this last identity check and replacement.
    // The pinned parent and handle-based source prevent following substituted links.
    temp.publish(&dir, name, true).map_err(destination_error)
}

/// Same-directory EXCL temporary. Holding a DELETE-capable handle with share
/// mode 0 makes the source stable and cleanup target exactly that handle.
pub(in crate::projects) struct TemporaryFile {
    pub(in crate::projects) file: File,
    sealed: Option<(Revision, SecuritySnapshot)>,
    published: bool,
}
impl TemporaryFile {
    pub(in crate::projects) fn create(dir: &PinnedDir) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..64 {
            let name = format!(
                ".msstudio-write-{}-{}.tmp",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            match dir.open_file_flags(
                OsStr::new(&name),
                FileOptions::new()
                    .read(true)
                    .write(true)
                    .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
                    .share_mode(0)
                    .create_new(true),
                FILE_FLAG_WRITE_THROUGH,
            ) {
                Ok(file) => {
                    return Ok(Self {
                        file,
                        sealed: None,
                        published: false,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::from(io::ErrorKind::AlreadyExists))
    }
    pub(in crate::projects) fn seal(&mut self) -> io::Result<()> {
        if file_identity(&self.file)?.links != 1 {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        self.file.sync_all()?;
        self.sealed = Some((revision(&self.file)?, SecuritySnapshot::read(&self.file)?));
        Ok(())
    }
    pub(in crate::projects) fn publish(
        mut self,
        dir: &PinnedDir,
        name: &OsStr,
        replace: bool,
    ) -> io::Result<()> {
        let Some((sealed_revision, sealed_security)) = &self.sealed else {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        };
        let current = revision(&self.file)?;
        if current.identity.links != 1
            || &current != sealed_revision
            || &SecuritySnapshot::read(&self.file)? != sealed_security
        {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        rename_file(&self.file, dir, name, replace)?;
        self.published = true;
        // The write-through handle is also flushed after publication. If the
        // flush fails, the journal remains; never delete the newly named file.
        self.file.sync_all()?;
        Ok(())
    }
}
impl Drop for TemporaryFile {
    fn drop(&mut self) {
        if !self.published {
            let _ = remove_file(&self.file);
        }
    }
}

#[cfg(test)]
mod tests;
