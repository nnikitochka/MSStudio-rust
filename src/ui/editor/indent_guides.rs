//! Направляющая живёт под выделением/глифами и в том же viewport, что текст.

use eframe::egui::{Color32, Rect, Shape, Ui, pos2};

use crate::{
    theme::EditorPalette,
    workspace::{PreviewText, guides::IndentGuides},
};

use super::color;

pub(super) struct GuidePaint<'a> {
    guides: &'a IndentGuides,
    caret: Option<(u32, u32)>,
    cell: f32,
    scale: f32,
    normal: Color32,
    selected: Color32,
}

impl<'a> GuidePaint<'a> {
    pub(super) fn new(
        ui: &Ui,
        document: &'a PreviewText,
        cell: f32,
        caret: Option<(usize, usize)>,
        palette: &EditorPalette,
    ) -> Option<Self> {
        let guides = document.indent_guides()?;
        let caret = caret.and_then(|(line, column)| {
            let line = line.checked_sub(1)?;
            let column = column.checked_sub(1)?;
            if line >= document.line_count() {
                return None;
            }
            guides
                .caret_column(line, column, document.line(line))
                .map(|column| (line as u32, column))
        });
        Some(Self {
            guides,
            caret,
            cell,
            scale: ui.pixels_per_point(),
            normal: color(palette.gutter_divider),
            selected: color(palette.guide_active),
        })
    }

    pub(super) fn row(&self, index: usize, rect: Rect, clip: Rect, shapes: &mut Vec<Shape>) {
        self.paint_row(index, rect, clip, shapes, |column| {
            self.guides.can_draw(index, column)
        });
    }

    pub(super) fn projected_row(
        &self,
        index: usize,
        source: &str,
        rect: Rect,
        clip: Rect,
        shapes: &mut Vec<Shape>,
    ) {
        let (chars, width) = crate::workspace::guides::whitespace_width(source);
        self.paint_row(index, rect, clip, shapes, |column| {
            chars == source.len() || column <= width
        });
    }

    fn paint_row(
        &self,
        index: usize,
        rect: Rect,
        clip: Rect,
        shapes: &mut Vec<Shape>,
        can_draw: impl Fn(u32) -> bool,
    ) {
        let mut guides = self.guides.at(index).peekable();
        if guides.peek().is_none() {
            return;
        }
        // Не пересекаем реальный глиф на пустой/комментированной строке,
        // чей логический отступ выведен из соседей. У совсем пустой
        // строки виртуальное свободное пространство допустимо.
        let snap = |value: f32| (value * self.scale).round() / self.scale;
        let thickness = self.scale.round().max(1.) / self.scale;
        let top = snap(rect.top()).max(clip.top());
        let bottom = snap(rect.bottom()).min(clip.bottom());
        if top >= bottom {
            return;
        }
        // row.left() — начало текста, а не поля номеров.
        for guide in guides {
            if !can_draw(guide.column) {
                continue;
            }
            let x = snap(rect.left() + guide.column as f32 * self.cell - 2.);
            if x + thickness <= clip.left() || x >= clip.right() {
                continue;
            }
            let selected = self.caret.is_some_and(|(line, column)| {
                guide.header <= line && line < guide.end && column == guide.column
            });
            shapes.push(Shape::rect_filled(
                Rect::from_min_max(pos2(x, top), pos2(x + thickness, bottom)),
                0.,
                if selected { self.selected } else { self.normal },
            ));
        }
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
    use eframe::egui::{Context, FullOutput, RawInput, ViewportId, vec2};

    fn geometry(output: &FullOutput, fill: Color32) -> Vec<(Rect, Rect)> {
        fn visit(shape: &Shape, fill: Color32, clip: Rect, out: &mut Vec<(Rect, Rect)>) {
            match shape {
                Shape::Rect(shape) if shape.fill == fill => out.push((shape.rect, clip)),
                Shape::Vec(shapes) => {
                    for shape in shapes {
                        visit(shape, fill, clip, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, fill, clipped.clip_rect, &mut out);
        }
        out
    }

    #[test]
    fn unchanged_rows_paint_identically_during_pending_and_exact_analysis() {
        let path = std::path::Path::new("x.yml");
        let text = "root:\n  child:\n    value: 1\n    other: 2\n";
        let initial = PreviewText::for_path(text.into(), path);
        let pending = initial.projected_for_test(text.replace("value: 1", "value: 123").into());
        let exact = PreviewText::for_path(pending.text.to_string(), path);
        let context = Context::default();
        let _studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let palette = &ISLAND_DARK.editor;
        let mut baseline = None;
        for document in [&initial, &pending, &exact] {
            let frame = context.run_headless_ui(RawInput::default(), |ui| {
                let paint = GuidePaint::new(ui, document, 8., Some((2, 3)), palette).unwrap();
                for index in 0..document.line_count() {
                    let mut shapes = Vec::new();
                    let rect =
                        Rect::from_min_size(pos2(40., 20. + index as f32 * 22.), vec2(400., 22.));
                    if index == 2 && document.analysis().is_none() {
                        // Тот же отступ в виртуальной строке IME.
                        paint.projected_row(
                            index,
                            "    value: 123",
                            rect,
                            ui.clip_rect(),
                            &mut shapes,
                        );
                    } else {
                        paint.row(index, rect, ui.clip_rect(), &mut shapes);
                    }
                    ui.painter().extend(shapes);
                }
            });
            let shapes = geometry(&frame, color(palette.guide_active));
            assert_eq!(shapes.len(), 3);
            if let Some(expected) = &baseline {
                assert_eq!(&shapes, expected);
            } else {
                baseline = Some(shapes);
            }
        }
    }

    #[test]
    fn guides_are_below_text_clipped_to_editor_and_active_at_indent_column() {
        let source = "root:\n  child:\n    value: 1\n    # comment\n    other: 2\n  end: true";
        let rect = Rect::from_min_size(pos2(13., 29.), vec2(460., 260.));
        for preview in [false, true] {
            for scale in [1_f32, 1.25, 2.] {
                let context = Context::default();
                let studio = Studio::demo(&context, Localization::russian(), false, false, false);
                let buffer = msstudio::editor_engine::EditorBuffer::new(
                    source.into(),
                    msstudio::editor_engine::TextLimit::default(),
                )
                .unwrap();
                let parsed = PreviewText::for_engine_snapshot(
                    buffer.view().clone(),
                    std::path::Path::new("test.yml"),
                );
                let at = parsed.line_range(1).start + 2;
                let document = EditorDocument {
                    folding: None,
                    nbt_edit: None,
                    epoch: 1,
                    id: FileId::Live(1),
                    generation: 1,
                    document_editable: true,
                    editable: true,
                    editor_buffer: (!preview).then_some(crate::presentation::BufferView {
                        revision: buffer.revision(),
                        caret_count: 1,
                        primary: msstudio::editor_engine::Selection::caret(at),
                        displayed_caret: at,
                    }),
                    document: parsed,
                    caret: (2, 3),
                    scroll: None,
                    restore_scroll: false,
                    reveal_caret: false,
                };
                let frame = |active: bool| {
                    let mut raw = RawInput {
                        screen_rect: Some(rect.expand(20.)),
                        focused: true,
                        ..Default::default()
                    };
                    raw.viewports
                        .get_mut(&ViewportId::ROOT)
                        .unwrap()
                        .native_pixels_per_point = Some(scale);
                    context.run_headless_ui(raw, |ui| {
                        let mut actions = Vec::new();
                        if preview {
                            assert!(
                                studio
                                    .virtual_document(ui, rect, &document, active, &mut actions)
                                    .is_none()
                            );
                        } else {
                            assert!(
                                studio
                                    .virtual_document(ui, rect, &document, active, &mut actions)
                                    .is_none_or(|result| result.is_ok_and(|input| input
                                        .commands
                                        .iter()
                                        .all(|command| matches!(
                                            command,
                                            crate::presentation::EditorInput::EndTyping
                                        ))))
                            );
                        }
                    })
                };
                let output = frame(true);
                let shapes = geometry(&output, color(ISLAND_DARK.editor.guide_active));
                assert_eq!(shapes.len(), 3, "preview={preview}, scale={scale}");
                let x = shapes[0].0.left();
                for (guide, clip) in shapes {
                    assert_eq!(guide.left(), x);
                    assert!((guide.width() * scale - scale.round()).abs() < 0.01);
                    assert!(guide.left() >= clip.left());
                    assert!(guide.top() >= rect.top() && guide.bottom() <= rect.bottom());
                    assert!(clip.left() > rect.left());
                }
                let inactive = frame(false);
                assert!(geometry(&inactive, color(ISLAND_DARK.editor.guide_active)).is_empty());
                // Обычная направляющая и разделитель используют одну роль
                // схемы IDEA. Полноразмерное поле не принимаем за guide.
                let normal = geometry(&inactive, color(ISLAND_DARK.editor.gutter_divider));
                assert_eq!(
                    normal
                        .iter()
                        .filter(|(r, _)| r.height() < rect.height())
                        .count(),
                    3
                );
            }
        }
    }
}
