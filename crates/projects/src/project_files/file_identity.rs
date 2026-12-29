//! Физическая идентичность уже открытой записи. Без повторного открытия пути.
use std::{fs::File, io};

#[cfg(windows)]
pub(crate) mod windows;

/// Физический ID без версии, количества ссылок и mount ID. Последние
/// проверяются отдельно там, где задача требует более строгого сравнения.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct FileIdentity {
    device: u64,
    index: u128,
}

impl FileIdentity {
    /// Идентификация зарегистрированного корня через тот же закреплённый дескриптор,
    /// который служит границей доступа к файлам сборки.
    pub(crate) fn for_registered_root(path: &std::path::Path) -> io::Result<Self> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            Ok(Self::from_stat(&rustix::fs::fstat(
                super::safe_open::open_registered_root(path)?,
            )?))
        }
        #[cfg(windows)]
        {
            Self::from_file(super::safe_open::windows::PinnedDir::open(path)?.handle())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = path;
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    /// Не переоткрывает путь и не продлевает владение исходным дескриптором.
    pub(crate) fn from_file(file: &File) -> io::Result<Self> {
        #[cfg(unix)]
        {
            Ok(Self::from_metadata(&file.metadata()?))
        }
        #[cfg(windows)]
        {
            let identity = windows::for_file(file)?;
            Ok(Self::from_windows_id(identity.volume, identity.id))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = file;
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    #[cfg(unix)]
    pub(crate) fn from_metadata(metadata: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            device: metadata.dev(),
            index: u128::from(metadata.ino()),
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn from_stat(stat: &rustix::fs::Stat) -> Self {
        Self {
            // macOS имеет отличный тип dev_t; преобразование совпадает
            // с MetadataExt::dev, не сокращая значение идентификатора.
            #[allow(clippy::unnecessary_cast)]
            device: stat.st_dev as u64,
            index: u128::from(stat.st_ino),
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn from_fd(fd: impl rustix::fd::AsFd) -> io::Result<Self> {
        Ok(Self::from_stat(&rustix::fs::fstat(fd)?))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn from_linux_parts(device: (u32, u32), inode: u64) -> Self {
        Self {
            device: rustix::fs::makedev(device.0, device.1),
            index: u128::from(inode),
        }
    }

    #[cfg(any(windows, test))]
    pub(crate) fn from_windows_id(volume: u64, id: [u8; 16]) -> Self {
        Self {
            device: volume,
            index: u128::from_le_bytes(id),
        }
    }
}

#[cfg(test)]
mod tests;
