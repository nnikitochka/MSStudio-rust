//! Windows: проверяем права и тип открытых файлов; закреплённые каталоги
//! не позволяют перенаправить запись. Блокировка и compare-and-swap как на Unix.
use std::{
    ffi::{OsStr, c_void},
    fs::File,
    io::{self, Read, Write},
    path::Path,
    ptr::null_mut,
    sync::atomic::{AtomicU64, Ordering},
};

use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE, LocalFree},
    Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    },
    Storage::FileSystem::{DELETE, FILE_SHARE_READ},
};

use super::{CACHE_DIR, CacheSlot, FileStamp};
use crate::project_files::safe_open::windows::{
    FileOptions, PinnedDir, file_identity, remove_file, rename_file,
};

use crate::project_files::safe_open::windows_permissions::private_permissions;

struct Descriptor(*mut c_void);
impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

/// A new metadata directory must not inherit broad write permissions from a
/// shared server disk. Set a protected DACL at creation, never modify the
/// permissions of an existing directory. The pinned parent is already held.
fn create_private_cache(root: &PinnedDir) -> io::Result<()> {
    // Owner, SYSTEM and administrators have full rights, inherited by children.
    create_directory_with_dacl(root, "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
}

fn create_directory_with_dacl(root: &PinnedDir, sddl: &str) -> io::Result<()> {
    let sddl: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut descriptor = Descriptor(null_mut());
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor.0,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: descriptor owns the valid, self-relative security descriptor for this call.
    let _ = unsafe { root.create_child_with_security(OsStr::new(CACHE_DIR), descriptor.0.cast()) }?;
    Ok(())
}

fn open_cache(root: &PinnedDir, create: bool) -> io::Result<Option<PinnedDir>> {
    let name = OsStr::new(CACHE_DIR);
    let directory = match root.child(name) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound && create => {
            match create_private_cache(root) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            root.child(name)?
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    private_permissions(directory.handle())?;
    Ok(Some(directory))
}

fn checked_file(file: File) -> io::Result<File> {
    if file_identity(&file)?.links != 1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    private_permissions(&file)?;
    Ok(file)
}

fn read_at(directory: &PinnedDir, slot: CacheSlot<'_>) -> io::Result<Option<Vec<u8>>> {
    // Deny sharing for writers and renames while comparing the old data.
    let file = match directory.open_file(
        OsStr::new(slot.name),
        FileOptions::new().read(true).share_mode(FILE_SHARE_READ),
    ) {
        Ok(file) => checked_file(file)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if file.metadata()?.len() > slot.limit as u64 {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let mut bytes = Vec::new();
    file.take(slot.limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > slot.limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(Some(bytes))
}

pub(in crate::projects) fn read_slot(
    root: &Path,
    slot: CacheSlot<'_>,
) -> io::Result<Option<Vec<u8>>> {
    let root = PinnedDir::open(root)?;
    if let Some(expected) = slot.expected_root
        && crate::project_files::file_identity::FileIdentity::from_file(root.handle())? != expected
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let Some(directory) = open_cache(&root, false)? else {
        return Ok(None);
    };
    read_at(&directory, slot)
}

pub(in crate::projects) fn write_slot(
    root: &Path,
    slot: CacheSlot<'_>,
    expected: Option<&[u8]>,
    bytes: &[u8],
) -> io::Result<Option<FileStamp>> {
    if bytes.len() > slot.limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let root = PinnedDir::open(root)?;
    if let Some(expected) = slot.expected_root
        && crate::project_files::file_identity::FileIdentity::from_file(root.handle())? != expected
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let directory = open_cache(&root, true)?.ok_or(io::ErrorKind::NotFound)?;
    let lock_name = OsStr::new(slot.lock);
    let mut lock_options = FileOptions::new();
    lock_options.read(true).write(true).share_mode(0);
    let lock = checked_file(match directory.open_file(lock_name, &mut lock_options) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match directory.open_file(lock_name, lock_options.create_new(true)) {
                Ok(lock) => lock,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    directory.open_file(lock_name, lock_options.create_new(false))?
                }
                Err(error) => return Err(error),
            }
        }
        Err(error) => return Err(error),
    })?;
    // Nonblocking kernel lock; the exclusive handle itself also prevents
    // competing opens, including concurrent lock-file replacement.
    lock.try_lock()
        .map_err(|_| io::Error::from(io::ErrorKind::WouldBlock))?;
    if read_at(&directory, slot)?.as_deref() != expected {
        return Ok(None);
    }

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let file = (0..32)
        .find_map(|_| {
            let name = format!(
                ".cache-{}-{}.tmp",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            );
            let mut options = FileOptions::new();
            // DELETE is needed by handle-relative rename/removal. Keep the
            // freshly created temporary file exclusively open until publication.
            options
                .write(true)
                .read(true)
                .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
                .share_mode(0)
                .create_new(true);
            match directory.open_file(name.as_ref(), &mut options) {
                Ok(file) => Some(Ok(file)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => None,
                Err(error) => Some(Err(error)),
            }
        })
        .ok_or(io::ErrorKind::AlreadyExists)??;
    let result: io::Result<bool> = (|| {
        private_permissions(&file)?;
        if file_identity(&file)?.links != 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        (&file).write_all(bytes)?;
        file.sync_all()?;
        if read_at(&directory, slot)?.as_deref() != expected {
            return Ok(false);
        }
        // PinnedDir holds all ancestors against substitution. Only replace
        // a checked regular cache file, never an unexpectedly created entry.
        rename_file(&file, &directory, OsStr::new(slot.name), expected.is_some())?;
        Ok(true)
    })();
    if !matches!(result, Ok(true)) {
        let _ = remove_file(&file);
    }
    match result? {
        true => slot
            .expected_root
            .map(|_| FileStamp::for_file(&file))
            .transpose(),
        false => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{read_cache as read, write_cache as write};
    use super::*;
    use crate::projects::tests::TestArea;

    #[test]
    fn private_cache_writes_and_atomically_replaces_content() {
        let area = TestArea::new();
        let path = area.dir("server");
        write(&path, None, b"original").unwrap();
        assert_eq!(read(&path).unwrap().as_deref(), Some(&b"original"[..]));
        write(&path, Some(b"original"), b"new").unwrap();
        assert_eq!(read(&path).unwrap().as_deref(), Some(&b"new"[..]));
        write(&path, Some(b"original"), b"lost race").unwrap();
        assert_eq!(read(&path).unwrap().as_deref(), Some(&b"new"[..]));
        let names = std::fs::read_dir(path.join(CACHE_DIR))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(names.len(), 2);
    }

    #[test]
    fn rejects_existing_cache_with_world_writable_dacl() {
        let area = TestArea::new();
        let path = area.dir("server");
        let root = PinnedDir::open(&path).unwrap();
        create_directory_with_dacl(&root, "D:P(A;OICI;FA;;;WD)").unwrap();
        assert_eq!(
            read(&path).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            write(&path, None, b"ignored").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(std::fs::read_dir(path.join(CACHE_DIR)).unwrap().count(), 0);
    }
}
