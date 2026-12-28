//! Подсвечиваем только два реальных глифа из индекса. Не меняем галлею,
//! отступы, выделение или историю ввода ради движения каретки.

use std::ops::Range;

use eframe::egui::{
    Color32, FontFamily, FontId, Galley, Painter, Pos2, Rect, epaint::text::CharIndex, pos2,
};

use crate::{theme::EditorPalette, workspace::PreviewText};

use super::color;

pub(in crate::ui) const BOLD_BRACE_FONT: &str = "jetbrains-mono-reference-brace-bold";

pub(super) struct BracePaint<'a> {
    document: &'a PreviewText,
    token: usize,
    mate: Option<usize>,
    palette: &'a EditorPalette,
}

impl<'a> BracePaint<'a> {
    pub(super) fn new(
        document: &'a PreviewText,
        caret: (usize, usize),
        palette: &'a EditorPalette,
    ) -> Option<Self> {
        let (token, mate) = document.adjacent_brace(caret.0, caret.1)?;
        Some(Self {
            document,
            token,
            mate,
            palette,
        })
    }

    fn offsets(&self) -> impl Iterator<Item = usize> {
        std::iter::once(self.token).chain(self.mate)
    }

    pub(super) fn preview_row(
        &self,
        painter: &Painter,
        galley: &Galley,
        origin: Pos2,
        visible: Range<usize>,
        full_row: Rect,
        search: Option<(&[Range<usize>], Option<usize>)>,
    ) {
        for byte in self.offsets().filter(|byte| visible.contains(byte)) {
            let column = self.document.text[visible.start..byte].chars().count();
            let found = search.and_then(|(ranges, _)| {
                let i = ranges.partition_point(|range| range.end <= byte);
                ranges
                    .get(i)
                    .filter(|range| range.contains(&byte))
                    .map(|_| i)
            });
            let background = match found {
                Some(i) if search.is_some_and(|(_, selected)| selected == Some(i)) => None,
                Some(_) => Some(color(self.palette.find_result)),
                None => Some(color(self.palette.current_line)),
            };
            self.cell(
                painter,
                galley,
                origin,
                (0, column, byte - visible.start),
                background,
                Some(full_row),
            );
        }
    }

    pub(super) fn folded_row(
        &self,
        painter: &Painter,
        visual: &super::viewport::VisualLine,
        origin: Pos2,
        row: Rect,
        search: Option<(&[Range<usize>], Option<usize>)>,
    ) {
        let Some(map) = visual.fold_map() else { return };
        let galley = &visual.galley;
        for byte in self.offsets() {
            let Some(index) = map.source_glyph_index(byte, galley.text()) else {
                continue;
            };
            let Some((local_byte, _)) = galley.text().char_indices().nth(index) else {
                continue;
            };
            let cursor = galley.layout_from_cursor(eframe::egui::text::CCursor::new(index));
            let selected = search.and_then(|(ranges, _)| {
                let i = ranges.partition_point(|r| r.end <= byte);
                ranges.get(i).filter(|r| r.contains(&byte)).map(|_| i)
            });
            let bg = match selected {
                Some(i) if search.is_some_and(|(_, selected)| selected == Some(i)) => None,
                Some(_) => Some(color(self.palette.find_result)),
                None => Some(color(self.palette.current_line)),
            };
            self.cell(
                painter,
                galley,
                origin,
                (cursor.row, cursor.column.0, local_byte),
                bg,
                (!visual.is_markdown()).then_some(row),
            );
        }
    }

    fn cell(
        &self,
        painter: &Painter,
        galley: &Galley,
        origin: Pos2,
        (index, column, local_byte): (usize, usize, usize),
        background: Option<Color32>,
        full_row: Option<Rect>,
    ) {
        let Some(row) = galley.rows.get(index) else {
            return;
        };
        let Some(glyph) = row.glyphs.get(column) else {
            return;
        };
        if !matches!(glyph.chr, '[' | ']' | '{' | '}' | '(' | ')')
            || galley.job.text.as_bytes().get(local_byte).copied() != Some(glyph.chr as u8)
        {
            return;
        }
        let left = origin.x + row.pos.x + row.x_offset(CharIndex(column));
        let right = origin.x + row.pos.x + row.x_offset(CharIndex(column + 1));
        let y = origin.y + row.pos.y;
        let cell = Rect::from_min_max(
            pos2(left, full_row.map_or(y, |r| r.top())),
            pos2(right, full_row.map_or(y + row.height(), |r| r.bottom())),
        );
        let clip = cell.intersect(painter.clip_rect());
        if !clip.is_positive() {
            return;
        }
        let painter = painter.with_clip_rect(clip);
        let matched = self.mate.is_some();
        let fg = if matched {
            let sections = &galley.job.sections;
            let local_byte = eframe::egui::text::ByteIndex(local_byte);
            let index = sections.partition_point(|section| section.byte_range.end <= local_byte);
            sections
                .get(index)
                .filter(|section| section.byte_range.contains(&local_byte))
                .map_or(color(self.palette.text), |section| section.format.color)
        } else {
            color(self.palette.brace_unmatched)
        };
        let font = if matched {
            FontId::new(
                super::typography::Typography::from_context(painter.ctx()).font_size(),
                FontFamily::Name(BOLD_BRACE_FONT.into()),
            )
        } else {
            FontId::monospace(
                super::typography::Typography::from_context(painter.ctx()).font_size(),
            )
        };
        let overlay = painter.layout_no_wrap(glyph.chr.to_string(), font, fg);
        let Some(replacement) = overlay.rows.first().and_then(|row| row.glyphs.first()) else {
            return;
        };
        // Один глиф перерисовывается в той же ячейке и с прежней
        // базовой линией. Кернинг/лигатуры не затрагиваются.
        if matched {
            painter.rect_filled(cell, 0., color(self.palette.brace_matched));
        } else if let Some(background) = background {
            painter.rect_filled(cell, 0., background);
        }
        let baseline = origin + row.pos.to_vec2() + glyph.pos.to_vec2();
        let glyph_origin = baseline - overlay.rows[0].pos.to_vec2() - replacement.pos.to_vec2();
        painter.galley(glyph_origin, overlay, fg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    use crate::{
        localization::Localization, presentation::EditorDocument, theme::ISLAND_DARK, ui::Studio,
        workspace::FileId,
    };
    use eframe::egui::{Context, FullOutput, RawInput, Shape, ViewportId, vec2};

    const SOURCE: &str = "{\n  \"ключ\": [\n    1,\n    2\n  ]\n}";
    fn editor_document(source: &str, caret: (usize, usize)) -> EditorDocument {
        let buffer = msstudio::editor_engine::EditorBuffer::new(
            source.into(),
            msstudio::editor_engine::TextLimit::default(),
        )
        .unwrap();
        let document = PreviewText::for_engine_snapshot(
            buffer.view().clone(),
            std::path::Path::new("test.json"),
        );
        let line = document.line_range(caret.0 - 1);
        let at = line.start
            + document.text[line.clone()]
                .char_indices()
                .nth(caret.1.saturating_sub(1))
                .map_or(line.len(), |(byte, _)| byte);
        EditorDocument {
            folding: None,
            nbt_edit: None,
            epoch: 1,
            id: FileId::Live(1),
            generation: 1,
            document_editable: true,
            editable: true,
            editor_buffer: Some(crate::presentation::BufferView {
                revision: buffer.revision(),
                caret_count: 1,
                primary: msstudio::editor_engine::Selection::caret(at),
                displayed_caret: at,
            }),
            document,
            caret,
            scroll: None,
            restore_scroll: false,
            reveal_caret: false,
        }
    }

    fn frame(
        ctx: &Context,
        studio: &Studio,
        doc: &EditorDocument,
        preview: bool,
        active: bool,
        scale: f32,
    ) -> FullOutput {
        let rect = Rect::from_min_size(pos2(13., 29.), vec2(460., 260.));
        let mut raw = RawInput {
            screen_rect: Some(rect.expand(20.)),
            focused: true,
            ..Default::default()
        };
        raw.viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(scale);
        ctx.run_headless_ui(raw, |ui| {
            let mut actions = Vec::new();
            if preview {
                let raw = EditorDocument {
                    folding: None,
                    nbt_edit: None,
                    epoch: doc.epoch,
                    id: doc.id,
                    generation: doc.generation,
                    document_editable: false,
                    editable: false,
                    editor_buffer: None,
                    document: doc.document.clone(),
                    caret: doc.caret,
                    scroll: doc.scroll,
                    restore_scroll: doc.restore_scroll,
                    reveal_caret: doc.reveal_caret,
                };
                assert!(
                    studio
                        .virtual_document(ui, rect, &raw, active, &mut actions)
                        .is_none()
                );
            } else {
                assert!(
                    studio
                        .virtual_document(ui, rect, doc, active, &mut actions)
                        .is_none_or(|result| result.is_ok_and(|input| input.commands.iter().all(
                            |command| matches!(
                                command,
                                crate::presentation::EditorInput::EndTyping
                            )
                        )))
                );
            }
        })
    }

    fn painted_cells(output: &FullOutput, fill: Color32) -> usize {
        output
            .shapes
            .iter()
            .filter(|shape| matches!(&shape.shape,Shape::Rect(r) if r.fill==fill))
            .count()
    }

    fn painted_bold(output: &FullOutput) -> Vec<&eframe::egui::epaint::TextShape> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text)
                    if text.galley.job.sections.first().is_some_and(|s| {
                        s.format.font_id.family == FontFamily::Name(BOLD_BRACE_FONT.into())
                    }) =>
                {
                    Some(text)
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn bracket_pairs_paint_only_visible_cells_and_keep_font_advance_in_editor_and_preview() {
        for preview in [false, true] {
            for scale in [1_f32, 1.25, 2.] {
                let ctx = Context::default();
                let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
                let line = SOURCE.lines().nth(1).unwrap();
                let column = line[..line.find('[').unwrap()].chars().count() + 1;
                let doc = editor_document(SOURCE, (2, column));
                let output = frame(&ctx, &studio, &doc, preview, true, scale);
                assert_eq!(
                    painted_cells(&output, color(ISLAND_DARK.editor.brace_matched)),
                    2
                );
                let bold = painted_bold(&output);
                assert_eq!(bold.len(), 2);
                assert_eq!(bold[0].galley.text(), "[");
                assert_eq!(bold[1].galley.text(), "]");
                for painted in bold {
                    let row = &painted.galley.rows[0];
                    let glyph = &row.glyphs[0];
                    let baseline = painted.pos + row.pos.to_vec2() + glyph.pos.to_vec2();
                    let aligned = output.shapes.iter().any(|shape| {
                        let Shape::Text(text) = &shape.shape else {
                            return false;
                        };
                        if text.galley.text() == painted.galley.text() {
                            return false;
                        }
                        text.galley.rows.iter().any(|row| {
                            row.glyphs.iter().any(|ordinary| {
                                ordinary.chr == glyph.chr
                                    && (ordinary.advance_width - glyph.advance_width).abs() < 0.01
                                    && (text.pos + row.pos.to_vec2() + ordinary.pos.to_vec2())
                                        .distance(baseline)
                                        < 0.2
                            })
                        })
                    });
                    assert!(aligned, "glyph baseline/advance must not move at {scale}");
                }
                let inactive = frame(&ctx, &studio, &doc, preview, false, scale);
                assert_eq!(
                    painted_cells(&inactive, color(ISLAND_DARK.editor.brace_matched)),
                    0
                );
                assert!(painted_bold(&inactive).is_empty());
            }
        }
    }

    #[test]
    fn unmatched_uses_foreground_only_and_projection_is_not_structural() {
        let ctx = Context::default();
        let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let source = r#"{"x":[}"#;
        let doc = editor_document(source, (1, source.find('[').unwrap() + 1));
        let output = frame(&ctx, &studio, &doc, false, true, 1.);
        assert_eq!(
            painted_cells(&output, color(ISLAND_DARK.editor.brace_matched)),
            0
        );
        assert!(output.shapes.iter().any(|shape|matches!(&shape.shape,Shape::Text(text)
            if text.galley.text()=="[" && text.galley.job.sections[0].format.color==color(ISLAND_DARK.editor.brace_unmatched))));
        let valid = editor_document(SOURCE, (1, 1));
        assert!(valid.document.adjacent_brace(1, 1).is_some());
        assert!(
            valid
                .document
                .projected_for_test("{".into())
                .adjacent_brace(1, 1)
                .is_none()
        );
    }

    #[test]
    fn mate_outside_viewport_is_indexed_but_not_painted() {
        let ctx = Context::default();
        let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let source = "{\n".to_owned()
            + &(0..100)
                .map(|i| format!("  \"k{i}\": 1,\n"))
                .collect::<String>()
            + "  \"last\": 2\n}";
        let doc = editor_document(&source, (1, 1));
        assert_eq!(
            doc.document.adjacent_brace(1, 1),
            Some((0, Some(source.len() - 1)))
        );
        for preview in [false, true] {
            let output = frame(&ctx, &studio, &doc, preview, true, 1.);
            assert_eq!(
                painted_cells(&output, color(ISLAND_DARK.editor.brace_matched)),
                1
            );
            assert_eq!(painted_bold(&output).len(), 1);
        }
    }

    #[test]
    fn nonempty_selection_suppresses_brace_highlight() {
        let ctx = Context::default();
        let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let mut doc = editor_document(SOURCE, (1, 1));
        assert_eq!(
            painted_cells(
                &frame(&ctx, &studio, &doc, false, true, 1.),
                color(ISLAND_DARK.editor.brace_matched)
            ),
            2
        );
        doc.editor_buffer.as_mut().unwrap().primary =
            msstudio::editor_engine::Selection { anchor: 0, head: 1 };
        assert_eq!(
            painted_cells(
                &frame(&ctx, &studio, &doc, false, true, 1.),
                color(ISLAND_DARK.editor.brace_matched)
            ),
            0
        );
    }
}
