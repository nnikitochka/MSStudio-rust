//! Пассивный ограниченный поиск Java; выбор и запуск остаются отдельными действиями.
use std::{
    collections::HashSet,
    ffi::OsStr,
    path::{Path, PathBuf},
};

#[cfg(not(windows))]
use std::fs;

use super::RunSettingsError;

mod locations;
mod metadata;
#[cfg(windows)]
mod registry;
#[cfg(test)]
mod tests;

pub use metadata::JavaRelease;

const MAX_CANDIDATES: usize = 64;
const MAX_ENTRIES: usize = 512;
const MAX_ENTRIES_PER_LOCATION: usize = 128;
const MAX_PATH_BYTES: usize = 4096;
const MAX_LEGACY_READ: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JavaCandidate {
    pub path: PathBuf,
    pub label: String,
    pub release: Option<JavaRelease>,
}

fn java_name() -> &'static str {
    if cfg!(windows) { "java.exe" } else { "java" }
}

fn admissible(path: &Path) -> bool {
    path.as_os_str().len() <= MAX_PATH_BYTES && path.is_absolute() && local_disk(path)
}

#[cfg(not(windows))]
fn local_disk(_path: &Path) -> bool {
    true
}

#[cfg(windows)]
fn local_disk(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false;
    };
    let drive = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    // DRIVE_REMOVABLE=2, DRIVE_FIXED=3, DRIVE_CDROM=5, DRIVE_RAMDISK=6.
    // Unknown, missing and mapped network drives are not local installations.
    matches!(unsafe { GetDriveTypeW(drive.as_ptr()) }, 2 | 3 | 5 | 6)
}

fn named_java(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        if cfg!(windows) {
            name.eq_ignore_ascii_case(java_name())
        } else {
            name == OsStr::new(java_name())
        }
    })
}

fn executable_path(input: &Path, root: &Path) -> Result<PathBuf, RunSettingsError> {
    if !admissible(input) || input.starts_with(root) || !named_java(input) {
        return Err(RunSettingsError::Java);
    }
    #[cfg(windows)]
    let (_parent, _file) = {
        use crate::project_files::safe_open::windows::{FileOptions, PinnedDir, file_identity};
        let error = |_| RunSettingsError::Java;
        let root_dir = PinnedDir::open(root).map_err(error)?;
        let root_identity = file_identity(root_dir.handle()).map_err(error)?;
        // Проверяем исходные компоненты до canonicalize: локальная буква
        // не разрешает переход по junction/reparse в сетевой каталог.
        let parent =
            PinnedDir::open(input.parent().ok_or(RunSettingsError::Java)?).map_err(error)?;
        if parent.contains_identity(&root_identity).map_err(error)? {
            return Err(RunSettingsError::Java);
        }
        let file = parent
            .open_file(
                input.file_name().ok_or(RunSettingsError::Java)?,
                FileOptions::new().read(true),
            )
            .map_err(error)?;
        (parent, file)
    };
    let java = input.canonicalize().map_err(|_| RunSettingsError::Java)?;
    if !admissible(&java) || java.starts_with(root) {
        return Err(RunSettingsError::Java);
    }
    #[cfg(not(windows))]
    {
        let metadata = fs::metadata(&java).map_err(|_| RunSettingsError::Java)?;
        if !metadata.is_file() {
            return Err(RunSettingsError::Java);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return Err(RunSettingsError::Java);
            }
        }
    }
    Ok(java)
}

fn candidate_executable(path: &Path, root: &Path) -> Result<PathBuf, RunSettingsError> {
    if !admissible(path) || path.starts_with(root) {
        return Err(RunSettingsError::Java);
    }
    if named_java(path)
        && let Ok(java) = executable_path(path, root)
    {
        return Ok(java);
    }
    resolve_java_home(path, root, cfg!(target_os = "macos"))
}

fn resolve_java_home(
    path: &Path,
    root: &Path,
    mac_bundles: bool,
) -> Result<PathBuf, RunSettingsError> {
    let layouts: &[&str] = if mac_bundles {
        &["bin", "Home/bin", "Contents/Home/bin"]
    } else {
        &["bin"]
    };
    layouts
        .iter()
        .find_map(|layout| executable_path(&path.join(layout).join(java_name()), root).ok())
        .ok_or(RunSettingsError::Java)
}

fn describe(java: PathBuf, legacy_budget: &mut u64) -> JavaCandidate {
    let home = java.parent().and_then(Path::parent);
    let release = home.and_then(|home| metadata::read(home, legacy_budget));
    let label = match &release {
        Some(release) => format!(
            "{} {}",
            release.vendor.as_deref().unwrap_or("Java"),
            release.version
        ),
        None => {
            let name = home
                .and_then(Path::file_name)
                .map(|name| metadata::printable(&name.to_string_lossy()))
                .filter(|value| !value.is_empty());
            format!("{} (?)", name.as_deref().unwrap_or("Java"))
        }
    };
    JavaCandidate {
        path: java,
        label,
        release,
    }
}

/// Ручной выбор допускает локальный исполняемый файл даже без метаданных.
pub fn validate_local_java(path: &Path, root: &Path) -> Result<JavaCandidate, RunSettingsError> {
    let mut legacy_budget = MAX_LEGACY_READ;
    Ok(describe(
        candidate_executable(path, root)?,
        &mut legacy_budget,
    ))
}

pub fn sort_java_candidates(candidates: &mut [JavaCandidate]) {
    candidates.sort_by(|a, b| {
        b.release
            .as_ref()
            .map(|release| release.order())
            .cmp(&a.release.as_ref().map(|release| release.order()))
            .then_with(|| a.path.cmp(&b.path))
    });
}

/// Ограниченный обход известных путей на существующем файловом worker.
pub fn discover_java(root: &Path) -> Vec<JavaCandidate> {
    discover(locations::current(), root)
}

fn discover(locations: locations::Locations, root: &Path) -> Vec<JavaCandidate> {
    let mut scan = Scan {
        root,
        found: Vec::new(),
        seen: HashSet::new(),
        entries: MAX_ENTRIES,
        legacy_budget: MAX_LEGACY_READ,
    };
    for path in locations.exact {
        scan.add(&path);
    }
    for path in locations.installations {
        if scan.done() {
            break;
        }
        scan.installations(&path);
    }
    #[cfg(target_os = "macos")]
    for path in locations.brew {
        if scan.done() {
            break;
        }
        scan.brew(&path);
    }
    sort_java_candidates(&mut scan.found);
    scan.found
}

struct Scan<'a> {
    root: &'a Path,
    found: Vec<JavaCandidate>,
    seen: HashSet<PathBuf>,
    entries: usize,
    legacy_budget: u64,
}

impl Scan<'_> {
    fn done(&self) -> bool {
        self.entries == 0 || self.found.len() >= MAX_CANDIDATES
    }

    fn add(&mut self, input: &Path) -> bool {
        if self.found.len() >= MAX_CANDIDATES {
            return false;
        }
        let Ok(java) = candidate_executable(input, self.root) else {
            return false;
        };
        if !self.seen.insert(java.clone()) {
            return self.found.iter().any(|candidate| candidate.path == java);
        }
        let candidate = describe(java, &mut self.legacy_budget);
        // PATH is allowed to be a shim; it remains a separate launch choice.
        // An automatic recommendation needs passive installation metadata.
        if candidate.release.is_none() {
            return false;
        }
        self.found.push(candidate);
        true
    }

    fn checked_directory(&self, path: &Path) -> Option<PathBuf> {
        if !admissible(path) || path.starts_with(self.root) {
            return None;
        }
        // Preserve the registered-drive/no-reparse enumeration policy on Windows.
        #[cfg(windows)]
        let _pinned = crate::project_files::safe_open::windows::PinnedDir::open(path).ok()?;
        let real = path.canonicalize().ok()?;
        (admissible(&real) && !real.starts_with(self.root)).then_some(real)
    }

    fn installations(&mut self, path: &Path) {
        let Some(path) = self.checked_directory(path) else {
            return;
        };
        if self.add(&path) {
            return;
        }
        #[cfg(windows)]
        {
            use crate::project_files::safe_open::windows::{
                PinnedDir, entries::DirEntries, valid_name,
            };
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            };

            let Ok(dir) = PinnedDir::open(&path) else {
                return;
            };
            for entry in DirEntries::new(&dir).take(self.entries.min(MAX_ENTRIES_PER_LOCATION)) {
                if self.done() {
                    break;
                }
                self.entries -= 1;
                if let Ok(entry) = entry
                    && valid_name(&entry.name)
                    && entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
                    && entry.attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
                {
                    self.add(&dir.path().join(entry.name));
                }
            }
        }
        #[cfg(not(windows))]
        self.directories(&path, |scan, child| {
            scan.add(child);
        });
    }

    #[cfg(not(windows))]
    fn directories(&mut self, path: &Path, mut on_child: impl FnMut(&mut Self, &Path)) {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        for entry in entries.take(self.entries.min(MAX_ENTRIES_PER_LOCATION)) {
            if self.done() {
                break;
            }
            self.entries -= 1;
            if let Ok(entry) = entry
                && entry
                    .file_type()
                    .is_ok_and(|kind| kind.is_dir() || kind.is_symlink())
            {
                on_child(self, &entry.path());
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn brew(&mut self, path: &Path) {
        let Some(path) = self.checked_directory(path) else {
            return;
        };
        self.directories(&path, |scan, child| {
            let name = child.file_name().and_then(OsStr::to_str);
            if name.is_some_and(|name| name == "openjdk" || name.starts_with("openjdk@")) {
                scan.installations(&child.join("libexec"));
            }
        });
    }
}
