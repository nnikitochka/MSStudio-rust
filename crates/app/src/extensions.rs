//! Реестр явно установленных декларативных расширений на время одного запуска IDE.
use std::sync::OnceLock;

use msstudio_extensions::{DisabledExtensions, Manifest, Registry};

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
    let _ = INSTALLED.set(registry);
    failed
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
        })
        .collect();
    catalog.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    catalog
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
