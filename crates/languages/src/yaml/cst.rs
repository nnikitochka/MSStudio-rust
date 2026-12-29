//! Общая ограниченная навигация по CST одного исходного снимка YAML.

use super::super::syntax::MAX_SOURCE_BYTES;
use std::{
    ops::{ControlFlow, Range},
    time::Instant,
};
use tree_sitter::{Node, ParseOptions, Parser, Tree};

pub(super) const MAX_KEY_BYTES: usize = 256;
pub(super) const MAX_VISITED_NODES: usize = 4096;

/// Представление входа Tree-sitter над двумя фрагментами исходной строки и
/// небольшой вставкой. Полный текст не копируется и не переписывается.
pub(super) struct Input<'a> {
    source: &'a str,
    at: usize,
    inserted: &'static str,
}

impl<'a> Input<'a> {
    pub(super) fn original(source: &'a str) -> Self {
        Self {
            source,
            at: source.len(),
            inserted: "",
        }
    }

    pub(super) fn with_insertion(
        source: &'a str,
        at: usize,
        inserted: &'static str,
    ) -> Option<Self> {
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
    pub(super) fn token(&self, range: Range<usize>) -> Option<&'a str> {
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

    pub(super) fn first_char_width(&self, at: usize) -> Option<usize> {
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

pub(super) fn parse(parser: &mut Parser, input: &Input<'_>, deadline: Instant) -> Option<Tree> {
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
pub(super) fn plain_fragment(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_KEY_BYTES
        && text.chars().all(|c| {
            c.is_alphanumeric()
                || matches!(c, '_' | '-' | '.')
                || !c.is_ascii() && !c.is_whitespace() && !c.is_control()
        })
}

/// Простой скалярный ключ пары. Кавычки допустимы только без escapes
/// и иных преобразований, чтобы обнаруживать одинаковые ключи точно.
pub(super) fn simple_pair_key<'tree, 'source>(
    pair: Node<'tree>,
    input: &Input<'source>,
    allow_quotes: bool,
) -> Option<(Node<'tree>, &'source str)> {
    let (key, text) = scalar_pair_key(pair, input, allow_quotes)?;
    (plain_fragment(text) || msstudio_extensions::canonical_resource_id(text))
        .then_some((key, text))
}

/// Буквальный скаляр ключа до ограничения алфавита идентификатора.
/// Вызывающий код обязан отдельно доказать допустимость написания.
pub(super) fn scalar_pair_key<'tree, 'source>(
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
    Some((key, text))
}

pub(super) fn visit(remaining: &mut usize, deadline: Instant) -> bool {
    if *remaining == 0 || Instant::now() >= deadline {
        return false;
    }
    *remaining -= 1;
    true
}

pub(super) fn only_structure(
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
