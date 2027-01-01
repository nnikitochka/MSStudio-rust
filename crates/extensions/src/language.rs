//! Версионированный протокол языкового расширения. Результат становится
//! пригодным для редактора только после проверки относительно исходного снимка.

mod framing;
mod workspace;
pub use workspace::*;
mod manifest;
pub use framing::read_frame;
pub use manifest::ProviderDescriptor;
mod validation;
pub use validation::ProtocolError;

use std::ops::Range;

use serde::{Deserialize, Serialize};

pub const API_VERSION: u16 = 1;
pub const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;
// Ограничение относится к проводу, включая экранирование JSON, а не только к тексту.
pub const MAX_REQUEST_BYTES: usize = 7 * 1024 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_HIGHLIGHTS: usize = 16_384;
pub const MAX_DIAGNOSTICS: usize = 256;
pub const MAX_FOLDS: usize = 4_096;
pub const MAX_HOVERS: usize = 2_048;
pub const MAX_CANDIDATES: usize = 256;
const MAX_FOLD_DEPTH: usize = 64;
const MAX_LABEL_BYTES: usize = 512;
const MAX_MESSAGE_BYTES: usize = 2_048;
const MAX_DOCUMENTATION_BYTES: usize = 4_096;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// Неповторяющийся идентификатор операции у владельца процесса.
    pub request: u64,
    pub document: u64,
    pub context: u64,
}

/// Единственная передача текста в процесс. Не содержит локальных путей,
/// полномочий на чтение файлов или данных соседней вкладки.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub api_version: u16,
    pub snapshot: Snapshot,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<InstalledProfile>,
    pub operation: Operation,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledProfile {
    pub primary: InstalledPlugin,
    pub addons: Vec<InstalledPlugin>,
    /// Полнота именно перечня метаданных, не зарегистрированного синтаксиса.
    pub complete: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledPlugin {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Operation {
    Analyze,
    Complete { caret: u32 },
    IndexDocument,
    CompleteWorkspace { caret: u32 },
}

impl<'de> Deserialize<'de> for Operation {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // У unit-варианта внутренне тегированный serde enum игнорирует
        // посторонние поля. Пустая структура сохраняет строгую проверку.
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
        enum Wire {
            Analyze {},
            Complete { caret: u32 },
            IndexDocument {},
            CompleteWorkspace { caret: u32 },
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Analyze {} => Self::Analyze,
            Wire::Complete { caret } => Self::Complete { caret },
            Wire::IndexDocument {} => Self::IndexDocument,
            Wire::CompleteWorkspace { caret } => Self::CompleteWorkspace { caret },
        })
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub api_version: u16,
    pub snapshot: Snapshot,
    pub output: Output,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Output {
    Analysis(Analysis),
    Completion(Option<Completion>),
    Symbols(DocumentSymbols),
    WorkspaceCompletion(WorkspaceCompletion),
    Unavailable,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn from_bytes(range: Range<usize>) -> Option<Self> {
        (range.start <= range.end).then_some(())?;
        Some(Self {
            start: range.start.try_into().ok()?,
            end: range.end.try_into().ok()?,
        })
    }

    pub fn bytes(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HighlightRole {
    Text,
    Keyword,
    String,
    Number,
    Variable,
    Option,
    Comment,
    Escape,
    Operator,
    Punctuation,
    Function,
    Event,
    Type,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Highlight {
    pub range: Span,
    pub role: HighlightRole,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    Complete,
    Partial,
    ResourceLimit,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub range: Span,
    pub severity: Severity,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Hover {
    pub range: Span,
    pub title: String,
    pub detail: String,
    pub documentation: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Analysis {
    pub coverage: Coverage,
    pub highlights: Vec<Highlight>,
    pub diagnostics: Vec<Diagnostic>,
    pub folds: Vec<Span>,
    pub hovers: Vec<Hover>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Completion {
    pub range: Span,
    pub prefix: String,
    pub candidates: Vec<Candidate>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub label: String,
    pub insert: String,
    pub detail: String,
}

impl Analysis {
    /// Вызывать только после валидации. Поиск не запускает языковой анализ.
    pub fn hover_at(&self, byte: usize) -> Option<&Hover> {
        let index = self
            .hovers
            .partition_point(|hover| hover.range.end as usize <= byte);
        self.hovers
            .get(index)
            .filter(|hover| hover.range.bytes().contains(&byte))
    }
}

#[cfg(test)]
mod tests;
