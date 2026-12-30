//! Локальный анализ HOCON без чтения include и вычисления подстановок.

mod completion;
mod grammar;
mod lexer;
mod material;
mod path;
mod references;

pub use completion::{substitution_literal, substitution_segment_prefix, substitution_trigger};
pub use material::material_value_context;
pub use references::{IncludeTarget, ReferenceTarget, resolver};

use std::{
    path::{Path, PathBuf},
    time::Instant,
};

use crate::syntax::{
    Analysis, Diagnostic, Highlight, HighlightError, MAX_HIGHLIGHTS, MAX_SOURCE_BYTES,
    PHASE_BUDGET, Structure, disjoint_ranges,
};

type Syntax = Analysis<HoconHighlightKind, HoconDiagnosticKind>;

#[derive(Debug, Default)]
pub struct HoconAnalysis {
    syntax: Syntax,
    references: Vec<ReferenceTarget>,
    includes: Vec<IncludeTarget>,
    dependencies: Vec<PathBuf>,
    needs_graph: bool,
    has_declarations: bool,
}

impl std::ops::Deref for HoconAnalysis {
    type Target = Syntax;

    fn deref(&self) -> &Self::Target {
        &self.syntax
    }
}

impl std::ops::DerefMut for HoconAnalysis {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.syntax
    }
}

impl HoconAnalysis {
    /// Независимый от синтаксиса слой: выделение, токены и ссылки остаются прежними.
    pub fn unused_include_at(&self, byte: usize) -> Option<&HoconDiagnostic> {
        self.display_diagnostics()
            .partition_point(|d| d.range.start <= byte)
            .checked_sub(1)
            .map(|i| &self.display_diagnostics()[i])
            .filter(|d| d.kind == HoconDiagnosticKind::UnusedInclude && d.range.contains(&byte))
    }

    pub fn reference_targets(&self) -> &[ReferenceTarget] {
        &self.references
    }

    pub fn include_targets(&self) -> &[IncludeTarget] {
        &self.includes
    }

    pub fn include_document(&self, target: &IncludeTarget) -> Option<&Path> {
        usize::from(target.document())
            .checked_sub(1)
            .and_then(|i| self.dependencies.get(i))
            .map(PathBuf::as_path)
    }

    pub fn bytes(&self) -> usize {
        self.syntax.bytes()
            + self.references.capacity() * size_of::<ReferenceTarget>()
            + self.includes.capacity() * size_of::<IncludeTarget>()
            + self.dependencies.capacity() * size_of::<PathBuf>()
            + self
                .dependencies
                .iter()
                .map(|path| path.capacity())
                .sum::<usize>()
    }

    /// Нужна проверка локальных include или разрешение подстановок через импорты.
    pub fn needs_graph(&self) -> bool {
        self.needs_graph
    }

    /// Есть доступное по пути объявление в грамматически корректном документе.
    pub fn has_declarations(&self) -> bool {
        self.has_declarations
    }

    /// Проверенные и запрошенные локальные зависимости в рамках корня сборки.
    pub fn dependencies(&self) -> &[PathBuf] {
        &self.dependencies
    }

    /// None означает объявление в том же снимке документа.
    pub fn reference_document(&self, target: &ReferenceTarget) -> Option<&Path> {
        usize::from(target.document())
            .checked_sub(1)
            .and_then(|i| self.dependencies.get(i))
            .map(PathBuf::as_path)
    }

    /// Внешний файл или права наблюдения изменились: прежнее решение
    /// графа больше нельзя показывать даже как последний визуальный ответ.
    pub fn revoke_graph_visuals(&mut self) {
        self.syntax.retain_visual_diagnostics(|d| {
            !matches!(
                d.kind,
                HoconDiagnosticKind::UnusedInclude | HoconDiagnosticKind::UnresolvedReference
            )
        });
        for token in &mut self.syntax.highlights {
            if token.kind == HoconHighlightKind::UnresolvedSubstitution {
                token.kind = HoconHighlightKind::Substitution;
            }
        }
    }

    pub fn project_visuals(&self, before: &str, after: &str) -> Option<Self> {
        use HoconHighlightKind as H;
        self.syntax
            .project_highlights_with_visuals(
                before,
                after,
                |kind| {
                    matches!(
                        kind,
                        H::Key
                            | H::String
                            | H::Number
                            | H::Comment
                            | H::Substitution
                            | H::UnresolvedSubstitution
                    )
                },
                |kind| match kind {
                    H::InvalidEscape => H::Escape,
                    H::UnresolvedSubstitution => H::Substitution,
                    _ => kind,
                },
                H::Number,
                Some((
                    H::UnresolvedSubstitution,
                    HoconDiagnosticKind::UnresolvedReference,
                )),
            )
            .map(|syntax| Self {
                syntax,
                references: Vec::new(),
                includes: Vec::new(),
                dependencies: Vec::new(),
                needs_graph: false,
                has_declarations: false,
            })
    }
}

pub type HoconHighlight = Highlight<HoconHighlightKind>;
pub type HoconDiagnostic = Diagnostic<HoconDiagnosticKind>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HoconHighlightKind {
    Key,
    String,
    Number,
    Keyword,
    Comment,
    Escape,
    InvalidEscape,
    Substitution,
    UnresolvedSubstitution,
    Include,
    Punctuation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HoconDiagnosticKind {
    Syntax,
    InvalidEscape,
    UnresolvedReference,
    UnusedInclude,
    ResourceLimit,
    Unavailable,
}

/// Причины, которые непосредственно различают лексер/грамматика.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HoconDiagnosticReason {
    EmptyInclude,
    OverriddenInclude,
    TrailingContent,
    ExpectedAssignment,
    AppendInsideArray,
    ExpectedSeparator,
    ExpectedValue,
    UnclosedObject,
    UnclosedArray,
    IncompatibleConcatenation,
    ExpectedPath,
    EmptyPathSegment,
    InvalidSubstitutionSuffix,
    UnclosedSubstitution,
    ExpectedIncludeResource,
    ExpectedQuotedIncludeArgument,
    InvalidIncludeUrl,
    ExpectedIncludeOpenParen,
    ExpectedIncludeCloseParen,
    ForbiddenUnquotedCharacter,
    PlusOutsideNumber,
    UnterminatedString,
    UnterminatedMultilineString,
    ControlInString,
    InvalidEscape,
}

/// Проверяет единственный снимок текста, не создавая дерево значений. Никаких
/// операций с окружением, другими файлами или сетью, даже для include.
pub fn analyze(source: &str) -> HoconAnalysis {
    analyze_with(source, None)
}

fn analyze_with(source: &str, mut graph: Option<resolver::Input<'_>>) -> HoconAnalysis {
    if source.len() > MAX_SOURCE_BYTES {
        return limited();
    }
    let deadline = Instant::now() + PHASE_BUDGET;
    let Ok(mut lexical) = lexer::scan(source, deadline) else {
        return limited();
    };
    let Ok(parsed) = grammar::check(source, &mut lexical.tokens, deadline, None) else {
        return limited();
    };

    let mut result = HoconAnalysis::default();
    // Лексическая ошибка имеет более точную позицию, например внутри строки.
    // Показываем первую ошибку, а не вторичные последствия её восстановления.
    let complete = lexical.error.is_none() && parsed.error.is_none();
    let diagnostic = match (lexical.error, parsed.error) {
        (Some(lexical), Some(grammar)) if grammar.range.start < lexical.range.start => {
            Some(grammar)
        }
        (Some(lexical), _) => Some(lexical),
        (None, grammar) => grammar,
    };
    if let Some(error) = diagnostic {
        result.diagnostics.push(error);
    }

    use lexer::Kind as TokenKind;
    // Подстановка маркируется грамматикой отдельной ролью, которую
    // disjoint ranges затем объединяет с именем/возможными кавычками.
    // Берём лексические границы токенов до объединения, включая ${...}.
    result.braces = crate::syntax::BraceIndex::build(lexical.tokens.iter().filter_map(|token| {
        let (offset, symbol) = match token.kind {
            TokenKind::OpenObject => (token.start, b'{'),
            TokenKind::CloseObject => (token.start, b'}'),
            TokenKind::OpenArray => (token.start, b'['),
            TokenKind::CloseArray => (token.start, b']'),
            TokenKind::Substitution => (token.start + 1, b'{'),
            TokenKind::OpenParen if token.style == Some(HoconHighlightKind::Punctuation) => {
                (token.start, b'(')
            }
            TokenKind::CloseParen if token.style == Some(HoconHighlightKind::Punctuation) => {
                (token.start, b')')
            }
            _ => return None,
        };
        Some((offset, symbol))
    }));
    // Лексер отмечает все неправильные токены, хотя диагностика показывает
    // только первый. Ни одна содержащая такой токен область не скрывается.
    let invalid: Vec<_> = lexical
        .tokens
        .iter()
        .filter(|token| !token.valid)
        .map(|token| token.range())
        .chain(parsed.recovered)
        .collect();
    let graph_start = Instant::now();
    result.has_declarations = complete && parsed.has_declarations;
    let mut includes = Vec::new();
    let references = complete
        .then(|| {
            let local = parsed.references;
            result.needs_graph = !parsed.local_includes.is_empty()
                || local.as_ref().is_some_and(references::Builder::needs_graph);
            if result.needs_graph
                && let Some(input) = graph.as_mut()
            {
                resolver::resolve(
                    input,
                    local.unwrap_or_default(),
                    source,
                    &lexical.tokens,
                    deadline,
                    &mut result.dependencies,
                    (&parsed.local_includes, &mut includes),
                )
            } else {
                local?.finish(source, &lexical.tokens, deadline)
            }
        })
        .flatten();
    let graph_limited = graph.is_some() && result.needs_graph && references.is_none();
    let deadline = if graph.is_some() && result.needs_graph {
        deadline + graph_start.elapsed()
    } else {
        deadline
    };
    for token in lexical.tokens {
        if let Some(kind) = token.style {
            if lexical.spans.len() == MAX_HIGHLIGHTS {
                return limited();
            }
            lexical.spans.push(HoconHighlight {
                range: token.range(),
                kind,
            });
        }
    }
    result.structure = Structure::from_inspected_ranges(parsed.ranges, complete);
    result.structure.mark_lists(parsed.lists);
    result.structure.mark_literals(parsed.literals);
    result.structure.set_folds(parsed.folds.finish(source));
    result.exclude_folds_at_ranges(source, invalid);
    result.exclude_diagnosed_folds(source, |kind| {
        matches!(
            kind,
            HoconDiagnosticKind::Syntax | HoconDiagnosticKind::InvalidEscape
        )
    });
    result.structure.set_escapes(
        lexical
            .spans
            .iter()
            .filter(|span| {
                matches!(
                    span.kind,
                    HoconHighlightKind::Escape | HoconHighlightKind::InvalidEscape
                )
            })
            .map(|span| span.range.clone()),
    );
    if let Some((_, diagnostics)) = &references
        && lexical.spans.len() + diagnostics.len() <= MAX_HIGHLIGHTS
    {
        lexical.spans.extend(
            diagnostics
                .iter()
                .filter(|d| d.kind == HoconDiagnosticKind::UnresolvedReference)
                .map(|diagnostic| HoconHighlight {
                    range: diagnostic.range.clone(),
                    kind: HoconHighlightKind::UnresolvedSubstitution,
                }),
        );
    }
    match disjoint_ranges(&lexical.spans, priority) {
        Ok(spans) if Instant::now() < deadline => result.highlights = spans,
        Ok(_) | Err(HighlightError::ResourceLimit) => return limited(),
        Err(HighlightError::Unavailable) => {
            result.braces = crate::syntax::BraceIndex::default();
            result.diagnostics.insert(
                0,
                HoconDiagnostic {
                    range: 0..0,
                    kind: HoconDiagnosticKind::Unavailable,
                    reason: None,
                },
            );
        }
    }
    if result.diagnostics.is_empty() {
        result.set_numeric_values(parsed.numbers);
        if let Some((targets, diagnostics)) = references {
            result.references = targets;
            result.includes = includes;
            result.diagnostics.extend(diagnostics);
        } else if graph_limited {
            result.diagnostics.push(HoconDiagnostic {
                kind: HoconDiagnosticKind::ResourceLimit,
                range: 0..0,
                reason: None,
            });
        }
    }
    result
}

fn priority(kind: HoconHighlightKind) -> u8 {
    match kind {
        HoconHighlightKind::UnresolvedSubstitution => 4,
        HoconHighlightKind::InvalidEscape => 3,
        HoconHighlightKind::Escape => 2,
        _ => 1,
    }
}

fn limited() -> HoconAnalysis {
    let mut result = HoconAnalysis::default();
    result.diagnostics.push(HoconDiagnostic {
        range: 0..0,
        kind: HoconDiagnosticKind::ResourceLimit,
        reason: None,
    });
    result
}

#[cfg(test)]
mod tests;
