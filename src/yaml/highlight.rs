//! Tree-sitter разбирает цельный документ, включая многострочные узлы.

use std::sync::OnceLock;
use std::time::Instant;

use crate::syntax::{Grammar, disjoint_ranges};
use tree_sitter::Node;

use super::{YamlDiagnosticKind, YamlHighlight, YamlHighlightKind};

// Атрибуты YAML-синтаксиса IntelliJ различают ключи, кавычки и обычный
// текст, а не семантический тип скаляра. Используем узлы той же грамматики
// Tree-sitter с запросом, соответствующим этой классификации.
const IDEA_HIGHLIGHTS_QUERY: &str = r#"
[
  (plain_scalar)
  (block_scalar)
  (yaml_directive)
  (tag_directive)
  (reserved_directive)
] @plain
[
  (double_quote_scalar)
  (single_quote_scalar)
] @quoted
(comment) @comment
(anchor_name) @anchor
(alias_name) @alias
(tag) @tag
[
  "," "-" ":" "?"
  "[" "]" "{" "}"
  "*" "&" "---" "..."
] @punctuation
"#;

/// Грамматика и запрос общие для всех документов. Сам парсер не хранит текст.
static GRAMMAR: OnceLock<Option<Grammar>> = OnceLock::new();

pub(super) fn highlight(
    source: &str,
    deadline: Instant,
) -> Result<Vec<YamlHighlight>, YamlDiagnosticKind> {
    let grammar = GRAMMAR
        .get_or_init(|| Grammar::new(tree_sitter_yaml::LANGUAGE.into(), IDEA_HIGHLIGHTS_QUERY))
        .as_ref()
        .ok_or(YamlDiagnosticKind::Unavailable)?;

    let raw = grammar.captures(source, deadline, |capture_name, node, source| {
        let mut kind = highlight_kind(capture_name, node, source)?;
        let mut range = node.byte_range();
        // IDEA lexes the terminal colon of a %TAG prefix as a separator:
        // '%' and ':' stay neutral, the intervening text is SCALAR_KEY.
        // Preserve this observed coloring without affecting validation.
        if node.kind() == "tag_directive"
            && let Some(prefix) = source
                .get(range.clone())
                .and_then(|text| text.strip_prefix('%'))
            && let Some(key) = prefix.trim_end_matches([' ', '\t']).strip_suffix(':')
        {
            range.start += 1;
            range.end = range.start + key.trim_end_matches([' ', '\t']).len();
            kind = YamlHighlightKind::Key;
        }
        Some(YamlHighlight { range, kind })
    })?;
    Ok(disjoint_ranges(&raw, priority)?)
}

fn highlight_kind(capture: &str, node: Node<'_>, source: &str) -> Option<YamlHighlightKind> {
    use YamlHighlightKind::*;
    Some(match capture {
        "plain" | "quoted" if is_scalar_key(node, source) => Key,
        "plain" => Plain,
        "quoted" => Quoted,
        "comment" => Comment,
        "tag" => Tag,
        "anchor" => Anchor,
        "alias" => Alias,
        "punctuation" => Punctuation,
        _ => return None,
    })
}

/// IntelliJ YAML lexer помечает SCALAR_KEY только у одно­строчного
/// скаляра с двоеточием на той же строке. Явный "? key\n: value",
/// в частности, остается обычным текстом или строкой в кавычках.
/// Поле key дерева позволяет не принять двоеточие внутри значения за ключ.
fn is_scalar_key(node: Node<'_>, source: &str) -> bool {
    if !matches!(
        node.kind(),
        "plain_scalar" | "double_quote_scalar" | "single_quote_scalar"
    ) || node.start_position().row != node.end_position().row
    {
        return false;
    }
    let Some(flow) = node.parent().filter(|parent| parent.kind() == "flow_node") else {
        return false;
    };
    let Some(pair) = flow.parent() else {
        return false;
    };
    if pair.child_by_field_name("key") != Some(flow) {
        return false;
    }
    source
        .get(node.end_byte()..)
        .is_some_and(|tail| tail.trim_start_matches([' ', '\t']).starts_with(':'))
}

fn priority(kind: YamlHighlightKind) -> u8 {
    // Вложенные знаки/комментарии не должны перекрашиваться plain-узлом.
    match kind {
        YamlHighlightKind::Key => 2,
        YamlHighlightKind::Plain | YamlHighlightKind::Quoted => 0,
        _ => 1,
    }
}
