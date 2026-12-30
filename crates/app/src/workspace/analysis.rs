//! Снимок синтаксического анализа: типизированные результаты парсеров хранятся
//! вместе с текстом документа; представление читает общие признаки диагностики.

use std::{ops::Range, path::Path};

use msstudio_extensions::language::HighlightRole;

use crate::domain::{
    hocon::{self, HoconAnalysis, HoconDiagnosticKind},
    json::{self, JsonAnalysis, JsonDiagnosticKind},
    project_files::FileKind,
    properties::{self, PropertiesAnalysis, PropertiesDiagnosticKind},
    provider::{Analysis as ProviderAnalysis, DiagnosticKind as ProviderDiagnosticKind},
    script::{self, ScriptAnalysis, ScriptDiagnosticKind, ScriptHighlightKind, ScriptKind},
    snbt::{SnbtAnalysis, SnbtDiagnosticKind, SnbtTokenKind},
    toml::{self, TomlAnalysis, TomlDiagnosticKind},
    yaml::{self, YamlAnalysis, YamlDiagnosticKind},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyntaxFormat {
    Yaml,
    Toml,
    Properties,
    Json,
    Hocon,
    Snbt,
    Script(ScriptKind),
    Provider(&'static str),
}

impl SyntaxFormat {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Yaml => "YAML",
            Self::Toml => "TOML",
            Self::Properties => "Properties",
            Self::Json => "JSON",
            Self::Hocon => "HOCON",
            Self::Snbt => "SNBT",
            Self::Provider(name) => name,
            Self::Script(ScriptKind::Shell) => "SH",
            Self::Script(ScriptKind::Batch) => "BAT",
        }
    }
}

pub(super) enum SelectionLexeme {
    Punctuation(Range<usize>),
    Comment {
        token: Range<usize>,
        group: Range<usize>,
    },
}

pub(super) struct CommentDecorations {
    pub links: Box<[Range<usize>]>,
    pub todos: Box<[super::TodoHighlight]>,
}

pub enum SyntaxAnalysis {
    Yaml(YamlAnalysis),
    Toml(TomlAnalysis),
    Properties(PropertiesAnalysis),
    Json(JsonAnalysis),
    Hocon(HoconAnalysis),
    Snbt(SnbtAnalysis),
    Script(ScriptKind, ScriptAnalysis),
    Provider(&'static str, ProviderAnalysis),
}

impl SyntaxAnalysis {
    pub fn sticky_scopes(&self) -> &crate::domain::folding::StickyIndex {
        match self {
            Self::Yaml(a) => a.sticky_scopes(),
            Self::Toml(a) => a.sticky_scopes(),
            Self::Properties(a) => a.sticky_scopes(),
            Self::Json(a) => a.sticky_scopes(),
            Self::Hocon(a) => a.sticky_scopes(),
            Self::Snbt(a) => a.sticky_scopes(),
            Self::Script(_, a) => a.sticky_scopes(),
            Self::Provider(_, a) => a.syntax.sticky_scopes(),
        }
    }

    /// Отдельный случай — синтаксически неполный снимок. Удерживаем
    /// только визуальные markers этой ревизии, которые уже прошли перенос.
    /// При полном (даже пустом) результате прежние markers не используются.
    pub(super) fn retain_sticky_if_incomplete(&mut self, previous: &Self) {
        if self.format() != previous.format()
            || previous.sticky_scopes().scopes().is_empty()
            || !self.sticky_scopes().scopes().is_empty()
        {
            return;
        }
        let incomplete = match self {
            Self::Yaml(a) => !a.has_structure(),
            Self::Json(a) => !a.has_structure(),
            Self::Toml(a) => !a.has_structure(),
            // HOCON публикует FoldIndex только при отсутствии ошибок
            // лексера и грамматики, даже если общий диапазон найден.
            Self::Hocon(a) => !a.has_structure() || !a.diagnostics.is_empty(),
            Self::Properties(_) | Self::Snbt(_) | Self::Script(..) | Self::Provider(..) => false,
        };
        use SyntaxDiagnosticKind as D;
        if !incomplete
            || self
                .diagnostics()
                .any(|d| matches!(d.kind, D::ResourceLimit | D::Unavailable))
            || !self
                .diagnostics()
                .any(|d| matches!(d.kind, D::Syntax | D::InvalidEscape))
        {
            return;
        }
        let markers = previous.sticky_scopes();
        match self {
            Self::Yaml(a) => a.retain_visual_sticky(markers),
            Self::Json(a) => a.retain_visual_sticky(markers),
            Self::Toml(a) => a.retain_visual_sticky(markers),
            Self::Hocon(a) => a.retain_visual_sticky(markers),
            Self::Properties(_) | Self::Snbt(_) | Self::Script(..) | Self::Provider(..) => {}
        }
    }

    pub(super) fn folds(&self) -> &crate::domain::folding::FoldIndex {
        match self {
            Self::Yaml(a) => a.folds(),
            Self::Toml(a) => a.folds(),
            Self::Properties(a) => a.folds(),
            Self::Json(a) => a.folds(),
            Self::Hocon(a) => a.folds(),
            Self::Snbt(a) => a.folds(),
            Self::Script(_, a) => a.folds(),
            Self::Provider(_, a) => a.syntax.folds(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyntaxDiagnosticKind {
    Syntax,
    DuplicateKey,
    UnknownAlias,
    UnresolvedReference,
    UnusedInclude,
    ExtensionWarning,
    InvalidUnicodeEscape,
    InvalidEscape,
    Uncertain,
    Extension,
    ExtensionPartial,
    ResourceLimit,
    Unavailable,
}

impl SyntaxDiagnosticKind {
    pub fn is_problem(self) -> bool {
        self.is_error() || matches!(self, Self::UnusedInclude | Self::ExtensionWarning)
    }

    pub fn is_error(self) -> bool {
        matches!(
            self,
            Self::Syntax
                | Self::DuplicateKey
                | Self::UnknownAlias
                | Self::UnresolvedReference
                | Self::InvalidUnicodeEscape
                | Self::InvalidEscape
                | Self::Extension
        )
    }
}

pub struct SyntaxDiagnostic<'a> {
    pub range: &'a Range<usize>,
    pub kind: SyntaxDiagnosticKind,
    pub reason: Option<&'a crate::domain::DiagnosticReason>,
}

#[derive(Clone)]
pub struct SyntaxErrorPosition {
    pub kind: SyntaxDiagnosticKind,
    pub reason: Option<crate::domain::DiagnosticReason>,
    pub line: usize,
    pub column: usize,
}

impl SyntaxAnalysis {
    pub fn for_path(source: &str, path: &Path) -> Option<Self> {
        Self::for_path_with_registry(source, path, crate::extensions::installed())
    }

    pub(crate) fn for_path_with_registry(
        source: &str,
        path: &Path,
        registry: Option<&msstudio_extensions::Registry>,
    ) -> Option<Self> {
        match FileKind::from_path(path) {
            FileKind::Yaml => Some(Self::Yaml(yaml::analyze_with_extension(
                source,
                registry.and_then(|registry| registry.matching(path)),
            ))),
            FileKind::Toml => Some(Self::Toml(toml::analyze(source))),
            FileKind::Properties => Some(Self::Properties(properties::analyze(source))),
            FileKind::Json => Some(Self::Json(json::analyze(source))),
            FileKind::Hocon => Some(Self::Hocon(hocon::analyze(source))),
            FileKind::Shell => Some(Self::Script(
                ScriptKind::Shell,
                script::analyze(source, ScriptKind::Shell),
            )),
            FileKind::Batch => Some(Self::Script(
                ScriptKind::Batch,
                script::analyze(source, ScriptKind::Batch),
            )),
            _ => None,
        }
    }

    pub fn format(&self) -> SyntaxFormat {
        match self {
            Self::Yaml(_) => SyntaxFormat::Yaml,
            Self::Toml(_) => SyntaxFormat::Toml,
            Self::Properties(_) => SyntaxFormat::Properties,
            Self::Json(_) => SyntaxFormat::Json,
            Self::Hocon(_) => SyntaxFormat::Hocon,
            Self::Snbt(_) => SyntaxFormat::Snbt,
            Self::Script(kind, _) => SyntaxFormat::Script(*kind),
            Self::Provider(name, _) => SyntaxFormat::Provider(name),
        }
    }

    pub(super) fn has_highlight_spans(&self) -> bool {
        match self {
            Self::Yaml(analysis) => !analysis.highlights.is_empty(),
            Self::Toml(analysis) => !analysis.highlights.is_empty(),
            Self::Properties(analysis) => !analysis.highlights.is_empty(),
            Self::Json(analysis) => !analysis.highlights.is_empty(),
            Self::Hocon(analysis) => !analysis.highlights.is_empty(),
            Self::Snbt(analysis) => !analysis.highlights.is_empty(),
            Self::Script(_, analysis) => !analysis.highlights.is_empty(),
            Self::Provider(_, analysis) => !analysis.syntax.highlights.is_empty(),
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
            Self::Snbt(a) => a.selection_ranges(offset).for_each(&mut visit),
            Self::Script(_, a) => a.selection_ranges(offset).for_each(&mut visit),
            Self::Provider(_, a) => a.selection_ranges(offset).for_each(&mut visit),
        }
    }

    /// Токены, которые Tree-sitter обычно оставляет без именованного PSI-аналога.
    /// Комментарий и цепочка соседних комментариев выбираются как в IDEA.
    pub(super) fn selection_lexeme(&self, source: &str, offset: usize) -> Option<SelectionLexeme> {
        use crate::domain::{
            hocon::HoconHighlightKind as H, json::JsonHighlightKind as J,
            properties::PropertiesHighlightKind as P, toml::TomlHighlightKind as T,
            yaml::YamlHighlightKind as Y,
        };
        let parent = |range: &Range<usize>| {
            let mut first = None;
            self.selection_ranges(range.start, |node, _| {
                if first.is_none() && node != *range {
                    first = Some(node);
                }
            });
            first
        };
        macro_rules! lexeme {
            ($analysis:expr, $punctuation:expr, $comment:expr) => {{
                let spans = &$analysis.highlights;
                let index = spans.partition_point(|span| span.range.end <= offset);
                let span = spans.get(index).filter(|span| span.range.contains(&offset))?;
                if span.kind == $punctuation {
                    Some(SelectionLexeme::Punctuation(span.range.clone()))
                } else if span.kind == $comment {
                    let mut group = span.range.clone();
                    let owner = parent(&span.range);
                    // PSI LineCommentSelectioner идёт по sibling-комментариям,
                    // пропуская только пробельные узлы, но не соседние значения.
                    for prev in spans[..index].iter().rev() {
                        if prev.kind != $comment || parent(&prev.range) != owner
                            || !source[prev.range.end..group.start].chars().all(char::is_whitespace) {
                            break;
                        }
                        group.start = prev.range.start;
                    }
                    for next in &spans[index + 1..] {
                        if next.kind != $comment || parent(&next.range) != owner
                            || !source[group.end..next.range.start].chars().all(char::is_whitespace) {
                            break;
                        }
                        group.end = next.range.end;
                    }
                    Some(SelectionLexeme::Comment { token: span.range.clone(), group })
                } else { None }
            }};
        }
        match self {
            Self::Yaml(a) => lexeme!(a, Y::Punctuation, Y::Comment),
            Self::Toml(a) => lexeme!(a, T::Punctuation, T::Comment),
            Self::Properties(a) => lexeme!(a, P::Separator, P::Comment),
            Self::Provider(_, a) => {
                lexeme!(a.syntax, HighlightRole::Punctuation, HighlightRole::Comment)
            }
            Self::Json(a) => lexeme!(a, J::Punctuation, J::Comment),
            Self::Hocon(a) => lexeme!(a, H::Punctuation, H::Comment),
            Self::Snbt(a) => {
                let index = a
                    .highlights
                    .partition_point(|token| token.range.end <= offset);
                a.highlights
                    .get(index)
                    .filter(|token| {
                        token.kind == SnbtTokenKind::Punctuation && token.range.contains(&offset)
                    })
                    .map(|token| SelectionLexeme::Punctuation(token.range.clone()))
            }
            Self::Script(_, a) => lexeme!(
                a,
                ScriptHighlightKind::Punctuation,
                ScriptHighlightKind::Comment
            ),
        }
    }

    pub(super) fn selection_escapes(&self, offset: usize) -> [Option<Range<usize>>; 2] {
        match self {
            Self::Yaml(a) => a.selection_escapes(offset),
            Self::Toml(a) => a.selection_escapes(offset),
            Self::Properties(a) => a.selection_escapes(offset),
            Self::Json(a) => a.selection_escapes(offset),
            Self::Hocon(a) => a.selection_escapes(offset),
            Self::Snbt(_) | Self::Provider(..) => [None, None],
            Self::Script(_, a) => a.selection_escapes(offset),
        }
    }

    /// Диапазоны отсортированы; разрешаем позицию каретки после последнего
    /// глифа числа. Вызывающий отдельно проверяет попадание в сам глиф.
    pub fn number_at(&self, byte: usize) -> Option<Range<usize>> {
        use crate::domain::{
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
            Self::Snbt(a) => find!(a, SnbtTokenKind::Number),
            Self::Script(_, a) => find!(a, ScriptHighlightKind::Number),
            Self::Provider(..) => None,
        }
    }

    pub(super) fn adjacent_brace(&self, caret: usize) -> Option<(usize, Option<usize>)> {
        match self {
            Self::Yaml(a) => a.adjacent_brace(caret),
            Self::Json(a) => a.adjacent_brace(caret),
            Self::Toml(a) => a.adjacent_brace(caret),
            Self::Hocon(a) => a.adjacent_brace(caret),
            Self::Snbt(a) => a.adjacent_brace(caret),
            Self::Script(_, a) => a.adjacent_brace(caret),
            Self::Properties(_) | Self::Provider(..) => None,
        }
    }

    pub(crate) fn reference_declaration(
        &self,
        source: &Range<usize>,
    ) -> Option<(Option<&Path>, Range<usize>)> {
        let Self::Hocon(analysis) = self else {
            return None;
        };
        let targets = analysis.reference_targets();
        let index = targets.partition_point(|target| target.source().start < source.start);
        let target = targets.get(index)?;
        (target.source() == *source)
            .then(|| (analysis.reference_document(target), target.declaration()))
    }

    pub(crate) fn include_reference(&self, source: &Range<usize>) -> Option<&Path> {
        let Self::Hocon(analysis) = self else {
            return None;
        };
        let targets = analysis.include_targets();
        let index = targets.partition_point(|target| target.source().start < source.start);
        let target = targets.get(index)?;
        analysis
            .include_document(target)
            .filter(|_| target.source() == *source)
    }

    pub fn bytes(&self) -> usize {
        match self {
            Self::Yaml(analysis) => analysis.bytes(),
            Self::Toml(analysis) => analysis.bytes(),
            Self::Properties(analysis) => analysis.bytes(),
            Self::Json(analysis) => analysis.bytes(),
            Self::Hocon(analysis) => analysis.bytes(),
            Self::Snbt(analysis) => analysis.bytes(),
            Self::Script(_, analysis) => analysis.bytes(),
            Self::Provider(_, analysis) => analysis.bytes(),
        }
    }

    /// Переносится цвет на известные участки нового текста, а при
    /// сертификате нейтральной правки — независимые визуальные отметки.
    /// Не подтверждённые красные лексические эффекты снимаются:
    /// ошибка могла уже исчезнуть, а новый парсер ещё не ответил.
    pub(crate) fn project_highlights(&self, before: &str, after: &str) -> Option<Self> {
        use crate::domain::{
            json::JsonHighlightKind as J, properties::PropertiesHighlightKind as P,
            toml::TomlHighlightKind as T, yaml::YamlHighlightKind as Y,
        };
        match self {
            Self::Yaml(a) => a
                .project_highlights_with_visuals(
                    before,
                    after,
                    |kind| kind != Y::Punctuation,
                    |kind| kind,
                    Y::Number,
                    |_| false,
                )
                .map(Self::Yaml),
            Self::Toml(a) => a
                .project_highlights_with_visuals(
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
                    T::Number,
                    |kind| kind == TomlDiagnosticKind::DuplicateKey,
                )
                .map(Self::Toml),
            Self::Properties(a) => a
                .project_highlights_with_visuals(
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
                    P::Number,
                    |_| false,
                )
                .map(Self::Properties),
            Self::Json(a) => a
                .project_highlights_with_visuals(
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
                    J::Number,
                    |_| false,
                )
                .map(Self::Json),
            Self::Hocon(a) => a.project_visuals(before, after).map(Self::Hocon),
            Self::Provider(name, a) => a
                .project_visuals(before, after)
                .map(|a| Self::Provider(name, a)),
            Self::Snbt(a) => a
                .project_highlights_with_visuals(
                    before,
                    after,
                    |kind| kind != SnbtTokenKind::Punctuation,
                    |kind| kind,
                    SnbtTokenKind::Number,
                    |_| false,
                )
                .map(Self::Snbt),
            Self::Script(kind, a) => a
                .project_highlights(
                    before,
                    after,
                    |role| {
                        matches!(
                            role,
                            ScriptHighlightKind::String
                                | ScriptHighlightKind::Comment
                                | ScriptHighlightKind::Number
                                | ScriptHighlightKind::Text
                                | ScriptHighlightKind::Command
                                | ScriptHighlightKind::Variable
                        )
                    },
                    |role| role,
                )
                .map(|analysis| Self::Script(*kind, analysis)),
        }
    }

    /// Ссылки и метки задач извлекаются из одного набора лексических
    /// диапазонов. Строки, значения, ключи и неизвестные форматы исключены.
    pub(super) fn comment_decorations(&self, source: &str) -> CommentDecorations {
        use crate::domain::{
            hocon::HoconHighlightKind as H, json::JsonHighlightKind as J,
            properties::PropertiesHighlightKind as P, toml::TomlHighlightKind as T,
            yaml::YamlHighlightKind as Y,
        };
        let format = self.format();
        macro_rules! collect {
            ($analysis:expr, $kind:expr) => {{
                let comments = $analysis
                    .highlights
                    .iter()
                    .filter(|token| token.kind == $kind)
                    .map(|token| token.range.clone());
                let links = crate::domain::links::detect_comments(source, comments.clone());
                let todos = if format == SyntaxFormat::Script(ScriptKind::Batch) {
                    Box::new([])
                } else {
                    super::todos::detect(source, comments, format == SyntaxFormat::Toml)
                };
                CommentDecorations {
                    links: links.into_boxed_slice(),
                    todos,
                }
            }};
        }
        match self {
            Self::Yaml(a) => collect!(a, Y::Comment),
            Self::Toml(a) => collect!(a, T::Comment),
            Self::Properties(a) => collect!(a, P::Comment),
            Self::Json(a) => collect!(a, J::Comment),
            Self::Script(_, a) => collect!(a, ScriptHighlightKind::Comment),
            Self::Hocon(a) => collect!(a, H::Comment),
            Self::Provider(_, a) => collect!(a.syntax, HighlightRole::Comment),
            Self::Snbt(_) => CommentDecorations {
                links: Box::new([]),
                todos: Box::new([]),
            },
        }
    }

    /// Общее представление диагностики не копирует диапазоны и не выделяет
    /// второй массив; сами результаты принадлежат конкретному парсеру.
    pub fn diagnostics(&self) -> impl Iterator<Item = SyntaxDiagnostic<'_>> {
        self.diagnostic_ranges(false)
    }

    pub fn display_diagnostics(&self) -> impl Iterator<Item = SyntaxDiagnostic<'_>> {
        self.diagnostic_ranges(true)
    }

    fn diagnostic_ranges(&self, visual: bool) -> impl Iterator<Item = SyntaxDiagnostic<'_>> {
        let provider = match self {
            Self::Provider(_, analysis) => analysis.syntax.diagnostics.as_slice(),
            _ => &[],
        };
        let (yaml, toml, properties, json, hocon, script, snbt) = match self {
            Self::Yaml(analysis) => (
                analysis.diagnostics.as_slice(),
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                &[][..],
            ),
            Self::Toml(analysis) => (
                &[][..],
                if visual {
                    analysis.display_diagnostics()
                } else {
                    analysis.diagnostics.as_slice()
                },
                &[][..],
                &[][..],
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
                &[][..],
                &[][..],
            ),
            Self::Json(analysis) => (
                &[][..],
                &[][..],
                &[][..],
                analysis.diagnostics.as_slice(),
                &[][..],
                &[][..],
                &[][..],
            ),
            Self::Hocon(analysis) => (
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                analysis.diagnostics.as_slice(),
                &[][..],
                &[][..],
            ),
            Self::Script(_, analysis) => (
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                analysis.diagnostics.as_slice(),
                &[][..],
            ),
            Self::Provider(..) => (
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                &[][..],
            ),
            Self::Snbt(analysis) => (
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                if visual {
                    analysis.display_diagnostics()
                } else {
                    analysis.diagnostics.as_slice()
                },
            ),
        };
        yaml.iter()
            .map(|diagnostic| SyntaxDiagnostic {
                range: &diagnostic.range,
                reason: diagnostic.reason.as_ref(),
                kind: match diagnostic.kind {
                    YamlDiagnosticKind::Syntax => SyntaxDiagnosticKind::Syntax,
                    YamlDiagnosticKind::DuplicateKey => SyntaxDiagnosticKind::DuplicateKey,
                    YamlDiagnosticKind::UnknownAlias => SyntaxDiagnosticKind::UnknownAlias,
                    YamlDiagnosticKind::Extension => SyntaxDiagnosticKind::Extension,
                    YamlDiagnosticKind::ExtensionPartial => SyntaxDiagnosticKind::ExtensionPartial,
                    YamlDiagnosticKind::ResourceLimit => SyntaxDiagnosticKind::ResourceLimit,
                    YamlDiagnosticKind::Unavailable => SyntaxDiagnosticKind::Unavailable,
                },
            })
            .chain(toml.iter().map(|diagnostic| SyntaxDiagnostic {
                range: &diagnostic.range,
                reason: diagnostic.reason.as_ref(),
                kind: match diagnostic.kind {
                    TomlDiagnosticKind::Syntax => SyntaxDiagnosticKind::Syntax,
                    TomlDiagnosticKind::DuplicateKey => SyntaxDiagnosticKind::DuplicateKey,
                    TomlDiagnosticKind::ResourceLimit => SyntaxDiagnosticKind::ResourceLimit,
                    TomlDiagnosticKind::Unavailable => SyntaxDiagnosticKind::Unavailable,
                },
            }))
            .chain(properties.iter().map(|diagnostic| SyntaxDiagnostic {
                range: &diagnostic.range,
                reason: diagnostic.reason.as_ref(),
                kind: match diagnostic.kind {
                    PropertiesDiagnosticKind::InvalidUnicodeEscape => {
                        SyntaxDiagnosticKind::InvalidUnicodeEscape
                    }
                    PropertiesDiagnosticKind::ResourceLimit => SyntaxDiagnosticKind::ResourceLimit,
                },
            }))
            .chain(json.iter().map(|diagnostic| SyntaxDiagnostic {
                range: &diagnostic.range,
                reason: diagnostic.reason.as_ref(),
                kind: match diagnostic.kind {
                    JsonDiagnosticKind::Syntax => SyntaxDiagnosticKind::Syntax,
                    JsonDiagnosticKind::InvalidEscape => SyntaxDiagnosticKind::InvalidEscape,
                    JsonDiagnosticKind::ResourceLimit => SyntaxDiagnosticKind::ResourceLimit,
                    JsonDiagnosticKind::Unavailable => SyntaxDiagnosticKind::Unavailable,
                },
            }))
            .chain(hocon.iter().map(|diagnostic| SyntaxDiagnostic {
                range: &diagnostic.range,
                reason: diagnostic.reason.as_ref(),
                kind: match diagnostic.kind {
                    HoconDiagnosticKind::Syntax => SyntaxDiagnosticKind::Syntax,
                    HoconDiagnosticKind::InvalidEscape => SyntaxDiagnosticKind::InvalidEscape,
                    HoconDiagnosticKind::UnresolvedReference => {
                        SyntaxDiagnosticKind::UnresolvedReference
                    }
                    HoconDiagnosticKind::UnusedInclude => SyntaxDiagnosticKind::UnusedInclude,
                    HoconDiagnosticKind::ResourceLimit => SyntaxDiagnosticKind::ResourceLimit,
                    HoconDiagnosticKind::Unavailable => SyntaxDiagnosticKind::Unavailable,
                },
            }))
            .chain(script.iter().map(|diagnostic| SyntaxDiagnostic {
                range: &diagnostic.range,
                reason: diagnostic.reason.as_ref(),
                kind: match diagnostic.kind {
                    ScriptDiagnosticKind::Syntax => SyntaxDiagnosticKind::Syntax,
                    ScriptDiagnosticKind::Uncertain => SyntaxDiagnosticKind::Uncertain,
                    ScriptDiagnosticKind::ResourceLimit => SyntaxDiagnosticKind::ResourceLimit,
                    ScriptDiagnosticKind::Unavailable => SyntaxDiagnosticKind::Unavailable,
                },
            }))
            .chain(provider.iter().map(|diagnostic| SyntaxDiagnostic {
                range: &diagnostic.range,
                reason: diagnostic.reason.as_ref(),
                kind: match diagnostic.kind {
                    ProviderDiagnosticKind::Error => SyntaxDiagnosticKind::Extension,
                    ProviderDiagnosticKind::Warning => SyntaxDiagnosticKind::ExtensionWarning,
                    ProviderDiagnosticKind::Partial => SyntaxDiagnosticKind::ExtensionPartial,
                    ProviderDiagnosticKind::ResourceLimit => SyntaxDiagnosticKind::ResourceLimit,
                    ProviderDiagnosticKind::Unavailable => SyntaxDiagnosticKind::Unavailable,
                },
            }))
            .chain(snbt.iter().map(|diagnostic| SyntaxDiagnostic {
                range: &diagnostic.range,
                reason: diagnostic.reason.as_ref(),
                kind: match diagnostic.kind {
                    SnbtDiagnosticKind::Syntax => SyntaxDiagnosticKind::Syntax,
                    SnbtDiagnosticKind::ResourceLimit => SyntaxDiagnosticKind::ResourceLimit,
                },
            }))
    }
}

#[cfg(test)]
mod visual_projection_tests {
    use super::*;
    use crate::workspace::PreviewText;
    use std::{path::Path, sync::Arc};

    fn document(text: &str, path: &str) -> PreviewText {
        PreviewText::for_path(text.to_owned(), Path::new(path))
    }

    fn visual_errors(doc: &PreviewText) -> Vec<(Range<usize>, SyntaxDiagnosticKind)> {
        doc.highlight_analysis()
            .into_iter()
            .flat_map(SyntaxAnalysis::display_diagnostics)
            .map(|error| (error.range.clone(), error.kind))
            .collect()
    }

    #[test]
    fn script_command_highlight_survives_typing_without_old_diagnostics() {
        let initial = document("printf '%s' \"hello\"\n# document\n", "start.sh");
        let projected =
            initial.projected_for_test(Arc::from("prinxtf '%s' \"hello\"\n# document\n"));
        assert!(projected.analysis().is_none());
        let Some(SyntaxAnalysis::Script(_, analysis)) = projected.highlight_analysis() else {
            panic!("script projection expected");
        };
        assert!(analysis.highlights.iter().any(|token| {
            token.kind == ScriptHighlightKind::Command
                && &projected.text[token.range.clone()] == "prinxtf"
        }));
        assert!(analysis.diagnostics.is_empty());
    }

    #[test]
    fn toml_duplicate_key_stays_visible_through_independent_value_edits_only() {
        let source = "name = \"hello\"\nbad = 1\nbad = 2\n";
        let initial = document(source, "test.toml");
        let expected = visual_errors(&initial);
        assert!(matches!(
            expected.as_slice(),
            [(_, SyntaxDiagnosticKind::DuplicateKey)]
        ));
        // Repeated UTF-8 edits remain certified even before a worker returns.
        let a = initial.projected_for_test(Arc::from(source.replace("hello", "helloz")));
        let b = a.projected_for_test(Arc::from(source.replace("hello", "hellozЖ")));
        let c = b.projected_for_test(Arc::from(source));
        for (doc, increment) in [(&a, 1), (&b, 3), (&c, 0)] {
            assert!(doc.analysis().is_none() && doc.first_error().is_none());
            assert!(
                doc.highlight_analysis()
                    .unwrap()
                    .diagnostics()
                    .next()
                    .is_none()
            );
            assert!(
                crate::presentation::diagnostic::target_byte(
                    doc,
                    0,
                    crate::presentation::DiagnosticDirection::Next
                )
                .is_none()
            );
            assert_eq!(
                visual_errors(doc),
                expected
                    .iter()
                    .map(|(range, kind)| {
                        (range.start + increment..range.end + increment, *kind)
                    })
                    .collect::<Vec<_>>()
            );
        }

        // Reaching a key, quote, second source range or unknown escape
        // invalidates the certificate. Later guessed colors cannot revive it.
        for changed in [
            source.replacen("bad", "good", 1),
            source.replace("hello", r#"hell"o"#),
            source.replace("hello", "hi\n"),
            source.replace("\"hello\"", "\"\"\"hello"),
            source.replace("name", "other").replace("hello", "helloz"),
        ] {
            let projected = initial.projected_for_test(Arc::from(changed));
            let errors = visual_errors(&projected);
            assert!(errors.is_empty(), "{}", projected.text);
            let next =
                projected.projected_for_test(Arc::from(projected.text.replace("hello", "helloz")));
            assert!(visual_errors(&next).is_empty());
        }
        let number = initial.projected_for_test(Arc::from(source.replace("bad = 1", "bad = 13")));
        assert_eq!(
            visual_errors(&number),
            expected
                .iter()
                .map(|(range, kind)| { (range.start + 1..range.end + 1, *kind) })
                .collect::<Vec<_>>()
        );
        let quoted = document("\"bad\" = 1\n\"bad\" = 2\n", "test.toml");
        assert!(!visual_errors(&quoted).is_empty());
        let fixed = quoted.projected_for_test(Arc::from("\"other\" = 1\n\"bad\" = 2\n"));
        assert!(
            visual_errors(&fixed).is_empty(),
            "quoted keys must not be certified as values"
        );
        let numeric = document("1 = 1\n1 = 2\n", "test.toml");
        assert!(!visual_errors(&numeric).is_empty());
        let fixed_numeric = numeric.projected_for_test(Arc::from("3 = 1\n1 = 2\n"));
        assert!(
            visual_errors(&fixed_numeric).is_empty(),
            "numeric keys must not be certified"
        );
    }

    #[test]
    fn brace_projection_rebases_both_offsets_and_never_uses_unsafe_old_structure() {
        for (path, source) in [
            ("test.toml", "arr = [1, 2]"),
            ("test.yaml", "arr: [1, 2]"),
            ("test.json", "{\"arr\": [1, 2]}"),
            ("test.conf", "arr = [1, 2]"),
        ] {
            let initial = document(source, path);
            let start = source.find('[').unwrap();
            let end = source.find(']').unwrap();
            assert_eq!(
                initial.adjacent_brace(1, end + 1),
                Some((end, Some(start))),
                "{path}"
            );
            let typed = source.replace("2]", "23]");
            let projected = initial.projected_for_test(Arc::from(typed.as_str()));
            assert!(projected.analysis().is_none());
            assert_eq!(
                projected.adjacent_brace(1, end + 2),
                Some((end + 1, Some(start))),
                "{path}"
            );
            let reverted = projected.projected_for_test(Arc::from(source));
            assert_eq!(
                reverted.adjacent_brace(1, end + 1),
                Some((end, Some(start))),
                "{path}"
            );
            let broken = reverted.projected_for_test(Arc::from(source.replace("2]", "2}")));
            assert!(broken.adjacent_brace(1, start + 1).is_none());
            let next_unknown =
                broken.projected_for_test(Arc::from(broken.text.replace("2}", "23}")));
            assert!(next_unknown.adjacent_brace(1, start + 1).is_none());
        }
    }
}
