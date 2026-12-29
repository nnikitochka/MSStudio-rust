//! Подтверждённые диапазоны исходных значений для формы серверных настроек.

use super::cst::{Input, MAX_VISITED_NODES, only_structure, parse, simple_pair_key, visit};
use crate::syntax::{MAX_SOURCE_BYTES, PHASE_BUDGET};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    time::Instant,
};
use tree_sitter::{Node, Parser};

/// Подтверждённое CST простое значение. Диапазон включает кавычки,
/// но не отступы, разделитель, пробелы или комментарий за значением.
pub struct YamlScalarValue {
    pub range: Range<usize>,
    pub is_string: bool,
}

/// Однострочные скаляры конкретных путей блочных mapping. Один CST
/// для всех полей, без сериализации YAML и разрешения alias или merge.
pub fn scalar_values(source: &str, paths: &[&[&str]]) -> Option<Vec<Option<YamlScalarValue>>> {
    if source.len() > MAX_SOURCE_BYTES || source.contains('\0') {
        return None;
    }
    let deadline = Instant::now() + PHASE_BUDGET;
    let input = Input::original(source);
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_yaml::LANGUAGE.into())
        .ok()?;
    let tree = parse(&mut parser, &input, deadline)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let mut remaining = MAX_VISITED_NODES;
    let mut cursor = root.walk();
    let mut documents = root
        .named_children(&mut cursor)
        .filter(|child| child.kind() != "comment");
    let document = documents.next().filter(|n| n.kind() == "document")?;
    if documents.next().is_some() {
        return None;
    }
    let initial = child_mapping(document, &mut remaining, deadline)?;
    let mut values: Vec<_> = (0..paths.len()).map(|_| None).collect();
    let mut pending = vec![(
        initial,
        paths.iter().copied().enumerate().collect::<Vec<_>>(),
    )];
    while let Some((mapping, requests)) = pending.pop() {
        let mut requested = HashMap::<_, Vec<_>>::new();
        for (index, path) in requests {
            if let Some((key, rest)) = path.split_first() {
                requested.entry(*key).or_default().push((index, rest));
            }
        }
        let mut keys = HashSet::new();
        let mut matched = Vec::new();
        let mut unambiguous = true;
        for pair in mapping.named_children(&mut mapping.walk()) {
            if !visit(&mut remaining, deadline) {
                return Some(values);
            }
            if pair.kind() == "comment" {
                continue;
            }
            let Some((_, name)) = simple_pair_key(pair, &input, true) else {
                unambiguous = false;
                break;
            };
            if !keys.insert(name) {
                unambiguous = false;
                break;
            }
            if let Some(requests) = requested.remove(name) {
                matched.push((pair, requests));
            }
        }
        // Даже уже найденные ключи нельзя публиковать, пока не проверены
        // оставшиеся соседи: дубль или сложный ключ делает карту неоднозначной.
        if !unambiguous {
            continue;
        }
        for (pair, requests) in matched {
            let Some(value) = pair.child_by_field_name("value") else {
                continue;
            };
            if value.kind() == "block_node" {
                if requests.iter().any(|(_, rest)| !rest.is_empty())
                    && let Some(mapping) = value.named_child(0)
                    && mapping.kind() == "block_mapping"
                    && only_structure(value, mapping, &mut remaining, deadline)
                {
                    pending.push((mapping, requests));
                }
            } else {
                for (index, rest) in requests {
                    if rest.is_empty() {
                        values[index] = scalar_value(pair);
                    }
                }
            }
        }
    }
    Some(values)
}

fn scalar_value(pair: Node<'_>) -> Option<YamlScalarValue> {
    let value = pair.child_by_field_name("value")?;
    if value.kind() != "flow_node"
        || value.named_child_count() != 1
        || value.start_position().row != pair.start_position().row
        || value.start_position().row != value.end_position().row
    {
        return None;
    }
    let scalar = value.named_child(0)?;
    if scalar.byte_range() != value.byte_range() {
        return None;
    }
    let is_string = match scalar.kind() {
        "plain_scalar" if scalar.named_child_count() == 1 => {
            scalar.named_child(0)?.kind() == "string_scalar"
        }
        "single_quote_scalar" | "double_quote_scalar" => true,
        _ => return None,
    };
    Some(YamlScalarValue {
        range: scalar.byte_range(),
        is_string,
    })
}

fn child_mapping<'tree>(
    document: Node<'tree>,
    remaining: &mut usize,
    deadline: Instant,
) -> Option<Node<'tree>> {
    let wrapper = document
        .named_children(&mut document.walk())
        .find(|n| n.kind() == "block_node")?;
    let mapping = wrapper
        .named_children(&mut wrapper.walk())
        .find(|n| n.kind() == "block_mapping")?;
    (only_structure(document, wrapper, remaining, deadline)
        && only_structure(wrapper, mapping, remaining, deadline))
    .then_some(mapping)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;

    #[test]
    fn paper_settings_share_the_root_scan_and_never_accept_an_ambiguous_mapping() {
        let paths: &[&[&str]] = &[
            &["misc", "max-joins-per-tick"],
            &["chunk-loading-advanced", "auto-config-send-distance"],
            &["proxies", "velocity", "enabled"],
            &["proxies", "velocity", "online-mode"],
            &["proxies", "velocity", "secret"],
        ];
        let prefix = "misc:\n  max-joins-per-tick: 17\nchunk-loading-advanced:\n  auto-config-send-distance: true\nproxies:\n  velocity:\n    enabled: false\n    online-mode: true\n    secret: 'example'\n";
        let mut source = String::from(prefix);
        for n in 0..1100 {
            writeln!(source, "option-{n}: value").unwrap();
        }
        let values = scalar_values(&source, paths).unwrap();
        let scalars: Vec<_> = values
            .into_iter()
            .map(|value| &source[value.unwrap().range])
            .collect();
        assert_eq!(scalars, ["17", "true", "false", "true", "'example'"]);
        source.push_str("option-0: duplicate\n");
        assert!(
            scalar_values(&source, paths)
                .unwrap()
                .iter()
                .all(Option::is_none)
        );

        let nested = prefix.replace("    secret:", "    enabled: true\n    secret:");
        let values = scalar_values(&nested, paths).unwrap();
        assert!(values[..2].iter().all(Option::is_some));
        assert!(values[2..].iter().all(Option::is_none));
    }
}
