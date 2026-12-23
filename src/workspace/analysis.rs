//! Снимок синтаксического анализа: типизированные результаты парсеров хранятся
//! вместе с текстом документа; представление читает общие признаки диагностики.

use std::{ops::Range, path::Path};

use msstudio::{
    project_files::FileKind,
    properties::{self, PropertiesAnalysis, PropertiesDiagnosticKind},
    toml::{self, TomlAnalysis, TomlDiagnosticKind},
    yaml::{self, YamlAnalysis, YamlDiagnosticKind},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SyntaxFormat {
    Yaml,
    Toml,
    Properties,
}

pub(crate) enum SyntaxAnalysis {
    Yaml(YamlAnalysis),
    Toml(TomlAnalysis),
    Properties(PropertiesAnalysis),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SyntaxDiagnosticKind {
    Syntax,
    DuplicateKey,
    UnknownAlias,
    InvalidUnicodeEscape,
    ResourceLimit,
    Unavailable,
}

impl SyntaxDiagnosticKind {
    pub(crate) fn is_error(self) -> bool {
        matches!(
            self,
            Self::Syntax | Self::DuplicateKey | Self::UnknownAlias | Self::InvalidUnicodeEscape
        )
    }
}

pub(crate) struct SyntaxDiagnostic<'a> {
    pub range: &'a Range<usize>,
    pub kind: SyntaxDiagnosticKind,
}

#[derive(Clone, Copy)]
pub(crate) struct SyntaxErrorPosition {
    pub kind: SyntaxDiagnosticKind,
    pub line: usize,
    pub column: usize,
}

impl SyntaxAnalysis {
    pub(crate) fn for_path(source: &str, path: &Path) -> Option<Self> {
        match FileKind::from_path(path) {
            FileKind::Yaml => Some(Self::Yaml(yaml::analyze(source))),
            FileKind::Toml => Some(Self::Toml(toml::analyze(source))),
            FileKind::Properties => Some(Self::Properties(properties::analyze(source))),
            _ => None,
        }
    }

    pub(crate) fn format(&self) -> SyntaxFormat {
        match self {
            Self::Yaml(_) => SyntaxFormat::Yaml,
            Self::Toml(_) => SyntaxFormat::Toml,
            Self::Properties(_) => SyntaxFormat::Properties,
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        match self {
            Self::Yaml(analysis) => analysis.bytes(),
            Self::Toml(analysis) => analysis.bytes(),
            Self::Properties(analysis) => analysis.bytes(),
        }
    }

    /// Общее представление диагностики не копирует диапазоны и не выделяет
    /// второй массив; сами результаты принадлежат конкретному парсеру.
    pub(crate) fn diagnostics(&self) -> impl Iterator<Item = SyntaxDiagnostic<'_>> {
        let (yaml, toml, properties) = match self {
            Self::Yaml(analysis) => (analysis.diagnostics.as_slice(), &[][..], &[][..]),
            Self::Toml(analysis) => (&[][..], analysis.diagnostics.as_slice(), &[][..]),
            Self::Properties(analysis) => (&[][..], &[][..], analysis.diagnostics.as_slice()),
        };
        yaml.iter()
            .map(|diagnostic| SyntaxDiagnostic {
                range: &diagnostic.range,
                kind: match diagnostic.kind {
                    YamlDiagnosticKind::Syntax => SyntaxDiagnosticKind::Syntax,
                    YamlDiagnosticKind::DuplicateKey => SyntaxDiagnosticKind::DuplicateKey,
                    YamlDiagnosticKind::UnknownAlias => SyntaxDiagnosticKind::UnknownAlias,
                    YamlDiagnosticKind::ResourceLimit => SyntaxDiagnosticKind::ResourceLimit,
                    YamlDiagnosticKind::Unavailable => SyntaxDiagnosticKind::Unavailable,
                },
            })
            .chain(toml.iter().map(|diagnostic| SyntaxDiagnostic {
                range: &diagnostic.range,
                kind: match diagnostic.kind {
                    TomlDiagnosticKind::Syntax => SyntaxDiagnosticKind::Syntax,
                    TomlDiagnosticKind::DuplicateKey => SyntaxDiagnosticKind::DuplicateKey,
                    TomlDiagnosticKind::ResourceLimit => SyntaxDiagnosticKind::ResourceLimit,
                    TomlDiagnosticKind::Unavailable => SyntaxDiagnosticKind::Unavailable,
                },
            }))
            .chain(properties.iter().map(|diagnostic| SyntaxDiagnostic {
                range: &diagnostic.range,
                kind: match diagnostic.kind {
                    PropertiesDiagnosticKind::InvalidUnicodeEscape => {
                        SyntaxDiagnosticKind::InvalidUnicodeEscape
                    }
                    PropertiesDiagnosticKind::ResourceLimit => SyntaxDiagnosticKind::ResourceLimit,
                },
            }))
    }
}
