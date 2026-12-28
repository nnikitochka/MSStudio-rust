use std::{
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

use crate::project_files::file_identity::FileIdentity;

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
    protected: Vec<PathBuf>,
}

impl Target {
    pub(super) fn prepare(
        destination: &Path,
        server_root: &Path,
        protected_roots: &[PathBuf],
    ) -> Result<Self, Error> {
        if !valid_absolute(destination) {
            return Err(Error::Destination);
        }
        let name = destination.file_name().ok_or(Error::Destination)?;
        #[cfg(windows)]
        if !crate::project_files::safe_open::windows::valid_name(name) {
            return Err(Error::Destination);
        }
        let server_root = crate::project_files::safe_open::resolve_root(server_root)
            .map_err(|_| Error::Destination)?;
        let mut protected = vec![server_root.clone()];
        protected.extend_from_slice(protected_roots);
        protected.sort_unstable();
        protected.dedup();

        check_disjoint(destination, &protected)?;
        let parent = destination.parent().ok_or(Error::Destination)?;
        let parent_handle = open_parent(parent, &protected, true)?;
        let parent = parent.canonicalize().map_err(|_| Error::Destination)?;
        let path = parent.join(name);
        check_disjoint(&path, &protected)?;
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            _ => return Err(Error::Destination),
        }
        let result = Self {
            path,
            parent,
            parent_handle,
            server_root,
            protected,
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

    pub(super) fn check_parent(&self) -> Result<(), Error> {
        // Перед staging, распаковкой и публикацией вновь подтверждаем
        // физическую идентичность назначения и всех защищённых корней.
        // Не создаём каталоги при повторной проверке.
        crate::project_files::safe_open::resolve_root(&self.server_root)
            .map_err(|_| Error::Destination)?;
        let current = open_parent(&self.parent, &self.protected, false)?;
        if identity(&current)? != identity(&self.parent_handle)? {
            return Err(Error::Destination);
        }
        Ok(())
    }
}

fn valid_absolute(path: &Path) -> bool {
    path.is_absolute()
        && path.as_os_str().len() <= 4096
        && !path.components().any(|part| part == Component::ParentDir)
}

fn check_disjoint(destination: &Path, roots: &[PathBuf]) -> Result<(), Error> {
    for root in roots {
        if !valid_absolute(root) || destination.starts_with(root) || root.starts_with(destination) {
            return Err(Error::Destination);
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Boundary {
    Existing(FileIdentity),
    // Если каталог исчез, охраняем точку начала отсутствующей части.
    // Это не требует угадывать эквивалентность имён на самом томе.
    Missing(FileIdentity),
}

fn boundaries(roots: &[PathBuf]) -> Result<Vec<Boundary>, Error> {
    roots.iter().map(|root| identify_boundary(root)).collect()
}

fn check_boundaries(
    identity: FileIdentity,
    protected: &[Boundary],
    creating: bool,
) -> Result<(), Error> {
    if protected.iter().any(|boundary| match boundary {
        Boundary::Existing(root) => *root == identity,
        Boundary::Missing(root) => creating && *root == identity,
    }) {
        return Err(Error::Destination);
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn identity(parent: &Parent) -> Result<FileIdentity, Error> {
    rustix::fs::fstat(parent)
        .map(|stat| FileIdentity::from_stat(&stat))
        .map_err(|_| Error::Destination)
}

#[cfg(windows)]
fn identity(parent: &Parent) -> Result<FileIdentity, Error> {
    FileIdentity::from_file(parent.handle()).map_err(|_| Error::Destination)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_root(path: &Path) -> Result<(Parent, std::path::Components<'_>), Error> {
    use crate::project_files::safe_open::OPEN_DIRECTORY;
    use rustix::fs::{self, Mode};
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(Error::Destination);
    }
    let dir = fs::open("/", OPEN_DIRECTORY, Mode::empty()).map_err(|_| Error::Destination)?;
    Ok((dir, parts))
}

#[cfg(windows)]
fn open_root(path: &Path) -> Result<(Parent, std::path::Components<'_>), Error> {
    use crate::project_files::safe_open::windows::PinnedDir;
    use std::path::Prefix;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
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
    let parent = PinnedDir::open(Path::new(&format!(r"{}:\", char::from(letter))))
        .map_err(|_| Error::Destination)?;
    Ok((parent, parts))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_child(parent: &Parent, name: &std::ffi::OsStr) -> std::io::Result<Parent> {
    use crate::project_files::safe_open::OPEN_DIRECTORY;
    use rustix::fs::{self, Mode};
    Ok(fs::openat(parent, name, OPEN_DIRECTORY, Mode::empty())?)
}

#[cfg(windows)]
fn open_child(parent: &Parent, name: &std::ffi::OsStr) -> std::io::Result<Parent> {
    parent.child(name)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn create_child(parent: &Parent, name: &std::ffi::OsStr) -> Result<Parent, Error> {
    use rustix::{
        fs::{self, Mode},
        io::Errno,
    };
    match fs::mkdirat(parent, name, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(_) => return Err(Error::Destination),
    }
    open_child(parent, name).map_err(|_| Error::Destination)
}

#[cfg(windows)]
fn create_child(parent: &Parent, name: &std::ffi::OsStr) -> Result<Parent, Error> {
    match parent.create_child(name) {
        Ok(dir) => Ok(dir),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            open_child(parent, name).map_err(|_| Error::Destination)
        }
        Err(_) => Err(Error::Destination),
    }
}

fn identify_boundary(root: &Path) -> Result<Boundary, Error> {
    let (mut current, parts) = open_root(root)?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(Error::Destination);
        };
        match open_child(&current, name) {
            Ok(dir) => current = dir,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                // ENOENT разрешаем только при доказанном отсутствии первого
                // компонента; symlink/reparse/отказ доступа не считаем ENOENT.
                return Ok(Boundary::Missing(identity(&current)?));
            }
            Err(_) => return Err(Error::Destination),
        }
    }
    Ok(Boundary::Existing(identity(&current)?))
}

fn open_parent(path: &Path, roots: &[PathBuf], create: bool) -> Result<Parent, Error> {
    let mut protected = boundaries(roots)?;
    let (mut current, parts) = open_root(path)?;
    let mut ancestors = Vec::new();
    for part in parts {
        // Проверяем всех предков по физическому ID, в том числе иной регистр,
        // алиас тома или bind mount непосредственно зарегистрированного корня.
        let id = identity(&current)?;
        check_boundaries(id, &protected, false)?;
        ancestors.push(id);
        let Component::Normal(name) = part else {
            return Err(Error::Destination);
        };
        current = match open_child(&current, name) {
            Ok(dir) => dir,
            Err(error) if create && error.kind() == ErrorKind::NotFound => {
                // Перед созданием обновляем снимок: прежний отсутствующий
                // корень мог появиться, пока открывали цепочку предков.
                protected = boundaries(roots)?;
                for &ancestor in &ancestors {
                    check_boundaries(ancestor, &protected, false)?;
                }
                check_boundaries(id, &protected, true)?;
                create_child(&current, name)?
            }
            Err(_) => return Err(Error::Destination),
        };
    }
    // Даже при уже существующем родителе staging и окончательное имя
    // создаются именно здесь. Отсутствующий защищённый корень тоже важен.
    check_boundaries(identity(&current)?, &protected, true)?;
    Ok(current)
}
