//! Tree-sitter разбирает цельный документ, включая многострочные узлы.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::time::Instant;

use tree_sitter::{
    Language, ParseOptions, Parser, Query, QueryCursor, QueryCursorOptions, StreamingIterator,
};

use super::{YamlDiagnosticKind, YamlHighlight, YamlHighlightKind};

const MAX_CAPTURES: usize = 16_384;
const MAX_HIGHLIGHTS: usize = 16_384;

/// Грамматика и запрос общие для всех документов. Сам парсер не хранит текст.
static GRAMMAR: OnceLock<Option<(Language, Query)>> = OnceLock::new();

pub(super) fn highlight(
    source: &str,
    deadline: Instant,
) -> Result<Vec<YamlHighlight>, YamlDiagnosticKind> {
    let (language, query) = GRAMMAR
        .get_or_init(|| {
            let language = tree_sitter_yaml::LANGUAGE.into();
            let query = Query::new(&language, tree_sitter_yaml::HIGHLIGHTS_QUERY).ok()?;
            Some((language, query))
        })
        .as_ref()
        .ok_or(YamlDiagnosticKind::Unavailable)?;

    let mut parser = Parser::new();
    parser
        .set_language(language)
        .map_err(|_| YamlDiagnosticKind::Unavailable)?;
    let mut progress = |_: &tree_sitter::ParseState| check_deadline(deadline);
    let options = ParseOptions::new().progress_callback(&mut progress);
    let bytes = source.as_bytes();
    let tree = parser
        .parse_with_options(
            &mut |offset, _| bytes.get(offset..).unwrap_or_default(),
            None,
            Some(options),
        )
        .ok_or(YamlDiagnosticKind::ResourceLimit)?;

    let mut cursor = QueryCursor::new();
    cursor.set_match_limit(1024);
    let mut raw = Vec::new();
    {
        let mut progress = |_: &tree_sitter::QueryCursorState| check_deadline(deadline);
        let options = QueryCursorOptions::new().progress_callback(&mut progress);
        let mut captures = cursor.captures_with_options(query, tree.root_node(), bytes, options);
        while let Some((matched, capture_index)) = captures.next() {
            if raw.len() == MAX_CAPTURES || Instant::now() >= deadline {
                return Err(YamlDiagnosticKind::ResourceLimit);
            }
            let capture = matched.captures()[*capture_index];
            let capture_name = query.capture_names()[capture.index as usize];
            let Some(kind) = highlight_kind(capture_name, capture.node.kind()) else {
                continue;
            };
            let range = capture.node.byte_range();
            if !range.is_empty() && source.get(range.clone()).is_some() {
                raw.push(YamlHighlight { range, kind });
            }
        }
    }
    if cursor.did_exceed_match_limit() || Instant::now() >= deadline {
        return Err(YamlDiagnosticKind::ResourceLimit);
    }

    disjoint_ranges(&raw)
}

fn check_deadline(deadline: Instant) -> ControlFlow<()> {
    if Instant::now() >= deadline {
        ControlFlow::Break(())
    } else {
        ControlFlow::Continue(())
    }
}

fn highlight_kind(capture: &str, node_kind: &str) -> Option<YamlHighlightKind> {
    use YamlHighlightKind::*;
    Some(match capture {
        "property" => Key,
        "string" => String,
        "number" => Number,
        "boolean" => Boolean,
        "constant.builtin" => Null,
        "comment" => Comment,
        "type" | "attribute" => Tag,
        "label" if node_kind == "anchor_name" => Anchor,
        "label" if node_kind == "alias_name" => Alias,
        name if name.starts_with("punctuation.") => Punctuation,
        _ => return None,
    })
}

fn priority(kind: YamlHighlightKind) -> u8 {
    // Ключ тоже может быть строкой, а скалярный блок содержит свой разделитель.
    match kind {
        YamlHighlightKind::Key => 2,
        YamlHighlightKind::String => 0,
        _ => 1,
    }
}

/// Запросы могут захватывать вложенные и совпадающие диапазоны. Объединяем
/// их по приоритету, чтобы UI мог искать диапазоны бинарным поиском.
fn disjoint_ranges(raw: &[YamlHighlight]) -> Result<Vec<YamlHighlight>, YamlDiagnosticKind> {
    let mut endpoints = Vec::with_capacity(raw.len() * 2);
    for (index, span) in raw.iter().enumerate() {
        endpoints.push((span.range.start, true, index));
        endpoints.push((span.range.end, false, index));
    }
    endpoints.sort_unstable();

    let mut active = BTreeSet::<(u8, usize)>::new();
    let mut result: Vec<YamlHighlight> = Vec::new();
    let mut previous = 0;
    for (position, starts, index) in endpoints {
        if previous < position
            && let Some(&(_, active_index)) = active.last()
        {
            let kind = raw[active_index].kind;
            if let Some(last) = result.last_mut()
                && last.kind == kind
                && last.range.end == previous
            {
                last.range.end = position;
            } else {
                if result.len() == MAX_HIGHLIGHTS {
                    return Err(YamlDiagnosticKind::ResourceLimit);
                }
                result.push(YamlHighlight {
                    range: previous..position,
                    kind,
                });
            }
        }
        let entry = (priority(raw[index].kind), index);
        if starts {
            active.insert(entry);
        } else {
            active.remove(&entry);
        }
        previous = position;
    }
    Ok(result)
}
