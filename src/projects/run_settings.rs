//! Настройки конкретной сборки; аргументы — отдельные строки argv, не shell.
use serde::{Deserialize, Serialize};
use std::{
    env,
    path::{Path, PathBuf},
};

#[cfg(any(not(windows), test))]
use std::fs;

pub const MIN_MEMORY_MB: u32 = 128;
pub const MAX_MEMORY_MB: u32 = 65536;
pub const MEMORY_STEP_MB: u32 = 128;
pub const MAX_RUN_ROWS: usize = 64;
pub const MAX_RUN_ROW_BYTES: usize = 4096;
const MAX_RUN_ARGUMENT_BYTES: usize = 16 * 1024;
const MAX_JAVA_CANDIDATES: usize = 64;
const MAX_DISCOVERY_DIRS: usize = 128;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryUnit {
    #[default]
    Mb,
    Gb,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeapSize {
    pub enabled: bool,
    pub mb: u32,
    pub unit: MemoryUnit,
}
impl HeapSize {
    fn valid(self) -> bool {
        (MIN_MEMORY_MB..=MAX_MEMORY_MB).contains(&self.mb)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JavaRuntime {
    #[default]
    Path,
    Local(#[serde(with = "super::stored_path")] PathBuf),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerRunSettings {
    pub initial: HeapSize,
    pub maximum: HeapSize,
    pub jvm: Vec<String>,
    pub program: Vec<String>,
    pub java: JavaRuntime,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunSettingsError {
    Memory,
    Arguments,
    Java,
}

impl Default for ServerRunSettings {
    fn default() -> Self {
        Self {
            initial: HeapSize {
                enabled: false,
                mb: 1024,
                unit: MemoryUnit::Mb,
            },
            maximum: HeapSize {
                enabled: true,
                mb: 2048,
                unit: MemoryUnit::Mb,
            },
            jvm: Vec::new(),
            program: Vec::new(),
            java: JavaRuntime::Path,
        }
    }
}

impl ServerRunSettings {
    /// Старые сборки без записи сохраняют прежний запуск без heap-флагов.
    pub fn legacy() -> Self {
        let mut settings = Self::default();
        settings.maximum.enabled = false;
        settings
    }

    /// Пустые строки — профиль ядра; Xms/Xmx принадлежат только регуляторам.
    /// Перед сохранением нормализуем только края строк, не содержание/порядок.
    pub fn clean(mut self) -> Result<Self, RunSettingsError> {
        self.validate_draft()?;
        for rows in [&mut self.jvm, &mut self.program] {
            for row in rows.iter_mut() {
                *row = row.trim().to_owned();
            }
            rows.retain(|row| !row.is_empty());
        }
        self.jvm.retain(|row| !memory_flag(row));
        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> Result<(), RunSettingsError> {
        self.validate_draft()?;
        if self
            .jvm
            .iter()
            .chain(&self.program)
            .any(|r| r.is_empty() || r.trim() != r)
            || self.jvm.iter().any(|row| memory_flag(row))
        {
            return Err(RunSettingsError::Arguments);
        }
        Ok(())
    }

    /// Проверка черновика без клонирования строк/IO в кадре UI.
    pub fn validate_draft(&self) -> Result<(), RunSettingsError> {
        if !self.initial.valid()
            || !self.maximum.valid()
            || (self.initial.enabled && self.maximum.enabled && self.initial.mb > self.maximum.mb)
        {
            return Err(RunSettingsError::Memory);
        }
        if self.jvm.len() > MAX_RUN_ROWS
            || self.program.len() > MAX_RUN_ROWS
            || self
                .jvm
                .iter()
                .chain(&self.program)
                .any(|r| r.len() > MAX_RUN_ROW_BYTES || r.contains('\0'))
            || self
                .jvm
                .iter()
                .map(|r| r.trim())
                .filter(|row| !memory_flag(row))
                .chain(self.program.iter().map(|row| row.trim()))
                .map(str::len)
                .sum::<usize>()
                > MAX_RUN_ARGUMENT_BYTES
            || self
                .jvm
                .iter()
                .map(|row| row.trim())
                .any(|row| !row.is_empty() && !memory_flag(row) && !jvm_option(row))
        {
            return Err(RunSettingsError::Arguments);
        }
        if let JavaRuntime::Local(path) = &self.java
            && (!path.is_absolute()
                || path.as_os_str().len() > MAX_RUN_ROW_BYTES
                || path
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir)))
        {
            return Err(RunSettingsError::Java);
        }
        Ok(())
    }

    pub fn jvm_arguments(&self) -> Vec<String> {
        let mut result = Vec::with_capacity(self.jvm.len() + 2);
        if self.initial.enabled {
            result.push(format!("-Xms{}m", self.initial.mb));
        }
        if self.maximum.enabled {
            result.push(format!("-Xmx{}m", self.maximum.mb));
        }
        result.extend(self.jvm.iter().cloned());
        result
    }
}

fn memory_flag(value: &str) -> bool {
    value.starts_with("-Xms") || value.starts_with("-Xmx")
}

// Standalone option rows may never consume the fixed following -jar token or
// select a different main class/module/source/argfile. User JVM options such
// as -D, -XX and explicit agents are still trusted code configuration.
fn jvm_option(value: &str) -> bool {
    if value.contains('\n') || value.contains('\r') {
        return false;
    }
    [
        "-D",
        "-X",
        "-javaagent:",
        "-agentlib:",
        "-agentpath:",
        "-verbose:",
        "-ea:",
        "-da:",
        "-enableassertions:",
        "-disableassertions:",
    ]
    .iter()
    .any(|prefix| {
        value
            .strip_prefix(prefix)
            .is_some_and(|tail| !tail.is_empty())
    }) || matches!(
        value,
        "-server"
            | "-client"
            | "-ea"
            | "-da"
            | "-esa"
            | "-dsa"
            | "-enableassertions"
            | "-disableassertions"
            | "-enablesystemassertions"
            | "-disablesystemassertions"
            | "-verbose"
            | "-showversion"
            | "--enable-preview"
    ) || [
        "--add-opens=",
        "--add-exports=",
        "--add-reads=",
        "--add-modules=",
        "--limit-modules=",
        "--enable-native-access=",
        "--illegal-access=",
    ]
    .iter()
    .any(|prefix| {
        value
            .strip_prefix(prefix)
            .is_some_and(|tail| !tail.is_empty())
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JavaCandidate {
    pub path: PathBuf,
    pub label: String,
}

#[cfg(not(windows))]
fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        fs::metadata(path).is_ok_and(|m| m.is_file())
    }
}

#[cfg(windows)]
fn local_disk(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
}

pub fn validate_local_java(path: &Path, root: &Path) -> Result<JavaCandidate, RunSettingsError> {
    #[cfg(windows)]
    if !local_disk(path) {
        return Err(RunSettingsError::Java);
    }
    if !path.is_absolute() || path.starts_with(root) {
        return Err(RunSettingsError::Java);
    }
    let input = if path.is_dir() {
        let home = if cfg!(target_os = "macos") && path.join("Contents/Home/bin").is_dir() {
            path.join("Contents/Home")
        } else {
            path.to_owned()
        };
        home.join("bin").join(java_name())
    } else {
        path.to_owned()
    };
    #[cfg(windows)]
    let named_java = input
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(java_name()));
    #[cfg(not(windows))]
    let named_java = input.file_name() == Some(std::ffi::OsStr::new(java_name()));
    if !named_java {
        return Err(RunSettingsError::Java);
    }
    let java = input.canonicalize().map_err(|_| RunSettingsError::Java)?;
    #[cfg(windows)]
    {
        use crate::project_files::safe_open::windows::{FileOptions, PinnedDir, file_identity};
        let error = |_| RunSettingsError::Java;
        let root_dir = PinnedDir::open(root).map_err(error)?;
        let root_identity = file_identity(root_dir.handle()).map_err(error)?;
        let parent =
            PinnedDir::open(java.parent().ok_or(RunSettingsError::Java)?).map_err(error)?;
        if parent.contains_identity(&root_identity).map_err(error)? {
            return Err(RunSettingsError::Java);
        }
        // Metadata discovery is not execution. Reject reparse/nonregular files
        // at the final name too; launch re-pins with stricter share flags.
        parent
            .open_file(
                java.file_name().ok_or(RunSettingsError::Java)?,
                FileOptions::new().read(true),
            )
            .map_err(error)?;
    }
    #[cfg(not(windows))]
    if java.starts_with(root) || !executable(&java) {
        return Err(RunSettingsError::Java);
    }
    let home = java.parent().and_then(Path::parent);
    let label = home.and_then(release_label).unwrap_or_else(|| {
        let name = home
            .and_then(Path::file_name)
            .map(|name| printable(&name.to_string_lossy()))
            .unwrap_or_default();
        if name.is_empty() {
            "Java (?)".into()
        } else {
            format!("{name} (?)")
        }
    });
    Ok(JavaCandidate { path: java, label })
}
fn printable(value: &str) -> String {
    value.chars().filter(|c| !c.is_control()).take(80).collect()
}

fn release_label(home: &Path) -> Option<String> {
    use std::io::Read;
    const MAX_RELEASE: usize = 16 * 1024;
    #[cfg(windows)]
    let file = {
        use crate::project_files::safe_open::windows::{FileOptions, PinnedDir};
        PinnedDir::open(home)
            .ok()?
            .open_file(
                std::ffi::OsStr::new("release"),
                FileOptions::new().read(true),
            )
            .ok()?
    };
    #[cfg(not(windows))]
    let file = {
        let path = home.join("release");
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // A malicious/nonstandard release FIFO must not block directory discovery.
            options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        }
        if !fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        let file = options.open(path).ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        file
    };
    let mut content = Vec::new();
    file.take((MAX_RELEASE + 1) as u64)
        .read_to_end(&mut content)
        .ok()?;
    if content.len() > MAX_RELEASE {
        return None;
    }
    let content = std::str::from_utf8(&content).ok()?;
    let field = |key| {
        content
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once('=')?;
                (name == key).then(|| printable(value.trim().trim_matches('"')))
            })
            .filter(|value| !value.is_empty())
    };
    let version = field("JAVA_VERSION")?;
    Some(match field("IMPLEMENTOR") {
        Some(implementor) => format!("{implementor} {version}"),
        None => format!("Java {version}"),
    })
}

fn java_name() -> &'static str {
    if cfg!(windows) { "java.exe" } else { "java" }
}

/// Никакого java -version или установки: ограниченный обход известных
/// каталогов, только после открытия диалога на файловом worker.
pub fn discover_java(root: &Path) -> Vec<JavaCandidate> {
    let mut candidates = Vec::new();
    let mut add = |path: PathBuf| {
        if candidates.len() < MAX_JAVA_CANDIDATES
            && let Ok(candidate) = validate_local_java(&path, root)
            && !candidates
                .iter()
                .any(|existing: &JavaCandidate| existing.path == candidate.path)
        {
            candidates.push(candidate);
        }
    };
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths).take(MAX_DISCOVERY_DIRS) {
            if dir.is_absolute() && !dir.starts_with(root) {
                add(dir.join(java_name()));
            }
        }
    }
    if let Some(home) = env::var_os("JAVA_HOME") {
        add(PathBuf::from(home));
    }
    #[cfg(windows)]
    {
        // At most one directory level below known installation roots;
        // no disk search, registry walk, background polling or java -version.
        let mut dirs = Vec::new();
        for variable in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            if let Some(base) = env::var_os(variable)
                .map(PathBuf::from)
                .filter(|p| local_disk(p))
            {
                for vendor in [
                    "Java",
                    "Eclipse Adoptium",
                    "Microsoft",
                    "BellSoft",
                    "Azul Systems",
                    "Amazon Corretto",
                    "Semeru",
                    "RedHat",
                ] {
                    dirs.push(base.join(vendor));
                }
            }
        }
        if let Some(home) = env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .filter(|p| local_disk(p))
        {
            dirs.push(home.join(".jdks"));
        }
        dirs.sort();
        dirs.dedup();
        let mut remaining = MAX_DISCOVERY_DIRS;
        for dir in dirs {
            if remaining == 0 {
                break;
            }
            if dir.starts_with(root) {
                continue;
            }
            // Reject reparse roots before enumerating, then validate each
            // candidate independently (only a trusted local JDK is shown).
            let Ok(pinned) = crate::project_files::safe_open::windows::PinnedDir::open(&dir) else {
                continue;
            };
            use crate::project_files::safe_open::windows::{entries::DirEntries, valid_name};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            };
            for entry in DirEntries::new(&pinned).take(remaining) {
                remaining -= 1;
                if let Ok(entry) = entry
                    && valid_name(&entry.name)
                    && entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
                    && entry.attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
                {
                    add(pinned.path().join(entry.name));
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let mut dirs = vec![
            PathBuf::from("/usr/lib/jvm"),
            PathBuf::from("/Library/Java/JavaVirtualMachines"),
        ];
        if let Some(home) = env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            dirs.push(home.join(".jdks"));
            dirs.push(home.join(".sdkman/candidates/java"));
        }
        for dir in dirs {
            if dir.starts_with(root) {
                continue;
            }
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.take(MAX_DISCOVERY_DIRS).flatten() {
                    let path = entry.path();
                    add(path.clone());
                    if cfg!(target_os = "macos") {
                        add(path.join("Contents/Home"));
                    }
                }
            }
        }
    }
    candidates.sort_by(|a, b| a.path.cmp(&b.path));
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn heap_and_exact_row_arguments() {
        let mut settings = ServerRunSettings::default();
        settings.initial.enabled = true;
        settings.jvm = vec![
            " -Dtitle=value with spaces ".into(),
            "-Xmx9999m".into(),
            "-ea".into(),
            "".into(),
        ];
        settings.program = vec![" --a two words ".into(), "x".into(), "x".into()];
        let settings = settings.clean().unwrap();
        assert_eq!(
            settings.jvm_arguments(),
            ["-Xms1024m", "-Xmx2048m", "-Dtitle=value with spaces", "-ea"]
        );
        assert_eq!(settings.program, ["--a two words", "x", "x"]);
        assert_eq!(
            serde_json::from_str::<ServerRunSettings>(&serde_json::to_string(&settings).unwrap())
                .unwrap(),
            settings
        );
    }
    #[test]
    fn rejects_launcher_switches_and_invalid_heap() {
        for row in [
            "-jar",
            "--module=m/C",
            "-m",
            "@file",
            "Main",
            "-cp",
            "--source=21",
            "--class-path=x",
            "--add-opens",
        ] {
            let settings = ServerRunSettings {
                jvm: vec![row.into()],
                ..Default::default()
            };
            assert_eq!(settings.clean(), Err(RunSettingsError::Arguments), "{row}");
        }
        let mut settings = ServerRunSettings::default();
        settings.initial.enabled = true;
        settings.initial.mb = 4096;
        assert_eq!(settings.validate(), Err(RunSettingsError::Memory));
    }
    #[cfg(windows)]
    #[test]
    fn windows_java_discovery_is_case_insensitive_and_excludes_registered_root() {
        use super::super::tests::TestArea;
        let area = TestArea::new();
        let home = area.dir("jdk");
        fs::create_dir(home.join("bin")).unwrap();
        let java = home.join("bin/JAVA.EXE");
        fs::write(&java, b"synthetic metadata-only fixture").unwrap();
        fs::write(
            home.join("release"),
            b"JAVA_VERSION=\"25\"\nIMPLEMENTOR=\"Fixture\"\n",
        )
        .unwrap();
        let root = area.dir("server");
        assert_eq!(
            validate_local_java(&java, &root).unwrap().label,
            "Fixture 25"
        );
        fs::create_dir(root.join("bin")).unwrap();
        let untrusted = root.join("bin/java.exe");
        fs::write(&untrusted, b"not executed").unwrap();
        assert_eq!(
            validate_local_java(&area.dir("SERVER").join("bin/JAVA.EXE"), &root),
            Err(RunSettingsError::Java)
        );
        fs::remove_file(home.join("release")).unwrap();
        fs::create_dir(home.join("release")).unwrap();
        assert!(release_label(&home).is_none());
    }
}
