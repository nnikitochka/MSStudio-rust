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
    pub alias: bool,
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
    candidate_with_layout(path, root, cfg!(target_os = "macos"))
}

fn candidate_with_layout(
    path: &Path,
    root: &Path,
    mac_bundles: bool,
) -> Result<PathBuf, RunSettingsError> {
    if !admissible(path) || path.starts_with(root) {
        return Err(RunSettingsError::Java);
    }
    if named_java(path)
        && let Ok(java) = executable_path(path, root)
    {
        return Ok(java);
    }
    resolve_java_home(path, root, mac_bundles)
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

fn describe(java: PathBuf, root: &Path, legacy_budget: &mut u64) -> JavaCandidate {
    let home = java.parent().and_then(Path::parent);
    let release = home.and_then(|home| metadata::read(home, root, legacy_budget));
    let label = match &release {
        Some(release) => release.display_label(),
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
        alias: false,
        label,
        release,
    }
}

/// Ручной выбор допускает локальный исполняемый файл даже без метаданных.
pub fn validate_local_java(path: &Path, root: &Path) -> Result<JavaCandidate, RunSettingsError> {
    let mut legacy_budget = MAX_LEGACY_READ;
    Ok(describe(
        candidate_executable(path, root)?,
        root,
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
    discover(locations::current(root), root)
}

fn discover(locations: locations::Locations, root: &Path) -> Vec<JavaCandidate> {
    let mut scan = Scan {
        root,
        found: Vec::new(),
        seen: HashSet::new(),
        entries: MAX_ENTRIES,
        legacy_budget: MAX_LEGACY_READ,
        mac_bundles: cfg!(target_os = "macos"),
    };
    for path in locations.exact {
        scan.add(&path, true);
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
    mac_bundles: bool,
}

impl Scan<'_> {
    fn done(&self) -> bool {
        self.entries == 0 || self.found.len() >= MAX_CANDIDATES
    }

    fn add(&mut self, input: &Path, allow_alias: bool) -> bool {
        if self.found.len() >= MAX_CANDIDATES {
            return false;
        }
        let Ok(java) = candidate_with_layout(input, self.root, self.mac_bundles) else {
            return false;
        };
        let java = if self.mac_bundles {
            mac_release_home(&java, self.root).unwrap_or(java)
        } else {
            java
        };
        // Повторные aliases одного JDK не оплачивают ещё раз чтение release/rt.jar.
        let index = if self.seen.insert(java.clone()) {
            if !java
                .parent()
                .and_then(Path::parent)
                .is_some_and(|home| runtime_layout(home, self.root, self.mac_bundles))
            {
                return false;
            }
            let candidate = describe(java.clone(), self.root, &mut self.legacy_budget);
            if candidate.release.is_none() {
                return false;
            }
            self.found.push(candidate);
            self.found.len() - 1
        } else {
            let Some(index) = self
                .found
                .iter()
                .position(|row| !row.alias && row.path == java)
            else {
                return false;
            };
            index
        };
        if allow_alias
            && self.found.len() < MAX_CANDIDATES
            && let Some(alias) = installation_alias(input, &java, self.root, self.mac_bundles)
            && self.found.iter().all(|row| row.path != alias)
        {
            let mut item = self.found[index].clone();
            item.path = alias;
            item.alias = true;
            self.found.push(item);
        }
        true
    }

    fn installations(&mut self, original: &Path) {
        let Some(path) = checked_directory(original, self.root) else {
            return;
        };
        if self.add(original, true) {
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
                    self.add(&dir.path().join(entry.name), false);
                }
            }
        }
        #[cfg(not(windows))]
        self.directories(&path, |scan, child| {
            if let Some(name) = child.file_name() {
                // Перечисляли проверенный canonical каталог; только теперь
                // проверяем отдельный lexical кандидат на стабильную ссылку.
                scan.add(&original.join(name), true);
            }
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

    #[cfg(any(target_os = "macos", all(test, not(windows))))]
    fn brew(&mut self, original: &Path) {
        let Some(path) = checked_directory(original, self.root) else {
            return;
        };
        self.directories(&path, |scan, child| {
            // brew formulas are not limited to names starting with openjdk.
            if let Some(name) = child.file_name() {
                scan.installations(&original.join(name).join("libexec"));
            }
        });
    }
}

fn checked_directory(path: &Path, root: &Path) -> Option<PathBuf> {
    if !admissible(path) || path.starts_with(root) {
        return None;
    }
    #[cfg(windows)]
    let _pinned = crate::project_files::safe_open::windows::PinnedDir::open(path).ok()?;
    let real = path.canonicalize().ok()?;
    (admissible(&real) && !real.starts_with(root) && real.is_dir()).then_some(real)
}

fn runtime_layout(home: &Path, root: &Path, mac_bundles: bool) -> bool {
    use crate::project_files::safe_open::open_regular_file;
    // IDEA требует структуру JDK; MS Studio запускает и обычный JRE, и jlink.
    [
        "lib/modules",
        "lib/jrt-fs.jar",
        "jre/lib/rt.jar",
        "lib/rt.jar",
        "jre/lib/vm.jar",
    ]
    .into_iter()
    .any(|relative| open_regular_file(home, Path::new(relative)).is_ok())
        || ["modules/java.base", "classes"]
            .into_iter()
            .any(|relative| {
                checked_directory(&home.join(relative), root)
                    .is_some_and(|real| real.starts_with(home))
            })
        || (mac_bundles
            && home
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("Home"))
            && home.parent().is_some_and(|parent| {
                checked_directory(parent, root).is_some()
                    && open_regular_file(parent, Path::new("Classes/classes.jar")).is_ok()
            }))
}

// Некоторые SDKMAN Zulu на macOS имеют фасадный home с release-ссылкой.
// Разрешаем только настоящий разрешённый home с файлом release и launcher,
// не читаем произвольный файл и не подменяем явный ручной выбор.
#[cfg(not(windows))]
fn mac_release_home(java: &Path, root: &Path) -> Option<PathBuf> {
    let home = java.parent()?.parent()?;
    let release = home.join("release");
    if !fs::symlink_metadata(&release)
        .ok()?
        .file_type()
        .is_symlink()
    {
        return None;
    }
    let target = release.canonicalize().ok()?;
    if target.file_name()? != OsStr::new("release") {
        return None;
    }
    let real_home = checked_directory(target.parent()?, root)?;
    crate::project_files::safe_open::open_regular_file(&real_home, Path::new("release")).ok()?;
    let launcher = resolve_java_home(&real_home, root, true).ok()?;
    (launcher.parent()?.parent()? == real_home && runtime_layout(&real_home, root, true))
        .then_some(launcher)
}

#[cfg(windows)]
fn mac_release_home(_java: &Path, _root: &Path) -> Option<PathBuf> {
    None
}

// Отдельный selectable alias представляет именно перенаправление домашней
// папки JDK, не одиночный launcher-shim вроде /usr/bin/java.
#[cfg(not(windows))]
fn alias_home(path: &Path, canonical: &Path, root: &Path) -> bool {
    if !admissible(path)
        || path.starts_with(root)
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return false;
    }
    let (Some(home), Some(real_home)) = (
        path.parent().and_then(Path::parent),
        canonical.parent().and_then(Path::parent),
    ) else {
        return false;
    };
    home != real_home && checked_directory(home, root).as_deref() == Some(real_home)
}

#[cfg(not(windows))]
fn installation_alias(
    input: &Path,
    java: &Path,
    root: &Path,
    mac_bundles: bool,
) -> Option<PathBuf> {
    // PATH может указывать в bin стабильного alias home. Нельзя считать
    // отдельную ссылку /usr/bin/java перенаправлением всей установки.
    let input = if named_java(input) {
        let bin = input.parent()?;
        if bin.file_name()? != OsStr::new("bin") {
            return None;
        }
        bin.parent()?
    } else {
        input
    };
    // Не повторяем чтение метаданных или архива: только сравниваем путь к
    // уже подтверждённому бинарнику. Для обычной установки это O(1).
    let layouts: &[&str] = if mac_bundles {
        &["bin", "Home/bin", "Contents/Home/bin"]
    } else {
        &["bin"]
    };
    for layout in layouts {
        let path = input.join(layout).join(java_name());
        if alias_home(&path, java, root)
            && executable_path(&path, root).is_ok_and(|resolved| resolved == java)
        {
            return Some(path);
        }
    }
    None
}

#[cfg(windows)]
fn installation_alias(
    _input: &Path,
    _java: &Path,
    _root: &Path,
    _mac_bundles: bool,
) -> Option<PathBuf> {
    None
}

/// Повторно разрешаем только настоящий alias локальной Java за пределами
/// сборки. На Windows прежняя гарантия no-reparse не допускает такие пути.
#[cfg(not(windows))]
fn confirmed_alias(path: &Path, root: &Path) -> Result<(PathBuf, JavaRelease), RunSettingsError> {
    let java = executable_path(path, root)?;
    if !alias_home(path, &java, root) {
        return Err(RunSettingsError::Java);
    }
    let home = java
        .parent()
        .and_then(Path::parent)
        .ok_or(RunSettingsError::Java)?;
    if !runtime_layout(home, root, cfg!(target_os = "macos")) {
        return Err(RunSettingsError::Java);
    }
    let mut budget = MAX_LEGACY_READ;
    let release = metadata::read(home, root, &mut budget).ok_or(RunSettingsError::Java)?;
    Ok((java, release))
}

#[cfg(not(windows))]
pub fn resolve_alias_java(path: &Path, root: &Path) -> Result<PathBuf, RunSettingsError> {
    confirmed_alias(path, root).map(|(target, _)| target)
}

#[cfg(not(windows))]
pub fn validate_alias_java(path: &Path, root: &Path) -> Result<JavaCandidate, RunSettingsError> {
    let (_, release) = confirmed_alias(path, root)?;
    Ok(JavaCandidate {
        path: path.to_path_buf(),
        alias: true,
        label: release.display_label(),
        release: Some(release),
    })
}

#[cfg(windows)]
pub fn resolve_alias_java(_path: &Path, _root: &Path) -> Result<PathBuf, RunSettingsError> {
    Err(RunSettingsError::Java)
}

#[cfg(windows)]
pub fn validate_alias_java(_path: &Path, _root: &Path) -> Result<JavaCandidate, RunSettingsError> {
    Err(RunSettingsError::Java)
}
