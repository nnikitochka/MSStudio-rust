//! Горизонтальный extent обычного редактора принадлежит всей текущей
//! ревизии, а не набору строк, случайно попавших в область просмотра.

use std::sync::{Arc, Weak};

use eframe::egui::{FontId, Id, Ui};
use msstudio::editor_engine::Revision;

use crate::{
    theme::EditorPalette,
    workspace::{PreviewText, TextSource},
};

use super::{END_PADDING, MAX_PREVIEW_LINE_COLUMNS, VisualLine, full_rows, text_inset};

#[derive(Clone)]
enum Source {
    Buffer(Revision),
    Static(Weak<str>),
}

impl Source {
    fn new(document: &PreviewText) -> Self {
        match &document.text {
            TextSource::Buffer(snapshot) => Self::Buffer(snapshot.revision()),
            TextSource::Static(text) => Self::Static(Arc::downgrade(text)),
        }
    }

    fn matches(&self, document: &PreviewText) -> bool {
        match (self, &document.text) {
            (Self::Buffer(revision), TextSource::Buffer(snapshot)) => {
                *revision == snapshot.revision()
            }
            (Self::Static(previous), TextSource::Static(text)) => {
                previous.ptr_eq(&Arc::downgrade(text))
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Layout {
    scale: u32,
    text_scale: u32,
    syntax: usize,
    markdown: usize,
    demo: bool,
    numeric: bool,
}

impl Layout {
    fn new(ui: &Ui, document: &PreviewText, demo: bool) -> Self {
        Self {
            scale: ui.pixels_per_point().to_bits(),
            text_scale: super::Typography::from_context(ui.ctx()).factor().to_bits(),
            syntax: document
                .highlight_analysis()
                .map_or(0, |value| std::ptr::from_ref(value) as usize),
            markdown: document
                .markdown()
                .map_or(0, |value| std::ptr::from_ref(value) as usize),
            demo,
            numeric: super::super::numeric_preview::enabled(ui.ctx()),
        }
    }
}

#[derive(Clone)]
struct CachedWidth {
    owner: Id,
    source: Source,
    layout: Layout,
    width: f32,
}

#[derive(Clone)]
struct FoldedWidth {
    owner: Id,
    projection: Weak<msstudio::folding::FoldProjection>,
    layout: Layout,
    group_list_rows: bool,
    width: f32,
}

/// Same fixed-column optimization as ordinary width; hidden physical rows
/// are never scanned or shaped. One scalar cached for the active projection.
pub(in crate::ui::editor) fn measure_folded(
    ui: &Ui,
    owner: Id,
    active: &crate::presentation::EditorDocument,
    cell: f32,
    palette: &EditorPalette,
    language: crate::localization::Localization,
) -> Option<f32> {
    let projection = super::super::folding::projection(active)?;
    let id = Id::unique("active-folded-extent");
    let layout = Layout::new(ui, &active.document, false);
    let group_list_rows = super::super::color_preview::group_list_rows(ui.ctx());
    if let Some(known) = ui.ctx().data(|data| data.get_temp::<FoldedWidth>(id))
        && known.owner == owner
        && known.layout == layout
        && known.group_list_rows == group_list_rows
        && known.projection.ptr_eq(&Arc::downgrade(projection))
    {
        return Some(known.width);
    }
    let mono = fixed_font(ui);
    let mut longest = None::<(usize, usize)>;
    let mut width = text_inset() + END_PADDING;
    let doc = &active.document;
    let actual = |row| {
        super::super::folding::layout_for_width(ui.painter(), active, row, palette, language)
            .width(cell)
    };
    let mut collapsed = projection.effective_regions().peekable();
    for row in 0..projection.line_count() {
        let physical = projection.physical_row(row).expect("valid visual row");
        let mut folded = false;
        while collapsed
            .peek()
            .is_some_and(|r| projection.visual_row(doc.line_index(r.range().start)) == Some(row))
        {
            collapsed.next();
            folded = true;
        }
        let columns = mono
            .then(|| {
                if !folded {
                    return projected_columns(doc, doc.line_range(physical), layout.numeric);
                }
                use msstudio::folding::RowPart;
                let projected = projection.row(super::super::folding::snapshot(active)?, row)?;
                projected.parts().try_fold(0usize, |sum, part| {
                    let columns = match part {
                        RowPart::Source(range) => projected_columns(doc, range, layout.numeric),
                        RowPart::Placeholder(region) => {
                            fixed_columns(&super::super::folding::label(language, &region.label))
                        }
                    }?;
                    Some(sum + columns)
                })
            })
            .flatten();
        if let Some(columns) = columns {
            if longest.is_none_or(|(previous, _)| columns > previous) {
                longest = Some((columns, row));
            }
        } else {
            width = width.max(actual(row));
        }
    }
    if let Some((_, row)) = longest {
        width = width.max(actual(row));
    }
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            id,
            FoldedWidth {
                owner,
                projection: Arc::downgrade(projection),
                layout,
                group_list_rows,
                width,
            },
        )
    });
    Some(width)
}

pub(in crate::ui::editor) fn clear(context: &eframe::egui::Context) {
    context.data_mut(|data| {
        data.remove::<CachedWidth>(Id::unique("active-document-extent"));
        data.remove::<FoldedWidth>(Id::unique("active-folded-extent"));
    });
}

/// Только одна активная ширина, без удержания прежнего содержимого или
/// глифов вкладок. Resize/scroll при той же ревизии ничего не измеряют.
pub(in crate::ui::editor) fn measure(
    ui: &Ui,
    owner: Id,
    document: &PreviewText,
    cell: f32,
    palette: &EditorPalette,
    demo: bool,
    caret: (usize, usize),
) -> f32 {
    let id = Id::unique("active-document-extent");
    let layout = Layout::new(ui, document, demo);
    let known = ui.ctx().data(|data| data.get_temp::<CachedWidth>(id));
    let width = if let Some(known) = known.filter(|known| {
        known.owner == owner && known.layout == layout && known.source.matches(document)
    }) {
        known.width
    } else {
        let width = measure_document(ui, document, cell, palette, demo);
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                id,
                CachedWidth {
                    owner,
                    source: Source::new(document),
                    layout,
                    width,
                },
            )
        });
        width
    };
    if !full_rows(document)
        && caret.1 > MAX_PREVIEW_LINE_COLUMNS
        && caret.0 > 0
        && caret.0 <= document.line_count()
    {
        // У патологического read-only preview другое окно длинной строки.
        // Остальная геометрия неизменна; полный огромный ряд не строим.
        width.max(
            VisualLine::layout(
                ui.painter(),
                document,
                caret.0 - 1,
                Some(caret.1),
                palette,
                demo,
            )
            .width(cell),
        )
    } else {
        width
    }
}

fn fixed_char(ch: char) -> bool {
    ch.is_ascii_graphic() || ch == ' ' || matches!(ch, 'А'..='я' | 'Ё' | 'ё')
}

/// JetBrains Mono NL: эти простые знаки имеют одинаковый advance, таб
/// равен четырём пробелам. Проверка шрифта оставляет корректный fallback,
/// если источник шрифта изменится. Сложные графемы измеряем реальной
/// раскладкой, а не числом Unicode-скаляров.
fn fixed_font(ui: &Ui) -> bool {
    let font = FontId::monospace(super::Typography::from_context(ui.ctx()).font_size());
    ui.fonts_mut(|fonts| {
        let cell = fonts.glyph_width(&font, 'M');
        cell > 0.
            && (' '..='~')
                .chain('А'..='я')
                .chain(['Ё', 'ё'])
                .all(|ch| (fonts.glyph_width(&font, ch) - cell).abs() <= 0.001)
    })
}

fn fixed_columns(source: &str) -> Option<usize> {
    source.chars().try_fold(0, |n, ch| {
        if ch == '\t' {
            Some(n + 4)
        } else if fixed_char(ch) {
            Some(n + 1)
        } else {
            None
        }
    })
}

fn projected_columns(
    document: &PreviewText,
    range: std::ops::Range<usize>,
    grouped: bool,
) -> Option<usize> {
    let raw = fixed_columns(&document.text[range.clone()])?;
    let extra = if grouped {
        super::super::numeric_preview::separator_count(
            document,
            range,
            super::super::numeric_preview::Reveal::default(),
        )
    } else {
        0
    };
    Some(raw + extra)
}

fn measure_document(
    ui: &Ui,
    document: &PreviewText,
    cell: f32,
    palette: &EditorPalette,
    demo: bool,
) -> f32 {
    let mono = fixed_font(ui);
    let mut longest = None::<(usize, usize)>;
    let mut width = text_inset() + END_PADDING;
    let actual =
        |row| VisualLine::layout(ui.painter(), document, row, None, palette, demo).width(cell);
    let grouped = full_rows(document) && super::super::numeric_preview::enabled(ui.ctx());
    for row in 0..document.line_count() {
        let source = document.line(row);
        let source = if full_rows(document) {
            source
        } else {
            super::window(source, 0).0
        };
        if let Some(columns) = mono
            .then(|| {
                if grouped {
                    projected_columns(document, document.line_range(row), true)
                } else {
                    fixed_columns(source)
                }
            })
            .flatten()
        {
            if longest.is_none_or(|(previous, _)| columns > previous) {
                longest = Some((columns, row));
            }
        } else {
            width = width.max(actual(row));
        }
    }
    // Не умножаем округлённую ширину M на количество знаков: измеряем
    // самый длинный моноширинный ряд той же раскладкой, что и при paint.
    if let Some((_, row)) = longest {
        width = width.max(actual(row));
    }
    width
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    use crate::{localization::Localization, theme::ISLAND_DARK, ui::Studio};
    use eframe::egui::{Context, RawInput, ViewportId};
    use std::path::Path;

    #[test]
    fn stable_extent_measures_offscreen_tabs_unicode_and_shrinks_on_new_revision() {
        let context = Context::default();
        let _studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let source = format!(
            "{}\n# {}конец\n# {}",
            "key: 1\n".repeat(100),
            "\t".repeat(45),
            "漢😀".repeat(100)
        );
        use msstudio::editor_engine::{EditorBuffer, Replacement, Selection, TextLimit};
        let path = Path::new("x.yml");
        let mut buffer = EditorBuffer::new(source, TextLimit::default()).unwrap();
        let root = PreviewText::for_engine_snapshot(buffer.view().clone(), path);
        assert!(root.line_count() > 100 && root.text.contains('\t'));
        let tabs = PreviewText::for_path(
            format!(
                "{}\nkey: true # {} widest",
                "v: 123\n".repeat(103),
                "\t".repeat(45)
            ),
            path,
        );
        let len = buffer.text().len();
        let revision = buffer.revision();
        buffer
            .apply(
                revision,
                &[Replacement {
                    range: 0..len,
                    text: "x: 1",
                }],
                &[Selection::caret(0)],
                0,
            )
            .unwrap();
        let small = PreviewText::for_engine_snapshot(buffer.view().clone(), path);
        assert!(!root.text.same_identity(&small.text));
        for scale in [1.0, 1.25, 1.35] {
            let mut raw = RawInput::default();
            raw.viewports
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            context
                .run_headless_ui(raw, |ui| {
                    let p = &ISLAND_DARK.editor;
                    let cell = ui
                        .painter()
                        .layout_no_wrap(
                            "M".into(),
                            FontId::monospace(crate::theme::metrics::BODY_SIZE),
                            eframe::egui::Color32::WHITE,
                        )
                        .size()
                        .x;
                    let reference = |document: &PreviewText| {
                        (0..document.line_count())
                            .map(|row| {
                                VisualLine::layout(ui.painter(), document, row, None, p, false)
                                    .width(cell)
                            })
                            .fold(0., f32::max)
                    };
                    assert!(fixed_font(ui), "bundled Mono metrics at {scale}");
                    let owner = Id::unique("test");
                    let tab_width = measure(ui, owner, &tabs, cell, p, false, (1, 1));
                    assert_eq!(tab_width, reference(&tabs));
                    assert!(tab_width > 600.);
                    let wide = measure(ui, owner, &root, cell, p, false, (1, 1));
                    assert_eq!(wide, reference(&root));
                    assert!(wide > 600.);
                    assert_eq!(measure(ui, owner, &root, cell, p, false, (2, 1)), wide);
                    let shortened = measure(ui, owner, &small, cell, p, false, (1, 1));
                    assert_eq!(shortened, reference(&small));
                    assert!(shortened < 80.);
                })
                .drop_without_applying_deltas();
        }
    }

    #[test]
    fn grouping_changes_cached_extent_for_same_document_and_caret_does_not_rescan() {
        let context = Context::default();
        let _studio = crate::ui::Studio::demo(
            &context,
            crate::localization::Localization::russian(),
            false,
            false,
            false,
        );
        let (_, active) = crate::ui::editor::test_fixture::editor(
            "number: 1234567890123456789\n#abcdefghijklmnopqrstuvwx\n",
            "x.yml",
            true,
        );
        let owner = Id::unique("numeric-extent");
        let measure_current = |grouped: bool| {
            crate::ui::widgets::apply_appearance(
                &context,
                msstudio::appearance::AppearanceSettings {
                    group_numeric_literals: grouped,
                    ..Default::default()
                },
            );
            let mut width = 0.;
            context
                .run_headless_ui(RawInput::default(), |ui| {
                    let p = &ISLAND_DARK.editor;
                    let cell = ui
                        .painter()
                        .layout_no_wrap(
                            "M".into(),
                            FontId::monospace(crate::theme::metrics::BODY_SIZE),
                            eframe::egui::Color32::WHITE,
                        )
                        .size()
                        .x;
                    width = measure(ui, owner, &active.document, cell, p, false, (1, 1));
                    let reference = (0..active.document.line_count())
                        .map(|row| {
                            VisualLine::layout(ui.painter(), &active.document, row, None, p, false)
                                .width(cell)
                        })
                        .fold(0., f32::max);
                    assert_eq!(width, reference);
                    assert_eq!(
                        measure(ui, owner, &active.document, cell, p, false, (1, 12)),
                        width
                    );
                })
                .drop_without_applying_deltas();
            width
        };
        let grouped = measure_current(true);
        let raw = measure_current(false);
        assert!(grouped > raw);
        assert_eq!(measure_current(true), grouped);
    }
}
