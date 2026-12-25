//! Общая физическая идентичность файловых записей (без операций корзины).
use super::ProjectError;
#[cfg(any(target_os = "linux", windows))]
pub(super) use platform::FileStamp;
use std::path::Path;
#[cfg(target_os = "linux")]
#[path = "file_entry/linux.rs"]
pub(super) mod platform;
#[cfg(windows)]
#[path = "file_entry/windows.rs"]
pub(super) mod platform;
#[cfg(not(any(target_os = "linux", windows)))]
#[derive(Debug, Eq, PartialEq)]
pub(super) struct FileStamp;
#[cfg(not(any(target_os = "linux", windows)))]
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
    pub inode: u128,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PhysicalEntry {
    pub file: PhysicalFile,
    pub parent: PhysicalFile,
}

pub(super) fn physical_entry(root: &Path, relative: &Path) -> Result<PhysicalEntry, ProjectError> {
    #[cfg(any(target_os = "linux", windows))]
    {
        platform::physical_entry(root, relative)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (root, relative);
        Err(ProjectError::DeleteUnsupported)
    }
}

pub(super) fn same_name(a: &std::ffi::OsStr, b: &std::ffi::OsStr) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CompareStringOrdinal(
                a: *const u16,
                a_len: i32,
                b: *const u16,
                b_len: i32,
                ignore_case: i32,
            ) -> i32;
        }
        let a: Vec<_> = a.encode_wide().collect();
        let b: Vec<_> = b.encode_wide().collect();
        // SAFETY: both UTF-16 buffers are valid for their explicit lengths.
        // A comparison failure is treated conservatively as a possible alias.
        matches!(
            unsafe {
                CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1)
            },
            0 | 2
        )
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

pub(super) fn cache_component(name: &std::ffi::OsStr) -> bool {
    #[cfg(windows)]
    {
        name.eq_ignore_ascii_case(super::BUILD_CACHE_DIR)
    }
    #[cfg(not(windows))]
    {
        name == super::BUILD_CACHE_DIR
    }
}
