//! Событийное наблюдение за панелями сборки; события только подсказывают перечитать снимок.
//! Нет read/fs-операций в egui и нет фонового таймера в простое.
use super::{ProjectId, RootBinding};

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod timing;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WatchScope {
    pub project: ProjectId,
    pub binding: RootBinding,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WatchDirectory {
    Logs,
    Build,
}

#[derive(Clone, Debug)]
pub struct WatchEvent {
    pub scope: WatchScope,
    pub available: bool,
    /// Помимо дерева нужно повторно проверить метаданные JAR.
    pub artifacts: bool,
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod native;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod source;
#[cfg(windows)]
mod windows;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use native::DirectoryWatcher;

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests;

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub struct DirectoryWatcher;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
impl DirectoryWatcher {
    pub fn new(
        _directory: WatchDirectory,
        _wake: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    pub fn sync(&mut self, _scope: Option<WatchScope>) {}
    pub fn take(&self) -> Option<WatchEvent> {
        None
    }
}
