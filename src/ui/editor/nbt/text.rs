//! Оформление ограниченной JSON-строки из реального NBT-тега.
use std::ops::Range;

use eframe::egui::{
    FontId,
    text::{LayoutJob, TextFormat},
};
use msstudio::nbt::{NbtDocument, TagKind};

use super::projection::{Row, RowInfo, container};
use crate::{
    theme::{EditorPalette, metrics},
    ui::widgets::color,
};

const PREVIEW_CHARS: usize = 180;

pub(super) fn type_label(kind: TagKind, list_type: Option<TagKind>) -> String {
    match list_type {
        Some(kind) => format!("List<{}>", kind.label()),
        None => kind.label().to_owned(),
    }
}

pub(super) fn array_kind(kind: TagKind) -> TagKind {
    match kind {
        TagKind::ByteArray => TagKind::Byte,
        TagKind::IntArray => TagKind::Int,
        TagKind::LongArray => TagKind::Long,
        _ => kind,
    }
}

/// Экранирование JSON, включая управляющие направлением текста символы.
/// Сокращение обозначено за кавычками: это не выдаётся за полное значение.
fn quote_prefix(text: &str) -> String {
    use std::fmt::Write;
    let mut result = String::new();
    result.push('"');
    for c in text.chars() {
        match c {
            '"' => result.push_str("\\\""),
            '\\' => result.push_str("\\\\"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            '\u{8}' => result.push_str("\\b"),
            '\u{c}' => result.push_str("\\f"),
            c if c.is_control()
                || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}') =>
            {
                let _ = write!(result, "\\u{:04x}", c as u32);
            }
            c => result.push(c),
        }
    }
    result.push('"');
    result
}

pub(super) struct Line {
    pub job: LayoutJob,
    pub name: Option<Range<usize>>,
    pub value: Option<Range<usize>>,
    pub hint: Option<String>,
    pub folded: bool,
    chars: usize,
}

impl Line {
    fn new() -> Self {
        Self {
            job: LayoutJob::default(),
            name: None,
            value: None,
            hint: None,
            folded: false,
            chars: 0,
        }
    }
    fn append(&mut self, text: &str, tint: u32) {
        self.chars += text.chars().count();
        self.job.append(
            text,
            0.,
            TextFormat {
                font_id: FontId::monospace(metrics::BODY_SIZE),
                color: color(tint),
                ..Default::default()
            },
        );
    }
    fn quoted(&mut self, text: &str, truncated: bool, tint: u32, palette: &EditorPalette) {
        let quoted = quote_prefix(text);
        // Точные цвета JSON: escape-последовательности используют Keyword.
        let mut start = 0;
        let mut pos = 0;
        let bytes = quoted.as_bytes();
        while pos < bytes.len() {
            if bytes[pos] == b'\\' {
                self.append(&quoted[start..pos], tint);
                let len = if bytes.get(pos + 1) == Some(&b'u') {
                    6
                } else {
                    2
                };
                self.append(&quoted[pos..pos + len], palette.keyword);
                pos += len;
                start = pos;
            } else {
                pos += 1;
            }
        }
        self.append(&quoted[start..], tint);
        if truncated {
            self.append("…", palette.folded_text);
        }
    }
}

fn number(value: &str, kind: TagKind) -> (String, bool) {
    if matches!(kind, TagKind::Float | TagKind::Double) {
        match value {
            "NaN" => return (String::from("NaN"), true),
            "inf" | "Infinity" => return (String::from("Infinity"), true),
            "-inf" | "-Infinity" => return (String::from("-Infinity"), true),
            _ => {}
        }
        if !value.contains(['.', 'e', 'E']) {
            return (format!("{value}.0"), false);
        }
    }
    (value.to_owned(), false)
}

pub(super) fn layout(
    doc: &NbtDocument,
    row: RowInfo,
    expanded: bool,
    palette: &EditorPalette,
) -> Line {
    let mut line = Line::new();
    let Some(node) = doc.node(row.row.node()) else {
        return line;
    };
    match row.row {
        Row::Tag(id) => {
            // Корневое имя NBT не является JSON-ключом. Именованный корень
            // сохраняет имя как часть подсказки типа, не добавляя фиктивный объект.
            if id != doc.root()
                && let Some((name, truncated)) = doc.name_preview(id, PREVIEW_CHARS)
            {
                let start = line.chars;
                line.quoted(name.as_ref(), truncated, palette.json_property_key, palette);
                line.name = Some(start..line.chars);
                line.append(": ", palette.text);
            }
            let start = line.chars;
            if container(node.kind) {
                let (open, close) = if node.kind == TagKind::Compound {
                    ("{", "}")
                } else {
                    ("[", "]")
                };
                line.append(open, palette.text);
                if node.child_count == 0 {
                    line.append(close, palette.text);
                } else if !expanded {
                    line.folded = true;
                    line.append("…", palette.folded_text);
                    line.append(close, palette.text);
                }
            } else if let Some((value, truncated)) = doc.value_preview(id, PREVIEW_CHARS) {
                if node.kind == TagKind::String {
                    line.quoted(value.as_ref(), truncated, palette.string, palette);
                } else {
                    let (value, quoted) = number(value.as_ref(), node.kind);
                    if quoted {
                        line.quoted(&value, false, palette.number, palette);
                    } else {
                        line.append(&value, palette.number);
                    }
                }
            }
            line.value = Some(start..line.chars);
            let mut hint = type_label(node.kind, node.list_type);
            if id == doc.root()
                && let Some((name, truncated)) = doc.name_preview(id, 32)
                && !name.is_empty()
            {
                hint.push_str(" · ");
                hint.push_str(&quote_prefix(name.as_ref()));
                if truncated {
                    hint.push('…');
                }
            }
            line.hint = Some(hint);
        }
        Row::Close(_) => {
            line.append(
                if node.kind == TagKind::Compound {
                    "}"
                } else {
                    "]"
                },
                palette.text,
            );
        }
        Row::Element(id, index) => {
            if let Some(value) = doc.array_value(id, index) {
                let kind = array_kind(node.kind);
                line.append(&value.to_string(), palette.number);
                line.value = Some(0..line.chars);
                line.hint = Some(kind.label().to_owned());
            }
        }
        Row::Gap(_, _) => line.append("…", palette.folded_text),
    }
    if row.comma {
        line.append(",", palette.text);
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_preview_quotes_control_chars_and_keeps_nonfinite_types() {
        assert_eq!(
            quote_prefix("Привет\n\0\u{202e}\"\\😀"),
            "\"Привет\\n\\u0000\\u202e\\\"\\\\😀\""
        );
        assert_eq!(number("20", TagKind::Float), ("20.0".into(), false));
        assert_eq!(number("inf", TagKind::Double), ("Infinity".into(), true));
        assert_eq!(type_label(TagKind::List, Some(TagKind::End)), "List<End>");
    }
}
