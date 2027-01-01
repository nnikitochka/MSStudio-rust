//! Языковая служба Skript. Не загружает плагины и не исполняет скрипты.

mod catalog;
mod completion;
mod document;
mod lexer;
mod pattern;
mod profile;
mod semantic;
mod workspace;
pub use workspace::document_symbols;

use std::ops::Range;

pub use catalog::{
    ArchiveReport, Availability, Catalog, CatalogBuilder, CatalogDocumentation, CatalogLineDialect,
    CatalogSource, ClassOutcome, Definition, DefinitionKind, DocumentationError,
    DocumentationPatternSource, DocumentationReport, DocumentationSelection,
    load_documentation_catalog,
};
pub use completion::{Candidate, Completion, complete};
pub use profile::Profile;
pub use semantic::analyze;

const MAX_SOURCE_BYTES: usize = 1_048_576;
const MAX_LINE_BYTES: usize = 16_384;
const MAX_LINES: usize = 16_384;
const MAX_HIGHLIGHTS: usize = 16_384;
const MAX_DIAGNOSTICS: usize = 64;
const MAX_LEVEL: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HighlightKind {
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
    Text,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiagnosticKind {
    Syntax,
    Uncertain,
    ResourceLimit,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiagnosticReason {
    MixedIndentation,
    WrongIndentation,
    UnexpectedIndentation,
    MissingSectionColon,
    UnclosedString,
    UnclosedVariable,
    UnclosedInterpolation,
    MissingExpression,
    UnexpectedElse,
    UnsupportedSyntax,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Highlight {
    pub range: Range<usize>,
    pub kind: HighlightKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub range: Range<usize>,
    pub kind: DiagnosticKind,
    pub reason: Option<DiagnosticReason>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SymbolKind {
    Function,
    Command,
    Option,
    LocalVariable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Symbol {
    pub kind: SymbolKind,
    pub name: String,
    pub declaration: Range<usize>,
    pub scope: Range<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HoverInfo {
    pub range: Range<usize>,
    pub title: String,
    pub detail: String,
    pub documentation: String,
}

#[derive(Clone, Debug, Default)]
pub struct SkriptAnalysis {
    pub highlights: Vec<Highlight>,
    pub diagnostics: Vec<Diagnostic>,
    pub folds: Vec<Range<usize>>,
    pub symbols: Vec<Symbol>,
    pub selections: Vec<Range<usize>>,
    pub catalog_is_partial: bool,
    pub resource_limited: bool,
    pub(crate) hovers: Vec<HoverInfo>,
    pub(crate) hover_bytes: usize,
}

impl SkriptAnalysis {
    pub fn hovers(&self) -> &[HoverInfo] {
        &self.hovers
    }

    pub fn hover_at(&self, byte: usize) -> Option<&HoverInfo> {
        let index = self.hovers.partition_point(|entry| entry.range.end <= byte);
        self.hovers
            .get(index)
            .filter(|entry| entry.range.contains(&byte))
    }
}
