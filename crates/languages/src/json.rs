//! Анализ исходного JSON: подсветка IntelliJ и строгая проверка RFC 8259.

mod completion;
pub use completion::material_value_context;
mod diagnostic;
mod highlight;
mod lexical;

use std::ops::Range;
use std::time::Instant;

use serde::de::IgnoredAny;

use crate::syntax::{
    Analysis, Diagnostic, DiagnosticReason, Highlight, HighlightError, MAX_SOURCE_BYTES,
    PHASE_BUDGET,
};

pub use diagnostic::JsonDiagnosticReason;

pub type JsonAnalysis = Analysis<JsonHighlightKind, JsonDiagnosticKind>;
pub type JsonHighlight = Highlight<JsonHighlightKind>;
pub type JsonDiagnostic = Diagnostic<JsonDiagnosticKind>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JsonHighlightKind {
    Key,
    String,
    Number,
    Keyword,
    Escape,
    InvalidEscape,
    Punctuation,
    Comment,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JsonDiagnosticKind {
    Syntax,
    InvalidEscape,
    ResourceLimit,
    Unavailable,
}

impl From<HighlightError> for JsonDiagnosticKind {
    fn from(error: HighlightError) -> Self {
        match error {
            HighlightError::ResourceLimit => Self::ResourceLimit,
            HighlightError::Unavailable => Self::Unavailable,
        }
    }
}

/// Анализирует снимок `.json`, не декодируя значения и не переписывая текст.
/// Вызывать на файловом worker, не в отрисовке. JSON5 имеет другой синтаксис.
pub fn analyze(source: &str) -> JsonAnalysis {
    if source.len() > MAX_SOURCE_BYTES {
        return limited();
    }
    // RFC 8259 §8.1 разрешает игнорировать начальный BOM. В диапазонах UI
    // его байты остаются учтёнными, исходный снимок не нормализуется.
    let body = source.strip_prefix('\u{feff}').unwrap_or(source);
    let offset = source.len() - body.len();
    let deadline = Instant::now() + PHASE_BUDGET;
    let lexical = match lexical::scan(body, deadline) {
        Ok(spans) => spans,
        Err(_) => return limited(),
    };
    // IgnoredAny проверяет грамматику, не создавая дерево значений. Числа
    // не преобразуются в f64/u64, а \uXXXX не декодируются в Rust String.
    let parsed = serde_json::from_str::<IgnoredAny>(body);
    if Instant::now() >= deadline {
        return limited();
    }
    let mut result = JsonAnalysis::default();
    if let Err(error) = parsed {
        let mut range = error_range(body, &error);
        let (kind, reason) = if let Some(span) = lexical.iter().find(|span| {
            span.kind == JsonHighlightKind::InvalidEscape
                && relates_to_error(body, &span.range, range.start)
        }) {
            range = span.range.clone();
            (
                JsonDiagnosticKind::InvalidEscape,
                Some(diagnostic::escape_reason(&body[range.clone()])),
            )
        } else {
            (
                JsonDiagnosticKind::Syntax,
                diagnostic::reason(body, range.start, &error, &lexical),
            )
        };
        result.diagnostics.push(JsonDiagnostic {
            range: (range.start + offset)..(range.end + offset),
            kind,
            reason: reason.map(DiagnosticReason::Json),
        });
    }
    match highlight::highlight(body, &lexical, Instant::now() + PHASE_BUDGET) {
        Ok((mut highlights, mut structure)) => {
            for span in &mut highlights {
                span.range.start += offset;
                span.range.end += offset;
            }
            result.highlights = highlights;
            structure.shift(offset);
            result.structure = structure;
        }
        Err(error) => result.diagnostics.push(global(error.into())),
    }
    if !result.diagnostics.iter().any(|diagnostic| {
        matches!(
            diagnostic.kind,
            JsonDiagnosticKind::ResourceLimit | JsonDiagnosticKind::Unavailable
        )
    }) {
        result.index_braces(source, JsonHighlightKind::Punctuation);
    }
    if result.diagnostics.iter().any(|diagnostic| {
        matches!(
            diagnostic.kind,
            JsonDiagnosticKind::ResourceLimit | JsonDiagnosticKind::Unavailable
        )
    }) {
        result
            .structure
            .set_folds(crate::folding::FoldIndex::default());
    } else {
        let invalid_lexical: Vec<_> = result
            .highlights
            .iter()
            .filter(|span| span.kind == JsonHighlightKind::InvalidEscape)
            .map(|span| span.range.clone())
            .collect();
        result.exclude_folds_at_ranges(source, invalid_lexical);
        // Настоящие комментарии, как в IDEA, имеют собственные точные
        // границы сворачивания, хотя RFC 8259 не допускает их в JSON.
        // Сохраняем это визуальное поведение и строгую диагностику.
        let diagnosed: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|diagnostic| {
                matches!(
                    diagnostic.kind,
                    JsonDiagnosticKind::Syntax | JsonDiagnosticKind::InvalidEscape
                ) && !result
                    .highlights
                    .get(
                        result
                            .highlights
                            .partition_point(|span| span.range.end <= diagnostic.range.start),
                    )
                    .is_some_and(|span| {
                        span.kind == JsonHighlightKind::Comment
                            && span.range.contains(&diagnostic.range.start)
                    })
            })
            .map(|diagnostic| diagnostic.range.clone())
            .collect();
        result.exclude_folds_at_ranges(source, diagnosed);
    }
    result
        .diagnostics
        .sort_by_key(|diagnostic| diagnostic.range.start);
    if result.diagnostics.is_empty() {
        result.set_numeric_highlights(JsonHighlightKind::Number);
    }
    result
}

fn relates_to_error(source: &str, span: &Range<usize>, error_at: usize) -> bool {
    // При коротком \uXXXX serde_json может прочитать закрывающую кавычку
    // или сообщить EOF. Привязываем ошибку к самому escape, а не к кавычке.
    span.contains(&error_at)
        || (span.end <= error_at
            && error_at - span.start <= 6
            && span.len() < 6
            && source[span.clone()].starts_with(r"\u"))
}

fn limited() -> JsonAnalysis {
    JsonAnalysis {
        diagnostics: vec![global(JsonDiagnosticKind::ResourceLimit)],
        ..JsonAnalysis::default()
    }
}

fn global(kind: JsonDiagnosticKind) -> JsonDiagnostic {
    JsonDiagnostic {
        range: 0..0,
        kind,
        reason: None,
    }
}

/// В serde_json строка и байтовая колонка начинаются с 1. При EOF нужен
/// курсор после последнего символа, а не подчёркивание корректного байта.
fn error_range(source: &str, error: &serde_json::Error) -> Range<usize> {
    if error.is_eof() {
        return source.len()..source.len();
    }
    let line_start = if error.line() > 1 {
        source
            .bytes()
            .enumerate()
            .filter(|&(_, byte)| byte == b'\n')
            .nth(error.line() - 2)
            .map_or(source.len(), |(offset, _)| offset + 1)
    } else {
        0
    };
    let mut start = (line_start + error.column().saturating_sub(1)).min(source.len());
    while !source.is_char_boundary(start) {
        start -= 1;
    }
    let end = start + source[start..].chars().next().map_or(0, char::len_utf8);
    start..end
}

#[cfg(test)]
mod tests;
