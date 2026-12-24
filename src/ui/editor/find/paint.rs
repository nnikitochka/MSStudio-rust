//! Совпадения не замещают цвет глифов, выделение и каретку редактора.
use std::ops::Range;

use eframe::egui::{
    Pos2, Rect, Shape, Stroke, StrokeKind,
    epaint::text::{CharIndex, PlacedRow},
    pos2,
    text::Galley,
};

use crate::{theme::EditorPalette, workspace::PreviewText};

use super::super::color;

pub(in crate::ui::editor) fn mark(
    bounds: Rect,
    origin: Pos2,
    galley: &Galley,
    document: &PreviewText,
    matches: (&[Range<usize>], Option<usize>),
    palette: &EditorPalette,
) -> Shape {
    let (ranges, current) = matches;
    let start = galley
        .rows
        .partition_point(|row| row.rect().bottom() + origin.y < bounds.top());
    let mut shapes = Vec::new();
    for (index, row) in galley.rows.iter().enumerate().skip(start) {
        let y = origin.y + row.pos.y;
        if y >= bounds.bottom() || index >= document.line_count() {
            break;
        }
        mark_row(
            bounds,
            origin,
            row,
            document,
            document.line_range(index),
            (ranges, current),
            palette,
            &mut shapes,
        );
    }
    if shapes.is_empty() {
        Shape::Noop
    } else {
        Shape::Vec(shapes)
    }
}

/// Используется и полным TextEdit, и виртуальной строкой. Диапазон
/// соответствует ровно тем байтам, которые были разложены в row.
#[allow(clippy::too_many_arguments)]
pub(in crate::ui::editor) fn mark_row(
    bounds: Rect,
    origin: Pos2,
    row: &PlacedRow,
    document: &PreviewText,
    line: Range<usize>,
    matches: (&[Range<usize>], Option<usize>),
    palette: &EditorPalette,
    shapes: &mut Vec<Shape>,
) {
    let (ranges, current) = matches;
    let y = origin.y + row.pos.y;
    if y >= bounds.bottom() || y + row.height() < bounds.top() {
        return;
    }
    let mut byte = line.start;
    let mut column = 0;
    let first = ranges.partition_point(|range| range.end <= line.start);
    for (offset, range) in ranges[first..].iter().enumerate() {
        if range.start >= line.end || range.end > line.end {
            break;
        }
        // Фрагмент длинной строки может начаться внутри совпадения.
        if range.start < line.start {
            continue;
        }
        column += document.text[byte..range.start].chars().count();
        let left = origin.x + row.pos.x + row.x_offset(CharIndex(column));
        if left >= bounds.right() {
            break;
        }
        column += document.text[range.clone()].chars().count();
        byte = range.end;
        let right = origin.x + row.pos.x + row.x_offset(CharIndex(column));
        if right > bounds.left() {
            let rect = Rect::from_min_max(pos2(left, y), pos2(right, y + row.height()));
            shapes.push(Shape::rect_filled(rect, 0., color(palette.find_result)));
            if current == Some(first + offset) {
                shapes.push(Shape::rect_stroke(
                    rect,
                    2.,
                    Stroke::new(1., color(palette.caret)),
                    StrokeKind::Inside,
                ));
            }
        }
    }
}
