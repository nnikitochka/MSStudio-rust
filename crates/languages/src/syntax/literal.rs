//! Доказательство роли литерала по уже построенному синтаксическому дереву.

use std::ops::Range;
use tree_sitter::Node;

use super::FoldLanguage;
use crate::color_preview::MAX_VALUE_BYTES;

pub(super) fn range(
    language: FoldLanguage,
    node: Node<'_>,
    source: &str,
    invalid: &[Range<usize>],
) -> Option<Range<usize>> {
    if matches!(language, FoldLanguage::Yaml) {
        return crate::yaml::literal_value::range(node, source);
    }
    if node.kind() != "string" || node.start_position().row != node.end_position().row {
        return None;
    }
    let range = node.byte_range();
    let text = source.get(range.clone())?;
    if range.len() > MAX_VALUE_BYTES || text.len() < 2 || text.contains(['\n', '\r']) {
        return None;
    }
    let first = *text.as_bytes().first()?;
    if !matches!(first, b'\'' | b'"') || text.as_bytes().last() != Some(&first) {
        return None;
    }
    let parent = node.parent()?;
    // Незавершённый массив или пара не подтверждают роль отдельного элемента.
    if parent.has_error() || parent.is_missing() {
        return None;
    }
    // Кавычечный ключ может быть принят восстановительной грамматикой,
    // но содержать лексически неправильный escape. Не подтверждаем поле с
    // таким ключом, сохраняя независимые поля того же контейнера.
    let key = match (language, parent.kind()) {
        (FoldLanguage::Json, "pair") => parent.child_by_field_name("key"),
        (FoldLanguage::Toml, "pair") => parent.named_child(0),
        (FoldLanguage::Toml, "inline_table") => node
            .prev_sibling()
            .filter(|sibling| sibling.kind() == "=")
            .and_then(|equal| equal.prev_sibling()),
        _ => None,
    };
    if let Some(key) = key {
        let key = key.byte_range();
        let first = invalid.partition_point(|bad| bad.end <= key.start);
        if invalid.get(first).is_some_and(|bad| bad.start < key.end) {
            return None;
        }
    }
    let is_value = match language {
        FoldLanguage::Json => match parent.kind() {
            "pair" => parent.child_by_field_name("value") == Some(node),
            "array" => true,
            "document" => parent.named_child_count() == 1,
            _ => false,
        },
        FoldLanguage::Toml => match parent.kind() {
            // В грамматике TOML ключ — отдельный bare_key/quoted_key/dotted_key,
            // и string в pair может быть только значением.
            "pair" | "array" => true,
            // В inline_table скрытое правило пары развёрнуто в непосредственных
            // детей. Проверяем настоящий токен '=' перед значением.
            "inline_table" => node
                .prev_sibling()
                .is_some_and(|sibling| sibling.kind() == "="),
            _ => false,
        },
        FoldLanguage::Yaml => unreachable!(),
    };
    is_value.then_some(range)
}
