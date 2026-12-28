//! Общие проверки и удержание приватных каталогов небольших кэшей приложения.
use std::{
    ffi::OsStr,
    fs, io,
    path::{Component, Path, PathBuf},
};

use crate::project_files::safe_open;

fn checked_component(part: &OsStr) -> io::Result<&OsStr> {
    let mut components = Path::new(part).components();
    if matches!(components.next(), Some(Component::Normal(name)) if name == part)
        && components.next().is_none()
    {
        Ok(part)
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

// Для Windows существующий PinnedDir удерживает цепочку без переименования.
// Для Unix каталог принадлежит текущему UID и не допускает чужой записи.
pub(crate) struct CacheDirectory {
    path: PathBuf,
    #[cfg(windows)]
    _pin: safe_open::windows::PinnedDir,
}

impl CacheDirectory {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn unix_private(meta: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn open_directory<P: AsRef<OsStr>>(
    base: &Path,
    parts: impl IntoIterator<Item = P>,
    create: bool,
) -> io::Result<CacheDirectory> {
    use std::os::unix::fs::DirBuilderExt;
    let mut current = base.to_owned();
    unix_private(&fs::symlink_metadata(&current)?)?;
    for part in parts {
        let part = checked_component(part.as_ref())?;
        let next = current.join(part);
        if create {
            match fs::DirBuilder::new().mode(0o700).create(&next) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        current = safe_open::resolve_root(&next)?;
        unix_private(&fs::symlink_metadata(&current)?)?;
    }
    Ok(CacheDirectory { path: current })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn verify_private_file(file: &fs::File) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    unix_private(&meta)?;
    if meta.nlink() != 1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn open_directory<P: AsRef<OsStr>>(
    base: &Path,
    parts: impl IntoIterator<Item = P>,
    create: bool,
) -> io::Result<CacheDirectory> {
    use safe_open::{windows::PinnedDir, windows_permissions::private_permissions};
    let mut current = PinnedDir::open(base)?;
    private_permissions(current.handle())?;
    for part in parts {
        let part = checked_component(part.as_ref())?;
        current = match current.child(part) {
            Ok(child) => child,
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                match current.create_private_child(part) {
                    Ok(child) => child,
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        current.child(part)?
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        private_permissions(current.handle())?;
    }
    Ok(CacheDirectory {
        path: current.path().to_owned(),
        _pin: current,
    })
}

#[cfg(windows)]
pub(crate) fn verify_private_file(file: &fs::File) -> io::Result<()> {
    if safe_open::windows::file_identity(file)?.links != 1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    safe_open::windows_permissions::private_permissions(file)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn open_directory<P: AsRef<OsStr>>(
    _: &Path,
    _: impl IntoIterator<Item = P>,
    _: bool,
) -> io::Result<CacheDirectory> {
    Err(io::ErrorKind::Unsupported.into())
}
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn verify_private_file(_: &fs::File) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
