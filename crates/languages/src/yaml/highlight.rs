//! Tree-sitter разбирает цельный документ, включая многострочные узлы.

use std::ops::Range;
use std::sync::OnceLock;
use std::time::Instant;

use crate::syntax::{Grammar, Structure, disjoint_ranges, is_decimal_literal};
use tree_sitter::Node;

use super::{YamlDiagnosticKind, YamlHighlight, YamlHighlightKind};

// Базовые роли YAML следуют IntelliJ. По явному правилу проекта обычные
// числовые скаляры выделяются отдельно, но не ключи и не строки.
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

type Highlighted = (Vec<YamlHighlight>, Structure, Vec<Range<usize>>);

pub(super) fn highlight(
    source: &str,
    deadline: Instant,
) -> Result<Highlighted, YamlDiagnosticKind> {
    let grammar = GRAMMAR
        .get_or_init(|| {
            Grammar::new(
                tree_sitter_yaml::LANGUAGE.into(),
                IDEA_HIGHLIGHTS_QUERY,
                crate::syntax::FoldLanguage::Yaml,
            )
        })
        .as_ref()
        .ok_or(YamlDiagnosticKind::Unavailable)?;

    let mut numbers = Vec::new();
    let (raw, structure) =
        grammar.captures(source, deadline, &[], |capture_name, node, source| {
            let mut kind = highlight_kind(capture_name, node, source)?;
            let mut range = node.byte_range();
            if kind == YamlHighlightKind::Number
                && numbers.len() < crate::syntax::MAX_HIGHLIGHTS
                && let Some(number) = super::literal_value::numeric_range(node, source)
            {
                numbers.push(number);
            }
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
    Ok((disjoint_ranges(&raw, priority)?, structure, numbers))
}

fn highlight_kind(capture: &str, node: Node<'_>, source: &str) -> Option<YamlHighlightKind> {
    use YamlHighlightKind::*;
    Some(match capture {
        "plain" | "quoted" if is_scalar_key(node, source) => Key,
        "plain" if is_numeric_scalar(node, source) => {
            if is_mapping_key(node) {
                Key
            } else if explicitly_string(node, source) {
                Plain
            } else {
                Number
            }
        }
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

/// Тип берём из целого plain_scalar (включая его знак), а не из
/// подстроки. Дополнительная десятичная форма учитывает exponent,
/// если используемая грамматика отнесла его к string_scalar.
fn is_numeric_scalar(node: Node<'_>, source: &str) -> bool {
    node.kind() == "plain_scalar"
        && (node
            .named_child(0)
            .is_some_and(|child| matches!(child.kind(), "integer_scalar" | "float_scalar"))
            || source
                .get(node.byte_range())
                .is_some_and(is_decimal_literal))
}

fn is_mapping_key(mut node: Node<'_>) -> bool {
    // Поле key может содержать целую коллекцию. Числа внутри её значений
    // тоже составляют ключ внешней пары, а не значения конфигурации.
    for _ in 0..128 {
        let Some(parent) = node.parent() else {
            return false;
        };
        if matches!(parent.kind(), "block_mapping_pair" | "flow_pair")
            && parent.child_by_field_name("key") == Some(node)
            || parent.kind() == "flow_mapping" && node.kind() == "flow_node"
        {
            return true;
        }
        node = parent;
    }
    // За пределами проверяемой глубины не подтверждаем числовую роль.
    true
}

fn explicitly_string(node: Node<'_>, source: &str) -> bool {
    let Some(flow) = node.parent() else {
        return false;
    };
    let mut cursor = flow.walk();
    flow.named_children(&mut cursor).any(|child| {
        child.kind() == "tag"
            && matches!(
                source.get(child.byte_range()),
                Some("!!str" | "!<tag:yaml.org,2002:str>")
            )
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
        YamlHighlightKind::Plain | YamlHighlightKind::Quoted | YamlHighlightKind::Number => 0,
        _ => 1,
    }
}
