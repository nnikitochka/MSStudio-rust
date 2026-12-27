//! Контекст явного дополнения YAML. Не меняет документ, не проверяет
//! схему и не запускает расширения. Синтаксические роли подтверждает CST.

use std::{
    collections::HashSet,
    ops::{ControlFlow, Range},
    time::Instant,
};

use tree_sitter::{Node, ParseOptions, Parser, Tree};

use crate::syntax::{MAX_SOURCE_BYTES, PHASE_BUDGET};

const MAX_KEY_BYTES: usize = 256;
const MAX_MAPPING_DEPTH: usize = 16;
const MAX_VISITED_NODES: usize = 4096;
const MAX_ANCESTRY_NODES: usize = 128;
const PROBE_ENTRY: &str = "msstudio_completion_probe:";
const PROBE_KEY_LEN: usize = PROBE_ENTRY.len() - 1;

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
        let (pair, range) = key;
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
            || !plain_fragment(source.get(fragment.clone())?)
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
    // Дешёвый предварительный отбор; принадлежность ключа подтверждает CST.
    if !leading.contains("material") {
        return None;
    }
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
    for (offset, _) in leading.rmatch_indices("material").take(MAX_VISITED_NODES) {
        if Instant::now() >= deadline {
            return None;
        }
        let start = line.content + offset;
        let mut node = root.descendant_for_byte_range(start, start + "material".len())?;
        for _ in 0..MAX_ANCESTRY_NODES {
            if matches!(node.kind(), "block_mapping_pair" | "flow_pair") {
                if let Some((key, "material")) = simple_pair_key(node, &input, true)
                    && key.byte_range().contains(&start)
                    && let Some(range) = material_range(node, key, source, caret, line.physical_end)
                    && material_ancestry(node, &input, deadline)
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
    let mut range = scalar.byte_range();
    match scalar.kind() {
        "plain_scalar" => {}
        "double_quote_scalar" | "single_quote_scalar" => {
            range.start += 1;
            range.end = range.end.checked_sub(1)?;
        }
        _ => return None,
    }
    let text = source.get(range.clone())?;
    (range.start <= caret
        && caret <= range.end
        && text.len() <= MAX_KEY_BYTES
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then_some(range)
}

/// Простой скалярный ключ пары. Кавычки допустимы только без escapes
/// и иных преобразований, чтобы обнаруживать одинаковые ключи точно.
fn simple_pair_key<'tree, 'source>(
    pair: Node<'tree>,
    input: &Input<'source>,
    allow_quotes: bool,
) -> Option<(Node<'tree>, &'source str)> {
    if !matches!(pair.kind(), "block_mapping_pair" | "flow_pair") {
        return None;
    }
    let key = pair.child_by_field_name("key")?;
    if key.kind() != "flow_node"
        || key.start_byte() != pair.start_byte()
        || key.named_child_count() != 1
        || key.start_position().row != key.end_position().row
    {
        return None;
    }
    let scalar = key.named_child(0)?;
    let colon = key.next_sibling()?;
    if scalar.byte_range() != key.byte_range()
        || colon.kind() != ":"
        || colon.start_position().row != key.end_position().row
    {
        return None;
    }
    let raw = input.token(key.byte_range())?;
    let text = match scalar.kind() {
        "plain_scalar"
            if scalar.named_child_count() == 1
                && scalar.named_child(0)?.kind() == "string_scalar" =>
        {
            raw
        }
        "double_quote_scalar" if allow_quotes => raw.strip_prefix('"')?.strip_suffix('"')?,
        "single_quote_scalar" if allow_quotes => raw.strip_prefix('\'')?.strip_suffix('\'')?,
        _ => return None,
    };
    plain_fragment(text).then_some((key, text))
}

fn material_ancestry(mut current: Node<'_>, input: &Input<'_>, deadline: Instant) -> bool {
    let mut remaining = MAX_VISITED_NODES;
    for _ in 0..MAX_ANCESTRY_NODES {
        if !visit(&mut remaining, deadline) {
            return false;
        }
        let Some(parent) = current.parent() else {
            return false;
        };
        match parent.kind() {
            "block_mapping" | "flow_mapping" => {
                let mut keys = HashSet::new();
                for child in parent.named_children(&mut parent.walk()) {
                    if !visit(&mut remaining, deadline) {
                        return false;
                    }
                    if child.kind() == "comment" {
                        continue;
                    }
                    let Some((_, name)) = simple_pair_key(child, input, true) else {
                        return false;
                    };
                    if !keys.insert(name) {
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
            "block_sequence" | "flow_sequence" => {}
            "stream" => {
                return current.kind() == "document"
                    && only_structure(parent, current, &mut remaining, deadline);
            }
            _ => return false,
        }
        current = parent;
    }
    false
}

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
    Some(
        paths
            .iter()
            .map(|path| {
                let (last, parents) = path.split_last()?;
                let mut mapping = initial;
                for key in parents {
                    let pair = scalar_pair(mapping, key, &input, &mut remaining, deadline)?;
                    let value = pair.child_by_field_name("value")?;
                    if value.kind() != "block_node" {
                        return None;
                    }
                    mapping = value.named_child(0)?;
                    if mapping.kind() != "block_mapping" {
                        return None;
                    }
                    if !only_structure(value, mapping, &mut remaining, deadline) {
                        return None;
                    }
                }
                let pair = scalar_pair(mapping, last, &input, &mut remaining, deadline)?;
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
            })
            .collect(),
    )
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

fn scalar_pair<'tree>(
    mapping: Node<'tree>,
    expected: &str,
    input: &Input<'_>,
    remaining: &mut usize,
    deadline: Instant,
) -> Option<Node<'tree>> {
    let mut names = HashSet::new();
    let mut pair = None;
    for child in mapping.named_children(&mut mapping.walk()) {
        if !visit(remaining, deadline) {
            return None;
        }
        if child.kind() == "comment" {
            continue;
        }
        let (_, key) = simple_pair_key(child, input, true)?;
        if !names.insert(key) {
            return None;
        }
        if key == expected {
            pair = Some(child);
        }
    }
    pair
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

/// Представление входа Tree-sitter над двумя фрагментами исходной строки и
/// небольшой вставкой. Полный текст не копируется и не переписывается.
struct Input<'a> {
    source: &'a str,
    at: usize,
    inserted: &'static str,
}

impl<'a> Input<'a> {
    fn original(source: &'a str) -> Self {
        Self {
            source,
            at: source.len(),
            inserted: "",
        }
    }

    fn with_insertion(source: &'a str, at: usize, inserted: &'static str) -> Option<Self> {
        if !source.is_char_boundary(at) || source.len() + inserted.len() > MAX_SOURCE_BYTES {
            return None;
        }
        Some(Self {
            source,
            at,
            inserted,
        })
    }

    fn bytes_at(&self, offset: usize) -> &[u8] {
        let bytes = self.source.as_bytes();
        if offset < self.at {
            &bytes[offset..self.at]
        } else if offset < self.at + self.inserted.len() {
            &self.inserted.as_bytes()[offset - self.at..]
        } else {
            bytes
                .get(offset - self.inserted.len()..)
                .unwrap_or_default()
        }
    }

    /// Позволено читать лишь настоящие токены либо саму малую вставку,
    /// но не произвольное склеенное значение из разных сегментов.
    fn token(&self, range: Range<usize>) -> Option<&'a str> {
        let end = self.at + self.inserted.len();
        if range.end <= self.at {
            self.source.get(range)
        } else if range.start >= end {
            self.source
                .get(range.start - self.inserted.len()..range.end - self.inserted.len())
        } else if range.start >= self.at && range.end <= end {
            self.inserted
                .get(range.start - self.at..range.end - self.at)
        } else {
            None
        }
    }

    fn first_char_width(&self, at: usize) -> Option<usize> {
        let end = self.at + self.inserted.len();
        let text = if at < self.at {
            self.source.get(at..self.at)?
        } else if at < end {
            self.inserted.get(at - self.at..)?
        } else {
            self.source.get(at - self.inserted.len()..)?
        };
        text.chars().next().map(char::len_utf8)
    }
}

fn parse(parser: &mut Parser, input: &Input<'_>, deadline: Instant) -> Option<Tree> {
    if Instant::now() >= deadline {
        return None;
    }
    let mut progress = |_: &tree_sitter::ParseState| {
        if Instant::now() < deadline {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    };
    let options = ParseOptions::new().progress_callback(&mut progress);
    let tree =
        parser.parse_with_options(&mut |offset, _| input.bytes_at(offset), None, Some(options))?;
    (Instant::now() < deadline).then_some(tree)
}

/// Обычный некавыченный идентификатор. Текст сложных ключей, кавычек,
/// тегов, alias и явных пар не подставляется как plain key.
fn plain_fragment(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_KEY_BYTES
        && text.chars().all(|c| {
            c.is_alphanumeric()
                || matches!(c, '_' | '-' | '.')
                || !c.is_ascii() && !c.is_whitespace() && !c.is_control()
        })
}

fn plain_key<'tree, 'source>(
    pair: Node<'tree>,
    input: &Input<'source>,
) -> Option<(Node<'tree>, &'source str)> {
    if pair.kind() != "block_mapping_pair" {
        return None;
    }
    simple_pair_key(pair, input, false)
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

fn visit(remaining: &mut usize, deadline: Instant) -> bool {
    if *remaining == 0 || Instant::now() >= deadline {
        return false;
    }
    *remaining -= 1;
    true
}

fn only_structure(
    owner: Node<'_>,
    expected: Node<'_>,
    remaining: &mut usize,
    deadline: Instant,
) -> bool {
    let mut found = false;
    for child in owner.named_children(&mut owner.walk()) {
        if !visit(remaining, deadline) {
            return false;
        }
        if child.kind() == "comment" {
            continue;
        }
        if found || child != expected {
            return false;
        }
        found = true;
    }
    found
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
    fn material_value_context_preserves_scalar_and_separator() {
        for (input, token, prefix) in [
            ("material: DIA<caret>MOND # keep", "DIAMOND", "DIA"),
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
    fn material_context_refuses_unrelated_or_ambiguous_values() {
        for input in [
            "material<caret>: STONE",
            "materials: S<caret>",
            "item-material: S<caret>",
            "material_name: S<caret>",
            "Material: S<caret>",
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
