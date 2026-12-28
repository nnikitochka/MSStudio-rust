//! Метаданные плагинов из явных дескрипторов верхнего уровня JAR.
use std::{fs::File, io, path::Path};

use serde::{Deserialize, Serialize};

use super::artifact_zip;

mod descriptor;
#[cfg(test)]
mod tests;

const MAX_DESCRIPTOR: u64 = 1024 * 1024;
const MAX_FIELD: usize = 256;
const MAX_DESCRIPTION: usize = 1024;
const MAX_AUTHORS: usize = 32;
const MAX_DEPENDENCIES: usize = 128;
const MAX_PROVIDES: usize = 128;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginPlatform {
    Bukkit,
    Paper,
    Bungee,
    Velocity,
}

impl PluginPlatform {
    const DESCRIPTORS: [(Self, &'static [u8]); 4] = [
        (Self::Bukkit, b"plugin.yml"),
        (Self::Paper, b"paper-plugin.yml"),
        (Self::Bungee, b"bungee.yml"),
        (Self::Velocity, b"velocity-plugin.json"),
    ];
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginFileState {
    Jar,
    DisabledSuffix,
}

impl PluginFileState {
    pub(super) fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?;
        if extension.eq_ignore_ascii_case("jar") {
            Some(Self::Jar)
        } else if extension.eq_ignore_ascii_case("disabled")
            && path
                .file_stem()
                .and_then(|stem| Path::new(stem).extension())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
        {
            Some(Self::DisabledSuffix)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum PluginLoadPhase {
    Bootstrap,
    Server,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum PluginLoadOrder {
    Before,
    After,
    Omit,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, Ord, PartialOrd)]
#[serde(deny_unknown_fields)]
pub struct PluginDependency {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<PluginLoadPhase>,
    /// Порядок зависимости относительно этого плагина.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<PluginLoadOrder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_classpath: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    pub platform: PluginPlatform,
    pub name: String,
    pub main_class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrapper: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    /// Имена, которые дескриптор явно предоставляет вместо своего.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<PluginDependency>,
}

impl PluginManifest {
    pub(super) fn valid(&self) -> bool {
        field(&self.name) == Some(self.name.as_str())
            && class(&self.main_class)
            && self
                .id
                .iter()
                .chain(&self.version)
                .chain(&self.api_version)
                .chain(&self.website)
                .chain(&self.authors)
                .all(|text| field(text) == Some(text.as_str()))
            && self
                .bootstrapper
                .iter()
                .chain(&self.loader)
                .all(|name| class(name))
            && self
                .description
                .as_deref()
                .is_none_or(|text| description(text) == Some(text))
            && self.authors.len() <= MAX_AUTHORS
            && self.provides.len() <= MAX_PROVIDES
            && self
                .provides
                .iter()
                .all(|name| field(name) == Some(name.as_str()))
            && self.dependencies.len() <= MAX_DEPENDENCIES
            && self
                .dependencies
                .iter()
                .all(|dep| field(&dep.name) == Some(dep.name.as_str()))
            && match self.platform {
                PluginPlatform::Bukkit | PluginPlatform::Paper => self.version.is_some(),
                PluginPlatform::Velocity => self.id.is_some(),
                PluginPlatform::Bungee => true,
            }
    }

    /// Оценка размера удерживаемых полей и типизированных списков.
    pub(super) fn weight(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.name.len()
            + self.main_class.len()
            + self
                .id
                .iter()
                .chain(&self.version)
                .chain(&self.api_version)
                .chain(&self.description)
                .chain(&self.website)
                .chain(&self.bootstrapper)
                .chain(&self.loader)
                .map(String::len)
                .sum::<usize>()
            + self
                .authors
                .iter()
                .map(|name| std::mem::size_of::<String>() + name.len())
                .sum::<usize>()
            + self
                .provides
                .iter()
                .map(|name| std::mem::size_of::<String>() + name.len())
                .sum::<usize>()
            + self
                .dependencies
                .iter()
                .map(|dep| std::mem::size_of::<PluginDependency>() + dep.name.len())
                .sum::<usize>()
    }
}

pub(super) fn inspect(
    file: &File,
    remaining: &mut u64,
    bungee_fallback: bool,
) -> io::Result<(Vec<PluginManifest>, bool)> {
    let mut entries = artifact_zip::read_selected(file, remaining, |name| {
        PluginPlatform::DESCRIPTORS
            .iter()
            .find(|(_, descriptor)| *descriptor == name)
            .map(|(_, descriptor)| (*descriptor, MAX_DESCRIPTOR))
    })?;
    let mut manifests = Vec::new();
    let mut complete = true;
    let fallback = bungee_fallback && !entries.contains_key(b"bungee.yml".as_slice());
    for (platform, name) in PluginPlatform::DESCRIPTORS {
        if let Some(bytes) = entries.remove(name) {
            let platform = if fallback && platform == PluginPlatform::Bukkit {
                PluginPlatform::Bungee
            } else {
                platform
            };
            if let Some(manifest) =
                descriptor::parse(platform, &bytes).filter(PluginManifest::valid)
            {
                manifests.push(manifest);
            } else {
                complete = false;
            }
        }
    }
    manifests.sort_unstable_by_key(|manifest| manifest.platform);
    Ok((manifests, complete))
}

fn field(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty() && text.len() <= MAX_FIELD && !text.chars().any(char::is_control))
        .then_some(text)
}

fn description(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty()
        && text.len() <= MAX_DESCRIPTION
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t')))
    .then_some(text)
}

fn class(name: &str) -> bool {
    field(name) == Some(name)
        && name.split('.').all(|segment| {
            let mut chars = segment.chars();
            chars
                .next()
                .is_some_and(|first| first.is_alphabetic() || matches!(first, '_' | '$'))
                && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
        })
}
