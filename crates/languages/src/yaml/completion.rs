//! Контекст явного дополнения YAML. Не меняет документ, не проверяет
//! схему и не запускает расширения. Синтаксические роли подтверждает CST.

use std::{collections::HashSet, ops::Range, time::Instant};

use tree_sitter::{Node, Parser};

use crate::syntax::{MAX_SOURCE_BYTES, PHASE_BUDGET};

use super::cst::{
    Input, MAX_KEY_BYTES, MAX_VISITED_NODES, only_structure, parse, plain_fragment,
    scalar_pair_key, simple_pair_key, visit,
};
const MAX_MAPPING_DEPTH: usize = 16;
const MAX_ANCESTRY_NODES: usize = 128;
const PROBE_ENTRY: &str = "msstudio_completion_probe:";
const PROBE_KEY_LEN: usize = PROBE_ENTRY.len() - 1;
const MATERIAL_KEY: &str = "material";

/// Диапазон заменяемого ключа и путь содержащего его mapping. Все
/// координаты относятся к исходному UTF-8 тексту, а не к пробному CST.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct YamlKeyCompletionContext {
    pub mapping_path: Vec<String>,
    pub range: Range<usize>,
    pub prefix: String,
    pub needs_colon: bool,
}

/// Только по явному запросу дополнения. Если после локального завершения
/// незаконченного токена грамматика не подтверждает прямой ключ блочного
/// mapping, не угадываем контекст по отступам.
pub fn key_completion_context(source: &str, caret: usize) -> Option<YamlKeyCompletionContext> {
    if source.len() > MAX_SOURCE_BYTES || !source.is_char_boundary(caret) || source.contains('\0') {
        return None;
    }
    let line = Line::at(source, caret)?;
    let deadline = Instant::now() + PHASE_BUDGET;
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_yaml::LANGUAGE.into())
        .ok()?;

    let original = Input::original(source);
    let tree = parse(&mut parser, &original, deadline)?;
    let root = tree.root_node();

    if line.content < line.end
        && let Some(key) = pair_at(root, &original, line.content)
    {
        let (pair, mut range) = key;
        // В уже доказанном строковом ключе сохраняем существующие
        // кавычки; namespaced ID внутри них не требует экранирования.
        if source.get(range.clone())?.starts_with(['\'', '"']) {
            range.start += 1;
            range.end = range.end.checked_sub(1)?;
        }
        if range.start <= caret && caret <= range.end {
            let path = mapping_path(root, pair, &original, None, deadline)?;
            return Some(YamlKeyCompletionContext {
                mapping_path: path,
                prefix: source.get(range.start..caret)?.to_owned(),
                range,
                needs_colon: false,
            });
        }
        // Ключ уже распознан: позиция после него является значением,
        // двоеточием, комментарием или пробельным промежутком.
        return None;
    }

    let (range, insert_at, inserted, key_len) = if line.content == line.end {
        // Отступ до физического caret сохраняется; проба не заменяет
        // пробелы, стоящие после него. Вся строка состоит из пробелов.
        (caret..caret, caret, PROBE_ENTRY, PROBE_KEY_LEN)
    } else {
        let fragment = line.content..line.end;
        if caret < fragment.start
            || caret > fragment.end
            || !(plain_fragment(source.get(fragment.clone())?)
                || msstudio_extensions::resource_id_prefix(source.get(fragment.clone())?))
        {
            return None;
        }
        (fragment.clone(), fragment.end, ":", fragment.len())
    };
    if !original_allows_probe(root, &range, caret) {
        return None;
    }
    // Не держим два дерева в памяти одновременно. Вторая фаза — именно
    // пробное завершение ключа, без применения к буферу или диагностике.
    drop(tree);
    let probe = Input::with_insertion(source, insert_at, inserted)?;
    parser.reset();
    let tree = parse(&mut parser, &probe, deadline)?;
    let root = tree.root_node();
    let (pair, key) = pair_at(root, &probe, range.start)?;
    if key != (range.start..range.start + key_len) {
        return None;
    }
    let path = mapping_path(
        root,
        pair,
        &probe,
        range.is_empty().then_some(pair),
        deadline,
    )?;
    Some(YamlKeyCompletionContext {
        mapping_path: path,
        prefix: source.get(range.start..caret)?.to_owned(),
        range,
        needs_colon: true,
    })
}

/// Диапазон материала без разделителя и окружающих кавычек.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct YamlMaterialValueContext {
    pub range: Range<usize>,
    pub prefix: String,
}

pub fn material_value_context(source: &str, caret: usize) -> Option<YamlMaterialValueContext> {
    if source.len() > MAX_SOURCE_BYTES || !source.is_char_boundary(caret) || source.contains('\0') {
        return None;
    }
    let line = Line::at(source, caret)?;
    let leading = source.get(line.content..caret)?;
    // Дешёвый предварительный отбор без копирования и смены координат UTF-8;
    // точное имя ключа и принадлежность значения подтверждает CST.
    let mut candidates = leading
        .as_bytes()
        .windows(MATERIAL_KEY.len())
        .enumerate()
        .rev()
        .filter_map(|(offset, bytes)| {
            bytes
                .eq_ignore_ascii_case(MATERIAL_KEY.as_bytes())
                .then_some(offset)
        })
        .peekable();
    candidates.peek()?;
    let deadline = Instant::now() + PHASE_BUDGET;
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_yaml::LANGUAGE.into())
        .ok()?;
    let input = Input::original(source);
    let tree = parse(&mut parser, &input, deadline)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    for offset in candidates.take(MAX_VISITED_NODES) {
        if Instant::now() >= deadline {
            return None;
        }
        let start = line.content + offset;
        let mut node = root.descendant_for_byte_range(start, start + MATERIAL_KEY.len())?;
        for _ in 0..MAX_ANCESTRY_NODES {
            if matches!(node.kind(), "block_mapping_pair" | "flow_pair") {
                if let Some((key, name)) = simple_pair_key(node, &input, true)
                    && name.eq_ignore_ascii_case(MATERIAL_KEY)
                    && key.byte_range().contains(&start)
                    && let Some(range) = material_range(node, key, source, caret, line.physical_end)
                    && material_ancestry(node, &input, source, deadline)
                {
                    return Some(YamlMaterialValueContext {
                        prefix: source.get(range.start..caret)?.to_owned(),
                        range,
                    });
                }
                break;
            }
            let Some(parent) = node.parent() else { break };
            node = parent;
        }
    }
    None
}

fn material_range(
    pair: Node<'_>,
    key: Node<'_>,
    source: &str,
    caret: usize,
    line_end: usize,
) -> Option<Range<usize>> {
    let mut range = scalar_token_range(pair, key, source, caret, line_end)?;
    let raw = source.get(range.clone())?;
    if raw.starts_with(['\'', '"']) {
        range.start += 1;
        range.end = range.end.checked_sub(1)?;
    }
    let text = source.get(range.clone())?;
    (range.start <= caret
        && caret <= range.end
        && text.len() <= MAX_KEY_BYTES
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then_some(range)
}

/// Контекст явных скалярных подсказок SDK: полный доказанный путь,
/// включая сам ключ, и весь заменяемый токен вместе с кавычками.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct YamlValueCompletionContext {
    pub path: Vec<String>,
    pub range: Range<usize>,
    pub prefix: String,
}

pub fn value_completion_context(source: &str, caret: usize) -> Option<YamlValueCompletionContext> {
    if source.len() > MAX_SOURCE_BYTES || !source.is_char_boundary(caret) || source.contains('\0') {
        return None;
    }
    let line = Line::at(source, caret)?;
    // Ближайший синтаксический узел перед кареткой (не угадываем ключ
    // по двоеточию/тексту строки). Для пустого значения это сам separator.
    let prefix = source.get(line.content..caret)?.trim_end_matches(' ');
    if !prefix.contains(':') {
        return None;
    }
    let (offset, ch) = prefix.char_indices().next_back()?;
    let start = line.content + offset;
    let deadline = Instant::now() + PHASE_BUDGET;
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_yaml::LANGUAGE.into())
        .ok()?;
    let input = Input::original(source);
    let tree = parse(&mut parser, &input, deadline)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let mut node = root.descendant_for_byte_range(start, start + ch.len_utf8())?;
    for _ in 0..MAX_ANCESTRY_NODES {
        if matches!(node.kind(), "block_mapping_pair" | "flow_pair") {
            let (key, _) = simple_pair_key(node, &input, true)?;
            let range = scalar_token_range(node, key, source, caret, line.physical_end)?;
            let prefix = scalar_prefix(
                source.get(range.clone())?,
                caret.checked_sub(range.start)?,
                false,
                false,
            )?;
            let mut path = Vec::new();
            if !value_ancestry(node, &input, source, deadline, Some(&mut path)) {
                return None;
            }
            path.reverse();
            return Some(YamlValueCompletionContext {
                path,
                range,
                prefix,
            });
        }
        node = node.parent()?;
    }
    None
}

/// При живом уточнении допускаем только изменение прежнего простого
/// скаляра; структурные символы/plain-разделители закрывают lookup.
/// Новый Ctrl+Space заново подтверждает CST. Без разбора всего буфера
/// при каждом символе и без ложного переноса пути на другой ключ.
pub fn value_completion_prefix(raw: &str, caret: usize) -> Option<String> {
    scalar_prefix(raw, caret, true, false)
}

/// Живой префикс ресурса: без смены YAML-роли при вводе ':'/'.'/'/'.
pub fn resource_value_completion_prefix(raw: &str, caret: usize) -> Option<String> {
    let prefix = scalar_prefix(raw, caret, true, true)?;
    msstudio_extensions::resource_id_prefix(&prefix).then_some(prefix)
}

fn scalar_prefix(raw: &str, caret: usize, editing: bool, resource: bool) -> Option<String> {
    // 256 байт строка SDK + удвоенные кавычки/JSON escape и обрамление.
    if raw.len() > 1540 || !raw.is_char_boundary(caret) || raw.chars().any(char::is_control) {
        return None;
    }
    if raw.starts_with('\'') {
        let inner = raw.strip_prefix('\'')?.strip_suffix('\'')?;
        let prefix = inner.get(..caret.checked_sub(1)?)?;
        let decode = |value: &str| {
            let mut output = String::new();
            let mut chars = value.chars();
            while let Some(ch) = chars.next() {
                if ch == '\'' && chars.next()? != '\'' {
                    return None;
                }
                output.push(ch);
            }
            Some(output)
        };
        decode(inner)?;
        return decode(prefix);
    }
    if raw.starts_with('"') {
        let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
        let prefix = inner.get(..caret.checked_sub(1)?)?;
        // Поддерживаем однозначные обычные двойные кавычки/JSON escapes.
        // Специальные YAML escape, разрезанный escape и многострочные
        // скаляры не угадываем.
        serde_json::from_str::<String>(raw).ok()?;
        return serde_json::from_str(&format!("\"{prefix}\"")).ok();
    }
    if editing
        && !(if resource {
            msstudio_extensions::resource_id_prefix(raw)
        } else {
            raw.chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | '_' | '-' | '.' | '+'))
        })
    {
        return None;
    }
    Some(raw.get(..caret)?.to_owned())
}

fn scalar_token_range(
    pair: Node<'_>,
    key: Node<'_>,
    source: &str,
    caret: usize,
    line_end: usize,
) -> Option<Range<usize>> {
    let colon = key.next_sibling()?;
    if caret <= colon.end_byte() {
        return None;
    }
    let Some(value) = pair.child_by_field_name("value") else {
        // Отсутствие значения уже доказано парой CST. Вставка не должна
        // превращать соседний комментарий в часть plain-строки.
        if !source
            .get(colon.end_byte()..caret)?
            .bytes()
            .all(|b| b == b' ')
        {
            return None;
        }
        let tail = source.get(caret..line_end)?;
        let rest = tail.trim_start_matches(' ');
        if rest.is_empty()
            || tail.starts_with(' ') && rest.starts_with('#')
            || pair.kind() == "flow_pair" && rest.starts_with([',', '}'])
        {
            return Some(caret..caret);
        }
        return None;
    };
    if value.kind() != "flow_node"
        || value.named_child_count() != 1
        || value.start_position().row != key.start_position().row
        || value.start_position().row != value.end_position().row
    {
        return None;
    }
    let scalar = value.named_child(0)?;
    if scalar.byte_range() != value.byte_range() {
        return None;
    }
    if !matches!(
        scalar.kind(),
        "plain_scalar" | "double_quote_scalar" | "single_quote_scalar"
    ) {
        return None;
    }
    let range = scalar.byte_range();
    let inner = if scalar.kind() == "plain_scalar" {
        range.clone()
    } else {
        (range.start + 1)..range.end.checked_sub(1)?
    };
    (inner.start <= caret && caret <= inner.end).then_some(range)
}

/// Разворачивает только синтаксические обёртки, а не значения alias.
fn merge_node<'tree>(
    mut node: Node<'tree>,
    remaining: &mut usize,
    deadline: Instant,
) -> Option<Node<'tree>> {
    for _ in 0..MAX_ANCESTRY_NODES {
        if !matches!(
            node.kind(),
            "flow_node" | "block_node" | "block_sequence_item"
        ) {
            return Some(node);
        }
        let mut next = None;
        for child in node.named_children(&mut node.walk()) {
            if !visit(remaining, deadline) {
                return None;
            }
            if child.kind() == "comment" {
                continue;
            }
            if next.replace(child).is_some() {
                // Тег, якорь или произвольное составное значение не угадываем.
                return None;
            }
        }
        node = next?;
    }
    None
}

/// Ближайшее предшествующее объявление якоря в том же документе.
/// Совпадения в строках/комментариях не считаются объявлениями; новое
/// одноимённое значение перекрывает прежнее. Без разворачивания alias.
fn alias_mapping(
    mut document: Node<'_>,
    source: &str,
    remaining: &mut usize,
    deadline: Instant,
) -> bool {
    let Some(name) = document
        .named_child(0)
        .filter(|n| n.kind() == "alias_name")
        .and_then(|n| source.get(n.byte_range()))
    else {
        return false;
    };
    if name.is_empty() || name.len() > MAX_KEY_BYTES {
        return false;
    }
    let before = document.start_byte();
    for _ in 0..MAX_ANCESTRY_NODES {
        if document.kind() == "document" {
            break;
        }
        let Some(parent) = document.parent() else {
            return false;
        };
        document = parent;
    }
    if document.kind() != "document" {
        return false;
    }
    let start = document.start_byte();
    let Some(leading) = source.get(start..before) else {
        return false;
    };
    let needle = format!("&{name}");
    for (offset, _) in leading.rmatch_indices(&needle) {
        if !visit(remaining, deadline) {
            return false;
        }
        let range = (start + offset)..(start + offset + needle.len());
        let Some(anchor) = document.descendant_for_byte_range(range.start, range.end) else {
            continue;
        };
        if anchor.kind() != "anchor" || anchor.byte_range() != range {
            continue;
        }
        let Some(wrapper) = anchor.parent() else {
            return false;
        };
        if !matches!(wrapper.kind(), "flow_node" | "block_node") || wrapper.has_error() {
            return false;
        }
        let mut mapping = false;
        for child in wrapper.named_children(&mut wrapper.walk()) {
            if !visit(remaining, deadline) {
                return false;
            }
            if child == anchor || child.kind() == "comment" {
                continue;
            }
            if mapping
                || !matches!(child.kind(), "flow_mapping" | "block_mapping")
                || child.has_error()
            {
                return false;
            }
            mapping = true;
        }
        return mapping;
    }
    false
}

fn merge_member(node: Node<'_>, source: &str, remaining: &mut usize, deadline: Instant) -> bool {
    merge_node(node, remaining, deadline).is_some_and(|node| match node.kind() {
        "alias" => alias_mapping(node, source, remaining, deadline),
        "flow_mapping" | "block_mapping" => !node.has_error(),
        _ => false,
    })
}

fn merge_value(pair: Node<'_>, source: &str, remaining: &mut usize, deadline: Instant) -> bool {
    let Some(value) = pair
        .child_by_field_name("value")
        .and_then(|node| merge_node(node, remaining, deadline))
    else {
        return false;
    };
    if matches!(value.kind(), "alias" | "flow_mapping" | "block_mapping") {
        return merge_member(value, source, remaining, deadline);
    }
    matches!(value.kind(), "flow_sequence" | "block_sequence")
        && value.named_children(&mut value.walk()).all(|member| {
            visit(remaining, deadline)
                && (member.kind() == "comment" || merge_member(member, source, remaining, deadline))
        })
}

fn collection_key(pair: Node<'_>) -> bool {
    // Коллекция не может совпасть с простым скаляром текущей пары.
    // Любая ссылка и тег могут изменить её тип; не допускаем их в обёртке.
    if !matches!(pair.kind(), "block_mapping_pair" | "flow_pair") {
        return false;
    }
    let Some(key) = pair.child_by_field_name("key") else {
        return false;
    };
    matches!(key.kind(), "flow_node" | "block_node")
        && key.named_child_count() == 1
        && key.named_child(0).is_some_and(|node| {
            node.byte_range() == key.byte_range()
                && matches!(
                    node.kind(),
                    "flow_sequence" | "flow_mapping" | "block_sequence" | "block_mapping"
                )
        })
}

fn material_ancestry(
    current: Node<'_>,
    input: &Input<'_>,
    source: &str,
    deadline: Instant,
) -> bool {
    value_ancestry(current, input, source, deadline, None)
}

fn value_ancestry(
    mut current: Node<'_>,
    input: &Input<'_>,
    source: &str,
    deadline: Instant,
    mut path: Option<&mut Vec<String>>,
) -> bool {
    let mut remaining = MAX_VISITED_NODES;
    let mut needs_validation = false;
    for _ in 0..MAX_ANCESTRY_NODES {
        if !visit(&mut remaining, deadline) {
            return false;
        }
        let Some(parent) = current.parent() else {
            return false;
        };
        match parent.kind() {
            "block_mapping" | "flow_mapping" => {
                // Сам путь по-прежнему должен состоять из однозначных
                // простых явно заданных пар. Исключения только у соседей.
                let Some((_, name)) = simple_pair_key(current, input, true) else {
                    return false;
                };
                if let Some(path) = path.as_mut() {
                    if path.len() == MAX_MAPPING_DEPTH {
                        return false;
                    }
                    path.push(name.to_owned());
                }
                let mut keys = HashSet::new();
                for child in parent.named_children(&mut parent.walk()) {
                    if !visit(&mut remaining, deadline) {
                        return false;
                    }
                    if child.kind() == "comment" {
                        continue;
                    }
                    if let Some((_, name)) = simple_pair_key(child, input, true) {
                        if !keys.insert(name) {
                            return false;
                        }
                    } else if let Some((key, "<<")) = scalar_pair_key(child, input, true) {
                        // Явная пара перекрывает merge. Кавычечный «<<»
                        // обычный ключ, plain merge допускает только карты/alias.
                        if !keys.insert("<<")
                            || (key
                                .named_child(0)
                                .is_some_and(|n| n.kind() == "plain_scalar")
                                && !merge_value(child, source, &mut remaining, deadline))
                        {
                            return false;
                        }
                    } else if collection_key(child) {
                        needs_validation = true;
                    } else {
                        return false;
                    }
                }
            }
            "block_node" | "flow_node" | "block_sequence_item" | "document" => {
                if !only_structure(parent, current, &mut remaining, deadline) {
                    return false;
                }
            }
            "block_mapping_pair" | "flow_pair" => {
                if parent.child_by_field_name("value") != Some(current) {
                    return false;
                }
            }
            "block_sequence" | "flow_sequence" => {
                // SDK v1 проходит только mapping, а не элементы списка.
                if path.is_some() {
                    return false;
                }
            }
            "stream" => {
                return current.kind() == "document"
                    && only_structure(parent, current, &mut remaining, deadline)
                    // Семантические дубликаты соседних коллекций
                    // проверяем отдельно; нужные merge alias уже доказаны.
                    && (!needs_validation || super::validate::validate(source, deadline).is_none());
            }
            _ => return false,
        }
        current = parent;
    }
    false
}

struct Line {
    content: usize,
    end: usize,
    physical_end: usize,
}

impl Line {
    fn at(source: &str, caret: usize) -> Option<Self> {
        let mut start = source.get(..caret)?.rfind('\n').map_or(0, |lf| lf + 1);
        let mut end = source
            .get(caret..)?
            .find('\n')
            .map_or(source.len(), |lf| caret + lf);
        if end > start && source.as_bytes()[end - 1] == b'\r' {
            end -= 1;
        }
        if start == 0 && source.starts_with('\u{feff}') {
            start = '\u{feff}'.len_utf8();
        }
        if !(start..=end).contains(&caret) {
            return None;
        }
        let line = source.get(start..end)?;
        // Смешанные переводы строк и табуляция в отступе не входят в
        // согласованный простой контекст. Не нормализуем исходник.
        if line.contains('\r') {
            return None;
        }
        let physical_end = end;
        let content = start + line.len() - line.trim_start_matches(' ').len();
        let end = (start + line.trim_end_matches(' ').len()).max(content);
        if line.trim_start_matches(' ').starts_with('\t') {
            return None;
        }
        Some(Self {
            content,
            end,
            physical_end,
        })
    }
}

fn plain_key<'tree, 'source>(
    pair: Node<'tree>,
    input: &Input<'source>,
) -> Option<(Node<'tree>, &'source str)> {
    if pair.kind() != "block_mapping_pair" {
        return None;
    }
    simple_pair_key(pair, input, false).or_else(|| {
        // Дополнительная безопасная форма только для полного
        // namespaced ID; произвольные quoted/escape ключи не угадываем.
        simple_pair_key(pair, input, true)
            .filter(|(_, text)| msstudio_extensions::canonical_resource_id(text))
    })
}

fn pair_at<'tree>(
    root: Node<'tree>,
    input: &Input<'_>,
    key_start: usize,
) -> Option<(Node<'tree>, Range<usize>)> {
    let width = input.first_char_width(key_start)?;
    let mut node = root.descendant_for_byte_range(key_start, key_start + width)?;
    for _ in 0..MAX_ANCESTRY_NODES {
        if node.kind() == "block_mapping_pair" {
            let (key, _) = plain_key(node, input)?;
            let range = key.byte_range();
            return (range.start == key_start).then_some((node, range));
        }
        node = node.parent()?;
    }
    None
}

fn original_allows_probe(root: Node<'_>, range: &Range<usize>, caret: usize) -> bool {
    let mut node = if range.is_empty() {
        root.descendant_for_byte_range(caret, caret)
    } else {
        root.descendant_for_byte_range(range.start, range.end)
    };
    for _ in 0..MAX_ANCESTRY_NODES {
        let Some(current) = node else {
            return true;
        };
        match current.kind() {
            "comment"
            | "double_quote_scalar"
            | "single_quote_scalar"
            | "block_scalar"
            | "flow_mapping"
            | "flow_sequence"
            | "flow_pair"
            | "block_sequence"
            | "block_sequence_item"
            | "anchor"
            | "alias"
            | "tag" => return false,
            "plain_scalar" => {
                // YAML ещё может считать первое недописанное слово
                // после parent: самостоятельным скаляром. Это
                // однострочная проба ключа; уже существующее продолжение
                // значения не превращаем в новый mapping.
                if current.start_byte() < range.start
                    || !root.has_error() && current.end_byte() > range.end
                {
                    return false;
                }
            }
            _ => {}
        }
        node = current.parent();
    }
    false
}

fn mapping_path(
    root: Node<'_>,
    pair: Node<'_>,
    input: &Input<'_>,
    probe_pair: Option<Node<'_>>,
    deadline: Instant,
) -> Option<Vec<String>> {
    if root.kind() != "stream" || root.has_error() {
        return None;
    }
    let mut remaining = MAX_VISITED_NODES;
    let mut document = None;
    for child in root.named_children(&mut root.walk()) {
        if !visit(&mut remaining, deadline) {
            return None;
        }
        match child.kind() {
            "comment" => {}
            "document" if document.is_none() => document = Some(child),
            _ => return None,
        }
    }
    let document = document?;
    let mut mapping = pair.parent().filter(|n| n.kind() == "block_mapping")?;
    let mut path = Vec::new();
    let mut skip = probe_pair;
    loop {
        if Instant::now() >= deadline
            || !unambiguous_mapping(mapping, input, skip, &mut remaining, deadline)
        {
            return None;
        }
        skip = None;
        let wrapper = mapping.parent().filter(|n| n.kind() == "block_node")?;
        if !only_structure(wrapper, mapping, &mut remaining, deadline) {
            // Alias/tag/anchor или другая неоднозначная обёртка.
            return None;
        }
        let parent = wrapper.parent()?;
        match parent.kind() {
            "document" => {
                // Только простая блочная карта корневого документа.
                if parent != document || !only_structure(parent, wrapper, &mut remaining, deadline)
                {
                    return None;
                }
                path.reverse();
                return Some(path);
            }
            "block_mapping_pair" => {
                if parent.child_by_field_name("value") != Some(wrapper)
                    || path.len() == MAX_MAPPING_DEPTH
                {
                    return None;
                }
                let (_, key) = plain_key(parent, input)?;
                path.push(key.to_owned());
                mapping = parent.parent().filter(|n| n.kind() == "block_mapping")?;
            }
            // Последовательность, flow mapping и сложные ключи v1
            // намеренно не поддерживаются.
            _ => return None,
        }
    }
}

fn unambiguous_mapping(
    mapping: Node<'_>,
    input: &Input<'_>,
    probe_pair: Option<Node<'_>>,
    remaining: &mut usize,
    deadline: Instant,
) -> bool {
    let mut keys = HashSet::new();
    for pair in mapping.named_children(&mut mapping.walk()) {
        if !visit(remaining, deadline) {
            return false;
        }
        if pair.kind() == "comment" || probe_pair == Some(pair) {
            continue;
        }
        let Some((_, key)) = plain_key(pair, input) else {
            return false;
        };
        // Не переносим правило в другую карту из-за дублирующихся
        // одноимённых ключей или неизвестного преобразования сложных ключей.
        if !keys.insert(key) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(input: &str) -> (String, usize) {
        let (before, after) = input.split_once("<caret>").expect("fixture caret");
        (format!("{before}{after}"), before.len())
    }

    #[test]
    fn explicit_scalar_completion_proves_path_and_whole_token() {
        for (input, token, prefix, path) in [
            ("enabled: <caret> # keep", "", "", vec!["enabled"]),
            (
                "items:\n  sword:\n    count: -1<caret>2 # keep",
                "-12",
                "-1",
                vec!["items", "sword", "count"],
            ),
            (
                "items: {sword: {ratio: 1.2<caret>5, other: 2}}",
                "1.25",
                "1.2",
                vec!["items", "sword", "ratio"],
            ),
            ("name: 'O''B<caret>rien'", "'O''Brien'", "O'B", vec!["name"]),
            (
                "name: \"пример<caret> 🙂\"",
                "\"пример 🙂\"",
                "пример",
                vec!["name"],
            ),
            ("'Ratio': 1<caret>.2", "1.2", "1", vec!["Ratio"]),
        ] {
            let (source, caret) = marked(input);
            let result =
                value_completion_context(&source, caret).unwrap_or_else(|| panic!("{input}"));
            assert_eq!(result.path, path, "{input}");
            assert_eq!(&source[result.range], token, "{input}");
            assert_eq!(result.prefix, prefix, "{input}");
        }
        for input in [
            "items:\n  - count: 1<caret>",
            "items: [ {count: 1<caret>} ]",
            "count: 1 # co<caret>mment",
            "count: |\n  1<caret>",
            "count: &number 1<caret>",
            "count: 1\ncount: 2<caret>",
            "coun<caret>t: 1",
            "count: [1<caret>]",
            "count: 1\n---\ncount: 2<caret>",
        ] {
            let (source, caret) = marked(input);
            assert!(
                value_completion_context(&source, caret).is_none(),
                "{input}"
            );
        }
    }

    #[test]
    fn scalar_prefix_updates_are_utf8_safe_and_not_structural() {
        assert_eq!(value_completion_prefix("-1.25", 4).as_deref(), Some("-1.2"));
        assert_eq!(
            value_completion_prefix("'привет 🙂'", 7).as_deref(),
            Some("при")
        );
        assert_eq!(
            value_completion_prefix("'O''Brien'", 5).as_deref(),
            Some("O'B")
        );
        assert!(value_completion_prefix("'O''Brien'", 3).is_none());
        assert!(value_completion_prefix("a: b", 4).is_none());
        assert!(value_completion_prefix("a #comment", 3).is_none());
        assert!(value_completion_prefix("\"a\\q\"", 4).is_none());
    }

    #[test]
    fn material_value_context_preserves_scalar_and_separator() {
        for (input, token, prefix) in [
            ("material: DIA<caret>MOND # keep", "DIAMOND", "DIA"),
            ("MATERIAL: diA<caret>xyz # keep", "diAxyz", "diA"),
            ("Material: DIa<caret>", "DIa", "DIa"),
            ("mAtErIaL: <caret>", "", ""),
            ("material: DIRT\nMATERIAL: DI<caret>", "DI", "DI"),
            ("'mAterial': 'di<caret>amond'", "diamond", "di"),
            ("\"MATERIAL\": \"<caret>\"", "", ""),
            ("items: {MaTeRiAl: DI<caret>A, count: 1}", "DIA", "DI"),
            ("предметы: [ {MATERIAL: <caret>, count: 1} ]", "", ""),
            ("items:\n  - mAtErIaL: D<caret>IA", "DIA", "D"),
            ("groups:\n  red:\n    material: <caret>\n", "", ""),
            ("groups:\r\n  material: <caret> # keep\r\n", "", ""),
            ("groups:\n  material: 'di<caret>amond'", "diamond", "di"),
            ("\"material\": \"<caret>\"", "", ""),
            ("items:\n  - material: D<caret>IA", "DIA", "D"),
            ("items: {material: DI<caret>A, count: 1}", "DIA", "DI"),
            ("items: [{material: <caret>, count: 1}]", "", ""),
            ("\u{feff}material: A<caret>", "A", "A"),
        ] {
            let (source, caret) = marked(input);
            let context = material_value_context(&source, caret)
                .unwrap_or_else(|| panic!("expected material in {input:?}"));
            assert_eq!(&source[context.range], token, "{input}");
            assert_eq!(context.prefix, prefix, "{input}");
        }
    }

    #[test]
    fn material_value_with_explicit_ancestry_among_merge_and_collection_keys() {
        for (input, token, prefix) in [
            // Синтетическая форма реальной конфигурации с CRLF и merge
            // соседней группы, а не воспроизведение чужого конфига.
            (
                "defaults: &item\r\n  amount: 1\r\nitems:\r\n  item-diamond:\r\n    args:\r\n      MATERIAL: di<caret>amond\r\n    <<: *item\r\n",
                "diamond",
                "di",
            ),
            (
                "defaults: &item\n  amount: 1\nitems:\n  item:\n    args:\n      material: DI<caret>A\n    <<: *item\n",
                "DIA",
                "DI",
            ),
            (
                "defaults: &base {material: STONE}\nitem:\n  <<: *base\n  material: d<caret>",
                "d",
                "d",
            ),
            (
                "a: &a {one: 1}\nb: &b {two: 2}\nitem: {<<: [*a, *b], Material: di<caret>}\n",
                "di",
                "di",
            ),
            (
                "item:\n  <<: {amount: 1}\n  material: di<caret>\n",
                "di",
                "di",
            ),
            (
                "item:\n  ? [a, b]\n  : arbitrary\n  material: di<caret>\n",
                "di",
                "di",
            ),
            (
                "item: {[a,b]: arbitrary, Material: di<caret>}\n",
                "di",
                "di",
            ),
            (
                "item:\n  '<<': ordinary\n  material: di<caret>\n",
                "di",
                "di",
            ),
        ] {
            let (source, caret) = marked(input);
            let context = material_value_context(&source, caret)
                .unwrap_or_else(|| panic!("expected explicit material in {input:?}"));
            assert_eq!(&source[context.range], token, "{input}");
            assert_eq!(context.prefix, prefix, "{input}");
        }
    }

    #[test]
    fn merge_alias_proof_is_local_and_uses_the_nearest_mapping_anchor() {
        for input in [
            "defaults: &base {material: STONE}\nitem:\n  <<: *base\n  MATERIAL: di<caret>\nother: *unknown\n",
            "base: &base {one: 1}\ntext: '&base'\n# &base\nitem: {<<: *base, Material: di<caret>}\n",
            "old: &base scalar\nnew: &base {one: 1}\nitem: {<<: *base, material: di<caret>}\nother: *unknown\n",
        ] {
            let (source, caret) = marked(input);
            let context = material_value_context(&source, caret)
                .unwrap_or_else(|| panic!("expected local proof: {input}"));
            assert_eq!(context.prefix, "di");
        }
        for input in [
            "base: &base scalar\nitem: {<<: *base, material: di<caret>}\n",
            "old: &base {one: 1}\nnew: &base scalar\nitem: {<<: *base, material: di<caret>}\n",
            "item: {<<: *base, material: di<caret>}\nbase: &base {one: 1}\n",
            "base: &base [1,2]\nitem: {<<: *base, material: di<caret>}\n",
            "item: {<<: *unknown, material: di<caret>}\n",
        ] {
            let (source, caret) = marked(input);
            assert!(material_value_context(&source, caret).is_none(), "{input}");
        }
    }

    #[test]
    fn exceptional_neighbors_do_not_weaken_material_identity() {
        for input in [
            "item:\n  <<: *unknown\n  material: di<caret>\n",
            "base: &base {amount: 1}\nitem:\n  <<: *base\n  <<: *base\n  material: di<caret>\n",
            "item:\n  <<: scalar\n  material: di<caret>\n",
            "item:\n  <<: {amount: 1}\n  material: di<caret>\n  'material': STONE\n",
            "item:\n  ? [a, b]\n  : one\n  ? [a,b]\n  : two\n  material: di<caret>\n",
            "base: &key material\nitem:\n  ? *key\n  : STONE\n  material: di<caret>\n",
            "item:\n  ? !!str material\n  : STONE\n  material: di<caret>\n",
            "? [a, b]\n:\n  material: di<caret>\n",
            "item: &base\n  material: di<caret>\n",
        ] {
            let (source, caret) = marked(input);
            assert!(material_value_context(&source, caret).is_none(), "{input}");
        }
    }

    #[test]
    fn material_context_refuses_unrelated_or_ambiguous_values() {
        for input in [
            "material<caret>: STONE",
            "materials: S<caret>",
            "item-material: S<caret>",
            "material_name: S<caret>",
            "MATERIALS: S<caret>",
            "premAtErIaL: S<caret>",
            "item-Material: S<caret>",
            "materıal: S<caret>",
            "# MATERIAL: S<caret>",
            "text: 'MATERIAL: ST<caret>ONE'",
            "MATERIAL: S<caret>\n'MATERIAL': DIRT",
            "# material: S<caret>",
            "text: 'material: ST<caret>ONE'",
            "text: |\n  material: ST<caret>ONE",
            "material:<caret>",
            "material: <caret># no separating space",
            "material: STONE # S<caret>",
            "material: [S<caret>]",
            "material: &id S<caret>",
            "material: *i<caret>d",
            "material: !!str S<caret>",
            "material: ST<caret>ONE BLOCK",
            "material: S<caret>\n'material': DIRT",
            "group: &shared\n  material: S<caret>",
            "group:\n  material: S<caret>\ngroup: {}",
            "material: S<caret>\n---\nmaterial: DIRT",
            "material: \"ST<caret>\\nONE\"",
        ] {
            let (source, caret) = marked(input);
            assert!(material_value_context(&source, caret).is_none(), "{input}");
        }
    }

    fn accepts(input: &str, path: &[&str], token: &str, prefix: &str, colon: bool) {
        let (source, caret) = marked(input);
        let context = key_completion_context(&source, caret).unwrap_or_else(|| {
            panic!("expected completion for {input:?}");
        });
        assert_eq!(context.mapping_path, path, "{input:?}");
        assert_eq!(source.get(context.range.clone()), Some(token), "{input:?}");
        assert_eq!(
            source.get(context.range.start..caret),
            Some(prefix),
            "{input:?}"
        );
        assert_eq!(context.prefix, prefix, "{input:?}");
        assert_eq!(context.needs_colon, colon, "{input:?}");
        assert!(context.range.start <= caret && caret <= context.range.end);
    }

    #[test]
    fn direct_partial_and_blank_mapping_keys() {
        for (input, path, token, prefix, colon) in [
            ("<caret>", &[][..], "", "", true),
            ("ex<caret>ample", &[][..], "example", "ex", true),
            ("groups:\n  <caret>", &["groups"], "", "", true),
            ("groups:\n  ex<caret>", &["groups"], "ex", "ex", true),
            (
                "groups:\n  ex<caret>ample",
                &["groups"],
                "example",
                "ex",
                true,
            ),
            (
                "groups:\n  ex<caret>ample: 42",
                &["groups"],
                "example",
                "ex",
                false,
            ),
            (
                "groups:\n  example<caret> : 42",
                &["groups"],
                "example",
                "example",
                false,
            ),
            (
                "groups:\n  <caret>example: 42",
                &["groups"],
                "example",
                "",
                false,
            ),
            (
                "groups:\n  existing: 1\n  ex<caret>ample",
                &["groups"],
                "example",
                "ex",
                true,
            ),
            (
                "groups:\n  ex<caret>ample\n  other: 1",
                &["groups"],
                "example",
                "ex",
                true,
            ),
            (
                "groups:\n  existing: 1\n  <caret>    \n  other: 2",
                &["groups"],
                "",
                "",
                true,
            ),
            (
                "groups:\n  existing: 1\n  ex<caret>ample   \n  other: 2",
                &["groups"],
                "example",
                "ex",
                true,
            ),
        ] {
            accepts(input, path, token, prefix, colon);
        }
    }

    #[test]
    fn nested_path_siblings_and_dedent_follow_the_actual_cst() {
        accepts(
            "groups:\n  alpha:\n    nested:\n      va<caret>lue\n  sibling: 1",
            &["groups", "alpha", "nested"],
            "value",
            "va",
            true,
        );
        accepts(
            "groups:\n  alpha:\n    x: 1\n  <caret>\nother: 2",
            &["groups"],
            "",
            "",
            true,
        );
        accepts(
            "groups:\n  alpha:\n    x: 1\n<caret>\nother: 2",
            &[],
            "",
            "",
            true,
        );
        accepts(
            "root:\n  alpha:\n    a: 1\n  beta:\n    val<caret>ue: 2",
            &["root", "beta"],
            "value",
            "val",
            false,
        );
        accepts(
            "root.group:\n  value<caret>: 3",
            &["root.group"],
            "value",
            "value",
            false,
        );
    }

    #[test]
    fn utf8_crlf_and_bom_byte_ranges() {
        accepts(
            "\u{feff}группы:\r\n  прим<caret>ер: 1\r\n",
            &["группы"],
            "пример",
            "прим",
            false,
        );
        accepts(
            "группы:\r\n  прим<caret>ер\r\n  второй: 2\r\n",
            &["группы"],
            "пример",
            "прим",
            true,
        );
        assert!(key_completion_context("группы:", 1).is_none());
        assert!(key_completion_context("a:\r\n", 3).is_none());
        assert!(key_completion_context("x", 2).is_none());
    }

    #[test]
    fn unsupported_or_ambiguous_contexts_are_never_completed() {
        for input in [
            "root: ex<caret>",
            "root: \"te<caret>xt\"",
            "root:\n  \"te<caret>xt\"",
            "root:\n  description: |\n    pl<caret>ain",
            "root:\n  description: >\n    sample\n    <caret>\n    text",
            "root:\n  description: word\n    con<caret>tinued",
            "root:\n  description:\n    first\n    sec<caret>ond",
            "root:\n  first<caret>\n  second",
            "# comment <caret>",
            "root: value # <caret>",
            "root:\n  - item\n  <caret>",
            "root:\n  - id:\n      value: 1\n      <caret>",
            "root:\n  - example<caret>: 1",
            "root:\n  {a<caret>: 1}",
            "root:\n  x: [1,\n    <caret>]",
            "\"quoted\":\n  ex<caret>",
            "\"quoted<caret>\": 1",
            "root: &anchor\n  ex<caret>",
            "root: !tag\n  ex<caret>",
            "root:\n  <<: *base\n  ex<caret>",
            "root:\n  a: 1\n  a: 2\n  ex<caret>",
            "root:\n  a: 1\nroot:\n  ex<caret>",
            "root:\n  42<caret>: 1",
            "root:\n  true<caret>: 1",
            "root:\n  ? ex<caret>\n  : 1",
            "groups:\n\tex<caret>",
            "groups:\n  \"broken\n  ex<caret>",
            "---\nroot: 1\n---\nother<caret>: 1",
        ] {
            let (source, caret) = marked(input);
            assert_eq!(key_completion_context(&source, caret), None, "{input:?}");
        }
    }

    #[test]
    fn source_key_and_mapping_depth_limits_fail_closed() {
        let source = "x".repeat(MAX_SOURCE_BYTES + 1);
        assert!(key_completion_context(&source, 1).is_none());
        let source = "x".repeat(MAX_KEY_BYTES + 1);
        assert!(key_completion_context(&source, source.len()).is_none());
        let mut source = String::new();
        for depth in 0..MAX_MAPPING_DEPTH + 1 {
            source.push_str(&format!("{}key{depth}:\n", "  ".repeat(depth)));
        }
        source.push_str(&"  ".repeat(MAX_MAPPING_DEPTH + 1));
        assert!(key_completion_context(&source, source.len()).is_none());
    }
}
