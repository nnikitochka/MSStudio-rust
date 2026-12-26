use std::{ops::Range, time::Instant};

use tree_sitter::Node;

use crate::syntax::{
    Diagnostic, DiagnosticReason, Highlight, HighlightError, MAX_HIGHLIGHTS, Structure,
};

use super::{
    ScriptDiagnosticKind, ScriptDiagnosticReason as R, ScriptHighlightKind, ScriptKind, batch,
    shell, source::Source,
};

const MAX_TREE_NODES: usize = 65_536;
const MAX_DIAGNOSTICS: usize = 64;

pub(super) type Spans = Vec<Highlight<ScriptHighlightKind>>;
type Inspection = (Structure, Vec<Diagnostic<ScriptDiagnosticKind>>);

pub(super) fn highlight(
    spans: &mut Spans,
    range: Range<usize>,
    kind: ScriptHighlightKind,
) -> Result<(), HighlightError> {
    if spans.len() == MAX_HIGHLIGHTS {
        return Err(HighlightError::ResourceLimit);
    }
    if !range.is_empty() {
        spans.push(Highlight { range, kind });
    }
    Ok(())
}

pub(super) fn inspect(
    root: Node<'_>,
    kind: ScriptKind,
    source: &Source<'_>,
    deadline: Instant,
    spans: &mut Spans,
) -> Result<Inspection, HighlightError> {
    let mut structure = Vec::new();
    let mut diagnostics = Vec::new();
    let text = source.text();
    let mut cursor = root.walk();
    // Не рекурсивно: даже намеренно вложенный текст не увеличивает стек Rust.
    let mut enclosing_error_end = 0;
    for _ in 0..MAX_TREE_NODES {
        if Instant::now() >= deadline {
            return Err(HighlightError::ResourceLimit);
        }
        let node = cursor.node();
        let range = node.byte_range();
        if (node.is_missing() || node.is_error()) && range.start >= enclosing_error_end {
            enclosing_error_end = range.end;
            if diagnostics.len() < MAX_DIAGNOSTICS {
                let (kind, range, reason) = match kind {
                    ScriptKind::Shell => (
                        ScriptDiagnosticKind::Syntax,
                        first_character(text, range.clone()),
                        Some(shell_reason(node)),
                    ),
                    ScriptKind::Batch => batch::diagnostic(text, range.clone()),
                };
                diagnostics.push(Diagnostic {
                    range: source.original_range(range),
                    kind,
                    reason: reason.map(DiagnosticReason::Script),
                });
            } else if diagnostics.len() == MAX_DIAGNOSTICS {
                // Частичный список не должен выглядеть точным счётчиком
                // ошибок. Сохраняем уже полученные отметки и подсветку.
                diagnostics.push(Diagnostic {
                    range: 0..0,
                    kind: ScriptDiagnosticKind::ResourceLimit,
                    reason: None,
                });
            }
        }
        if node.is_named() && !node.is_missing() && !node.has_error() {
            let quoted = matches!(
                node.kind(),
                "string"
                    | "raw_string"
                    | "ansi_c_string"
                    | "translated_string"
                    | "heredoc_body"
                    | "quoted_assignment_value"
                    | "caret_quoted_assignment_value"
            );
            if node.kind() != "string_content" {
                Structure::record(&mut structure, source.original_range(range.clone()), quoted);
            }
            if let Some(value) = text.get(range.clone()) {
                match kind {
                    ScriptKind::Shell => shell::inspect(node.kind(), value, range.start, spans)?,
                    ScriptKind::Batch => batch::inspect(node, value, spans)?,
                }
            }
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                let mut structure = Structure::from_inspected_ranges(structure, !root.has_error());
                structure.set_escapes(
                    spans
                        .iter()
                        .filter(|span| span.kind == ScriptHighlightKind::Escape)
                        .map(|span| source.original_range(span.range.clone())),
                );
                diagnostics.sort_unstable_by_key(|item| (item.range.start, item.range.end));
                diagnostics.dedup();
                return Ok((structure, diagnostics));
            }
        }
    }
    Err(HighlightError::ResourceLimit)
}

fn shell_reason(node: Node<'_>) -> R {
    if !node.is_missing() {
        return R::UnexpectedBashSyntax;
    }
    // is_missing — конкретное ожидание grammar, не угадываем тип
    // произвольного ERROR и не выполняем сценарий.
    match node.kind() {
        "fi" => R::MissingFi,
        "done" => R::MissingDone,
        "esac" => R::MissingEsac,
        "then" => R::MissingThen,
        "do" => R::MissingDo,
        ")" => R::MissingCloseParen,
        "]" => R::MissingCloseBracket,
        "}" => R::MissingCloseBrace,
        "'" | "\"" => R::MissingQuote,
        _ => R::MissingElement,
    }
}

pub(super) fn first_character(source: &str, range: Range<usize>) -> Range<usize> {
    let Some(value) = source.get(range.clone()) else {
        return range;
    };
    let tail = value.trim_start_matches(char::is_whitespace);
    let at = range.start + value.len() - tail.len();
    let size = tail.chars().next().map_or(0, char::len_utf8);
    at..at + size
}
