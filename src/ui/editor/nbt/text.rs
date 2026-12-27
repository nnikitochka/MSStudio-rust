//! Оформление ограниченной SNBT-строки из реального NBT-тега.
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
    fn literal(&mut self, text: &str, truncated: bool, tint: u32, palette: &EditorPalette) {
        // Видимый префикс уже экранирован тем же кодеком, что и полный SNBT.
        let mut start = 0;
        let mut pos = 0;
        let bytes = text.as_bytes();
        while pos < bytes.len() {
            if bytes[pos] == b'\\' {
                self.append(&text[start..pos], tint);
                let len = match bytes.get(pos + 1) {
                    Some(b'x') => 4,
                    Some(b'u') => 6,
                    Some(b'U') => 10,
                    _ => 2,
                }
                .min(bytes.len() - pos);
                self.append(&text[pos..pos + len], palette.keyword);
                pos += len;
                start = pos;
            } else {
                pos += 1;
            }
        }
        self.append(&text[start..], tint);
        if truncated {
            self.append("…", palette.folded_text);
        }
    }
}

pub(super) fn array_literal(value: i64, kind: TagKind) -> String {
    use std::fmt::Write;
    let mut text = value.to_string();
    if let Some(suffix) = array_kind(kind).snbt_number_suffix() {
        let _ = write!(text, "{suffix}");
    }
    text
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
            // Корневое имя NBT не является ключом SNBT. Именованный корень
            // сохраняет имя как часть подсказки типа, не добавляя фиктивный объект.
            if id != doc.root()
                && let Some((name, truncated)) = doc.snbt_name_preview(id, PREVIEW_CHARS)
            {
                let start = line.chars;
                line.literal(&name, truncated, palette.json_property_key, palette);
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
                if let Some(prefix) = node.kind.snbt_array_prefix() {
                    line.append(open, palette.text);
                    line.append(&prefix[1..], palette.keyword);
                    if !expanded && node.child_count > 0 {
                        line.append(" ", palette.text);
                    }
                } else {
                    line.append(open, palette.text);
                }
                if node.child_count == 0 {
                    line.append(close, palette.text);
                } else if !expanded {
                    line.folded = true;
                    line.append("…", palette.folded_text);
                    line.append(close, palette.text);
                }
            } else if let Some((value, truncated)) = doc.snbt_value_preview(id, PREVIEW_CHARS) {
                if node.kind == TagKind::String {
                    line.literal(&value, truncated, palette.string, palette);
                } else {
                    line.append(&value, palette.number);
                }
            }
            line.value = Some(start..line.chars);
            let mut hint = type_label(node.kind, node.list_type);
            if id == doc.root()
                && let Some((name, truncated)) = doc.snbt_name_preview(id, 32)
                && name != "\"\""
            {
                hint.push_str(" · ");
                hint.push_str(&name);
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
                line.append(&array_literal(value, node.kind), palette.number);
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
    fn array_literal_keeps_explicit_element_type() {
        assert_eq!(array_literal(-7, TagKind::ByteArray), "-7b");
        assert_eq!(array_literal(20, TagKind::IntArray), "20");
        assert_eq!(
            array_literal(i64::MAX, TagKind::LongArray),
            "9223372036854775807L"
        );
        assert_eq!(type_label(TagKind::List, Some(TagKind::End)), "List<End>");
    }
}
