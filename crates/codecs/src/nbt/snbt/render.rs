//! Канонический SNBT из проверенной двоичной арены без копирования дерева.
use std::fmt::{self, Write};

use super::super::{MAX_NODES, NbtDocument, NodeId, TagKind};
use super::{
    MAX_SNBT_BYTES, MAX_SNBT_LINE_COLUMNS, MAX_SNBT_LINES, NbtSnbtError, NbtSnbtLimitation,
    parser::bare,
};

const ARRAY_COLUMNS: u32 = 16;

impl TagKind {
    pub const fn snbt_array_prefix(self) -> Option<&'static str> {
        match self {
            Self::ByteArray => Some("[B;"),
            Self::IntArray => Some("[I;"),
            Self::LongArray => Some("[L;"),
            _ => None,
        }
    }

    pub const fn snbt_number_suffix(self) -> Option<&'static str> {
        match self {
            Self::Byte | Self::ByteArray => Some("b"),
            Self::Short => Some("s"),
            Self::Long | Self::LongArray => Some("L"),
            Self::Float => Some("f"),
            Self::Double => Some("d"),
            _ => None,
        }
    }
}

impl NbtDocument {
    pub fn snbt_name_preview(&self, id: NodeId, max_chars: usize) -> Option<(String, bool)> {
        let (name, limited) = self.name_preview(id, max_chars)?;
        let mut text = String::new();
        name_literal(&mut text, &name).ok()?;
        Some((text, limited))
    }

    pub fn snbt_value_preview(&self, id: NodeId, max_chars: usize) -> Option<(String, bool)> {
        let mut text = String::new();
        let kind = self.node(id)?.kind;
        let limited = if kind == TagKind::String {
            let (value, limited) = self.value_preview(id, max_chars)?;
            quoted(&mut text, &value).ok()?;
            limited
        } else {
            if matches!(kind, TagKind::Compound | TagKind::List | TagKind::End) || kind.is_array() {
                return None;
            }
            number(&mut text, self, id).ok()?;
            let limited = text.len() > max_chars;
            text.truncate(max_chars.min(text.len()));
            limited
        };
        Some((text, limited))
    }
}

pub(super) fn document(doc: &NbtDocument, output: Option<&mut String>) -> Result<(), NbtSnbtError> {
    let count = doc.nodes.iter().filter(|n| n.kind.is_array()).try_fold(
        doc.node_count(),
        |values, node| {
            let values = values + node.child_count as usize;
            (values <= MAX_NODES).then_some(values)
        },
    );
    if count.is_none() {
        return Err(NbtSnbtError::Limit);
    }
    let mut writer = Writer {
        output,
        bytes: 0,
        columns: 0,
        lines: 1,
    };
    node(&mut writer, doc, doc.root(), 0)
}

struct Writer<'a> {
    output: Option<&'a mut String>,
    bytes: usize,
    columns: usize,
    lines: usize,
}

impl Writer<'_> {
    fn push(&mut self, text: &str) -> fmt::Result {
        self.bytes = self
            .bytes
            .checked_add(text.len())
            .filter(|&n| n <= MAX_SNBT_BYTES)
            .ok_or(fmt::Error)?;
        if let Some(output) = self.output.as_mut() {
            output.push_str(text);
        }
        Ok(())
    }

    fn newline(&mut self) -> fmt::Result {
        if self.lines == MAX_SNBT_LINES {
            return Err(fmt::Error);
        }
        self.lines += 1;
        self.columns = 0;
        self.push("\n")
    }
}

impl Write for Writer<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        // Все управляющие символы экранированы; перевод строки проходит
        // только через newline, независимо от того, нужен выходной String.
        self.columns += text.chars().count();
        if self.columns > MAX_SNBT_LINE_COLUMNS {
            return Err(fmt::Error);
        }
        self.push(text)
    }
}

fn node(
    out: &mut Writer<'_>,
    doc: &NbtDocument,
    id: NodeId,
    depth: usize,
) -> Result<(), NbtSnbtError> {
    use TagKind::*;
    let tag = doc.node(id).expect("узел проверенной арены");
    let result = match tag.kind {
        Compound | List => {
            if tag.kind == List && tag.child_count == 0 && tag.list_type != Some(End) {
                // SNBT [] не переносит байт типа пустого списка. Без
                // скрытых меток невозможно доказать его идентичность после правки.
                return Err(NbtSnbtError::ReadOnly(NbtSnbtLimitation::TypedEmptyList));
            }
            let (open, close) = if tag.kind == Compound {
                ('{', '}')
            } else {
                ('[', ']')
            };
            write_fmt(out.write_char(open))?;
            for (index, child) in doc.children(id).enumerate() {
                if index > 0 {
                    write_fmt(out.write_str(","))?;
                }
                line(out, depth + 1)?;
                if tag.kind == Compound {
                    let name = doc.name(child).expect("имя проверенного тега");
                    if name.is_empty() {
                        return Err(NbtSnbtError::ReadOnly(NbtSnbtLimitation::EmptyKey));
                    }
                    write_fmt(name_literal(out, &name))?;
                    write_fmt(out.write_str(": "))?;
                }
                node(out, doc, child, depth + 1)?;
            }
            if tag.child_count != 0 {
                line(out, depth)?;
            }
            out.write_char(close)
        }
        ByteArray | IntArray | LongArray => {
            let prefix = tag.kind.snbt_array_prefix().expect("известный тип массива");
            let suffix = tag.kind.snbt_number_suffix().unwrap_or("");
            write_fmt(out.write_str(prefix))?;
            let multiline = tag.child_count > ARRAY_COLUMNS;
            for index in 0..tag.child_count {
                let value = doc
                    .array_value(id, index)
                    .expect("элемент проверенного массива");
                if index > 0 {
                    write_fmt(out.write_char(','))?;
                }
                if multiline && index.is_multiple_of(ARRAY_COLUMNS) {
                    line(out, depth + 1)?;
                } else {
                    write_fmt(out.write_char(' '))?;
                }
                write_fmt(write!(out, "{value}{suffix}"))?;
            }
            if multiline {
                line(out, depth)?;
            }
            out.write_char(']')
        }
        String => quoted(out, &doc.value(id).expect("проверенная строка")),
        Float | Double if !finite(doc, id, tag.kind) => {
            // Mojang отклоняет бесконечность; NaNf читается как строка.
            // Не подменяем содержимое ни строкой, ни специальным литералом.
            return Err(NbtSnbtError::ReadOnly(NbtSnbtLimitation::NonFinite));
        }
        Byte | Short | Int | Long | Float | Double => number(out, doc, id),
        End => unreachable!("TAG_End не индексируется"),
    };
    write_fmt(result)
}

fn write_fmt(result: fmt::Result) -> Result<(), NbtSnbtError> {
    result.map_err(|_| NbtSnbtError::Limit)
}

fn line(out: &mut Writer<'_>, depth: usize) -> Result<(), NbtSnbtError> {
    const SPACES: &str = concat!(
        "                                                                ",
        "                                                                ",
    );
    write_fmt(out.newline())?;
    write_fmt(out.write_str(&SPACES[..depth * 2]))
}

fn name_literal(out: &mut impl Write, name: &str) -> fmt::Result {
    if name
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && name.bytes().all(bare)
        && !name.eq_ignore_ascii_case("true")
        && !name.eq_ignore_ascii_case("false")
    {
        out.write_str(name)
    } else {
        quoted(out, name)
    }
}

fn quoted(out: &mut impl Write, value: &str) -> fmt::Result {
    out.write_char('"')?;
    let mut start = 0;
    for (at, ch) in value.char_indices() {
        let replacement = match ch {
            '"' => "\\\"",
            '\\' => "\\\\",
            '\u{0008}' => "\\b",
            '\u{000c}' => "\\f",
            '\t' => "\\t",
            '\n' => "\\n",
            '\r' => "\\r",
            '\0'..='\u{001f}' | '\u{007f}'..='\u{009f}' => {
                out.write_str(&value[start..at])?;
                write!(out, "\\x{:02X}", ch as u32)?;
                start = at + ch.len_utf8();
                continue;
            }
            '\u{061c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}' => {
                out.write_str(&value[start..at])?;
                write!(out, "\\u{:04X}", ch as u32)?;
                start = at + ch.len_utf8();
                continue;
            }
            _ => continue,
        };
        out.write_str(&value[start..at])?;
        out.write_str(replacement)?;
        start = at + 1;
    }
    out.write_str(&value[start..])?;
    out.write_char('"')
}

fn finite(doc: &NbtDocument, id: NodeId, kind: TagKind) -> bool {
    let raw = &doc.bytes[doc.nodes[id as usize].payload.range()];
    match kind {
        TagKind::Float => f32::from_be_bytes(raw.try_into().expect("длина Float")).is_finite(),
        TagKind::Double => f64::from_be_bytes(raw.try_into().expect("длина Double")).is_finite(),
        _ => true,
    }
}

fn number(out: &mut impl Write, doc: &NbtDocument, id: NodeId) -> fmt::Result {
    let node = &doc.nodes[id as usize];
    let raw = &doc.bytes[node.payload.range()];
    let suffix = node.kind.snbt_number_suffix().unwrap_or("");
    match node.kind {
        TagKind::Byte => write!(
            out,
            "{}{suffix}",
            i8::from_be_bytes(raw.try_into().expect("длина Byte"))
        ),
        TagKind::Short => write!(
            out,
            "{}{suffix}",
            i16::from_be_bytes(raw.try_into().expect("длина Short"))
        ),
        TagKind::Int => write!(
            out,
            "{}",
            i32::from_be_bytes(raw.try_into().expect("длина Int"))
        ),
        TagKind::Long => write!(
            out,
            "{}{suffix}",
            i64::from_be_bytes(raw.try_into().expect("длина Long"))
        ),
        // Debug даёт кратчайшую десятичную запись с полным round-trip,
        // включая знак -0.0, без f32 → f64 и раскрытия больших экспонент.
        TagKind::Float => write!(
            out,
            "{:?}{suffix}",
            f32::from_be_bytes(raw.try_into().expect("длина Float"))
        ),
        TagKind::Double => write!(
            out,
            "{:?}{suffix}",
            f64::from_be_bytes(raw.try_into().expect("длина Double"))
        ),
        _ => unreachable!("нечисловой тег"),
    }
}
