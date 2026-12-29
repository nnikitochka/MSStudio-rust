//! Анализ TOML: подсветка исходного текста и независимая строгая проверка.

mod completion;
pub use completion::material_value_context;
mod diagnostic;
mod highlight;
mod lexical;

use std::ops::Range;
use std::time::Instant;

use crate::syntax::{
    Analysis, Diagnostic, DiagnosticReason, Highlight, HighlightError, MAX_SOURCE_BYTES,
    PHASE_BUDGET,
};

pub use diagnostic::TomlDiagnosticReason;

pub type TomlAnalysis = Analysis<TomlHighlightKind, TomlDiagnosticKind>;
pub type TomlHighlight = Highlight<TomlHighlightKind>;
pub type TomlDiagnostic = Diagnostic<TomlDiagnosticKind>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TomlHighlightKind {
    Key,
    String,
    Number,
    Boolean,
    Date,
    Comment,
    Escape,
    InvalidEscape,
    Punctuation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TomlDiagnosticKind {
    Syntax,
    DuplicateKey,
    ResourceLimit,
    Unavailable,
}

impl From<HighlightError> for TomlDiagnosticKind {
    fn from(error: HighlightError) -> Self {
        match error {
            HighlightError::ResourceLimit => Self::ResourceLimit,
            HighlightError::Unavailable => Self::Unavailable,
        }
    }
}

/// Вызывать в файловом worker; никогда не переписывает и не сохраняет текст.
pub fn analyze(source: &str) -> TomlAnalysis {
    let mut result = TomlAnalysis::default();
    if source.len() > MAX_SOURCE_BYTES {
        result
            .diagnostics
            .push(global(TomlDiagnosticKind::ResourceLimit));
        return result;
    }

    let deadline = Instant::now() + PHASE_BUDGET;
    let lexical = match lexical::scan(source, deadline) {
        Ok(spans) => spans,
        Err(error) => {
            result.diagnostics.push(global(error.into()));
            return result;
        }
    };

    // Лексический бюджет проверен до построения дерева документа. В самом
    // toml_edit дополнительно остаётся включённым RecursionGuard (80).
    match toml_edit::Document::parse(source) {
        _ if Instant::now() >= deadline => {
            result
                .diagnostics
                .push(global(TomlDiagnosticKind::ResourceLimit));
        }
        Ok(_) => {}
        Err(error) => {
            let message = error.message();
            let kind = if message.starts_with("duplicate key") {
                TomlDiagnosticKind::DuplicateKey
            } else if message.starts_with("recursion limit")
                || message.starts_with("cannot recurse further")
            {
                TomlDiagnosticKind::ResourceLimit
            } else {
                TomlDiagnosticKind::Syntax
            };
            let span = error.span();
            let reason = if kind == TomlDiagnosticKind::Syntax {
                diagnostic::reason(message, source, span.as_ref(), &lexical)
                    .map(DiagnosticReason::Toml)
            } else {
                None
            };
            result.diagnostics.push(TomlDiagnostic {
                range: byte_range(source, span.unwrap_or(0..0)),
                kind,
                reason,
            });
        }
    }

    match highlight::highlight(source, lexical, Instant::now() + PHASE_BUDGET) {
        Ok((highlights, structure, strings)) => {
            result.highlights = highlights;
            result.structure = structure;
            if result.has_structure() {
                result.visual_evidence.strings = strings;
            }
        }
        Err(error) => {
            let kind = error.into();
            if !result
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind == kind)
            {
                result.diagnostics.push(global(kind));
            }
        }
    }
    if !result.diagnostics.iter().any(|diagnostic| {
        matches!(
            diagnostic.kind,
            TomlDiagnosticKind::ResourceLimit | TomlDiagnosticKind::Unavailable
        )
    }) {
        result.index_braces(source, TomlHighlightKind::Punctuation);
    }
    if result.diagnostics.iter().any(|diagnostic| {
        matches!(
            diagnostic.kind,
            TomlDiagnosticKind::ResourceLimit | TomlDiagnosticKind::Unavailable
        )
    }) {
        result
            .structure
            .set_folds(crate::folding::FoldIndex::default());
    } else {
        let invalid_lexical: Vec<_> = result
            .highlights
            .iter()
            .filter(|span| matches!(span.kind, TomlHighlightKind::InvalidEscape))
            .map(|span| span.range.clone())
            .collect();
        result.exclude_folds_at_ranges(source, invalid_lexical);
        result.exclude_diagnosed_folds(source, |kind| matches!(kind, TomlDiagnosticKind::Syntax));
    }
    result
        .diagnostics
        .sort_by_key(|diagnostic| diagnostic.range.start);
    if result.diagnostics.is_empty() {
        result.set_numeric_highlights(TomlHighlightKind::Number);
    }
    result
}

fn global(kind: TomlDiagnosticKind) -> TomlDiagnostic {
    TomlDiagnostic {
        range: 0..0,
        kind,
        reason: None,
    }
}

/// Парсер даёт байтовые позиции. Не разрезаем Unicode-символ, даже если
/// диагностика лексера указывает только на часть его UTF-8 представления.
fn byte_range(source: &str, range: Range<usize>) -> Range<usize> {
    let mut start = range.start.min(source.len());
    let mut end = range.end.min(source.len()).max(start);
    while !source.is_char_boundary(start) {
        start -= 1;
    }
    while !source.is_char_boundary(end) {
        end += 1;
    }
    start..end
}

#[cfg(test)]
mod tests;
