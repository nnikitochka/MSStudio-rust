//! Контракт присутствия именованного поля, не новый YAML-парсер.
use std::{ops::Range, sync::Arc};

use saphyr::{MarkedYaml, Scalar, YamlData};

use crate::{Constraint, Manifest, Rule};

pub(crate) fn is_false(value: &bool) -> bool {
    !*value
}

/// Требование наличия имеет смысл только для известного ключа. Wildcard
/// перечисляет уже существующие записи, а не требует выдуманный элемент.
pub(crate) fn valid_rule(rule: &Rule, rules: &[Rule]) -> bool {
    if !rule.required {
        return true;
    }
    if rule.path.last().is_none_or(|part| part == "*") {
        return false;
    }
    // Для новых required-правил не принимаем противоречивый контракт:
    // совпадающий предок не может объявлять скаляр/список вместо mapping.
    // Прежние схемы без required не меняют семантику.
    !rules.iter().any(|parent| {
        parent.path.len() < rule.path.len()
            && !matches!(parent.constraint, Constraint::Mapping)
            && parent
                .path
                .iter()
                .zip(&rule.path)
                .all(|(a, b)| a == "*" || b == "*" || a == b)
    })
}

/// Ровно явно присутствующий Null-предок с совместимым Mapping-правилом
/// означает пустую секцию, а не отсутствующий ancestor. Не переосмысляем
/// произвольный null как объект.
pub(crate) fn declared_mapping(manifest: &Manifest, actual: &[&str]) -> bool {
    let mut mapping = false;
    for rule in manifest.rules() {
        if rule.path.len() == actual.len()
            && rule
                .path
                .iter()
                .zip(actual)
                .all(|(part, actual)| part == "*" || part == *actual)
        {
            if !matches!(rule.constraint, Constraint::Mapping) {
                return false;
            }
            mapping = true;
        }
    }
    mapping
}

pub(crate) fn node_range(node: &MarkedYaml<'_>) -> Range<usize> {
    node.span.start.index()..node.span.end.index().max(node.span.start.index())
}

/// У пустого документа нет ключа-родителя. Явный null/скаляр не означает
/// пустой объект: отсутствие полей в нём недоказуемо.
pub(crate) fn empty_root(node: &MarkedYaml<'_>, source: &str) -> bool {
    matches!(node.data, YamlData::Value(Scalar::Null))
        && source.lines().all(|line| {
            let line = line.trim_start_matches('\u{feff}').trim();
            line.is_empty()
                || line.starts_with('#')
                || ["---", "..."].iter().any(|marker| {
                    line.strip_prefix(*marker).is_some_and(|tail| {
                        tail.trim().is_empty() || tail.trim_start().starts_with('#')
                    })
                })
        })
}

pub(crate) fn root_anchor(node: &MarkedYaml<'_>) -> Range<usize> {
    if let YamlData::Mapping(mapping) = &node.data
        && let Some((key, _)) = mapping.iter().next()
    {
        return node_range(key);
    }
    let range = node_range(node);
    range.start..range.end.min(range.start + 1)
}

// Конкретные wildcard-ключи могут быть произвольными строками YAML.
// Для сообщения берём ограниченную экранированную проекцию, а имя
// отсутствующего поля самого манифеста сохраняем целиком.
const MAX_PARENT_LABEL_BYTES: usize = 512;
const MAX_CONCRETE_SEGMENT_BYTES: usize = 96;

fn append_segment(out: &mut String, segment: &str) {
    if !segment.is_empty()
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        if !out.is_empty() {
            out.push('.');
        }
        out.push_str(segment);
    } else {
        out.push('[');
        // str JSON serialization cannot fail with an in-memory string writer.
        if let Ok(quoted) = serde_json::to_string(segment) {
            out.push_str(&quoted);
        }
        out.push(']');
    }
}

pub(crate) fn missing_path(actual: &[&str], terminal: &str) -> Arc<str> {
    let mut path = String::new();
    for part in actual {
        let mut segment = String::new();
        let end = part.floor_char_boundary(MAX_CONCRETE_SEGMENT_BYTES.min(part.len()));
        segment.push_str(&part[..end]);
        if end < part.len() {
            segment.push('…');
        }
        let old_len = path.len();
        append_segment(&mut path, &segment);
        if path.len() > MAX_PARENT_LABEL_BYTES {
            path.truncate(old_len);
            append_segment(&mut path, "…");
            break;
        }
    }
    append_segment(&mut path, terminal);
    Arc::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_required_defaults_false_and_rejects_wildcard_or_nonmapping_ancestor() {
        let legacy = serde_json::json!({"api_version":1,"id":"example.required","file":["config.yml"],"rules":[{"path":["items","*","name"],"constraint":{"type":"string"}}]});
        let parse =
            |value: &serde_json::Value| Manifest::parse(&serde_json::to_vec(value).unwrap());
        let old = parse(&legacy).unwrap();
        assert!(!old.rules()[0].required);
        assert_eq!(serde_json::to_value(old).unwrap(), legacy);
        let mut explicit = legacy.clone();
        explicit["rules"][0]["required"] = serde_json::json!(true);
        assert!(parse(&explicit).unwrap().rules()[0].required);
        explicit["rules"][0]["path"] = serde_json::json!(["items", "*"]);
        assert_eq!(parse(&explicit).unwrap_err(), "invalid_required_rule");
        explicit["rules"] = serde_json::json!([
            {"path":["items","*"], "constraint":{"type":"string"}},
            {"path":["items","*","name"], "required":true, "constraint":{"type":"string"}}
        ]);
        assert_eq!(parse(&explicit).unwrap_err(), "invalid_required_rule");
    }

    #[test]
    fn concrete_label_is_bounded_and_keeps_exact_missing_terminal() {
        assert_eq!(
            missing_path(&["items", "STONE", "attributes"], "damage").as_ref(),
            "items.STONE.attributes.damage"
        );
        assert_eq!(
            missing_path(&["items", "a.b"], "a\"b").as_ref(),
            r#"items["a.b"]["a\"b"]"#
        );
        let huge = "🚀".repeat(10_000);
        let label = missing_path(&[huge.as_str(); 16], "required_field");
        assert!(label.len() < 1024);
        assert!(label.ends_with(".required_field"));
    }
}
