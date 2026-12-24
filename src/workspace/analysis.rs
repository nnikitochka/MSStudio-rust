//! Снимок синтаксического анализа: типизированные результаты парсеров хранятся
//! вместе с текстом документа; представление читает общие признаки диагностики.

use std::{ops::Range, path::Path};

use msstudio::{
    hocon::{self, HoconAnalysis, HoconDiagnosticKind},
    json::{self, JsonAnalysis, JsonDiagnosticKind},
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
    Json,
    Hocon,
}

pub(crate) enum SyntaxAnalysis {
    Yaml(YamlAnalysis),
    Toml(TomlAnalysis),
    Properties(PropertiesAnalysis),
    Json(JsonAnalysis),
    Hocon(HoconAnalysis),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SyntaxDiagnosticKind {
    Syntax,
    DuplicateKey,
    UnknownAlias,
    InvalidUnicodeEscape,
    InvalidEscape,
    ResourceLimit,
    Unavailable,
}

impl SyntaxDiagnosticKind {
    pub(crate) fn is_error(self) -> bool {
        matches!(
            self,
            Self::Syntax
                | Self::DuplicateKey
                | Self::UnknownAlias
                | Self::InvalidUnicodeEscape
                | Self::InvalidEscape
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
            FileKind::Json => Some(Self::Json(json::analyze(source))),
            FileKind::Hocon => Some(Self::Hocon(hocon::analyze(source))),
            _ => None,
        }
    }

    pub(crate) fn format(&self) -> SyntaxFormat {
        match self {
            Self::Yaml(_) => SyntaxFormat::Yaml,
            Self::Toml(_) => SyntaxFormat::Toml,
            Self::Properties(_) => SyntaxFormat::Properties,
            Self::Json(_) => SyntaxFormat::Json,
            Self::Hocon(_) => SyntaxFormat::Hocon,
        }
    }

    pub(super) fn has_highlight_spans(&self) -> bool {
        match self {
            Self::Yaml(analysis) => !analysis.highlights.is_empty(),
            Self::Toml(analysis) => !analysis.highlights.is_empty(),
            Self::Properties(analysis) => !analysis.highlights.is_empty(),
            Self::Json(analysis) => !analysis.highlights.is_empty(),
            Self::Hocon(analysis) => !analysis.highlights.is_empty(),
        }
    }

    pub(super) fn selection_ranges(&self, offset: usize, visit: impl FnMut(Range<usize>, bool)) {
        let mut visit = visit;
        let mut visit = |(range, quoted)| visit(range, quoted);
        match self {
            Self::Yaml(a) => a.selection_ranges(offset).for_each(&mut visit),
            Self::Toml(a) => a.selection_ranges(offset).for_each(&mut visit),
            Self::Properties(a) => a.selection_ranges(offset).for_each(&mut visit),
            Self::Json(a) => a.selection_ranges(offset).for_each(&mut visit),
            Self::Hocon(a) => a.selection_ranges(offset).for_each(&mut visit),
        }
    }

    pub(super) fn selection_escapes(&self, offset: usize) -> [Option<Range<usize>>; 2] {
        match self {
            Self::Yaml(a) => a.selection_escapes(offset),
            Self::Toml(a) => a.selection_escapes(offset),
            Self::Properties(a) => a.selection_escapes(offset),
            Self::Json(a) => a.selection_escapes(offset),
            Self::Hocon(a) => a.selection_escapes(offset),
        }
    }

    /// Диапазоны отсортированы; разрешаем позицию каретки после последнего
    /// глифа числа. Вызывающий отдельно проверяет попадание в сам глиф.
    pub(crate) fn number_at(&self, byte: usize) -> Option<Range<usize>> {
        use msstudio::{
            hocon::HoconHighlightKind as H, json::JsonHighlightKind as J,
            properties::PropertiesHighlightKind as P, toml::TomlHighlightKind as T,
            yaml::YamlHighlightKind as Y,
        };

        macro_rules! find {
            ($analysis:expr, $kind:expr) => {{
                let spans = &$analysis.highlights;
                let next = spans.partition_point(|span| span.range.end <= byte);
                spans
                    .get(next)
                    .filter(|span| span.range.start <= byte && span.kind == $kind)
                    .or_else(|| {
                        let previous = spans.get(next.checked_sub(1)?)?;
                        (previous.range.end == byte && previous.kind == $kind).then_some(previous)
                    })
                    .map(|span| span.range.clone())
            }};
        }

        match self {
            Self::Yaml(a) => find!(a, Y::Number),
            Self::Toml(a) => find!(a, T::Number),
            Self::Properties(a) => find!(a, P::Number),
            Self::Json(a) => find!(a, J::Number),
            Self::Hocon(a) => find!(a, H::Number),
        }
    }

    pub(super) fn adjacent_brace(&self, caret: usize) -> Option<(usize, Option<usize>)> {
        match self {
            Self::Yaml(a) => a.adjacent_brace(caret),
            Self::Json(a) => a.adjacent_brace(caret),
            Self::Toml(a) => a.adjacent_brace(caret),
            Self::Hocon(a) => a.adjacent_brace(caret),
            Self::Properties(_) => None,
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        match self {
            Self::Yaml(analysis) => analysis.bytes(),
            Self::Toml(analysis) => analysis.bytes(),
            Self::Properties(analysis) => analysis.bytes(),
            Self::Json(analysis) => analysis.bytes(),
            Self::Hocon(analysis) => analysis.bytes(),
        }
    }

    /// Переносится только цвет на известные участки нового текста.
    /// Красные лексические эффекты старой версии тоже снимаются:
    /// ошибка могла уже исчезнуть, а новый парсер ещё не ответил.
    pub(crate) fn project_highlights(&self, before: &str, after: &str) -> Option<Self> {
        use msstudio::{
            hocon::HoconHighlightKind as H, json::JsonHighlightKind as J,
            properties::PropertiesHighlightKind as P, toml::TomlHighlightKind as T,
            yaml::YamlHighlightKind as Y,
        };
        match self {
            Self::Yaml(a) => a
                .project_highlights(before, after, |kind| kind != Y::Punctuation, |kind| kind)
                .map(Self::Yaml),
            Self::Toml(a) => a
                .project_highlights(
                    before,
                    after,
                    |kind| !matches!(kind, T::Escape | T::InvalidEscape | T::Punctuation),
                    |kind| {
                        if kind == T::InvalidEscape {
                            T::Escape
                        } else {
                            kind
                        }
                    },
                )
                .map(Self::Toml),
            Self::Properties(a) => a
                .project_highlights(
                    before,
                    after,
                    |kind| matches!(kind, P::Key | P::Value | P::Number | P::Comment),
                    |kind| {
                        if kind == P::InvalidEscape {
                            P::Escape
                        } else {
                            kind
                        }
                    },
                )
                .map(Self::Properties),
            Self::Json(a) => a
                .project_highlights(
                    before,
                    after,
                    |kind| !matches!(kind, J::Escape | J::InvalidEscape | J::Punctuation),
                    |kind| {
                        if kind == J::InvalidEscape {
                            J::Escape
                        } else {
                            kind
                        }
                    },
                )
                .map(Self::Json),
            Self::Hocon(a) => a
                .project_highlights(
                    before,
                    after,
                    |kind| {
                        matches!(
                            kind,
                            H::Key | H::String | H::Number | H::Comment | H::Substitution
                        )
                    },
                    |kind| {
                        if kind == H::InvalidEscape {
                            H::Escape
                        } else {
                            kind
                        }
                    },
                )
                .map(Self::Hocon),
        }
    }

    /// Передаём детектору только реальные лексические Comment-диапазоны.
    /// Строки, значения, ключи и неизвестные форматы сюда не попадают.
    pub(crate) fn detect_links(&self, source: &str) -> Vec<Range<usize>> {
        use msstudio::{
            hocon::HoconHighlightKind as H, json::JsonHighlightKind as J,
            properties::PropertiesHighlightKind as P, toml::TomlHighlightKind as T,
            yaml::YamlHighlightKind as Y,
        };
        match self {
            Self::Yaml(a) => msstudio::links::detect_comments(
                source,
                a.highlights
                    .iter()
                    .filter(|token| token.kind == Y::Comment)
                    .map(|token| token.range.clone()),
            ),
            Self::Toml(a) => msstudio::links::detect_comments(
                source,
                a.highlights
                    .iter()
                    .filter(|token| token.kind == T::Comment)
                    .map(|token| token.range.clone()),
            ),
            Self::Properties(a) => msstudio::links::detect_comments(
                source,
                a.highlights
                    .iter()
                    .filter(|token| token.kind == P::Comment)
                    .map(|token| token.range.clone()),
            ),
            Self::Json(a) => msstudio::links::detect_comments(
                source,
                a.highlights
                    .iter()
                    .filter(|token| token.kind == J::Comment)
                    .map(|token| token.range.clone()),
            ),
            Self::Hocon(a) => msstudio::links::detect_comments(
                source,
                a.highlights
                    .iter()
                    .filter(|token| token.kind == H::Comment)
                    .map(|token| token.range.clone()),
            ),
        }
    }

    /// Общее представление диагностики не копирует диапазоны и не выделяет
    /// второй массив; сами результаты принадлежат конкретному парсеру.
    pub(crate) fn diagnostics(&self) -> impl Iterator<Item = SyntaxDiagnostic<'_>> {
        let (yaml, toml, properties, json, hocon) = match self {
            Self::Yaml(analysis) => (
                analysis.diagnostics.as_slice(),
                &[][..],
                &[][..],
                &[][..],
                &[][..],
            ),
            Self::Toml(analysis) => (
                &[][..],
                analysis.diagnostics.as_slice(),
                &[][..],
                &[][..],
                &[][..],
            ),
            Self::Properties(analysis) => (
                &[][..],
                &[][..],
                analysis.diagnostics.as_slice(),
                &[][..],
                &[][..],
            ),
            Self::Json(analysis) => (
                &[][..],
                &[][..],
                &[][..],
                analysis.diagnostics.as_slice(),
                &[][..],
            ),
            Self::Hocon(analysis) => (
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                analysis.diagnostics.as_slice(),
            ),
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
            .chain(json.iter().map(|diagnostic| SyntaxDiagnostic {
                range: &diagnostic.range,
                kind: match diagnostic.kind {
                    JsonDiagnosticKind::Syntax => SyntaxDiagnosticKind::Syntax,
                    JsonDiagnosticKind::InvalidEscape => SyntaxDiagnosticKind::InvalidEscape,
                    JsonDiagnosticKind::ResourceLimit => SyntaxDiagnosticKind::ResourceLimit,
                    JsonDiagnosticKind::Unavailable => SyntaxDiagnosticKind::Unavailable,
                },
            }))
            .chain(hocon.iter().map(|diagnostic| SyntaxDiagnostic {
                range: &diagnostic.range,
                kind: match diagnostic.kind {
                    HoconDiagnosticKind::Syntax => SyntaxDiagnosticKind::Syntax,
                    HoconDiagnosticKind::InvalidEscape => SyntaxDiagnosticKind::InvalidEscape,
                    HoconDiagnosticKind::ResourceLimit => SyntaxDiagnosticKind::ResourceLimit,
                    HoconDiagnosticKind::Unavailable => SyntaxDiagnosticKind::Unavailable,
                },
            }))
    }
}
