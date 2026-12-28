//! Удаление подтверждённой обычной записи через удерживаемый каталог.
//! Переиспользуем существующие идентификаторы, штамп и нативные адаптеры.
use std::{ffi::OsStr, fs::File, io, path::Path};

use crate::{
    local_metadata::private_cache::{CacheDirectory, verify_private_file},
    project_files::{file_identity::FileIdentity, safe_open},
    projects::artifact_stamp::FileStamp,
};

pub(super) struct Anchor {
    directory: CacheDirectory,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    native: rustix::fd::OwnedFd,
    #[cfg(windows)]
    native: safe_open::windows::PinnedDir,
    identity: FileIdentity,
}

impl Anchor {
    pub(super) fn new(directory: CacheDirectory) -> io::Result<Self> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let native = safe_open::open_registered_root(directory.path())?;
            let identity = FileIdentity::from_stat(&rustix::fs::fstat(&native)?);
            Ok(Self {
                directory,
                native,
                identity,
            })
        }
        #[cfg(windows)]
        {
            let native = safe_open::windows::PinnedDir::open(directory.path())?;
            let identity = FileIdentity::from_file(native.handle())?;
            Ok(Self {
                directory,
                native,
                identity,
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = directory;
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    pub(super) fn path(&self) -> &Path {
        self.directory.path()
    }

    pub(super) fn identity(&self) -> FileIdentity {
        self.identity
    }

    pub(super) fn revalidate(&self) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let current = FileIdentity::from_stat(&rustix::fs::fstat(
            safe_open::open_registered_root(self.path())?,
        )?);
        #[cfg(windows)]
        let current =
            FileIdentity::from_file(safe_open::windows::PinnedDir::open(self.path())?.handle())?;
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        return Err(io::ErrorKind::Unsupported.into());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        if current == self.identity {
            Ok(())
        } else {
            Err(io::ErrorKind::InvalidData.into())
        }
    }

    pub(super) fn visit_names(
        &self,
        mut visit: impl FnMut(&OsStr) -> io::Result<()>,
    ) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use std::os::unix::ffi::OsStrExt;
            let mut entries = rustix::fs::Dir::read_from(&self.native)?;
            while let Some(entry) = entries.read() {
                let entry = entry?;
                let bytes = entry.file_name().to_bytes();
                if !matches!(bytes, b"." | b"..") {
                    visit(OsStr::from_bytes(bytes))?;
                }
            }
            Ok(())
        }
        #[cfg(windows)]
        {
            for entry in safe_open::windows::entries::DirEntries::new(&self.native) {
                visit(&entry?.name)?;
            }
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = &mut visit;
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    fn open(&self, name: &str, deleting: bool) -> io::Result<File> {
        if !matches!(Path::new(name).components().next(), Some(std::path::Component::Normal(part)) if part == name)
            || Path::new(name).components().count() != 1
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let file = {
            use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
            let _ = deleting;
            let before = fs::statat(&self.native, name, AtFlags::SYMLINK_NOFOLLOW)?;
            let root = fs::fstat(&self.native)?;
            if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile
                || before.st_nlink != 1
                || before.st_dev != root.st_dev
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let opened = fs::openat(
                &self.native,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            let after = fs::fstat(&opened)?;
            if FileType::from_raw_mode(after.st_mode) != FileType::RegularFile
                || after.st_nlink != 1
                || FileIdentity::from_stat(&before) != FileIdentity::from_stat(&after)
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            File::from(opened)
        };
        #[cfg(windows)]
        let file = {
            use safe_open::windows::FileOptions;
            use windows_sys::Win32::Storage::FileSystem::{
                DELETE, FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            let mut options = FileOptions::new();
            if deleting {
                options
                    .access_mode(DELETE | FILE_GENERIC_READ)
                    .share_mode(FILE_SHARE_READ);
            } else {
                options
                    .read(true)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
            }
            let file = self.native.open_file(OsStr::new(name), &mut options)?;
            if safe_open::windows::file_identity(&file)?.volume
                != safe_open::windows::file_identity(self.native.handle())?.volume
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            file
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        return Err(io::ErrorKind::Unsupported.into());
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            verify_private_file(&file)?;
            Ok(file)
        }
    }

    pub(super) fn stamp(&self, name: &str) -> io::Result<FileStamp> {
        FileStamp::for_file(&self.open(name, false)?)
    }

    /// На Unix нет переносимого unlink по открытому fd: удерживаем
    /// проверенный приватный каталог, общий lock владельца и сверяем
    /// имя через statat непосредственно перед unlinkat (no-follow).
    /// На Windows удаляется открытый DELETE handle конкретной записи.
    pub(super) fn remove(&self, name: &str, expected: &FileStamp) -> io::Result<()> {
        let file = self.open(name, true)?;
        if &FileStamp::for_file(&file)? != expected {
            return Err(io::ErrorKind::InvalidData.into());
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use rustix::fs::{self, AtFlags, FileType};
            let current = fs::statat(&self.native, name, AtFlags::SYMLINK_NOFOLLOW)?;
            if FileType::from_raw_mode(current.st_mode) != FileType::RegularFile
                || current.st_nlink != 1
                || FileIdentity::from_stat(&current) != FileIdentity::from_file(&file)?
                || u64::try_from(current.st_size).ok() != Some(expected.len())
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            #[cfg(target_os = "linux")]
            if FileStamp::for_stat(&current).as_ref() != Some(expected) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            fs::unlinkat(&self.native, name, AtFlags::empty())?;
            Ok(())
        }
        #[cfg(windows)]
        {
            safe_open::windows::remove_file(&file)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}
