use std::{
    ffi::OsStr,
    fs::File,
    io,
    path::{Path, PathBuf},
};

use super::{Error, destination};

mod cleanup;

pub(super) struct Stage<'a> {
    target: &'a destination::Target,
    path: PathBuf,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    directory: rustix::fd::OwnedFd,
    #[cfg(windows)]
    directory: Option<crate::project_files::safe_open::windows::PinnedDir>,
}

impl<'a> Stage<'a> {
    pub(super) fn create(target: &'a destination::Target) -> Result<Self, Error> {
        target.check_parent()?;
        let mut builder = tempfile::Builder::new();
        builder.prefix(".msstudio-java-").disable_cleanup(true);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let (directory, path) = builder
            .make_in(target.parent(), |path| {
                use crate::project_files::safe_open::OPEN_DIRECTORY;
                use rustix::fs::{self, Mode};
                let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
                // Имя случайное, создание на закреплённом родителе: замена
                // выбранного пути ссылкой не перенаправит staging.
                fs::mkdirat(
                    target.parent_handle(),
                    name,
                    Mode::RUSR | Mode::WUSR | Mode::XUSR,
                )?;
                Ok(fs::openat(
                    target.parent_handle(),
                    name,
                    OPEN_DIRECTORY,
                    Mode::empty(),
                )?)
            })
            .map_err(|_| Error::Storage)?
            .into_parts();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let path = path.to_path_buf();
        #[cfg(windows)]
        let (path, directory) = {
            let (dir, path) = builder
                .make_in(target.parent(), |path| {
                    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
                    target.parent_handle().create_private_child(name)
                })
                .map_err(|_| Error::Storage)?
                .into_parts();
            (path.to_path_buf(), Some(dir))
        };
        let result = Self {
            target,
            path,
            directory,
        };
        result.check()?;
        Ok(result)
    }

    pub(super) fn check(&self) -> Result<(), Error> {
        self.target.check_parent()?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        check_identity(&self.path, &self.directory)?;
        Ok(())
    }

    pub(super) fn archive(&self) -> Result<File, Error> {
        self.check()?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use rustix::fs::{self, Mode, OFlags};
            let flags =
                OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let fd = fs::openat(&self.directory, "payload", flags, Mode::RUSR | Mode::WUSR)
                .map_err(|_| Error::Storage)?;
            Ok(fd.into())
        }
        #[cfg(windows)]
        {
            tempfile::tempfile_in(&self.path).map_err(|_| Error::Storage)
        }
    }

    pub(super) fn unpack(&self) -> Result<ExtractRoot, Error> {
        self.check()?;
        let path = self.path.join("unpack");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let directory = {
            use crate::project_files::safe_open::OPEN_DIRECTORY;
            use rustix::fs::{self, Mode};
            fs::mkdirat(
                &self.directory,
                "unpack",
                Mode::RUSR | Mode::WUSR | Mode::XUSR,
            )
            .map_err(|_| Error::Storage)?;
            fs::openat(&self.directory, "unpack", OPEN_DIRECTORY, Mode::empty())
                .map_err(|_| Error::Storage)?
        };
        #[cfg(windows)]
        let directory = self
            .directory
            .as_ref()
            .ok_or(Error::Destination)?
            .create_child("unpack".as_ref())
            .map_err(|_| Error::Storage)?;
        Ok(ExtractRoot { path, directory })
    }
}

impl Stage<'_> {
    pub(super) fn publication(
        &self,
        unpack: &ExtractRoot,
        installed: &Path,
    ) -> Result<Publication, Error> {
        self.check()?;
        unpack.check()?;
        let relative = installed
            .strip_prefix(unpack.path())
            .map_err(|_| Error::Destination)?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use rustix::{
                fs::{self, AtFlags, FileType},
                io::dup,
            };
            let (parent, name) = if relative.as_os_str().is_empty() {
                (
                    dup(&self.directory).map_err(|_| Error::Storage)?,
                    OsStr::new("unpack"),
                )
            } else {
                unpack.parent_of(relative).map_err(|_| Error::Destination)?
            };
            let stat = fs::statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|_| Error::Destination)?;
            if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
                return Err(Error::Destination);
            }
            Ok(Publication {
                parent,
                name: name.to_os_string(),
                identity: crate::project_files::file_identity::FileIdentity::from_stat(&stat),
            })
        }
        #[cfg(windows)]
        {
            use crate::project_files::safe_open::windows::{PinnedDir, file_identity};
            let relative = Path::new("unpack").join(relative);
            let dir = PinnedDir::open(installed).map_err(|_| Error::Destination)?;
            let identity = file_identity(dir.handle()).map_err(|_| Error::Destination)?;
            Ok(Publication { relative, identity })
        }
    }

    pub(super) fn publish(&self, source: Publication) -> Result<(), Error> {
        self.check()?;
        let dest = self.target.path().file_name().ok_or(Error::Destination)?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use rustix::fs::{self, AtFlags, RenameFlags};
            let stat = fs::statat(&source.parent, &source.name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|_| Error::Destination)?;
            if crate::project_files::file_identity::FileIdentity::from_stat(&stat)
                != source.identity
            {
                return Err(Error::Destination);
            }
            fs::renameat_with(
                &source.parent,
                source.name.as_os_str(),
                self.target.parent_handle(),
                dest,
                RenameFlags::NOREPLACE,
            )
            .map_err(|_| Error::Destination)
        }
        #[cfg(windows)]
        {
            use crate::project_files::safe_open::windows::{
                FileOptions, file_identity, rename_file,
            };
            use windows_sys::Win32::Storage::FileSystem::{
                DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            let stage = self.directory.as_ref().ok_or(Error::Destination)?;
            let (parent, name) =
                windows_parent_of(stage, &source.relative).map_err(|_| Error::Destination)?;
            let opened = parent
                .open_entry(
                    name,
                    FileOptions::new()
                        .access_mode(DELETE)
                        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE),
                    true,
                )
                .map_err(|_| Error::Destination)?;
            if file_identity(&opened).map_err(|_| Error::Destination)? != source.identity {
                return Err(Error::Destination);
            }
            rename_file(&opened, self.target.parent_handle(), dest, false)
                .map_err(|_| Error::Destination)
        }
    }
}

pub(super) struct Publication {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    parent: rustix::fd::OwnedFd,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    name: std::ffi::OsString,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    identity: crate::project_files::file_identity::FileIdentity,
    #[cfg(windows)]
    relative: PathBuf,
    #[cfg(windows)]
    identity: crate::project_files::safe_open::windows::FileIdentity,
}

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        let Some(name) = self.path.file_name() else {
            return;
        };
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let _ = cleanup::unix(&self.directory, self.target.parent_handle(), name);
        #[cfg(windows)]
        if let Some(directory) = self.directory.take() {
            let _ = cleanup::windows(directory, self.target.parent_handle(), name);
        }
    }
}

pub(super) struct ExtractRoot {
    path: PathBuf,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    directory: rustix::fd::OwnedFd,
    #[cfg(windows)]
    directory: crate::project_files::safe_open::windows::PinnedDir,
}

impl ExtractRoot {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn check(&self) -> Result<(), Error> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        check_identity(&self.path, &self.directory)?;
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn parent_of<'a>(
        &self,
        path: &'a Path,
    ) -> io::Result<(rustix::fd::OwnedFd, &'a std::ffi::OsStr)> {
        use crate::project_files::safe_open::OPEN_DIRECTORY;
        use rustix::fs::{self, Mode};
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let mut dir = fs::openat(&self.directory, ".", OPEN_DIRECTORY, Mode::empty())?;
        for component in path
            .parent()
            .ok_or(io::ErrorKind::InvalidInput)?
            .components()
        {
            let std::path::Component::Normal(part) = component else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            dir = fs::openat(&dir, part, OPEN_DIRECTORY, Mode::empty())?;
        }
        Ok((dir, name))
    }

    pub(super) fn mkdir(&self, path: &Path) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use rustix::fs::{self, Mode};
            let (parent, name) = self.parent_of(path)?;
            fs::mkdirat(&parent, name, Mode::RUSR | Mode::WUSR | Mode::XUSR)?;
            Ok(())
        }
        #[cfg(windows)]
        {
            let (parent, name) = windows_parent_of(&self.directory, path)?;
            parent.create_child(name).map(drop)
        }
    }

    pub(super) fn create_file(&self, path: &Path) -> io::Result<File> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use rustix::fs::{self, Mode, OFlags};
            let (parent, name) = self.parent_of(path)?;
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW;
            let fd = fs::openat(&parent, name, flags, Mode::RUSR | Mode::WUSR)?;
            Ok(fd.into())
        }
        #[cfg(windows)]
        {
            use crate::project_files::safe_open::windows::FileOptions;
            let (parent, name) = windows_parent_of(&self.directory, path)?;
            parent.open_file(name, FileOptions::new().write(true).create_new(true))
        }
    }

    pub(super) fn hard_link(&self, source: &Path, dest: &Path) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use rustix::fs::{self, AtFlags, FileType};
            let (source_dir, source_name) = self.parent_of(source)?;
            let meta = fs::statat(&source_dir, source_name, AtFlags::SYMLINK_NOFOLLOW)?;
            if FileType::from_raw_mode(meta.st_mode) != FileType::RegularFile {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let (dest_dir, dest_name) = self.parent_of(dest)?;
            fs::linkat(
                &source_dir,
                source_name,
                &dest_dir,
                dest_name,
                AtFlags::empty(),
            )?;
            Ok(())
        }
        #[cfg(windows)]
        {
            let (source_dir, source_name) = windows_parent_of(&self.directory, source)?;
            let (dest_dir, dest_name) = windows_parent_of(&self.directory, dest)?;
            std::fs::hard_link(
                source_dir.path().join(source_name),
                dest_dir.path().join(dest_name),
            )
        }
    }

    pub(super) fn symlink(&self, relative_target: &Path, dest: &Path) -> Result<(), Error> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let (dir, name) = self.parent_of(dest).map_err(|_| Error::Storage)?;
            rustix::fs::symlinkat(relative_target, &dir, name).map_err(|_| Error::Storage)
        }
        #[cfg(windows)]
        {
            // Windows ZIP от поставщиков не требует reparse points.
            let _ = (relative_target, dest);
            Err(Error::Unsupported)
        }
    }

    pub(super) fn ensure_link_target(&self, path: &Path, directory: bool) -> Result<(), Error> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use rustix::fs::{self, AtFlags, FileType};
            let (parent, name) = self.parent_of(path).map_err(|_| Error::Archive)?;
            let meta =
                fs::statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| Error::Archive)?;
            let expected = if directory {
                FileType::Directory
            } else {
                FileType::RegularFile
            };
            if FileType::from_raw_mode(meta.st_mode) != expected {
                return Err(Error::Archive);
            }
            Ok(())
        }
        #[cfg(windows)]
        {
            use crate::project_files::safe_open::windows::FileOptions;
            let (parent, name) =
                windows_parent_of(&self.directory, path).map_err(|_| Error::Archive)?;
            parent
                .open_entry(name, &mut FileOptions::new(), directory)
                .map(drop)
                .map_err(|_| Error::Archive)
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn check_identity(path: &Path, expected: &rustix::fd::OwnedFd) -> Result<(), Error> {
    use crate::project_files::safe_open::open_registered_root;
    use rustix::fs::fstat;
    let actual = open_registered_root(path).map_err(|_| Error::Destination)?;
    let actual = fstat(&actual).map_err(|_| Error::Destination)?;
    let expected = fstat(expected).map_err(|_| Error::Destination)?;
    if actual.st_dev != expected.st_dev || actual.st_ino != expected.st_ino {
        return Err(Error::Destination);
    }
    Ok(())
}

#[cfg(windows)]
fn windows_parent_of<'a>(
    base: &crate::project_files::safe_open::windows::PinnedDir,
    path: &'a Path,
) -> io::Result<(
    crate::project_files::safe_open::windows::PinnedDir,
    &'a OsStr,
)> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let mut parent = base.clone();
    for component in path
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)?
        .components()
    {
        let std::path::Component::Normal(part) = component else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        parent = parent.child(part)?;
    }
    Ok((parent, name))
}
