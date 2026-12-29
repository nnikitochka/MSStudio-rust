use std::fs::{self, File, Metadata};
use std::io;
use std::path::{Component, Path, PathBuf};

#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
pub(crate) mod windows_permissions;

/// При регистрации один раз разрешаем путь, явно выбранный пользователем.
/// Ссылки вместо самого корня не допускаются.
pub(crate) fn resolve_root(path: &Path) -> io::Result<PathBuf> {
    let path: PathBuf = std::path::absolute(path)?.components().collect();
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.is_dir() || is_indirect(&metadata) {
        return Err(io::Error::from(io::ErrorKind::NotADirectory));
    }
    let canonical = fs::canonicalize(&path)?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use super::file_identity::FileIdentity;
        let opened = File::from(open_registered_root(&canonical)?);
        if FileIdentity::from_file(&opened)? != FileIdentity::from_metadata(&metadata) {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
    }
    #[cfg(windows)]
    {
        let original = windows::PinnedDir::open(&path)?;
        let resolved = windows::PinnedDir::open(&canonical)?;
        if windows::file_identity(original.handle())? != windows::file_identity(resolved.handle())?
        {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    check_registered_root(&canonical)?;
    Ok(canonical)
}

pub(crate) fn is_indirect(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

pub(crate) fn valid_relative_path(path: &Path) -> bool {
    let mut components = path.components().peekable();
    components.peek().is_some()
        && components.all(|component| match component {
            Component::Normal(name) => {
                #[cfg(windows)]
                {
                    windows::valid_name(name)
                }
                #[cfg(not(windows))]
                {
                    let _ = name;
                    true
                }
            }
            _ => false,
        })
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn check_registered_root(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || is_indirect(&metadata) || fs::canonicalize(path)? != path {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use unix::{OPEN_DIRECTORY, open_registered_root};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use std::io;
    use std::path::{Component, Path};

    use rustix::fd::OwnedFd;
    use rustix::fs::{self, Mode, OFlags};

    pub(crate) const OPEN_DIRECTORY: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);

    pub(crate) fn open_registered_root(path: &Path) -> io::Result<OwnedFd> {
        let mut components = path.components();
        if components.next() != Some(Component::RootDir) {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let mut directory = fs::open("/", OPEN_DIRECTORY, Mode::empty())?;
        // После регистрации реальный путь не должен перенаправляться даже
        // через симлинк, заменивший один из каталогов-предков.
        for component in components {
            let Component::Normal(name) = component else {
                return Err(io::Error::from(io::ErrorKind::InvalidInput));
            };
            directory = fs::openat(&directory, name, OPEN_DIRECTORY, Mode::empty())?;
        }
        Ok(directory)
    }
}

pub(crate) fn open_regular_file(root: &Path, relative_path: &Path) -> io::Result<File> {
    #[cfg(not(windows))]
    if !valid_relative_path(relative_path) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};

        let mut directory = open_registered_root(root)?;
        let mut parts = relative_path.iter().peekable();
        while let Some(name) = parts.next() {
            if parts.peek().is_some() {
                directory = fs::openat(&directory, name, OPEN_DIRECTORY, Mode::empty())?;
                continue;
            }
            let before = fs::statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
            if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile {
                return Err(io::Error::from(io::ErrorKind::InvalidInput));
            }
            // NONBLOCK не позволит зависнуть на FIFO, подменившем обычный файл.
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
            let fd = fs::openat(&directory, name, flags, Mode::empty())?;
            let after = fs::fstat(&fd)?;
            if FileType::from_raw_mode(after.st_mode) != FileType::RegularFile
                || super::file_identity::FileIdentity::from_stat(&before)
                    != super::file_identity::FileIdentity::from_stat(&after)
            {
                return Err(io::Error::from(io::ErrorKind::InvalidInput));
            }
            return Ok(File::from(fd));
        }
        Err(io::Error::from(io::ErrorKind::InvalidInput))
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

        open_windows_regular_file(root, relative_path, FILE_SHARE_READ | FILE_SHARE_WRITE)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        check_registered_root(root)?;
        let mut path = root.to_path_buf();
        let mut parts = relative_path.iter().peekable();
        while let Some(name) = parts.next() {
            path.push(name);
            let metadata = fs::symlink_metadata(&path)?;
            if is_indirect(&metadata) || fs::canonicalize(&path)? != path {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            if parts.peek().is_some() {
                if !metadata.is_dir() {
                    return Err(io::Error::from(io::ErrorKind::NotADirectory));
                }
            } else {
                if !metadata.is_file() {
                    return Err(io::Error::from(io::ErrorKind::InvalidInput));
                }
                // Как и read_dir, переносимые проверки не атомарны.
                let file = File::open(&path)?;
                if !file.metadata()?.is_file() || fs::canonicalize(&path)? != path {
                    return Err(io::Error::from(io::ErrorKind::InvalidInput));
                }
                return Ok(file);
            }
        }
        Err(io::Error::from(io::ErrorKind::InvalidInput))
    }
}

/// Чтение журнала не должно блокировать его ротацию. Вызывающий код
/// сверяет штамп открытого дескриптора и вновь открытого имени после чтения.
pub(crate) fn open_rotatable_file(root: &Path, relative_path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };

        open_windows_regular_file(
            root,
            relative_path,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        )
    }
    #[cfg(not(windows))]
    open_regular_file(root, relative_path)
}

#[cfg(windows)]
fn open_windows_regular_file(root: &Path, relative_path: &Path, share: u32) -> io::Result<File> {
    if !valid_relative_path(relative_path) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let mut dir = windows::PinnedDir::open(root)?;
    let mut parts = relative_path.iter().peekable();
    while let Some(name) = parts.next() {
        if parts.peek().is_some() {
            dir = dir.child(name)?;
        } else {
            return dir.open_file(
                name,
                windows::FileOptions::new().read(true).share_mode(share),
            );
        }
    }
    Err(io::Error::from(io::ErrorKind::InvalidInput))
}
