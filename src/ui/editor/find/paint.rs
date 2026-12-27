//! Совпадения не замещают цвет глифов, выделение и каретку редактора.
use std::ops::Range;

use eframe::egui::{
    Pos2, Rangef, Rect, Shape, Stroke, StrokeKind,
    epaint::text::{CharIndex, PlacedRow},
};

use crate::{theme::EditorPalette, workspace::PreviewText};

use super::super::color;

/// Диапазон соответствует ровно тем байтам, которые разложены в row.
#[allow(clippy::too_many_arguments)]
pub(in crate::ui::editor) fn mark_row(
    (bounds, band): (Rect, Option<Rangef>),
    origin: Pos2,
    row: &PlacedRow,
    document: &PreviewText,
    line: Range<usize>,
    matches: (&[Range<usize>], Option<usize>),
    (background, palette): (u32, &EditorPalette),
    shapes: &mut Vec<Shape>,
) {
    let (ranges, current) = matches;
    let y = band.unwrap_or_else(|| {
        let top = origin.y + row.pos.y;
        Rangef::new(top, top + row.height())
    });
    if y.min >= bounds.bottom() || y.max < bounds.top() {
        return;
    }
    let mut byte = line.start;
    let mut column = 0;
    let first = ranges.partition_point(|range| range.end <= line.start);
    for (offset, range) in ranges[first..].iter().enumerate() {
        if range.start >= line.end {
            break;
        }
        // Совпадение может пересекать границу виртуальной строки.
        let visible = range.start.max(line.start)..range.end.min(line.end);
        column += document.text[byte..visible.start].chars().count();
        let left = origin.x + row.pos.x + row.x_offset(CharIndex(column));
        if left >= bounds.right() {
            break;
        }
        column += document.text[visible.clone()].chars().count();
        byte = visible.end;
        let right = origin.x + row.pos.x + row.x_offset(CharIndex(column));
        if right > bounds.left() {
            let rect = Rect::from_x_y_ranges(Rangef::new(left, right), y);
            shapes.push(Shape::rect_filled(rect, 0., color(background)));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{theme::ISLAND_DARK, ui::test_support::HeadlessContextExt};
    use eframe::egui::{Context, FontId, RawInput, text::LayoutJob};

    #[test]
    fn selection_occurrences_clip_to_both_ends_of_virtual_fragment() {
        let context = Context::default();
        let text = "outside [ёж need] between [another] outside";
        let document = PreviewText::for_path(text.to_owned(), std::path::Path::new("long.txt"));
        let start = text.find(" need").unwrap();
        let end = text.find("ther").unwrap() + 1;
        let edge_matches = [
            text.find('[').unwrap()..text.find(']').unwrap() + 1,
            text.rfind('[').unwrap()..text.rfind(']').unwrap() + 1,
        ];
        context
            .run_headless_ui(RawInput::default(), |ui| {
                let galley = ui.painter().layout_job(LayoutJob::simple_singleline(
                    text[start..end].to_owned(),
                    FontId::monospace(13.),
                    color(ISLAND_DARK.editor.text),
                ));
                let mut shapes = Vec::new();
                mark_row(
                    (Rect::EVERYTHING, None),
                    Pos2::ZERO,
                    &galley.rows[0],
                    &document,
                    start..end,
                    (&edge_matches, None),
                    (0x373B39, &ISLAND_DARK.editor),
                    &mut shapes,
                );
                let [Shape::Rect(left), Shape::Rect(right)] = &shapes[..] else {
                    panic!("обе пересекающиеся части должны быть видны: {shapes:?}");
                };
                assert_eq!(left.rect.left(), 0.);
                assert_eq!(
                    right.rect.right(),
                    galley.rows[0].x_offset(CharIndex(text[start..end].chars().count()))
                );
                assert!(left.rect.right() < right.rect.left(), "{shapes:?}");
            })
            .drop_without_applying_deltas();
    }
}
