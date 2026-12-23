//! Анализ текста YAML без доступа к файлам, UI и хранилищу проекта.

mod highlight;
mod validate;

use std::ops::Range;
use std::time::{Duration, Instant};

const MAX_SOURCE_BYTES: usize = 1024 * 1024;
const PHASE_BUDGET: Duration = Duration::from_millis(250);

/// Результаты для исходного текста. Диапазоны считаются в байтах UTF-8.
#[derive(Debug, Default)]
pub struct YamlAnalysis {
    /// Отсортированные непересекающиеся диапазоны с подсветкой.
    pub highlights: Vec<YamlHighlight>,
    /// Диагностика, отсортированная по позиции в тексте.
    pub diagnostics: Vec<YamlDiagnostic>,
}

impl YamlAnalysis {
    /// Объём выделенной памяти результатов без исходного текста.
    pub fn bytes(&self) -> usize {
        self.highlights.capacity() * size_of::<YamlHighlight>()
            + self.diagnostics.capacity() * size_of::<YamlDiagnostic>()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct YamlHighlight {
    pub range: Range<usize>,
    pub kind: YamlHighlightKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum YamlHighlightKind {
    Key,
    String,
    Number,
    Boolean,
    Null,
    Comment,
    Tag,
    Anchor,
    Alias,
    Punctuation,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct YamlDiagnostic {
    /// Точка в конце текста может иметь нулевую длину.
    pub range: Range<usize>,
    pub kind: YamlDiagnosticKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum YamlDiagnosticKind {
    Syntax,
    DuplicateKey,
    UnknownAlias,
    /// Достигнут лимит анализа, а не обязательно обнаружена ошибка YAML.
    ResourceLimit,
    /// Движок не удалось инициализировать.
    Unavailable,
}

/// Запускает две независимые фазы: подсветку и проверку структуры.
/// Вызывать в рабочем потоке, не из функции отрисовки.
pub fn analyze(source: &str) -> YamlAnalysis {
    let mut result = YamlAnalysis::default();
    if source.len() > MAX_SOURCE_BYTES {
        result
            .diagnostics
            .push(global_diagnostic(YamlDiagnosticKind::ResourceLimit));
        return result;
    }

    if let Some(diagnostic) = validate::validate(source, Instant::now() + PHASE_BUDGET) {
        result.diagnostics.push(diagnostic);
    }

    match highlight::highlight(source, Instant::now() + PHASE_BUDGET) {
        Ok(highlights) => result.highlights = highlights,
        Err(kind) if !result.diagnostics.iter().any(|d| d.kind == kind) => {
            result.diagnostics.push(global_diagnostic(kind));
        }
        Err(_) => {}
    }
    result
        .diagnostics
        .sort_by_key(|diagnostic| diagnostic.range.start);
    result
}

fn global_diagnostic(kind: YamlDiagnosticKind) -> YamlDiagnostic {
    YamlDiagnostic { range: 0..0, kind }
}

#[cfg(test)]
mod tests;
