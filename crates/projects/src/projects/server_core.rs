//! Распознавание серверного JAR по локальным метаданным, без запуска.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::project_files::{registered_root_files, safe_open};

use super::stored_path;

pub(super) mod jar;
mod signatures;
#[cfg(test)]
mod tests;

pub(super) const MAX_ROOT_ENTRIES: usize = 2048;
pub(super) const MAX_JARS: usize = 16;
pub(super) const MAX_ROOT_READ: u64 = 32 * 1024 * 1024;
const MAX_TEXT: usize = 160;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerCoreKind {
    Vanilla,
    Paper,
    Paperclip,
    Purpur,
    Leaf,
    Folia,
    Spigot,
    CraftBukkit,
    Velocity,
    BungeeCord,
    Waterfall,
    Fabric,
    Forge,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreEvidence {
    Launcher,
    LegacyPaperclipPatch,
    BundledDistribution,
    ServerManifest,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerCore {
    pub kind: ServerCoreKind,
    pub evidence: CoreEvidence,
    #[serde(with = "stored_path")]
    pub jar: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minecraft_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub implementation_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_number: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minecraft_java_version: Option<u16>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum CoreDetection {
    Detected { core: ServerCore },
    Unknown,
    Ambiguous,
    Incomplete,
}

impl CoreDetection {
    /// Кэш JAR описывает только архив; внешние настройки проверяем заново при публикации.
    pub(super) fn for_root(self, root: &Path) -> Self {
        match self {
            Self::Detected { core } => Self::Detected {
                core: core.for_root(root),
            },
            other => other,
        }
    }

    pub(super) fn valid(&self) -> bool {
        match self {
            Self::Detected { core } => core.valid(),
            _ => true,
        }
    }
}

impl ServerCore {
    pub(super) fn for_root(mut self, root: &Path) -> Self {
        if self.evidence == CoreEvidence::LegacyPaperclipPatch
            && !matches!(super::paperclip::has_default_settings(root), Ok(true))
        {
            self.minecraft_version = None;
            self.protocol_version = None;
            self.minecraft_java_version = None;
            self.evidence = CoreEvidence::Launcher;
        }
        self
    }

    pub(super) fn valid(&self) -> bool {
        safe_open::valid_relative_path(&self.jar)
            && self.jar.components().count() == 1
            && is_jar(&self.jar)
            && self.jar.as_os_str().len() <= 1024
            && self
                .minecraft_version
                .iter()
                .chain(&self.implementation_version)
                .chain(&self.git_commit)
                .all(|text| clean_text(text) == Some(text.as_str()))
            && self
                .minecraft_java_version
                .is_none_or(|version| (1..=999).contains(&version))
    }
}

fn clean_text(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty() && text.len() <= MAX_TEXT && !text.chars().any(char::is_control))
        .then_some(text)
}

pub(super) fn is_jar(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
}

pub(super) fn detect(root: &Path) -> CoreDetection {
    let Ok(paths) = registered_root_files(root, MAX_ROOT_ENTRIES, MAX_JARS, is_jar) else {
        return CoreDetection::Incomplete;
    };
    let mut remaining = MAX_ROOT_READ;
    let mut detected = None;
    let mut incomplete = false;
    for relative in paths {
        if relative.as_os_str().len() > 1024 {
            incomplete = true;
            continue;
        }
        let result = safe_open::open_regular_file(root, &relative)
            .and_then(|file| jar::inspect(&file, &mut remaining, relative));
        match result {
            Ok(Some(_)) if detected.is_some() => return CoreDetection::Ambiguous,
            Ok(Some(core)) => detected = Some(core),
            Ok(None) => {}
            Err(_) => incomplete = true,
        }
    }
    // Не выдаём единственный прочитанный кандидат за надёжный ответ, если
    // другой архив не удалось проверить или исчерпан общий бюджет.
    if incomplete {
        CoreDetection::Incomplete
    } else if let Some(core) = detected {
        CoreDetection::Detected { core }.for_root(root)
    } else {
        CoreDetection::Unknown
    }
}
