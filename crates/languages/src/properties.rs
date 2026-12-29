//! Анализ Java Properties без доступа к файлам, UI и JVM.

mod scanner;

use std::time::Instant;

use crate::syntax::{Analysis, Diagnostic, Highlight, MAX_SOURCE_BYTES, PHASE_BUDGET};

pub type PropertiesAnalysis = Analysis<PropertiesHighlightKind, PropertiesDiagnosticKind>;
pub type PropertiesHighlight = Highlight<PropertiesHighlightKind>;
pub type PropertiesDiagnostic = Diagnostic<PropertiesDiagnosticKind>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PropertiesHighlightKind {
    Key,
    Value,
    Number,
    Comment,
    Separator,
    Escape,
    InvalidEscape,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PropertiesDiagnosticKind {
    /// Java Properties.load(Reader) требует четыре шестнадцатеричные цифры после \\u.
    InvalidUnicodeEscape,
    /// Превышен бюджет анализа, а не обязательно обнаружена ошибка Properties.
    ResourceLimit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PropertiesDiagnosticReason {
    IncompleteUnicodeEscape,
    NonHexDigit,
}

/// Анализирует именно снимок UTF-8 текста. Вызывать в файловом worker.
/// Не декодирует значения и не изменяет исходные байты.
pub fn analyze(source: &str) -> PropertiesAnalysis {
    if source.len() <= MAX_SOURCE_BYTES
        && let Ok(result) = scanner::scan(source, Instant::now() + PHASE_BUDGET)
    {
        return result;
    }
    PropertiesAnalysis {
        diagnostics: vec![PropertiesDiagnostic {
            range: 0..0,
            kind: PropertiesDiagnosticKind::ResourceLimit,
            reason: None,
        }],
        ..PropertiesAnalysis::default()
    }
}

/// Точные диапазоны неповторяющихся простых значений запрошенных ключей.
/// Пустое значение допускается только после явного `=` или `:`; пробелы
/// справа от непустого значения входят в него по правилам Java Properties.
pub fn scalar_value_ranges(
    source: &str,
    keys: &[&str],
) -> Option<Vec<Option<std::ops::Range<usize>>>> {
    if source.len() > MAX_SOURCE_BYTES || source.contains('\0') {
        return None;
    }
    scanner::scalar_ranges(source, keys, Instant::now() + PHASE_BUDGET).ok()
}

/// Java Properties — плоская карта; точка и кавычки в имени буквальны.
/// Подсказка допустима только для однозначного material, без замены
/// логического продолжения, escape или комментария.
pub fn material_value_context(source: &str, caret: usize) -> Option<crate::MaterialValueContext> {
    if source.len() > MAX_SOURCE_BYTES || !source.is_char_boundary(caret) || source.contains('\0') {
        return None;
    }
    let range = scanner::material_range(source, Instant::now() + PHASE_BUDGET).ok()??;
    crate::material::plain_value(source, caret, range, false)
}

/// У Java Properties все значения строки. Цвет числа — только визуальное
/// правило проекта для целого простого значения; фрагменты рядом с escape
/// или продолжением логической строки не переклассифицируются.
fn mark_numeric_values(source: &str, spans: &mut [PropertiesHighlight]) {
    use PropertiesHighlightKind::*;
    for index in 0..spans.len() {
        let span = &spans[index];
        if span.kind != Value {
            continue;
        }
        let adjacent_escape = index
            .checked_sub(1)
            .and_then(|i| spans.get(i))
            .is_some_and(|left| {
                left.range.end == span.range.start && matches!(left.kind, Escape | InvalidEscape)
            })
            || spans.get(index + 1).is_some_and(|right| {
                span.range.end == right.range.start && matches!(right.kind, Escape | InvalidEscape)
            });
        if !adjacent_escape
            && crate::syntax::is_decimal_literal(
                source[span.range.clone()].trim_end_matches([' ', '\t', '\x0c']),
            )
        {
            spans[index].kind = Number;
        }
    }
}

#[cfg(test)]
mod tests;
