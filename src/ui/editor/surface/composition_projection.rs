//! Виртуальная замена выделения текстом IME. Исходные строки не
//! копируются: до/после композиции перенаправляем индексы, внутри храним
//! только ограниченный preedit и диапазоны префикса/суффикса.

use std::{ops::Range, sync::Arc};

use eframe::egui::{
    FontId, Galley, Id, Painter, Pos2, Rect, Stroke, Ui, pos2,
    text::{CCursor, LayoutJob, TextFormat},
    vec2,
};
use msstudio::editor_engine::Selection;

use crate::{
    theme::{EditorPalette, metrics},
    workspace::{MAX_EDITOR_LINE_COLUMNS, PreviewText},
};

use super::{
    super::{caret, color, document_layout, gutter},
    composition::{Preview, append_fragment},
};

#[derive(Clone)]
struct PreeditLine {
    bytes: Range<usize>,
    chars: Range<usize>,
}

pub(in crate::ui::editor) struct Projection {
    preview: Preview,
    selected: Range<usize>,
    source_rows: usize,
    first: usize,
    last: usize,
    prefix: Range<usize>,
    suffix: Range<usize>,
    lines: Vec<PreeditLine>,
    columns: usize,
}

impl Projection {
    pub(super) fn new(
        document: &PreviewText,
        selection: Selection,
        preview: Preview,
    ) -> Option<Self> {
        if preview.is_empty() {
            return None;
        }
        let selected = selection.range();
        let first = document.line_index(selected.start);
        let last = document.line_index(selected.end);
        let prefix = document.line_range(first).start..selected.start;
        let suffix = selected.end..document.line_range(last).end;
        let (prefix_text, suffix_text) = (
            document.text.get(prefix.clone())?,
            document.text.get(suffix.clone())?,
        );
        let (mut byte, mut char_at) = (0, 0);
        let lines: Vec<_> = preview
            .text
            .split('\n')
            .map(|line| {
                let count = line.chars().count();
                let mapped = PreeditLine {
                    bytes: byte..byte + line.len(),
                    chars: char_at..char_at + count,
                };
                byte += line.len() + 1;
                char_at += count + 1;
                mapped
            })
            .collect();
        let before = prefix_text.chars().count();
        let after = suffix_text.chars().count();
        let columns = lines
            .iter()
            .enumerate()
            .fold(document.max_line_columns(), |maximum, (index, line)| {
                maximum.max(
                    line.chars.len()
                        + if index == 0 { before } else { 0 }
                        + if index + 1 == lines.len() { after } else { 0 },
                )
            })
            .min(MAX_EDITOR_LINE_COLUMNS);
        Some(Self {
            preview,
            selected,
            source_rows: document.line_count(),
            first,
            last,
            prefix,
            suffix,
            lines,
            columns,
        })
    }

    pub fn row_count(&self) -> usize {
        self.source_rows - (self.last - self.first + 1) + self.lines.len()
    }

    pub fn metrics(&self) -> (usize, usize) {
        (self.row_count(), self.columns)
    }

    pub fn source_row(&self, visual: usize) -> Option<usize> {
        if visual < self.first {
            Some(visual)
        } else if visual >= self.first + self.lines.len() && visual < self.row_count() {
            Some(self.last + 1 + visual - (self.first + self.lines.len()))
        } else {
            None
        }
    }

    /// Только локальная композиция в одной строке имеет прежний source-row.
    pub fn inline_source_row(&self, visual: usize) -> Option<usize> {
        (self.first == self.last && self.lines.len() == 1 && visual == self.first)
            .then_some(self.first)
    }

    pub(in crate::ui::editor) fn content_width(
        &self,
        painter: &Painter,
        document: &PreviewText,
        palette: &EditorPalette,
    ) -> f32 {
        (self.first..self.first + self.lines.len())
            .filter_map(|row| self.layout(painter, document, row, palette))
            .map(|line| line.width())
            .fold(0., f32::max)
    }

    pub fn caret_row(&self) -> usize {
        let at = self.caret_char();
        self.first
            + self
                .lines
                .partition_point(|line| line.chars.start <= at)
                .saturating_sub(1)
    }

    fn caret_char(&self) -> usize {
        self.preview.active.as_ref().map_or_else(
            || self.lines.last().expect("одна строка").chars.end,
            |active| active.end,
        )
    }

    pub fn layout(
        &self,
        painter: &Painter,
        document: &PreviewText,
        visual: usize,
        palette: &EditorPalette,
    ) -> Option<ProjectedLine> {
        let index = visual.checked_sub(self.first)?;
        let line = self.lines.get(index)?;
        let prefix = if index == 0 {
            self.prefix.clone()
        } else {
            self.selected.start..self.selected.start
        };
        let suffix = if index + 1 == self.lines.len() {
            self.suffix.clone()
        } else {
            self.selected.start..self.selected.start
        };
        let prefix_text = &document.text[prefix.clone()];
        let prefix_columns = prefix_text.chars().count();
        let raw_preedit = &self.preview.text[line.bytes.clone()];
        // Лишний временный текст сверх того же предела, который проверит
        // Workspace при подтверждении, отображаем только до границы.
        let composed = bounded_columns(
            raw_preedit,
            MAX_EDITOR_LINE_COLUMNS.saturating_sub(prefix_columns),
        );
        let composed_columns = composed.chars().count();
        let suffix_text = bounded_columns(
            &document.text[suffix.clone()],
            MAX_EDITOR_LINE_COLUMNS.saturating_sub(prefix_columns + composed_columns),
        );
        let suffix = suffix.start..suffix.start + suffix_text.len();
        let mut job = LayoutJob::simple_singleline(
            String::new(),
            FontId::monospace(metrics::BODY_SIZE),
            color(palette.text),
        );
        job.sections.clear();
        append_fragment(
            &mut job,
            document_layout(document, prefix_text, prefix.start, palette, false),
        );
        job.append(
            composed,
            0.,
            TextFormat {
                font_id: FontId::monospace(metrics::BODY_SIZE),
                color: color(palette.text),
                ..Default::default()
            },
        );
        append_fragment(
            &mut job,
            document_layout(document, suffix_text, suffix.start, palette, false),
        );
        let global = line.chars.start..line.chars.start + composed_columns;
        let caret = (visual == self.caret_row()).then(|| {
            prefix_columns
                + self
                    .caret_char()
                    .saturating_sub(global.start)
                    .min(composed_columns)
        });
        let active = self.preview.active.as_ref().and_then(|range| {
            let overlap = range.start.max(global.start)..range.end.min(global.end);
            (!overlap.is_empty()).then(|| {
                prefix_columns + overlap.start - global.start
                    ..prefix_columns + overlap.end - global.start
            })
        });
        Some(ProjectedLine {
            galley: painter.layout_job(
                super::super::typography::Typography::from_context(painter.ctx()).scale_job(job),
            ),
            prefix,
            suffix,
            prefix_columns,
            composed_columns,
            replacement_start: self.selected.start,
            replacement_end: self.selected.end,
            final_line: index + 1 == self.lines.len(),
            caret,
            caret_visible: self.preview.active.as_ref().is_some_and(Range::is_empty),
            active,
        })
    }
}

fn bounded_columns(text: &str, columns: usize) -> &str {
    text.char_indices()
        .nth(columns)
        .map_or(text, |(byte, _)| &text[..byte])
}

pub(in crate::ui::editor) struct ProjectedLine {
    pub galley: Arc<Galley>,
    prefix: Range<usize>,
    suffix: Range<usize>,
    prefix_columns: usize,
    composed_columns: usize,
    replacement_start: usize,
    replacement_end: usize,
    final_line: bool,
    caret: Option<usize>,
    caret_visible: bool,
    active: Option<Range<usize>>,
}

impl ProjectedLine {
    fn inset() -> f32 {
        f32::from(gutter::TEXT_INSET)
    }

    pub fn width(&self) -> f32 {
        Self::inset() + self.galley.size().x + 8.
    }

    pub fn origin(&self, row: Rect) -> Pos2 {
        row.left_center() + vec2(Self::inset(), -self.galley.size().y * 0.5)
    }

    fn x(&self, column: usize) -> f32 {
        self.galley.pos_from_cursor(CCursor::new(column)).left()
    }

    pub fn caret_x(&self) -> Option<f32> {
        self.caret.map(|column| Self::inset() + self.x(column))
    }

    pub fn source_hit(&self, document: &PreviewText, position: Pos2, origin: Pos2) -> usize {
        let column = self.galley.cursor_from_pos(position - origin).index.0;
        if column < self.prefix_columns {
            self.prefix.start + bounded_columns(&document.text[self.prefix.clone()], column).len()
        } else if column < self.prefix_columns + self.composed_columns {
            // Виртуальные символы отсутствуют в Workspace; щелчок
            // отменяет композицию у исходного начала замены.
            self.replacement_start
        } else if self.final_line {
            self.suffix.start
                + bounded_columns(
                    &document.text[self.suffix.clone()],
                    column.saturating_sub(self.prefix_columns + self.composed_columns),
                )
                .len()
        } else {
            self.replacement_start
        }
    }

    pub fn source_boundary(&self) -> usize {
        if !self.prefix.is_empty() {
            self.prefix.start
        } else if self.final_line {
            self.replacement_end
        } else {
            self.replacement_start
        }
    }

    pub fn paint(
        &self,
        ui: &Ui,
        row: Rect,
        clip: Rect,
        owner: Id,
        restart: bool,
        palette: &EditorPalette,
    ) -> Option<Rect> {
        let painter = ui.painter_at(clip);
        let origin = self.origin(row);
        painter.galley(origin, self.galley.clone(), color(palette.text));
        let range = self.prefix_columns..self.prefix_columns + self.composed_columns;
        let y = origin.y + self.galley.size().y;
        let draw = |range: Range<usize>, stroke: Stroke| {
            if !range.is_empty() {
                painter.line_segment(
                    [
                        pos2(origin.x + self.x(range.start), y),
                        pos2(origin.x + self.x(range.end), y),
                    ],
                    stroke,
                );
            }
        };
        let visuals = &ui.visuals().ime_composition;
        if let Some(active) = &self.active {
            draw(range.start..active.start, visuals.inactive_underline_stroke);
            draw(active.clone(), visuals.active_underline_stroke);
            draw(active.end..range.end, visuals.inactive_underline_stroke);
        } else {
            draw(range, visuals.inactive_underline_stroke);
        }
        let column = self.caret?;
        let rect = Rect::from_min_size(
            pos2(origin.x + self.x(column), row.top()),
            vec2(
                metrics::EDITOR_CARET_WIDTH,
                super::super::typography::Typography::from_context(ui.ctx()).line_height(),
            ),
        );
        if self.caret_visible {
            caret::paint_virtual(
                ui,
                owner.with("ime-projection"),
                column,
                (rect, origin.x),
                clip,
                restart,
                color(palette.caret),
            );
        }
        Some(rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ISLAND_DARK;
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::{Context, RawInput};
    use std::path::Path;

    #[test]
    fn multiline_replacement_keeps_prefix_suffix_source_rows_and_exact_hit() {
        let document = PreviewText::for_path(
            "before\nfirst old\nmiddle\nlast tail\nafter\n".into(),
            Path::new("x.txt"),
        );
        let start = document.text.find("old").unwrap();
        let end = document.text.find(" tail").unwrap();
        let mut preview = Preview::default();
        preview.update("Ж\r\n🐈\n字", Some(2..2));
        let p = Projection::new(
            &document,
            Selection {
                anchor: end,
                head: start,
            },
            preview,
        )
        .unwrap();
        assert_eq!(p.row_count(), document.line_count());
        assert_eq!(p.source_row(0), Some(0));
        assert_eq!(p.source_row(4), Some(4));
        assert_eq!(p.caret_row(), 2);
        let ctx = Context::default();
        ctx.run_headless_ui(RawInput::default(), |ui| {
            let palette = &ISLAND_DARK.editor;
            let a = p.layout(ui.painter(), &document, 1, palette).unwrap();
            let b = p.layout(ui.painter(), &document, 2, palette).unwrap();
            let c = p.layout(ui.painter(), &document, 3, palette).unwrap();
            assert_eq!(a.galley.text(), "first Ж");
            assert_eq!(b.galley.text(), "🐈");
            assert_eq!(c.galley.text(), "字 tail");
            let row = Rect::from_min_size(pos2(40., 70.), vec2(350., 22.));
            let origin = c.origin(row);
            let at = c.x(2); // first suffix char
            assert_eq!(
                c.source_hit(
                    &document,
                    pos2(origin.x + at, origin.y + c.galley.size().y / 2.),
                    origin
                ),
                end + 1
            );
            let origin = a.origin(row);
            assert_eq!(
                a.source_hit(
                    &document,
                    pos2(origin.x + a.x(1), origin.y + a.galley.size().y / 2.),
                    origin
                ),
                document.line_range(1).start + 1
            );
            assert!(b.caret_x().is_some() && a.caret_x().is_none() && c.caret_x().is_none());
        })
        .drop_without_applying_deltas();
        assert!(document.text.contains("middle\nlast"));
    }

    #[test]
    fn source_hit_at_join_is_snapped_to_original_grapheme_and_does_not_use_preedit_bytes() {
        use crate::ui::editor::surface::pointer::Hit;
        let document =
            PreviewText::for_path("prefix old\nend е\u{301}z".into(), Path::new("x.txt"));
        let start = document.text.find("old").unwrap();
        let end = document.text.find("е\u{301}").unwrap();
        let mut preview = Preview::default();
        preview.update("Ж", Some(1..1));
        let p = Projection::new(
            &document,
            Selection {
                anchor: start,
                head: end,
            },
            preview,
        )
        .unwrap();
        let ctx = Context::default();
        ctx.run_headless_ui(RawInput::default(), |ui| {
            let row = p
                .layout(ui.painter(), &document, 0, &ISLAND_DARK.editor)
                .unwrap();
            let origin = pos2(40., 70.);
            let inside = pos2(
                origin.x + row.x(row.prefix_columns + row.composed_columns + 1),
                origin.y + row.galley.size().y * 0.5,
            );
            let raw = row.source_hit(&document, inside, origin);
            let resolved = Hit::from_projected(&document, raw, false).byte;
            assert!(resolved == end || resolved == end + "е\u{301}".len());
            assert_eq!(
                Hit::from_projected(&document, end + "е".len(), false).byte,
                end
            );
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn selection_across_twenty_thousand_rows_keeps_only_bounded_preedit_and_index_mapping() {
        let source = format!(
            "head old\n{}end tail\nremaining\n",
            "unchanged\n".repeat(20_000)
        );
        let document = PreviewText::for_path(source, Path::new("x.txt"));
        let mut preview = Preview::default();
        preview.update("x\ny", Some(0..1));
        let p = Projection::new(
            &document,
            Selection {
                anchor: 5,
                head: document.text.find(" tail").unwrap(),
            },
            preview,
        )
        .unwrap();
        assert_eq!(p.lines.len(), 2);
        assert!(p.preview.text.len() <= 2048);
        assert_eq!(p.row_count(), 4);
        assert_eq!(p.source_row(2), Some(document.line_count() - 2));
        assert_eq!(p.source_row(3), Some(document.line_count() - 1));
    }
}
