use std::ops::Range;
use std::sync::OnceLock;
use std::time::Instant;

use super::{TomlHighlight, TomlHighlightKind};
use crate::syntax::{Grammar, HighlightError, Structure, disjoint_ranges};

/// Как в IDEA, bare_key в позиции ключа — Keyword, а quoted_key — String.
/// Ключевые слова и числа в позиции значений имеют отдельные роли.
const IDEA_HIGHLIGHTS_QUERY: &str = r#"
(bare_key) @key
(string) @string_value
[(integer) (float)] @number
(boolean) @boolean
[(offset_date_time) (local_date_time) (local_date) (local_time)] @date
["." "," "=" "[" "]" "[[" "]]" "{" "}"] @punctuation
"#;

static GRAMMAR: OnceLock<Option<Grammar>> = OnceLock::new();

type Highlighted = (Vec<TomlHighlight>, Structure, Vec<Range<u32>>);

pub(super) fn highlight(
    source: &str,
    lexical: Vec<TomlHighlight>,
    deadline: Instant,
) -> Result<Highlighted, HighlightError> {
    let grammar = GRAMMAR
        .get_or_init(|| {
            Grammar::new(
                tree_sitter_toml_ng::LANGUAGE.into(),
                IDEA_HIGHLIGHTS_QUERY,
                crate::syntax::FoldLanguage::Toml,
            )
        })
        .as_ref()
        .ok_or(HighlightError::Unavailable)?;

    let mut strings = Vec::new();
    let mut invalid: Vec<_> = lexical
        .iter()
        .filter(|span| span.kind == TomlHighlightKind::InvalidEscape)
        .map(|span| span.range.clone())
        .collect();
    invalid.sort_unstable_by_key(|range| range.start);
    let (mut raw, mut structure) =
        grammar.captures(source, deadline, &invalid, |capture, node, source| {
            if capture == "string_value" {
                let range = node.byte_range();
                if strings.len() < crate::syntax::MAX_HIGHLIGHTS
                    && source.get(range.clone()).is_some_and(plain_quoted)
                {
                    strings.push(range.start as u32..range.end as u32);
                }
                return None;
            }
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
    strings.sort_unstable_by_key(|range| range.start);
    Ok((disjoint_ranges(&raw, priority)?, structure, strings))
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

/// Только простой закрытый однострочный value; кавычечный ключ грамматика
/// публикует отдельным quoted_key и сюда не попадает.
fn plain_quoted(text: &str) -> bool {
    let Some(quote) = text
        .as_bytes()
        .first()
        .copied()
        .filter(|b| matches!(b, b'\'' | b'"'))
    else {
        return false;
    };
    text.len() >= 2
        && text.len() <= 16 * 1024
        && text.as_bytes().last() == Some(&quote)
        && text[1..text.len() - 1]
            .chars()
            .all(|c| !c.is_control() && c != '\\' && c != char::from(quote))
}
