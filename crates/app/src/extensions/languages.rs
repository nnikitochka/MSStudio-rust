//! Доверенные языковые провайдеры устанавливаются отдельно от ядра IDE.

mod process;
pub(crate) use process::{Call, Runtime};
pub(crate) use process::{Input, Report};

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use msstudio_extensions::{DisabledExtensions, language::ProviderDescriptor};

static INSTALLED: OnceLock<Box<[Provider]>> = OnceLock::new();

pub(crate) struct Provider {
    descriptor: ProviderDescriptor,
    executable: PathBuf,
    active: bool,
}

impl Provider {
    pub(crate) fn id(&self) -> &str {
        &self.descriptor.id
    }

    pub(crate) fn name(&self) -> &str {
        &self.descriptor.name
    }

    pub(crate) fn target(&self) -> String {
        self.descriptor
            .extensions
            .iter()
            .map(|ext| format!("*.{ext}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn plugin_profile(
        &self,
        artifacts: &crate::domain::projects::BuildArtifacts,
    ) -> Option<msstudio_extensions::language::InstalledProfile> {
        use crate::domain::projects::{PluginFileState, PluginPlatform};
        use msstudio_extensions::language::{InstalledPlugin, InstalledProfile};
        let owner = self.descriptor.artifact_owner.as_deref()?;
        let java_jars = || {
            artifacts
                .plugins()
                .iter()
                .filter(|jar| jar.file_state == PluginFileState::Jar)
        };
        let server_manifest =
            |platform| matches!(platform, PluginPlatform::Bukkit | PluginPlatform::Paper);
        let mut owners = java_jars().filter_map(|jar| {
            let mut matching = jar.manifests.iter().filter(|manifest| {
                server_manifest(manifest.platform) && manifest.name.eq_ignore_ascii_case(owner)
            });
            let primary = matching.next()?;
            matching
                .all(|other| other.version == primary.version)
                .then_some((jar, primary))
        });
        let (primary_jar, primary) = owners.next()?;
        if owners.next().is_some() {
            return None;
        }
        let primary = InstalledPlugin {
            name: primary.name.clone(),
            version: primary.version.clone()?,
        };
        let mut addons = Vec::new();
        let mut complete = artifacts.plugins_complete();
        for jar in java_jars() {
            if std::ptr::eq(jar, primary_jar) {
                continue;
            }
            let mut known = jar.manifests.iter().filter(|manifest| {
                server_manifest(manifest.platform)
                    && manifest
                        .dependencies
                        .iter()
                        .any(|dep| dep.name.eq_ignore_ascii_case(owner))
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
            if addons.len() == 64 {
                complete = false;
                break;
            }
            addons.push(InstalledPlugin {
                name: addon.name.clone(),
                version: version.clone(),
            });
        }
        addons.sort_unstable_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
        Some(InstalledProfile {
            primary,
            addons,
            complete,
        })
    }

    pub(crate) fn active(&self) -> bool {
        self.active
    }
}

pub(crate) fn initialize(preferences: Option<&DisabledExtensions>) -> bool {
    let source = option_env!("MSSTUDIO_RELEASE_LANGUAGE_PROVIDERS").unwrap_or("[]");
    let Some(descriptors) = ProviderDescriptor::from_release_manifest(source.as_bytes()) else {
        return true;
    };
    if descriptors.is_empty() {
        let _ = INSTALLED.set(Box::new([]));
        return false;
    }
    let Ok(parent) = std::env::current_exe() else {
        return true;
    };
    let Some(parent) = parent.parent() else {
        return true;
    };
    let directory = parent.join("language-providers");
    let mut failed = false;
    let providers = descriptors
        .into_iter()
        .filter_map(|descriptor| {
            let executable = directory.join(descriptor.executable_name());
            match executable.symlink_metadata() {
                Ok(metadata) if metadata.is_file() => {
                    let active = preferences.is_some_and(|p| p.is_enabled(&descriptor.id));
                    Some(Provider {
                        descriptor,
                        executable,
                        active,
                    })
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                _ => {
                    failed = true;
                    None
                }
            }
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
