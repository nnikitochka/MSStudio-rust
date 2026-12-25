//! Общая физическая идентичность файловых записей (без операций корзины).
use super::ProjectError;
#[cfg(target_os = "linux")]
pub(super) use linux::FileStamp;
use std::path::Path;
#[cfg(target_os = "linux")]
pub(super) mod linux;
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
