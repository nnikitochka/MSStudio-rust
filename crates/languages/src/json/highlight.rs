use std::sync::OnceLock;
use std::time::Instant;

use super::{JsonHighlight, JsonHighlightKind};
use crate::syntax::{Grammar, HighlightError, Structure, disjoint_ranges};

// IDEA помечает имя свойства семантически, поверх роли строк/корректных
// escape. Tree-sitter используется только для этой структурной роли;
// остальные цвета выдаёт независимый лексический слой, как в IDEA.
const KEY_QUERY: &str = "(pair key: (string) @key)";
static GRAMMAR: OnceLock<Option<Grammar>> = OnceLock::new();

pub(super) fn highlight(
    source: &str,
    lexical: &[JsonHighlight],
    deadline: Instant,
) -> Result<(Vec<JsonHighlight>, Structure), HighlightError> {
    let grammar = GRAMMAR
        .get_or_init(|| {
            Grammar::new(
                tree_sitter_json::LANGUAGE.into(),
                KEY_QUERY,
                crate::syntax::FoldLanguage::Json,
            )
        })
        .as_ref()
        .ok_or(HighlightError::Unavailable)?;
    let mut invalid: Vec<_> = lexical
        .iter()
        .filter(|span| span.kind == JsonHighlightKind::InvalidEscape)
        .map(|span| span.range.clone())
        .collect();
    invalid.sort_unstable_by_key(|range| range.start);
    let (mut raw, mut structure) = grammar.captures(source, deadline, &invalid, |_, node, _| {
        Some(JsonHighlight {
            range: node.byte_range(),
            kind: JsonHighlightKind::Key,
        })
    })?;
    raw.extend_from_slice(lexical);
    structure.set_escapes(
        raw.iter()
            .filter(|span| {
                matches!(
                    span.kind,
                    JsonHighlightKind::Escape | JsonHighlightKind::InvalidEscape
                )
            })
            .map(|span| span.range.clone()),
    );
    Ok((disjoint_ranges(&raw, priority)?, structure))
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
