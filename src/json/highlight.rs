use std::sync::OnceLock;
use std::time::Instant;

use super::{JsonHighlight, JsonHighlightKind};
use crate::syntax::{Grammar, HighlightError, disjoint_ranges};

// IDEA помечает имя свойства семантически, поверх роли строк/корректных
// escape. Tree-sitter используется только для этой структурной роли;
// остальные цвета выдаёт независимый лексический слой, как в IDEA.
const KEY_QUERY: &str = "(pair key: (string) @key)";
static GRAMMAR: OnceLock<Option<Grammar>> = OnceLock::new();

pub(super) fn highlight(
    source: &str,
    lexical: &[JsonHighlight],
    deadline: Instant,
) -> Result<Vec<JsonHighlight>, HighlightError> {
    let grammar = GRAMMAR
        .get_or_init(|| Grammar::new(tree_sitter_json::LANGUAGE.into(), KEY_QUERY))
        .as_ref()
        .ok_or(HighlightError::Unavailable)?;
    let mut raw = grammar.captures(source, deadline, |_, node, _| {
        Some(JsonHighlight {
            range: node.byte_range(),
            kind: JsonHighlightKind::Key,
        })
    })?;
    raw.extend_from_slice(lexical);
    disjoint_ranges(&raw, priority)
}

fn priority(kind: JsonHighlightKind) -> u8 {
    match kind {
        JsonHighlightKind::Comment => 4,
        JsonHighlightKind::InvalidEscape => 3,
        JsonHighlightKind::Key => 2,
        JsonHighlightKind::Escape => 1,
        _ => 0,
    }
}
