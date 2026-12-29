//! Прямое строковое значение свойства material в строгом JSON.
use std::{collections::HashSet, time::Instant};

use tree_sitter::Node;

use crate::material::{MaterialValueContext, quoted_value_context};

pub fn material_value_context(source: &str, caret: usize) -> Option<MaterialValueContext> {
    let body = source.strip_prefix('\u{feff}').unwrap_or(source);
    let offset = source.len() - body.len();
    let mut context = quoted_value_context(
        body,
        caret.checked_sub(offset)?,
        b"\"",
        tree_sitter_json::LANGUAGE.into(),
        |text, deadline| {
            super::lexical::scan(text, deadline).is_ok()
                && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok()
        },
        material_path,
    )?;
    context.range.start += offset;
    context.range.end += offset;
    Some(context)
}

fn key(pair: Node<'_>, source: &str) -> Option<String> {
    let node = pair.child_by_field_name("key")?;
    serde_json::from_str(source.get(node.byte_range())?).ok()
}

fn material_path(node: Node<'_>, source: &str, deadline: Instant) -> bool {
    let Some(pair) = node.parent() else {
        return false;
    };
    if pair.kind() != "pair"
        || pair.child_by_field_name("value") != Some(node)
        || !key(pair, source).is_some_and(|name| name.eq_ignore_ascii_case("material"))
    {
        return false;
    }
    // serde_json не считает дубликаты свойств ошибкой грамматики.
    // Доказать, что карта и все её предки однозначны, нужно по CST.
    // Массивы допустимы: каждая входящая в массив карта самостоятельна.
    let mut current = pair;
    let mut remaining = 4096;
    for _ in 0..128 {
        let Some(parent) = current.parent() else {
            return false;
        };
        match parent.kind() {
            "object" => {
                let mut keys = HashSet::new();
                for child in parent.named_children(&mut parent.walk()) {
                    if remaining == 0 || Instant::now() >= deadline {
                        return false;
                    }
                    remaining -= 1;
                    if child.kind() != "pair"
                        || !key(child, source).is_some_and(|name| keys.insert(name))
                    {
                        return false;
                    }
                }
            }
            "array" => {}
            "pair" if parent.child_by_field_name("value") == Some(current) => {}
            "document" => return true,
            _ => return false,
        }
        current = parent;
    }
    false
}
