//! Настройки конкретной сборки; аргументы — отдельные строки argv, не shell.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use super::JavaCandidate;

pub const MIN_MEMORY_MB: u32 = 128;
pub const MAX_MEMORY_MB: u32 = 65536;
pub const MEMORY_STEP_MB: u32 = 128;
pub const MAX_RUN_ROWS: usize = 64;
pub const MAX_RUN_ROW_BYTES: usize = 4096;
const MAX_RUN_ARGUMENT_BYTES: usize = 16 * 1024;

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
    /// Явно выбранная стабильная ссылка на каталог установленной JVM.
    Alias(#[serde(with = "super::stored_path")] PathBuf),
}

impl JavaRuntime {
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Path => None,
            Self::Local(path) | Self::Alias(path) => Some(path.as_path()),
        }
    }

    pub fn for_candidate(candidate: &JavaCandidate) -> Self {
        if candidate.alias {
            Self::Alias(candidate.path.clone())
        } else {
            Self::Local(candidate.path.clone())
        }
    }

    pub fn matches_candidate(&self, candidate: &JavaCandidate) -> bool {
        match self {
            Self::Path => false,
            Self::Local(path) => !candidate.alias && path == &candidate.path,
            Self::Alias(path) => candidate.alias && path == &candidate.path,
        }
    }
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
        if let Some(path) = self.java.path()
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

#[cfg(test)]
mod alias_tests;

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
        use super::super::{tests::TestArea, validate_local_java};
        use std::fs;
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
        assert_eq!(validate_local_java(&java, &root).unwrap().label, "Java 25");
        fs::create_dir(root.join("bin")).unwrap();
        let untrusted = root.join("bin/java.exe");
        fs::write(&untrusted, b"not executed").unwrap();
        assert_eq!(
            validate_local_java(&area.dir("SERVER").join("bin/JAVA.EXE"), &root),
            Err(RunSettingsError::Java)
        );
        fs::remove_file(home.join("release")).unwrap();
        fs::create_dir(home.join("release")).unwrap();
        assert_eq!(validate_local_java(&java, &root).unwrap().label, "jdk (?)");
    }
}
