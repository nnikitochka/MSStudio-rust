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

/// Анализирует именно снимок UTF-8 текста. Вызывать в файловом worker.
/// Не декодирует значения и не изменяет исходные байты.
pub fn analyze(source: &str) -> PropertiesAnalysis {
    if source.len() <= MAX_SOURCE_BYTES
        && let Ok(result) = scanner::scan(source, Instant::now() + PHASE_BUDGET)
    {
        return result;
    }
    PropertiesAnalysis {
        highlights: Vec::new(),
        diagnostics: vec![PropertiesDiagnostic {
            range: 0..0,
            kind: PropertiesDiagnosticKind::ResourceLimit,
        }],
    }
}

#[cfg(test)]
mod tests;
