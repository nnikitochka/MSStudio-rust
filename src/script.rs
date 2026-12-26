//! Статический анализ сценариев запуска, без обращения к оболочкам и файлам.

mod batch;
mod inspection;
mod shell;
mod source;
#[cfg(test)]
mod tests;

use std::{sync::OnceLock, time::Instant};

use tree_sitter::Node;

use crate::syntax::{
    Analysis, Diagnostic, Grammar, Highlight, HighlightError, MAX_SOURCE_BYTES, PHASE_BUDGET,
    disjoint_ranges, is_decimal_literal,
};

use source::Source;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScriptKind {
    Shell,
    Batch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScriptHighlightKind {
    Keyword,
    Command,
    String,
    Number,
    Variable,
    Comment,
    Escape,
    Operator,
    Punctuation,
    Text,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScriptDiagnosticKind {
    Syntax,
    /// Грамматика не знает конструкцию, но ошибка cmd.exe не доказана.
    Uncertain,
    ResourceLimit,
    Unavailable,
}

/// Синтаксические ожидания грамматики Bash и доказанные формы ошибки BAT.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScriptDiagnosticReason {
    MissingFi,
    MissingDone,
    MissingEsac,
    MissingThen,
    MissingDo,
    MissingCloseParen,
    MissingCloseBracket,
    MissingCloseBrace,
    MissingQuote,
    MissingElement,
    UnexpectedBashSyntax,
    BatchUnclosedIfGroup,
    BatchUnfinishedPipe,
    BatchIncompleteIf,
}

pub type ScriptAnalysis = Analysis<ScriptHighlightKind, ScriptDiagnosticKind>;

static SHELL: OnceLock<Option<Grammar>> = OnceLock::new();
static BATCH: OnceLock<Option<Grammar>> = OnceLock::new();

pub fn analyze(original: &str, kind: ScriptKind) -> ScriptAnalysis {
    analyze_bounded(original, kind).unwrap_or_else(|error| {
        let kind = match error {
            HighlightError::ResourceLimit => ScriptDiagnosticKind::ResourceLimit,
            HighlightError::Unavailable => ScriptDiagnosticKind::Unavailable,
        };
        ScriptAnalysis {
            diagnostics: vec![Diagnostic {
                range: 0..0,
                kind,
                reason: None,
            }],
            ..ScriptAnalysis::default()
        }
    })
}

fn analyze_bounded(original: &str, kind: ScriptKind) -> Result<ScriptAnalysis, HighlightError> {
    if original.len() > MAX_SOURCE_BYTES {
        return Err(HighlightError::ResourceLimit);
    }
    let source = Source::new(original, kind);
    if source.text().is_empty() {
        return Ok(ScriptAnalysis::default());
    }
    let grammar = match kind {
        ScriptKind::Shell => SHELL.get_or_init(|| {
            Grammar::new(
                tree_sitter_bash::LANGUAGE.into(),
                include_str!("script/shell.scm"),
                None,
            )
        }),
        ScriptKind::Batch => BATCH.get_or_init(|| {
            Grammar::new(
                tree_sitter_batch::LANGUAGE.into(),
                include_str!("script/batch.scm"),
                None,
            )
        }),
    }
    .as_ref()
    .ok_or(HighlightError::Unavailable)?;
    let deadline = Instant::now() + PHASE_BUDGET;
    let (raw, (structure, diagnostics)) =
        grammar.captures_with_tree(source.text(), deadline, capture, |root, spans| {
            inspection::inspect(root, kind, &source, deadline, spans)
        })?;
    let highlights = disjoint_ranges(&raw, priority)?
        .into_iter()
        .filter_map(|span| {
            let range = source.original_range(span.range);
            (!range.is_empty()).then_some(Highlight { range, ..span })
        })
        .collect();
    if Instant::now() >= deadline {
        return Err(HighlightError::ResourceLimit);
    }
    // Границы [ ] и { } не образуют общие пары в сценариях: например,
    // '$[' открывает арифметическое раскрытие, а не токен '['.
    Ok(ScriptAnalysis {
        highlights,
        diagnostics,
        structure,
        ..ScriptAnalysis::default()
    })
}

fn capture(name: &str, node: Node<'_>, text: &str) -> Option<Highlight<ScriptHighlightKind>> {
    use ScriptHighlightKind::*;
    let mut range = node.byte_range();
    let kind = match name {
        "keyword" => Keyword,
        "command" => Command,
        "string" => String,
        "variable" => Variable,
        "label" => {
            let name = text.get(range.clone())?.split_ascii_whitespace().next()?;
            range.end = range.start + name.len();
            Variable
        }
        "comment" => Comment,
        "operator" => Operator,
        "punctuation" => Punctuation,
        "literal" => {
            if node.parent().is_some_and(|parent| {
                matches!(
                    parent.kind(),
                    "quoted_assignment_value" | "caret_quoted_assignment_value"
                )
            }) || !is_decimal_literal(text.get(range.clone())?)
            {
                return None;
            }
            Number
        }
        _ => return None,
    };
    Some(Highlight { range, kind })
}

fn priority(kind: ScriptHighlightKind) -> u8 {
    use ScriptHighlightKind::*;
    match kind {
        Text => 0,
        Punctuation => 1,
        String => 2,
        Operator | Number => 3,
        Variable => 4,
        Keyword | Command => 5,
        Escape => 6,
        Comment => 7,
    }
}
