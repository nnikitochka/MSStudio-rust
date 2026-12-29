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

/// Подсказка, а не разрешение на чтение. Пути относятся к проверенной привязке
/// сборки; при потере точности индекс сверяется с существующим снимком дерева.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum HoconChanges {
    #[default]
    None,
    Paths(Vec<std::path::PathBuf>),
    Rescan,
}

impl HoconChanges {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn add(&mut self, path: std::path::PathBuf) {
        const MAX_HINTS: usize = 128;
        match self {
            Self::None => *self = Self::Paths(vec![path]),
            Self::Paths(paths) if !paths.contains(&path) => {
                if paths.len() < MAX_HINTS {
                    paths.push(path);
                } else {
                    *self = Self::Rescan;
                }
            }
            _ => {}
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn merge(&mut self, other: Self) {
        match other {
            Self::None => {}
            Self::Rescan => *self = Self::Rescan,
            Self::Paths(paths) if matches!(self, Self::None) => *self = Self::Paths(paths),
            Self::Paths(paths) => {
                for path in paths {
                    self.add(path);
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct WatchEvent {
    pub scope: WatchScope,
    pub available: bool,
    /// Помимо дерева нужно повторно проверить метаданные JAR.
    pub artifacts: bool,
    /// Запись содержимого не меняет дерево имён и не запускает его пересканирование.
    pub hocon_only: bool,
    pub hocon: HoconChanges,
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
