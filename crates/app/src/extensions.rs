//! Реестр явно установленных декларативных расширений на время одного запуска IDE.
use std::sync::OnceLock;

use msstudio_extensions::{DisabledExtensions, Manifest, Registry};

pub(crate) mod languages;

static INSTALLED: OnceLock<Registry> = OnceLock::new();

pub(crate) fn installed() -> Option<&'static Registry> {
    INSTALLED.get()
}

/// Читаем профиль IDE, а не содержимое серверной сборки. Вызывается одним
/// существующим session worker до восстановления проектов.
pub(crate) fn initialize(
    repository: &msstudio_projects::session::SessionRepository,
    preferences: Option<&DisabledExtensions>,
) -> bool {
    let (registry, failed) = load(repository, preferences);
    let native_failed = languages::initialize(repository, preferences, &registry);
    let _ = INSTALLED.set(registry);
    failed | native_failed
}

fn load(
    repository: &msstudio_projects::session::SessionRepository,
    preferences: Option<&DisabledExtensions>,
) -> (Registry, bool) {
    let (descriptions, mut failed) = repository.extension_descriptions();
    let mut registry = Registry::for_startup(preferences);
    for data in descriptions {
        match Manifest::parse(&data) {
            Ok(manifest) => failed |= registry.register(manifest).is_err(),
            Err(_) => failed = true,
        }
    }
    (registry, failed)
}

/// Снимок для настроек: строки готовятся один раз после загрузки профиля.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledExtension {
    pub id: String,
    pub target: String,
    pub active: bool,
    pub managed: Option<ManagedExtension>,
}

/// Управляемый подписанный пакет может отличаться от версии,
/// зафиксированной этим запуском приложения.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedExtension {
    pub name: String,
    pub version: String,
    pub generation: String,
    pub extensions: Vec<String>,
    pub active_version: Option<String>,
    pub pending: Option<PackageChange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageChange {
    Installed,
    Updated,
    Removed,
}

pub(crate) fn catalog() -> Vec<InstalledExtension> {
    let Some(registry) = installed() else {
        return Vec::new();
    };
    let mut catalog: Vec<_> = registry
        .manifests()
        .iter()
        .map(|manifest| InstalledExtension {
            id: manifest.id().to_owned(),
            target: manifest.file_components().join("/"),
            active: registry.is_active(manifest.id()),
            managed: None,
        })
        .collect();
    catalog.extend(languages::installed().iter().filter_map(|provider| {
        let info = &provider.installed_package()?.info;
        Some(managed_row(info, provider.active(), None))
    }));
    catalog.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    catalog
}

pub(crate) fn managed_row(
    info: &msstudio_projects::session::LanguagePackageInfo,
    active: bool,
    pending: Option<PackageChange>,
) -> InstalledExtension {
    InstalledExtension {
        id: info.descriptor.id.clone(),
        target: info
            .descriptor
            .extensions
            .iter()
            .map(|ext| format!("*.{ext}"))
            .collect::<Vec<_>>()
            .join(", "),
        active,
        managed: Some(ManagedExtension {
            name: info.descriptor.name.clone(),
            version: info.version.clone(),
            generation: info.generation.clone(),
            extensions: info.descriptor.extensions.clone(),
            active_version: active.then(|| info.version.clone()),
            pending,
        }),
    }
}

#[cfg(test)]
pub(crate) fn example_fixture() -> Registry {
    let mut registry = Registry::default();
    registry
        .register(
            Manifest::parse(include_bytes!("../../../extensions/example/extension.json")).unwrap(),
        )
        .unwrap();
    registry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{SyntaxAnalysis, SyntaxDiagnosticKind};
    use std::path::Path;

    const CONFIG: &str = "plugins/ExamplePlugin/config.yml";

    #[test]
    fn only_msse_packages_enter_registry_and_disabled_identity_survives_rename() {
        use std::{fs, io::Write, path::PathBuf, time::SystemTime};
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let area = Fixture(std::env::temp_dir().join(format!(
            "msstudio-msse-registry-{}-{}",
            std::process::id(),
            SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        )));
        let directory = area.0.join("extensions");
        fs::create_dir_all(&directory).unwrap();
        let json = include_bytes!("../../../extensions/example/extension.json");
        fs::write(directory.join("00-legacy.json"), json).unwrap();
        fs::write(directory.join("01-legacy.jar"), json).unwrap();
        fs::write(directory.join("broken.msse"), json).unwrap();
        let id = Manifest::parse(json).unwrap().id().to_owned();
        let package = directory.join("example.MSSE");
        let mut writer = zip::ZipWriter::new(fs::File::create(&package).unwrap());
        writer
            .start_file(
                "extension.json",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        writer.write_all(json).unwrap();
        writer.finish().unwrap();
        let repo = msstudio_projects::session::SessionRepository::new(area.0.clone());
        let mut preferences = DisabledExtensions::default();
        let (registry, failed) = load(&repo, Some(&preferences));
        assert!(failed); // Invalid .msse is reported; legacy suffixes are not loaded.
        assert_eq!(registry.manifests().len(), 1);
        assert!(registry.matching(Path::new(CONFIG)).is_some());
        preferences.set_enabled(&id, false).unwrap();
        fs::rename(package, directory.join("renamed.msse")).unwrap();
        let (registry, failed) = load(&repo, Some(&preferences));
        assert!(failed);
        assert_eq!(registry.manifests().len(), 1);
        assert!(!registry.is_active(&id));
        assert!(registry.matching(Path::new(CONFIG)).is_none());
        fs::remove_file(directory.join("broken.msse")).unwrap();
        let (registry, failed) = load(&repo, None);
        assert!(!failed);
        assert_eq!(registry.manifests().len(), 1);
        assert!(registry.matching(Path::new(CONFIG)).is_none()); // unreadable session does not activate extensions
    }

    #[test]
    fn example_config_validates_fields_without_affecting_other_yaml() {
        let source = "# кириллица\ngroups:\n  network:\n    max_connections: 51\n    ratio: -1\n    enabled: true\n    mode: FAST\n    labels: []\n";
        let analysis = SyntaxAnalysis::for_path_with_registry(
            source,
            Path::new(CONFIG),
            Some(&example_fixture()),
        )
        .unwrap();
        let findings: Vec<_> = analysis.diagnostics().collect();
        assert_eq!(findings.len(), 2);
        assert!(
            findings
                .iter()
                .all(|finding| finding.kind == SyntaxDiagnosticKind::Extension)
        );
        assert_eq!(&source[findings[0].range.clone()], "51");
        assert_eq!(&source[findings[1].range.clone()], "-1");
        let other = SyntaxAnalysis::for_path_with_registry(
            source,
            Path::new("plugins/Other/config.yml"),
            Some(&example_fixture()),
        )
        .unwrap();
        assert_eq!(other.diagnostics().count(), 0);
        let without_extension =
            SyntaxAnalysis::for_path_with_registry(source, Path::new(CONFIG), None).unwrap();
        assert_eq!(without_extension.diagnostics().count(), 0);
    }

    #[test]
    fn empty_groups_and_defaults_preserve_valid_yaml() {
        for source in [
            "groups:\n",
            "defaults:\n  max_connections: 50\ngroups:\n  primary: {}\n  secondary:\n    max_connections: 1\n",
            "groups: {primary: {ratio: 2.5, enabled: false}}\n",
        ] {
            let analysis = SyntaxAnalysis::for_path_with_registry(
                source,
                Path::new(CONFIG),
                Some(&example_fixture()),
            )
            .unwrap();
            assert_eq!(analysis.diagnostics().count(), 0, "{source}");
        }
    }

    #[test]
    fn aliases_are_partial_and_syntax_errors_remain_syntax_errors() {
        let alias = "defaults: &default {max_connections: 51}\ngroups: {primary: *default}\n";
        let analysis = SyntaxAnalysis::for_path_with_registry(
            alias,
            Path::new(CONFIG),
            Some(&example_fixture()),
        )
        .unwrap();
        assert!(
            analysis
                .diagnostics()
                .any(|d| d.kind == SyntaxDiagnosticKind::ExtensionPartial)
        );
        assert!(!analysis.diagnostics().any(|d| d.kind.is_error()));
        let syntax = SyntaxAnalysis::for_path_with_registry(
            "groups: [",
            Path::new(CONFIG),
            Some(&example_fixture()),
        )
        .unwrap();
        assert!(
            syntax
                .diagnostics()
                .any(|d| d.kind == SyntaxDiagnosticKind::Syntax)
        );
        assert!(
            !syntax
                .diagnostics()
                .any(|d| d.kind == SyntaxDiagnosticKind::Extension)
        );
    }
}
