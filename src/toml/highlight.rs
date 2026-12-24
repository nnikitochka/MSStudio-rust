use std::sync::OnceLock;
use std::time::Instant;

use super::{TomlHighlight, TomlHighlightKind};
use crate::syntax::{Grammar, HighlightError, Structure, disjoint_ranges};

/// Как в IDEA, bare_key в позиции ключа — Keyword, а quoted_key — String.
/// Ключевые слова и числа в позиции значений имеют отдельные роли.
const IDEA_HIGHLIGHTS_QUERY: &str = r#"
(bare_key) @key
[(integer) (float)] @number
(boolean) @boolean
[(offset_date_time) (local_date_time) (local_date) (local_time)] @date
["." "," "=" "[" "]" "[[" "]]" "{" "}"] @punctuation
"#;

static GRAMMAR: OnceLock<Option<Grammar>> = OnceLock::new();

pub(super) fn highlight(
    source: &str,
    lexical: Vec<TomlHighlight>,
    deadline: Instant,
) -> Result<(Vec<TomlHighlight>, Structure), HighlightError> {
    let grammar = GRAMMAR
        .get_or_init(|| Grammar::new(tree_sitter_toml_ng::LANGUAGE.into(), IDEA_HIGHLIGHTS_QUERY))
        .as_ref()
        .ok_or(HighlightError::Unavailable)?;

    let (mut raw, mut structure) = grammar.captures(source, deadline, |capture, node, _| {
        let kind = match capture {
            "key" => TomlHighlightKind::Key,
            "number" => TomlHighlightKind::Number,
            "boolean" => TomlHighlightKind::Boolean,
            "date" => TomlHighlightKind::Date,
            "punctuation" => TomlHighlightKind::Punctuation,
            _ => return None,
        };
        Some(TomlHighlight {
            range: node.byte_range(),
            kind,
        })
    })?;

    // Отдельный лексический слой, как в IDEA, сохраняет цвет строк и escape
    // даже при восстановлении синтаксического дерева после ошибок.
    raw.extend(lexical);
    raw.sort_unstable_by_key(|span| (span.range.start, span.range.end, priority(span.kind)));
    raw.dedup();
    structure.set_escapes(
        raw.iter()
            .filter(|span| {
                matches!(
                    span.kind,
                    TomlHighlightKind::Escape | TomlHighlightKind::InvalidEscape
                )
            })
            .map(|span| span.range.clone()),
    );
    Ok((disjoint_ranges(&raw, priority)?, structure))
}

fn priority(kind: TomlHighlightKind) -> u8 {
    match kind {
        TomlHighlightKind::Escape | TomlHighlightKind::InvalidEscape => 4,
        TomlHighlightKind::Comment | TomlHighlightKind::String => 3,
        TomlHighlightKind::Date => 2,
        TomlHighlightKind::Key | TomlHighlightKind::Number | TomlHighlightKind::Boolean => 1,
        TomlHighlightKind::Punctuation => 0,
    }
}
