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

/// Итог последней завершённой проверки. Геометрия отметок переносится
/// отдельно; количество не пересчитывается каждый кадр и не обнуляется при вводе.
#[derive(Clone, Copy, Default)]
pub(crate) struct DiagnosticCounts {
    pub errors: usize,
    pub warnings: usize,
    pub limited: bool,
    pub unavailable: bool,
    pub uncertain: bool,
}

impl DiagnosticCounts {
    pub(super) fn from_analysis(analysis: &SyntaxAnalysis) -> Self {
        let mut result = Self::default();
        for entry in analysis.display_diagnostics() {
            match entry.kind {
                error if error.is_error() => result.errors += 1,
                SyntaxDiagnosticKind::UnusedInclude | SyntaxDiagnosticKind::ExtensionWarning => {
                    result.warnings += 1;
                }
                SyntaxDiagnosticKind::ResourceLimit => result.limited = true,
                SyntaxDiagnosticKind::Unavailable => result.unavailable = true,
                SyntaxDiagnosticKind::Uncertain | SyntaxDiagnosticKind::ExtensionPartial => {
                    result.uncertain = true;
                }
                _ => {}
            }
        }
        result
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
                    None,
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
                    None,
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
                    None,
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
                    None,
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
                    None,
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

    pub(super) fn compose_intervening_visuals(
        &mut self,
        live: Option<&Self>,
        completed: &Self,
        gap: Range<usize>,
        map: Option<&crate::domain::editor_engine::SourceMap>,
        elapsed: bool,
    ) {
        use crate::domain::{
            hocon::HoconHighlightKind as H, json::JsonHighlightKind as J,
            properties::PropertiesHighlightKind as P, toml::TomlHighlightKind as T,
        };
        macro_rules! typed {
            ($a:expr,$b:expr,$live:expr,$neutral:expr) => {{
                let neutral = $neutral;
                let live = $live;
                if let Some(live) = live {
                    $a.retain_intervening_colors(live, gap.clone(), neutral);
                }
                if let Some(map) = map {
                    $a.restore_mapped_regions($b, gap, map, neutral);
                }
                if elapsed {
                    $a.retain_elapsed_diagnostic_points(
                        live.map_or(&[][..], |v| v.display_diagnostics()),
                    );
                }
            }};
        }
        macro_rules! compose { ($($v:ident => $neutral:expr),+) => {
            match (self, completed) {
                $((Self::$v(a),Self::$v(b)) => typed!(a,b,if let Some(Self::$v(c))=live {Some(c)} else {None},$neutral),)+
                (Self::Script(ka,a),Self::Script(kb,b)) if ka==kb => typed!(a,b,if let Some(Self::Script(kc,c))=live && ka==kc {Some(c)} else {None},|k| k),
                (Self::Provider(ka,a),Self::Provider(kb,b)) if ka==kb => typed!(&mut a.syntax,&b.syntax,if let Some(Self::Provider(kc,c))=live && ka==kc {Some(&c.syntax)} else {None},|k| k),
                _ => {}
            }
        }; }
        compose!(
            Yaml=>|k| k, Json=>|k| if k==J::InvalidEscape {J::Escape} else{k},
            Toml=>|k| if k==T::InvalidEscape {T::Escape} else{k},
            Properties=>|k| if k==P::InvalidEscape {P::Escape} else{k},
            Hocon=>|k| match k { H::InvalidEscape=>H::Escape, H::UnresolvedSubstitution=>H::Substitution, _=>k },
            Snbt=>|k| k
        );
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
        macro_rules! findings {
            ($a:expr) => {
                if visual {
                    $a.display_diagnostics()
                } else {
                    $a.diagnostics.as_slice()
                }
            };
        }
        let provider = match self {
            Self::Provider(_, analysis) => findings!(analysis.syntax),
            _ => &[],
        };
        let (yaml, toml, properties, json, hocon, script, snbt) = match self {
            Self::Yaml(analysis) => (
                findings!(analysis),
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                &[][..],
            ),
            Self::Toml(analysis) => (
                &[][..],
                findings!(analysis),
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                &[][..],
            ),
            Self::Properties(analysis) => (
                &[][..],
                &[][..],
                findings!(analysis),
                &[][..],
                &[][..],
                &[][..],
                &[][..],
            ),
            Self::Json(analysis) => (
                &[][..],
                &[][..],
                &[][..],
                findings!(analysis),
                &[][..],
                &[][..],
                &[][..],
            ),
            Self::Hocon(analysis) => (
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                findings!(analysis),
                &[][..],
                &[][..],
            ),
            Self::Script(_, analysis) => (
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                &[][..],
                findings!(analysis),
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
                findings!(analysis),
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
    fn toml_duplicate_key_keeps_unchanged_paint_not_a_stale_semantic_result() {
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

        // A token that was directly replaced is no longer a safe paint
        // location. On the other hand, changing the *other* key does not
        // erase this unchanged visual marker before the worker publishes.
        let changed = initial.projected_for_test(Arc::from(source.replace("bad = 2", "other = 2")));
        assert!(visual_errors(&changed).is_empty());
        let other_key = source.replacen("bad", "good", 1);
        let pending = initial.projected_for_test(Arc::from(other_key.as_str()));
        assert_eq!(visual_errors(&pending).len(), 1);
        assert!(pending.analysis().is_none());
        assert!(visual_errors(&document(&other_key, "test.toml")).is_empty());
        let number = initial.projected_for_test(Arc::from(source.replace("bad = 1", "bad = 13")));
        assert_eq!(
            visual_errors(&number),
            expected
                .iter()
                .map(|(range, kind)| { (range.start + 1..range.end + 1, *kind) })
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn unchanged_diagnostic_is_visible_but_never_clickable_in_every_text_config() {
        for (path, text) in [
            ("s.yml", "name: user\nbad: *missing\n"),
            ("s.toml", "name = 'user'\nbad = 1\nbad = 2\n"),
            ("s.json", "{\"name\":\"user\", \"bad\":\"\\q\"}"),
            ("s.properties", "name=user\nbad=\\uXYZQ\n"),
            ("s.conf", "name=user\nbad=${missing}\n"),
            ("s.sh", "# user\nif true; then\n echo test\n"),
            ("s.bat", "rem user\necho test |\n"),
        ] {
            let checked = document(text, path);
            let ranges = visual_errors(&checked);
            assert!(!ranges.is_empty(), "{path}");
            let mut display = checked;
            for step in 1..=4 {
                let text = text.replace("user", &format!("user{}", "Ж".repeat(step)));
                display = display.projected_for_test(Arc::from(text));
                assert_eq!(
                    visual_errors(&display),
                    ranges
                        .iter()
                        .map(|(r, k)| (r.start + 2 * step..r.end + 2 * step, *k))
                        .collect::<Vec<_>>(),
                    "{path}"
                );
                assert!(!display.diagnostics_current());
                assert!(display.first_error().is_none());
                assert!(
                    crate::presentation::diagnostic::target_byte(
                        &display,
                        0,
                        crate::presentation::DiagnosticDirection::Next
                    )
                    .is_none()
                );
            }
        }
    }

    #[test]
    fn snbt_editor_keeps_visual_error_without_reusing_old_codec_validation() {
        let source = "{name:'ok', count:[B;999b]}";
        let buffer =
            crate::domain::editor_engine::EditorBuffer::new_read_only(source.to_owned()).unwrap();
        let (doc, checked) = PreviewText::for_snbt_snapshot(buffer.view().clone(), None);
        assert!(checked.is_err());
        let marks = visual_errors(&doc);
        assert!(!marks.is_empty());
        let next = doc.projected_for_test(Arc::from(source.replace("ok", "йok")));
        assert!(next.analysis().is_none() && !next.diagnostics_current());
        assert_eq!(
            visual_errors(&next),
            marks
                .into_iter()
                .map(|(r, k)| (r.start + 2..r.end + 2, k))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn elapsed_worker_keeps_only_its_own_errors_between_disjoint_edits() {
        use crate::domain::editor_engine::{EditorBuffer, Replacement, Selection, TextLimit};
        fn run(path: &str, initial: &str, checked: &str, remains: bool) {
            let previous = document(initial, path);
            assert!(!visual_errors(&previous).is_empty());
            let mut buffer =
                EditorBuffer::new(checked.to_owned(), TextLimit::new(4096, false, false)).unwrap();
            let origin = buffer.view().clone();
            let worker = PreviewText::for_engine_snapshot(origin.clone(), Path::new(path));
            let mut displayed = previous.projected_for_test(Arc::from(checked));
            assert!(!visual_errors(&displayed).is_empty());
            for (offset, text) in [(0, "# Ж\n"), (buffer.text().len() + 5, "end")] {
                let edit = Replacement {
                    range: offset..offset,
                    text,
                };
                buffer
                    .apply(buffer.revision(), &[edit], &[Selection::caret(0)], 0)
                    .unwrap();
                displayed = displayed.projected_for_test(Arc::from(buffer.text()));
            }
            assert!(!visual_errors(&displayed).is_empty());
            let map = buffer.projection_from(&origin).unwrap();
            displayed.publish_elapsed_analysis(&worker, Some(&map));
            let errors = visual_errors(&displayed);
            assert_eq!(errors.len(), usize::from(remains));
            assert_eq!(
                displayed.published_counts().unwrap().errors,
                usize::from(remains)
            );
            assert!(!displayed.diagnostics_current() && displayed.first_error().is_none());
            if remains {
                assert!(displayed.text[errors[0].0.clone()].contains("\\u"));
                let Some(SyntaxAnalysis::Properties(a)) = displayed.highlight_analysis() else {
                    panic!()
                };
                assert!(
                    a.highlights
                        .iter()
                        .any(|h| h.kind == properties::PropertiesHighlightKind::InvalidEscape)
                );
            }
        }
        let src = "first=1\nbad=\\uXYZQ\nlast=ok\n";
        run("probe.properties", src, src, true);
        run(
            "probe.yml",
            "dup: 1\ndup: 2\nlast: ok\n",
            "one: 1\ndup: 2\nlast: ok\n",
            false,
        );
    }

    #[test]
    fn delayed_missing_element_cannot_create_new_eof_marker_but_keeps_an_old_one() {
        let invalid = "# heading\nif true; then\n echo hello\n";
        let fixed = "# heading\nprintf '%s' hello\n";
        let worker = document(invalid, "probe.sh");
        let problem = visual_errors(&worker);
        assert!(problem.iter().any(|(range, _)| range.is_empty()));
        let mut live = document(fixed, "probe.sh").projected_for_test(Arc::from(fixed));
        live.publish_elapsed_analysis(&worker, None);
        assert!(visual_errors(&live).is_empty());
        assert_eq!(live.published_counts().unwrap().errors, 0);
        assert!(!live.diagnostics_current());

        // Та же ранее проверенная точка сдвигается при правке комментария.
        // Старый рисунок не мигает на следующем ответе, новый адрес остаётся
        // недействительным до точного снимка.
        let edited = invalid.replace("heading", "heading++");
        let mut live = worker.projected_for_test(Arc::from(edited.as_str()));
        let prior = visual_errors(&live);
        assert!(!prior.is_empty());
        live.publish_elapsed_analysis(&worker, None);
        assert_eq!(visual_errors(&live), prior);
        assert_eq!(live.published_counts().unwrap().errors, problem.len());
        assert!(live.first_error().is_none());
        let exact = document(fixed, "probe.sh");
        assert!(visual_errors(&exact).is_empty() && exact.diagnostics_current());
    }

    #[test]
    fn editing_inside_an_unresolved_hocon_reference_keeps_its_visual_anchor_only() {
        let source = "title = ${filtrRedPaneDark}\n";
        let checked = document(source, "items.conf");
        let mut current = checked;
        for value in [
            "filtrRed PaneDark",
            "filtrRed ПPaneDark",
            "filtrRedPaneDark",
        ] {
            current =
                current.projected_for_test(Arc::from(source.replace("filtrRedPaneDark", value)));
            let errors = visual_errors(&current);
            assert_eq!(errors.len(), 1);
            let range = errors[0].0.clone();
            assert_eq!(&current.text[range.clone()], value);
            let Some(SyntaxAnalysis::Hocon(a)) = current.highlight_analysis() else {
                panic!()
            };
            assert!(
                a.highlights.iter().any(|h| h.range == range
                    && h.kind == hocon::HoconHighlightKind::UnresolvedSubstitution)
            );
            assert!(!current.diagnostics_current() && a.reference_targets().is_empty());
        }
        for changed in ["filtrRed}PaneDark", "filtrRed\nPaneDark", "replacement", ""] {
            let next =
                current.projected_for_test(Arc::from(source.replace("filtrRedPaneDark", changed)));
            assert!(visual_errors(&next).is_empty(), "{changed:?}");
        }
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
