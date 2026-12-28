use std::{
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

use super::Error;

#[cfg(any(target_os = "linux", target_os = "macos"))]
type Parent = rustix::fd::OwnedFd;
#[cfg(windows)]
type Parent = crate::project_files::safe_open::windows::PinnedDir;

pub(super) struct Target {
    path: PathBuf,
    parent: PathBuf,
    parent_handle: Parent,
    server_root: PathBuf,
}

impl Target {
    pub(super) fn prepare(destination: &Path, server_root: &Path) -> Result<Self, Error> {
        if !destination.is_absolute()
            || destination.as_os_str().len() > 4096
            || destination
                .components()
                .any(|part| part == Component::ParentDir)
        {
            return Err(Error::Destination);
        }
        let name = destination.file_name().ok_or(Error::Destination)?;
        #[cfg(windows)]
        if !crate::project_files::safe_open::windows::valid_name(name) {
            return Err(Error::Destination);
        }
        let server_root = crate::project_files::safe_open::resolve_root(server_root)
            .map_err(|_| Error::Destination)?;
        if destination.starts_with(&server_root) || server_root.starts_with(destination) {
            return Err(Error::Destination);
        }
        let parent = destination.parent().ok_or(Error::Destination)?;
        let parent_handle = open_create_parent(parent, &server_root)?;
        let parent = parent.canonicalize().map_err(|_| Error::Destination)?;
        let path = parent.join(name);
        if server_root.starts_with(&path) || path.starts_with(&server_root) {
            return Err(Error::Destination);
        }
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            _ => return Err(Error::Destination),
        }
        let result = Self {
            path,
            parent,
            parent_handle,
            server_root,
        };
        result.check_parent()?;
        Ok(result)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn parent(&self) -> &Path {
        &self.parent
    }

    pub(super) fn parent_handle(&self) -> &Parent {
        &self.parent_handle
    }

    pub(super) fn server_root(&self) -> &Path {
        &self.server_root
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn check_parent(&self) -> Result<(), Error> {
        use crate::project_files::safe_open::open_registered_root;
        use rustix::fs::fstat;
        let failed = |_| Error::Destination;
        let current = open_registered_root(&self.parent).map_err(|_| Error::Destination)?;
        let current = fstat(&current).map_err(failed)?;
        let parent = fstat(&self.parent_handle).map_err(failed)?;
        if current.st_dev != parent.st_dev || current.st_ino != parent.st_ino {
            return Err(Error::Destination);
        }
        Ok(())
    }

    #[cfg(windows)]
    pub(super) fn check_parent(&self) -> Result<(), Error> {
        // PinnedDir удерживает родителя и всех Win32-предков без FILE_SHARE_DELETE.
        let _guard = &self.parent_handle;
        Ok(())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_create_parent(path: &Path, server_root: &Path) -> Result<Parent, Error> {
    use crate::project_files::safe_open::{OPEN_DIRECTORY, open_registered_root};
    use rustix::{
        fs::{self, Mode},
        io::Errno,
    };
    let failed = |_| Error::Destination;
    let root = open_registered_root(server_root).map_err(|_| Error::Destination)?;
    let root = fs::fstat(&root).map_err(failed)?;
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(Error::Destination);
    }
    let mut current = fs::open("/", OPEN_DIRECTORY, Mode::empty()).map_err(failed)?;
    for part in parts {
        // Не создаём ни одного каталога внутри сборки даже при сравнении
        // нечувствительного к регистру тома или альтернативного mount.
        let stat = fs::fstat(&current).map_err(failed)?;
        if root.st_dev == stat.st_dev && root.st_ino == stat.st_ino {
            return Err(Error::Destination);
        }
        let Component::Normal(name) = part else {
            return Err(Error::Destination);
        };
        current = match fs::openat(&current, name, OPEN_DIRECTORY, Mode::empty()) {
            Ok(dir) => dir,
            Err(Errno::NOENT) => {
                match fs::mkdirat(&current, name, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(_) => return Err(Error::Destination),
                }
                fs::openat(&current, name, OPEN_DIRECTORY, Mode::empty()).map_err(failed)?
            }
            Err(_) => return Err(Error::Destination),
        };
    }
    let stat = fs::fstat(&current).map_err(failed)?;
    if root.st_dev == stat.st_dev && root.st_ino == stat.st_ino {
        return Err(Error::Destination);
    }
    Ok(current)
}

#[cfg(windows)]
fn open_create_parent(path: &Path, server_root: &Path) -> Result<Parent, Error> {
    use crate::project_files::safe_open::windows::{PinnedDir, file_identity};
    use std::path::Prefix;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let failed = |_| Error::Destination;
    let server = PinnedDir::open(server_root).map_err(failed)?;
    let root_identity = file_identity(server.handle()).map_err(failed)?;
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(Error::Destination);
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return Err(Error::Destination);
    };
    if parts.next() != Some(Component::RootDir) {
        return Err(Error::Destination);
    }
    let drive = [u16::from(letter), 58, 92, 0];
    // SAFETY: GetDriveTypeW читает нуль-терминированное имя корня диска.
    if !matches!(unsafe { GetDriveTypeW(drive.as_ptr()) }, 2 | 3 | 6) {
        return Err(Error::Destination);
    }
    let mut parent =
        PinnedDir::open(Path::new(&format!(r"{}:\", char::from(letter)))).map_err(failed)?;
    for part in parts {
        if parent.contains_identity(&root_identity).map_err(failed)? {
            return Err(Error::Destination);
        }
        let Component::Normal(name) = part else {
            return Err(Error::Destination);
        };
        parent = match parent.child(name) {
            Ok(dir) => dir,
            Err(error) if error.kind() == ErrorKind::NotFound => match parent.create_child(name) {
                Ok(dir) => dir,
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    parent.child(name).map_err(failed)?
                }
                Err(_) => return Err(Error::Destination),
            },
            Err(_) => return Err(Error::Destination),
        };
    }
    if parent.contains_identity(&root_identity).map_err(failed)? {
        return Err(Error::Destination);
    }
    Ok(parent)
}
