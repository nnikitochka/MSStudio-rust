//! Локальный анализ синтаксиса HOCON без чтения include и разрешения подстановок.

mod grammar;
mod lexer;

use std::time::Instant;

use crate::syntax::{
    Analysis, Diagnostic, Highlight, HighlightError, MAX_HIGHLIGHTS, MAX_SOURCE_BYTES,
    PHASE_BUDGET, Structure, disjoint_ranges,
};

pub type HoconAnalysis = Analysis<HoconHighlightKind, HoconDiagnosticKind>;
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
    Include,
    Punctuation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HoconDiagnosticKind {
    Syntax,
    InvalidEscape,
    ResourceLimit,
    Unavailable,
}

/// Причины, которые непосредственно различают лексер/грамматика.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HoconDiagnosticReason {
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
    if source.len() > MAX_SOURCE_BYTES {
        return limited();
    }
    let deadline = Instant::now() + PHASE_BUDGET;
    let Ok(mut lexical) = lexer::scan(source, deadline) else {
        return limited();
    };
    let Ok(parsed) = grammar::check(source, &mut lexical.tokens, deadline) else {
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
    }
    result
}

fn priority(kind: HoconHighlightKind) -> u8 {
    match kind {
        HoconHighlightKind::InvalidEscape => 3,
        HoconHighlightKind::Escape => 2,
        _ => 1,
    }
}

fn limited() -> HoconAnalysis {
    HoconAnalysis {
        diagnostics: vec![HoconDiagnostic {
            range: 0..0,
            kind: HoconDiagnosticKind::ResourceLimit,
            reason: None,
        }],
        ..HoconAnalysis::default()
    }
}

#[cfg(test)]
mod tests;
