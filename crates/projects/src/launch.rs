//! Narrow filesystem operations shared with the native process launcher.
pub fn absolute_home_override() -> Option<std::path::PathBuf> {
    crate::user_paths::absolute_home_override()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn open_registered_root(path: &std::path::Path) -> std::io::Result<rustix::fd::OwnedFd> {
    crate::project_files::safe_open::open_registered_root(path)
}

#[cfg(windows)]
pub use windows::{DirectoryIdentity, PinnedDir, valid_name};

#[cfg(windows)]
mod windows {
    use crate::project_files::safe_open::windows as fs;
    use std::{ffi::OsStr, fs::File, io, path::Path};
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    pub struct PinnedDir(fs::PinnedDir);
    pub struct DirectoryIdentity(fs::FileIdentity);

    pub fn valid_name(name: &OsStr) -> bool {
        fs::valid_name(name)
    }

    impl PinnedDir {
        pub fn open_for_spawn(path: &Path) -> io::Result<Self> {
            fs::PinnedDir::open_for_spawn(path).map(Self)
        }
        pub fn path(&self) -> &Path {
            self.0.path()
        }
        pub fn identity(&self) -> io::Result<DirectoryIdentity> {
            fs::file_identity(self.0.handle()).map(DirectoryIdentity)
        }
        pub fn contains_identity(&self, identity: &DirectoryIdentity) -> io::Result<bool> {
            self.0.contains_identity(&identity.0)
        }
        /// Pin an existing file for read access without sharing writes or deletion.
        pub fn open_for_read(&self, name: &OsStr) -> io::Result<File> {
            self.0.open_file(
                name,
                fs::FileOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ),
            )
        }
    }
}
