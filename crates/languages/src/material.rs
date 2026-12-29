//! Общий контракт однотокенной подсказки материала, проверяемой парсером.
use std::{borrow::Cow, ops::Range, time::Instant};

use tree_sitter::{Language, Node};

use crate::syntax::{MAX_SOURCE_BYTES, PHASE_BUDGET, parse_tree};

pub(crate) const MAX_MATERIAL_BYTES: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MaterialValueContext {
    /// Диапазон исходного токена, без существующих кавычек.
    pub range: Range<usize>,
    pub prefix: String,
    /// JSON/TOML требуют строковых кавычек при заполнении голого значения.
    pub needs_quotes: bool,
}

pub(crate) fn plain_value(
    source: &str,
    caret: usize,
    range: Range<usize>,
    needs_quotes: bool,
) -> Option<MaterialValueContext> {
    let text = source.get(range.clone())?;
    if text.len() > MAX_MATERIAL_BYTES
        || !(range.start..=range.end).contains(&caret)
        || !source.is_char_boundary(caret)
        || !text.bytes().all(material_byte)
    {
        return None;
    }
    Some(MaterialValueContext {
        prefix: source.get(range.start..caret)?.to_owned(),
        range,
        needs_quotes,
    })
}

fn material_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Кандидат — только локальный ASCII-токен у каретки. Его семантическую
/// роль всегда доказывает полноценный синтаксический разбор, не поиск
/// текстового написания ключа.
fn token(source: &str, caret: usize) -> Option<Range<usize>> {
    if source.len() > MAX_SOURCE_BYTES || !source.is_char_boundary(caret) || source.contains('\0') {
        return None;
    }
    let bytes = source.as_bytes();
    let mut start = caret;
    let mut end = caret;
    while start > 0 && material_byte(bytes[start - 1]) {
        start -= 1;
        if caret - start > MAX_MATERIAL_BYTES {
            return None;
        }
    }
    while bytes.get(end).copied().is_some_and(material_byte) {
        end += 1;
        if end - start > MAX_MATERIAL_BYTES {
            return None;
        }
    }
    Some(start..end)
}

/// Для форматов с обязательными строковыми кавычками разбираем снимок
/// исходника либо одну ограниченную пробу с кавычками вокруг текущего
/// токена (пустого или ещё не законченного). Проба обязана быть именно
/// непосредственным строковым значением доказанной пары; координаты
/// результата всегда исходные. Проба никогда не записывается в документ.
pub(crate) fn quoted_value_context(
    source: &str,
    caret: usize,
    quotes: &[u8],
    language: Language,
    validate: impl FnOnce(&str, Instant) -> bool,
    confirm: impl FnOnce(Node<'_>, &str, Instant) -> bool,
) -> Option<MaterialValueContext> {
    let range = token(source, caret)?;
    let deadline = Instant::now() + PHASE_BUDGET;
    let existing_quotes = range.start.checked_sub(1).is_some_and(|start| {
        let quote = source.as_bytes()[start];
        quotes.contains(&quote) && source.as_bytes().get(range.end) == Some(&quote)
    });
    let (probe, value_range) = if existing_quotes {
        (
            Cow::Borrowed(source),
            (range.start - 1)..(range.end + 1),
        )
    } else {
        if source.len() + 2 > MAX_SOURCE_BYTES {
            return None;
        }
        let mut probe = String::with_capacity(source.len() + 2);
        probe.push_str(&source[..range.start]);
        probe.push('"');
        probe.push_str(&source[range.clone()]);
        probe.push('"');
        probe.push_str(&source[range.end..]);
        (Cow::Owned(probe), range.start..(range.end + 2))
    };
    if !validate(&probe, deadline) || Instant::now() >= deadline {
        return None;
    }
    let tree = parse_tree(&language, &probe, deadline).ok()?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let node = root.descendant_for_byte_range(value_range.start, value_range.end)?;
    if node.kind() != "string"
        || node.byte_range() != value_range
        || !confirm(node, &probe, deadline)
        || Instant::now() >= deadline
    {
        return None;
    }
    plain_value(source, caret, range, !existing_quotes)
}
