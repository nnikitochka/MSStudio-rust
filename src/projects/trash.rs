//! Хранилище системной корзины. Не удаляет содержимое файла окончательно и
//! не копирует между файловыми системами. Платформенный адаптер off UI thread.
use std::path::{Path, PathBuf};

use super::{DeleteFailure, Project, ProjectError};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(super) use linux::FileStamp;
#[cfg(not(target_os = "linux"))]
#[derive(Debug, Eq, PartialEq)]
pub(super) struct FileStamp;
#[cfg(not(target_os = "linux"))]
impl FileStamp {
    pub(super) fn physical(&self) -> PhysicalEntry {
        unreachable!("trash not supported")
    }
}

/// dev+inode, без mount ID: bind mount может давать другой путь к тому
/// же физическому файлу. Используем только для защиты/поиска alias.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PhysicalFile {
    pub device: (u32, u32),
    pub inode: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PhysicalEntry {
    pub file: PhysicalFile,
    pub parent: PhysicalFile,
}

pub(super) fn physical_entry(root: &Path, relative: &Path) -> Result<PhysicalEntry, ProjectError> {
    #[cfg(target_os = "linux")]
    {
        linux::physical_entry(root, relative)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, relative);
        Err(ProjectError::DeleteUnsupported)
    }
}

#[derive(Clone, Debug)]
pub struct TrashRepository {
    data_home: PathBuf,
    volume_trash: bool,
}

impl TrashRepository {
    /// Явно заданное XDG-хранилище; только корзина на том же mount.
    /// Используется для изолированных профилей и тестов, без обращения к
    /// общей корзине диска при несовпадении mount.
    pub fn home_only(data_home: PathBuf) -> Self {
        Self {
            data_home,
            volume_trash: false,
        }
    }

    pub fn default_local() -> Result<Self, ProjectError> {
        #[cfg(target_os = "linux")]
        {
            let absolute = |key| {
                std::env::var_os(key)
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
            };
            let data_home = absolute("XDG_DATA_HOME")
                .or_else(|| absolute("HOME").map(|home| home.join(".local/share")))
                .ok_or(ProjectError::DeleteTrashUnavailable)?;
            Ok(Self {
                data_home,
                volume_trash: true,
            })
        }
        #[cfg(not(target_os = "linux"))]
        Err(ProjectError::DeleteUnsupported)
    }

    pub(super) fn prepare(
        &self,
        root: &Path,
        relative: &Path,
        project: &Project,
    ) -> Result<FileStamp, ProjectError> {
        #[cfg(target_os = "linux")]
        {
            linux::prepare(self, root, relative, project)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (root, relative, project);
            Err(ProjectError::DeleteUnsupported)
        }
    }

    pub(super) fn move_file(
        &self,
        root: &Path,
        relative: &Path,
        stamp: &FileStamp,
        project: &Project,
    ) -> Result<(), DeleteFailure> {
        #[cfg(target_os = "linux")]
        {
            linux::move_file(self, root, relative, stamp, project)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (root, relative, stamp, project);
            Err(ProjectError::DeleteUnsupported.into())
        }
    }
}
