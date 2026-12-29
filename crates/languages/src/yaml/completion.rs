//! Контекст явного дополнения YAML. Не меняет документ, не проверяет
//! схему и не запускает расширения. Синтаксические роли подтверждает CST.

use std::{borrow::Cow, collections::HashSet, ops::Range, time::Instant};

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
pub struct YamlKeyCompletionContext<'a> {
    pub mapping_path: Vec<String>,
    pub range: Range<usize>,
    pub prefix: String,
    pub needs_colon: bool,
    pub quoted: bool,
    /// Явные соседние ключи только непосредственной карты; текущий
    /// редактируемый ключ и синтетическая проба сюда не входят.
    pub present_keys: HashSet<Cow<'a, str>>,
    /// Каталоги сохраняют прежнюю узкую область обычных идентификаторов.
    pub catalog_eligible: bool,
}

/// Только по явному запросу дополнения. Если после локального завершения
/// незаконченного токена грамматика не подтверждает прямой ключ блочного
/// mapping, не угадываем контекст по отступам.
pub fn key_completion_context(source: &str, caret: usize) -> Option<YamlKeyCompletionContext<'_>> {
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
        let raw = source.get(range.clone())?;
        let key_start = range.start;
        // В уже доказанном строковом ключе сохраняем существующие
        // кавычки; namespaced ID внутри них не требует экранирования.
        let quoted = raw.starts_with(['\'', '"']);
        if quoted {
            range.start += 1;
            range.end = range.end.checked_sub(1)?;
        }
        if range.start <= caret && caret <= range.end {
            let scope = mapping_scope(root, pair, &original, false, deadline)?;
            return Some(YamlKeyCompletionContext {
                mapping_path: scope.path,
                prefix: if quoted {
                    scalar_prefix(raw, caret - key_start, false, false)?
                } else {
                    source.get(range.start..caret)?.to_owned()
                },
                range,
                needs_colon: false,
                quoted,
                present_keys: scope.siblings,
                catalog_eligible: scope.catalog_eligible,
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
    let scope = mapping_scope(root, pair, &probe, range.is_empty(), deadline)?;
    Some(YamlKeyCompletionContext {
        mapping_path: scope.path,
        prefix: source.get(range.start..caret)?.to_owned(),
        range,
        needs_colon: true,
        quoted: false,
        present_keys: scope.siblings,
        catalog_eligible: scope.catalog_eligible,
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

/// Уточняем только токен ключа; двоеточие, перенос строки и другие
/// структурные правки требуют нового доказательства через CST.
pub fn schema_key_completion_prefix(raw: &str, caret: usize) -> Option<String> {
    if raw.starts_with(['\'', '"']) {
        scalar_prefix(raw, caret, true, false)
    } else if raw.is_empty() || plain_fragment(raw) {
        Some(raw.get(..caret)?.to_owned())
    } else {
        None
    }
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

/// Обычные идентификаторы проходят прежнее доказательство. Дополнительно
/// схема может описывать буквальные строковые ключи: читаем только
/// однострочный скаляр CST и декодируем его тем же ограниченным кодом,
/// что для значений. Теги, alias, числа и составные ключи не угадываем.
fn mapping_key<'tree, 'source>(
    pair: Node<'tree>,
    input: &Input<'source>,
) -> Option<(Node<'tree>, Cow<'source, str>, bool)> {
    if let Some((key, name)) = plain_key(pair, input) {
        return Some((key, Cow::Borrowed(name), true));
    }
    let (key, text) = scalar_pair_key(pair, input, true)?;
    let raw = input.token(key.byte_range())?;
    if raw == "<<" {
        // Merge способен добавить неявных соседей. Не разворачиваем его
        // и не предлагаем потенциальный дубликат.
        return None;
    }
    let name = if raw.starts_with(['\'', '"']) {
        Cow::Owned(scalar_prefix(raw, raw.len().checked_sub(1)?, false, false)?)
    } else {
        Cow::Borrowed(text)
    };
    (name.len() <= MAX_KEY_BYTES && !name.chars().any(char::is_control))
        .then_some((key, name, false))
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
            let (key, _, _) = mapping_key(node, input)?;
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

struct MappingScope<'a> {
    path: Vec<String>,
    siblings: HashSet<Cow<'a, str>>,
    catalog_eligible: bool,
}

fn mapping_scope<'a>(
    root: Node<'_>,
    pair: Node<'_>,
    input: &Input<'a>,
    synthetic_pair: bool,
    deadline: Instant,
) -> Option<MappingScope<'a>> {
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
    let mut scope = MappingScope {
        path: Vec::new(),
        siblings: HashSet::new(),
        catalog_eligible: true,
    };
    let mut first = true;
    loop {
        if Instant::now() >= deadline {
            return None;
        }
        let mut keys = unambiguous_mapping(
            mapping,
            input,
            (first && synthetic_pair).then_some(pair),
            &mut scope.catalog_eligible,
            &mut remaining,
            deadline,
        )?;
        if first {
            if !synthetic_pair {
                let (_, name, _) = mapping_key(pair, input)?;
                keys.remove(name.as_ref());
            }
            scope.siblings = keys;
            first = false;
        }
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
                scope.path.reverse();
                return Some(scope);
            }
            "block_mapping_pair" => {
                if parent.child_by_field_name("value") != Some(wrapper)
                    || scope.path.len() == MAX_MAPPING_DEPTH
                {
                    return None;
                }
                let (_, key, _) = mapping_key(parent, input)?;
                scope.path.push(key.into_owned());
                mapping = parent.parent().filter(|n| n.kind() == "block_mapping")?;
            }
            // Последовательность, flow mapping и сложные ключи v1
            // намеренно не поддерживаются.
            _ => return None,
        }
    }
}

fn unambiguous_mapping<'a>(
    mapping: Node<'_>,
    input: &Input<'a>,
    probe_pair: Option<Node<'_>>,
    catalog_eligible: &mut bool,
    remaining: &mut usize,
    deadline: Instant,
) -> Option<HashSet<Cow<'a, str>>> {
    let mut keys = HashSet::new();
    for pair in mapping.named_children(&mut mapping.walk()) {
        if !visit(remaining, deadline) {
            return None;
        }
        if pair.kind() == "comment" || probe_pair == Some(pair) {
            continue;
        }
        let (_, key, catalog_key) = mapping_key(pair, input)?;
        *catalog_eligible &= catalog_key;
        // Не переносим правило в другую карту из-за дублирующихся
        // одноимённых ключей или неизвестного преобразования сложных ключей.
        if !keys.insert(key) {
            return None;
        }
    }
    Some(keys)
}

#[cfg(test)]
mod tests;
