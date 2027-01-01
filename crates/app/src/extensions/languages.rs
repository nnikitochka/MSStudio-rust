//! Доверенные языковые провайдеры устанавливаются отдельно от ядра IDE.

mod process;
mod workspace;
pub(crate) use process::{Call, IndexSession, Runtime};
pub(crate) use process::{Input, Report};
pub(crate) use workspace::WorkspaceContext;

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use msstudio_extensions::{DisabledExtensions, Registry, language::ProviderDescriptor};
use msstudio_projects::session::{InstalledLanguageProvider, SessionRepository};

static INSTALLED: OnceLock<Box<[Provider]>> = OnceLock::new();

pub(crate) struct Provider {
    descriptor: ProviderDescriptor,
    executable: PathBuf,
    active: bool,
    installed: Option<InstalledLanguageProvider>,
}

impl Provider {
    pub(crate) fn installed_package(&self) -> Option<&InstalledLanguageProvider> {
        self.installed.as_ref()
    }

    pub(crate) fn name(&self) -> &str {
        &self.descriptor.name
    }

    pub(crate) fn supports_workspace(&self) -> bool {
        self.descriptor.workspace_symbols
    }

    pub(crate) fn workspace_fingerprint(&self) -> &str {
        self.installed.as_ref().map_or_else(
            || self.descriptor.sha256.as_str(),
            |package| package.info.generation.as_str(),
        )
    }

    pub(crate) fn plugin_profile(
        &self,
        artifacts: &crate::domain::projects::BuildArtifacts,
    ) -> Option<msstudio_extensions::language::InstalledProfile> {
        profile(
            self.descriptor.artifact_owner.as_deref()?,
            artifacts.plugins(),
            artifacts.plugins_complete(),
        )
    }

    pub(crate) fn active(&self) -> bool {
        self.active
    }
}

fn profile(
    owner: &str,
    plugins: &[crate::domain::projects::PluginJar],
    mut complete: bool,
) -> Option<msstudio_extensions::language::InstalledProfile> {
    use crate::domain::projects::{
        PluginFileState, PluginLoadOrder, PluginLoadPhase, PluginPlatform,
    };
    use msstudio_extensions::language::{InstalledPlugin, InstalledProfile};
    use std::collections::BTreeMap;

    let java_jars = || {
        plugins
            .iter()
            .filter(|jar| jar.file_state == PluginFileState::Jar)
    };
    let server = |platform| matches!(platform, PluginPlatform::Bukkit | PluginPlatform::Paper);
    let primary_name = |manifest: &&crate::domain::projects::PluginManifest| {
        server(manifest.platform) && manifest.name.eq_ignore_ascii_case(owner)
    };
    let mut owners =
        java_jars().filter(|jar| jar.manifests.iter().any(|entry| primary_name(&entry)));
    let primary_jar = owners.next()?;
    if owners.next().is_some() {
        return None;
    }
    let mut descriptors = primary_jar.manifests.iter().filter(primary_name);
    let primary = descriptors.next()?;
    if descriptors.any(|other| other.version != primary.version) {
        return None;
    }
    let primary = InstalledPlugin {
        name: primary.name.clone(),
        version: primary.version.clone()?,
    };
    let mut addons = BTreeMap::<String, Option<InstalledPlugin>>::new();
    for jar in java_jars() {
        if std::ptr::eq(jar, primary_jar) {
            continue;
        }
        let mut known = jar.manifests.iter().filter(|manifest| {
            manifest.dependencies.iter().any(|dep| {
                dep.name.eq_ignore_ascii_case(owner)
                    && match manifest.platform {
                        PluginPlatform::Bukkit => dep.load == Some(PluginLoadOrder::Before),
                        PluginPlatform::Paper => {
                            dep.phase == Some(PluginLoadPhase::Server)
                                && dep.join_classpath == Some(true)
                        }
                        _ => false,
                    }
            })
        });
        let Some(addon) = known.next() else {
            continue;
        };
        let Some(version) = &addon.version else {
            complete = false;
            continue;
        };
        if !known.all(|other| other.name == addon.name && other.version == addon.version) {
            complete = false;
            continue;
        }
        let name_key = addon.name.to_ascii_lowercase();
        if let Some(known) = addons.get_mut(&name_key) {
            *known = None;
            complete = false;
            continue;
        }
        if addons.len() == 64 {
            complete = false;
            continue;
        }
        addons.insert(
            name_key,
            Some(InstalledPlugin {
                name: addon.name.clone(),
                version: version.clone(),
            }),
        );
    }
    Some(InstalledProfile {
        primary,
        addons: addons.into_values().flatten().collect(),
        complete,
    })
}

pub(crate) fn initialize(
    repository: &SessionRepository,
    preferences: Option<&DisabledExtensions>,
    declarative: &Registry,
) -> bool {
    let (packages, mut failed) = repository.installed_language_packages();
    // Идентификаторы и расширения не должны конкурировать за один документ.
    // Не выбираем владельца произвольно по порядку чтения каталога.
    let mut ids = std::collections::BTreeMap::<String, usize>::new();
    let mut extensions = std::collections::BTreeMap::<String, usize>::new();
    for package in &packages {
        *ids.entry(package.info.descriptor.id.clone()).or_default() += 1;
        for extension in &package.info.descriptor.extensions {
            *extensions.entry(extension.clone()).or_default() += 1;
        }
    }
    let providers = packages
        .into_iter()
        .filter_map(|package| {
            let descriptor = &package.info.descriptor;
            if ids.get(&descriptor.id) != Some(&1)
                || descriptor
                    .extensions
                    .iter()
                    .any(|extension| extensions.get(extension) != Some(&1))
                || declarative
                    .manifests()
                    .iter()
                    .any(|manifest| manifest.id() == descriptor.id)
            {
                failed = true;
                return None;
            }
            Some(Provider {
                active: preferences.is_some_and(|p| p.is_enabled(&descriptor.id)),
                descriptor: descriptor.clone(),
                executable: package.executable.clone(),
                // Подтверждённое поколение защищено от удаления до выхода IDE.
                installed: Some(package),
            })
        })
        .collect();
    let _ = INSTALLED.set(providers);
    failed
}

pub(crate) fn installed() -> &'static [Provider] {
    INSTALLED.get().map_or(&[], Box::as_ref)
}

pub(crate) fn matching(path: &Path) -> Option<&'static Provider> {
    use crate::domain::project_files::FileKind;
    if FileKind::from_path(path) != FileKind::Other {
        return None;
    }
    installed()
        .iter()
        .find(|provider| provider.active && provider.descriptor.matches_path(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::projects::{PluginFileState, PluginJar, PluginManifest};
    use serde_json::json;

    fn manifest(name: &str, version: &str, load: Option<&str>) -> PluginManifest {
        let dependencies = load.map_or_else(Vec::new, |load| {
            vec![json!({"name":"ExampleLanguage", "required":false, "load":load})]
        });
        serde_json::from_value(json!({
            "platform":"bukkit", "name":name, "version":version, "main_class":"example.Plugin",
            "dependencies":dependencies,
        }))
        .unwrap()
    }

    fn jar(label: &str, manifests: Vec<PluginManifest>) -> PluginJar {
        PluginJar {
            relative_path: PathBuf::from(label),
            file_state: PluginFileState::Jar,
            manifests,
        }
    }

    #[test]
    fn only_real_dependency_counts_and_ambiguity_fails_closed() {
        let primary = jar(
            "language.jar",
            vec![manifest("ExampleLanguage", "2.1", None)],
        );
        let consumer = jar(
            "consumer.jar",
            vec![manifest("Consumer", "1.1", Some("before"))],
        );
        let before = jar(
            "before.jar",
            vec![manifest("LoadBeforeOnly", "2.1", Some("after"))],
        );
        let selected = profile(
            "ExampleLanguage",
            &[primary.clone(), consumer.clone(), before],
            true,
        )
        .unwrap();
        assert_eq!(selected.primary.version, "2.1");
        assert_eq!(
            selected
                .addons
                .iter()
                .map(|addon| addon.name.as_str())
                .collect::<Vec<_>>(),
            ["Consumer"]
        );
        let duplicate = jar(
            "another.jar",
            vec![manifest("consumer", "1.2", Some("before"))],
        );
        let selected = profile(
            "ExampleLanguage",
            &[primary.clone(), consumer, duplicate],
            true,
        )
        .unwrap();
        assert!(selected.addons.is_empty());
        assert!(!selected.complete);

        let conflicting = jar(
            "ambiguous.jar",
            vec![
                manifest("ExampleLanguage", "1.0", None),
                manifest("ExampleLanguage", "3.0", None),
            ],
        );
        assert!(profile("ExampleLanguage", &[primary, conflicting], true).is_none());
    }
}
