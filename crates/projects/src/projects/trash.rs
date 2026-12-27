//! Хранилище системной корзины. Не удаляет содержимое файла окончательно и
//! не копирует между файловыми системами. Платформенный адаптер off UI thread.
use std::path::{Path, PathBuf};

use super::{DeleteFailure, EntryKind, Project, ProjectError};

#[cfg(target_os = "linux")]
#[path = "trash/linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "trash/windows.rs"]
mod platform;
#[cfg(any(target_os = "linux", windows))]
pub(super) use platform::TrashReceipt;
#[cfg(not(any(target_os = "linux", windows)))]
#[derive(Debug)]
pub(super) struct TrashReceipt;
use super::file_entry::FileStamp;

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
        #[cfg(any(target_os = "linux", windows))]
        {
            let data_home =
                crate::user_paths::data_local_dir().ok_or(ProjectError::DeleteTrashUnavailable)?;
            Ok(Self {
                data_home,
                volume_trash: true,
            })
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        Err(ProjectError::DeleteUnsupported)
    }

    pub(super) fn storage_path(&self) -> &Path {
        &self.data_home
    }

    pub(super) fn prepare_kind(
        &self,
        root: &Path,
        relative: &Path,
        project: &Project,
        kind: EntryKind,
    ) -> Result<FileStamp, ProjectError> {
        #[cfg(any(target_os = "linux", windows))]
        {
            platform::prepare_kind(self, root, relative, project, kind)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (root, relative, project, kind);
            Err(ProjectError::DeleteUnsupported)
        }
    }

    pub(super) fn move_kind(
        &self,
        root: &Path,
        relative: &Path,
        stamp: &FileStamp,
        project: &Project,
        kind: EntryKind,
    ) -> Result<Option<TrashReceipt>, DeleteFailure> {
        #[cfg(any(target_os = "linux", windows))]
        {
            platform::move_kind(self, root, relative, stamp, project, kind)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (root, relative, stamp, project, kind);
            Err(ProjectError::DeleteUnsupported.into())
        }
    }
}
