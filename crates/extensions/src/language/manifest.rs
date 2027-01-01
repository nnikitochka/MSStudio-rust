//! Метаданные собственного релиза IDE, а не манифест из серверного проекта.
//! На диске отдельно размещается только заранее закреплённый исполняемый файл.

use std::{collections::HashSet, path::Path};

use serde::{Deserialize, Serialize};

const MAX_PROVIDERS: usize = 16;
const MAX_DESCRIPTOR_BYTES: usize = 32 * 1024;
const MAX_EXTENSIONS: usize = 16;
const MAX_EXCLUSIONS: usize = 32;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderDescriptor {
    pub id: String,
    pub name: String,
    pub sha256: String,
    #[serde(default)]
    pub artifact_owner: Option<String>,
    pub extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workspace_symbols: bool,
    #[serde(default)]
    pub exclusions: Vec<PathExclusion>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PathExclusion {
    pub components: Vec<String>,
    #[serde(default)]
    pub subtree: bool,
}

impl ProviderDescriptor {
    pub fn from_release_manifest(bytes: &[u8]) -> Option<Vec<Self>> {
        if bytes.len() > MAX_DESCRIPTOR_BYTES {
            return None;
        }
        let providers: Vec<Self> = serde_json::from_slice(bytes).ok()?;
        if providers.len() > MAX_PROVIDERS {
            return None;
        }
        let mut ids = HashSet::new();
        let mut extensions = HashSet::new();
        providers
            .iter()
            .all(|provider| {
                provider.valid()
                    && ids.insert(provider.id.as_str())
                    && provider
                        .extensions
                        .iter()
                        .all(|ext| extensions.insert(ext.as_str()))
            })
            .then_some(providers)
    }

    pub fn matches_path(&self, path: &Path) -> bool {
        if path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return false;
        }
        let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
            return false;
        };
        self.extensions
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(extension))
            && !self.exclusions.iter().any(|rule| rule.matches(path))
    }

    pub fn executable_name(&self) -> String {
        format!(
            "msstudio-language-{}{}",
            self.id,
            std::env::consts::EXE_SUFFIX
        )
    }

    pub fn valid(&self) -> bool {
        self.artifact_owner.as_ref().is_none_or(|name| {
            !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
        }) && !self.id.is_empty()
            && self.id.len() <= 64
            && self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'))
            && !self.name.trim().is_empty()
            && self.name.len() <= 96
            && !self.name.chars().any(char::is_control)
            && self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            && !self.extensions.is_empty()
            && self.extensions.len() <= MAX_EXTENSIONS
            && self.extensions.iter().all(|ext| {
                !ext.is_empty()
                    && ext.len() <= 16
                    && ext
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            })
            && self.exclusions.len() <= MAX_EXCLUSIONS
            && self.exclusions.iter().all(PathExclusion::valid)
    }
}

impl PathExclusion {
    fn valid(&self) -> bool {
        !self.components.is_empty()
            && self.components.len() <= 16
            && self.components.iter().all(|item| {
                !item.is_empty()
                    && item.len() <= 128
                    && !matches!(item.as_str(), "." | "..")
                    && !item.contains(['/', '\\', ':'])
                    && !item.strip_suffix('*').unwrap_or(item).contains('*')
                    && item != "*"
                    && !item.chars().any(char::is_control)
            })
    }

    fn matches(&self, path: &Path) -> bool {
        let mut actual = path.components();
        for expected in &self.components {
            let Some(std::path::Component::Normal(value)) = actual.next() else {
                return false;
            };
            let Some(value) = value.to_str() else {
                return false;
            };
            let matches = if let Some(prefix) = expected.strip_suffix('*') {
                value
                    .get(..prefix.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
            } else {
                value.eq_ignore_ascii_case(expected)
            };
            if !matches {
                return false;
            }
        }
        self.subtree || actual.next().is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESCRIPTOR: &str = r#"[{
        "id":"sample",
        "name":"Synthetic language",
        "sha256":"1234567890123456789012345678901234567890123456789012345678901234",
        "extensions":["sample"],
        "exclusions":[
            {"components":["plugins","sample","settings.sample"]},
            {"components":["plugins","sample","aliases-*"],"subtree":true}
        ]
    }]"#;

    #[test]
    fn only_approved_extension_and_not_reserved_paths() {
        let list = ProviderDescriptor::from_release_manifest(DESCRIPTOR.as_bytes()).unwrap();
        let provider = &list[0];
        assert!(provider.matches_path(Path::new("plugins/sample/scripts/settings.sample")));
        assert!(provider.matches_path(Path::new("sample.SAMPLE")));
        assert!(!provider.matches_path(Path::new("plugins/Sample/settings.sample")));
        assert!(!provider.matches_path(Path::new("plugins/sample/aliases-ru/v3/name.sample")));
        assert!(!provider.matches_path(Path::new("sample.sh")));
        assert!(!provider.matches_path(Path::new("/plugins/sample/scripts/name.sample")));
        assert!(!provider.matches_path(Path::new("outside/../name.sample")));
    }

    #[test]
    fn rejects_duplicate_selector_or_executable_path() {
        let duplicate = format!("{},{}]", DESCRIPTOR.trim_end_matches(']'), &DESCRIPTOR[1..]);
        assert!(ProviderDescriptor::from_release_manifest(duplicate.as_bytes()).is_none());
        let traversal = DESCRIPTOR.replace("\"id\":\"sample\"", "\"id\":\"../sample\"");
        assert!(ProviderDescriptor::from_release_manifest(traversal.as_bytes()).is_none());
        let with_path =
            DESCRIPTOR.replace("\"name\":", "\"executable\":\"/tmp/program\",\"name\":");
        assert!(ProviderDescriptor::from_release_manifest(with_path.as_bytes()).is_none());
    }
}
