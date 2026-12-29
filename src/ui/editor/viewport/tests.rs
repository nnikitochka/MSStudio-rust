use crate::ui::test_support::HeadlessContextExt;
use std::path::Path;

use eframe::egui::{Context, RawInput, Sense, ViewportId};

use crate::{localization::Localization, theme::ISLAND_DARK, ui::Studio};

use super::*;

#[test]
fn eof_tail_uses_actual_last_row_and_excludes_gutter_and_floating_bars() {
    let inner = Rect::from_min_max(pos2(80., 30.), pos2(420., 300.));
    let clip = Rect::from_min_max(pos2(85., 35.), pos2(400., 290.));
    let strip = metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET;
    assert!(eof_tail(None, inner, vec2(100., 40.), clip).is_none());
    assert!(eof_tail(Some(300.), inner, vec2(100., 400.), clip).is_none());
    let ordinary = eof_tail(Some(76.), inner, vec2(100., 45.), clip).unwrap();
    assert_eq!(ordinary, clip.with_min_y(76.));
    let wrapped_bottom = 156.;
    let scrolling = eof_tail(Some(wrapped_bottom), inner, vec2(700., 500.), inner).unwrap();
    assert_eq!(scrolling.min, pos2(80., wrapped_bottom));
    assert_eq!(
        scrolling.max,
        pos2(inner.right() - strip, inner.bottom() - strip)
    );
    assert!(!scrolling.contains(pos2(60., 250.)));
    assert!(!scrolling.contains(pos2(300., 299.)));
    assert!(!scrolling.contains(pos2(419., 200.)));
}

#[test]
fn scrolling_to_real_bottom_keeps_last_row_and_blank_hit_above_horizontal_bar() {
    let doc = PreviewText::for_path("long line\n".repeat(90), Path::new("x.yml"));
    for scale in [1., 1.25, 2.] {
        for viewport_height in [260., 35.] {
            frame(scale, |ui| {
                let rect = Rect::from_min_size(pos2(20., 25.), vec2(440., viewport_height));
                let viewport = Viewport::new(ui, rect, doc.line_count(), &ISLAND_DARK.editor);
                let height = viewport.gutter.content().height();
                let rows_height = doc.line_count() as f32 * metrics::EDITOR_LINE_HEIGHT;
                let maximum = max_scroll_y(rows_height, height, Typography::from_context(ui.ctx()));
                let (mut child, area) =
                    viewport.scroller(ui, "test-bottom-inset", Id::unique("bottom-test"), None);
                let mut last = None;
                let output = viewport.show(
                    ui,
                    &mut child,
                    area.scroll_offset(vec2(0., maximum)),
                    &doc,
                    900.,
                    |content, rows| {
                        for index in rows {
                            let (row, _) = document_row(
                                content,
                                900.,
                                metrics::EDITOR_LINE_HEIGHT,
                                Sense::click_and_drag(),
                            );
                            if index + 1 == doc.line_count() {
                                last = Some(row.bottom());
                            }
                        }
                    },
                );
                let end = last.expect("last actual row is rendered at the new scroll end");
                assert!(
                    (output.content_size.y
                        - content_height(rows_height, height, Typography::from_context(ui.ctx())))
                    .abs()
                        <= 1.1
                );
                assert!((output.state.clamped_offset().y - maximum).abs() <= 1.1);
                assert!(
                    (output.inner_rect.bottom()
                        - end
                        - f32::from(scroll::editor_bottom_inset(height)))
                    .abs()
                        <= 1.5,
                    "scale {scale}, viewport {height}"
                );
                assert!((output.inner_rect.height() - height).abs() <= 1.1);
                assert!(output.content_size.x > output.inner_rect.width());
                let tail = eof_tail(
                    Some(end),
                    output.inner_rect,
                    output.content_size,
                    viewport.gutter.content(),
                )
                .unwrap();
                assert!((tail.top() - end).abs() <= 0.01);
                assert!(tail.bottom() < output.inner_rect.bottom());
            });
        }
    }
}

fn frame(scale: f32, draw: impl FnMut(&mut Ui)) {
    let context = Context::default();
    let _studio = Studio::demo(&context, Localization::russian(), false, false, false);
    let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(580., 340.))),
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&ViewportId::ROOT)
        .unwrap()
        .native_pixels_per_point = Some(scale);
    context
        .run_headless_ui(input, draw)
        .drop_without_applying_deltas();
}

#[test]
fn editor_text_scale_changes_glyphs_rows_and_hit_geometry_without_ui_zoom() {
    use msstudio::appearance::AppearanceScale;
    let doc = PreviewText::for_path("key: -1\nsecond: true".into(), Path::new("x.yml"));
    frame(1., |ui| {
        let rect = Rect::from_min_size(pos2(20., 25.), vec2(440., 260.));
        let original = Viewport::new(ui, rect, doc.line_count(), &ISLAND_DARK.editor);
        let line = VisualLine::layout(ui.painter(), &doc, 0, None, &ISLAND_DARK.editor, false);
        let zoom = ui.ctx().zoom_factor();
        Typography::apply(ui.ctx(), AppearanceScale::Percent150);
        let scaled = Viewport::new(ui, rect, doc.line_count(), &ISLAND_DARK.editor);
        let big = VisualLine::layout(ui.painter(), &doc, 0, None, &ISLAND_DARK.editor, false);
        assert_eq!(ui.ctx().zoom_factor(), zoom);
        assert_eq!(line.height(), 22.);
        assert_eq!(big.height(), 33.);
        assert!(scaled.cell_width > original.cell_width * 1.4);
        assert!(big.galley.size().x > line.galley.size().x * 1.4);
        assert_eq!(big.galley.job.sections[0].format.font_id.size, 19.5);
        let row = Rect::from_min_size(scaled.gutter.content().min, vec2(400., big.height()));
        let origin = big.origin(row, scaled.cell_width);
        let at = big.local_rect(5).unwrap();
        assert_eq!(big.hit(origin + at.left_center().to_vec2(), origin).0, 5);
        assert!(
            scaled.reveal_offset(50, 0., 100, 0.4).y > original.reveal_offset(50, 0., 100, 0.4).y
        );
    });
}

#[test]
fn shaped_coordinates_are_absolute_bytes_even_with_tabs_and_fallback() {
    let document = PreviewText::for_path(
        "# Заголовок\r\nemoji: Ж\t🚀!\r\n".into(),
        Path::new("test.yml"),
    );
    let palette = &ISLAND_DARK.editor;
    for scale in [1., 1.25, 1.75] {
        frame(scale, |ui| {
            let row = Rect::from_min_size(pos2(19.2, 73.6), vec2(220., 22.));
            let visual = VisualLine::layout(ui.painter(), &document, 1, None, palette, false);
            let origin = visual.origin(row, 8.);
            assert_eq!(&document.text[visual.range()], "emoji: Ж\t🚀!");
            for (column, expected) in document
                .line(1)
                .char_indices()
                .map(|(byte, _)| byte)
                .chain(std::iter::once(document.line(1).len()))
                .enumerate()
            {
                let byte = visual.range().start + expected;
                let x = visual.local_x(byte).unwrap();
                assert_eq!(
                    visual.hit(pos2(origin.x + x, row.center().y), origin),
                    (byte, column + 1)
                );
                assert_eq!(visual.caret_x(column + 1, 8.), Some(x + text_inset()));
            }
            let russian = document.text.find("Ж").unwrap();
            assert!(visual.local_x(russian + 1).is_none());
            let tab = document.text.find('\t').unwrap();
            assert!(
                visual.local_x(tab + 1).unwrap() - visual.local_x(tab).unwrap()
                    > visual.local_x(tab).unwrap() - visual.local_x(russian).unwrap()
            );
            let last = VisualLine::layout(ui.painter(), &document, 2, None, palette, false);
            let eof = document.text.len();
            assert_eq!(last.range(), eof..eof);
            assert_eq!(last.hit(pos2(123., 80.), origin), (eof, 1));
            assert_eq!(last.local_x(eof), Some(0.));
            assert_eq!(last.local_x(eof - 1), None);
        });
    }
}

#[test]
fn search_jump_keeps_a_match_far_into_a_long_unicode_line_visible() {
    let line = format!("{}needle{}", "Ж".repeat(20_000), "я".repeat(20_000));
    let document = PreviewText::for_path(format!("# test\n{line}\n"), Path::new("test.txt"));
    let target_column = 20_001;
    let window_column = window_start(target_column);
    frame(1.25, |ui| {
        let visual = VisualLine::layout(
            ui.painter(),
            &document,
            1,
            Some(target_column),
            &ISLAND_DARK.editor,
            false,
        );
        let range = visual.range();
        let origin = pos2(-819.2, 60.8);
        let y = origin.y + visual.galley.size().y * 0.5;
        assert_eq!(
            range.start,
            document.line_range(1).start + window_column * "Ж".len()
        );
        assert!(!visual.first_fragment() && visual.clipped_right);
        assert_eq!(
            visual.galley.text().chars().count(),
            MAX_PREVIEW_LINE_COLUMNS
        );
        let target = document.text.find("needle").unwrap();
        let x = visual.local_x(target).unwrap();
        assert_eq!(
            visual.hit(pos2(origin.x + x, y), origin),
            (target, target_column)
        );
        assert_eq!(visual.hit(pos2(origin.x - 100., y), origin).0, range.start);
        assert_eq!(
            visual
                .hit(pos2(origin.x + visual.galley.size().x + 100., y), origin)
                .0,
            range.end
        );
        assert!(range.end < document.line_range(1).end);
        assert!(visual.local_x(document.line_range(1).end).is_none());
        assert!(visual.caret_x(target_column, 8.).is_some());
    });
    assert_eq!(window_start(31), 0);
}

#[test]
fn bounded_candidate_long_line_keeps_a_single_coordinate_system() {
    use msstudio::editor_engine::{EditorBuffer, TextLimit};

    let source = format!("{}🐈\tneedle\nlast\n", "Ж".repeat(65_500));
    let buffer = EditorBuffer::new(source, TextLimit::default()).unwrap();
    let document = PreviewText::for_engine_snapshot(buffer.view().clone(), Path::new("long.txt"));
    let needle = document.text.find("needle").unwrap();
    let (_, column) = document.line_column(needle);
    assert!(column > MAX_PREVIEW_LINE_COLUMNS);
    frame(1.25, |ui| {
        let palette = &ISLAND_DARK.editor;
        let viewport = Viewport::new(ui, ui.max_rect().shrink(4.), document.line_count(), palette);
        let line = VisualLine::layout(ui.painter(), &document, 0, Some(column), palette, false);
        let x = line.local_x(needle).unwrap();
        assert!(line.first_fragment() && !line.clipped_right);
        assert_eq!(line.range(), document.line_range(0));
        let (saved_x, saved_range) = (x, line.range());
        assert!(line.caret_x(column, viewport.cell_width).unwrap() > 65_000.);
        let layout_at_start = VisualLine::layout(ui.painter(), &document, 0, None, palette, false);
        assert_eq!(layout_at_start.local_x(needle), Some(saved_x));
        assert_eq!(layout_at_start.range(), saved_range);

        // Та же строка после горизонтального скролла: hit-test
        // попадает в UTF-8 исходник, а не в начало условного окна.
        let origin = pos2(110. - x, 60.);
        let point = pos2(110., origin.y + line.galley.size().y * 0.5);
        assert_eq!(line.hit(point, origin), (needle, column));
        assert!(line.local_x(document.line_range(0).end).unwrap() + origin.x > 110.);

        let (mut child, area) =
            viewport.scroller(ui, "test-viewport", Id::unique("editor-long"), None);
        let output = viewport.show(
            ui,
            &mut child,
            area.scroll_offset(vec2(x - 110., 0.)),
            &document,
            width::measure(
                ui,
                Id::unique("measure-test"),
                &document,
                viewport.cell_width,
                palette,
                false,
                (1, 1),
            ),
            |row_ui, rows| {
                assert!(rows.len() <= document.line_count());
                for index in rows {
                    let visual = VisualLine::layout(
                        row_ui.painter(),
                        &document,
                        index,
                        None,
                        palette,
                        false,
                    );
                    row_ui.allocate_exact_size(
                        vec2(
                            visual.width(viewport.cell_width),
                            metrics::EDITOR_LINE_HEIGHT,
                        ),
                        Sense::hover(),
                    );
                }
            },
        );
        assert!(output.state.clamped_offset().x > 65_000.);
    });
}

#[test]
fn row_interaction_fills_viewport_without_extending_extent() {
    let doc = PreviewText::for_path("key: true\nother: false".into(), Path::new("x.yml"));
    for scale in [1.0, 1.25, 1.35] {
        frame(scale, |ui| {
            let viewport = Viewport::new(
                ui,
                Rect::from_min_size(pos2(19.2, 31.7), vec2(613.4, 260.)),
                doc.line_count(),
                &ISLAND_DARK.editor,
            );
            let width = width::measure(
                ui,
                Id::unique("short-test"),
                &doc,
                viewport.cell_width,
                &ISLAND_DARK.editor,
                false,
                (1, 1),
            );
            let (mut child, area) =
                viewport.scroller(ui, "test-viewport", Id::unique("short-test"), None);
            let out = viewport.show(ui, &mut child, area, &doc, width, |ui, rows| {
                for _ in rows {
                    let (row, response) = document_row(
                        ui,
                        width,
                        metrics::EDITOR_LINE_HEIGHT,
                        Sense::click_and_drag(),
                    );
                    assert!(row.right() >= ui.clip_rect().right());
                    assert!(response.rect.right() >= ui.clip_rect().right());
                }
            });
            assert!(
                out.content_size.x < out.inner_rect.width(),
                "{scale} {:?}",
                out.content_size
            );
            assert_eq!(out.state.clamped_offset().x, 0.);
        });
    }
}

#[test]
fn viewport_layout_visits_only_visible_rows_at_a_distant_scroll_offset() {
    let source = format!("# {}\n", "аб".repeat(128)) + &"small: true\n".repeat(30_000);
    let document = PreviewText::for_path(source, Path::new("test.txt"));
    let range_start = 26_000;
    frame(1.25, |ui| {
        let rect = ui.max_rect().shrink(4.);
        let viewport = Viewport::new(ui, rect, document.line_count(), &ISLAND_DARK.editor);
        let gutter = viewport.gutter.hit_rect(rect);
        let offset = vec2(195., range_start as f32 * metrics::EDITOR_LINE_HEIGHT);
        let (mut child, area) = viewport.scroller(ui, "test-viewport", Id::unique("large"), None);
        let output = viewport.show(
            ui,
            &mut child,
            area.scroll_offset(offset),
            &document,
            width::measure(
                ui,
                Id::unique("measure-test"),
                &document,
                viewport.cell_width,
                &ISLAND_DARK.editor,
                false,
                (1, 1),
            ),
            |row_ui, rows| {
                assert!(rows.start.abs_diff(range_start) <= 1, "{rows:?}");
                assert!(rows.len() < 30, "{rows:?}");
                assert!(row_ui.clip_rect().left() >= gutter.right());
                for _ in rows {
                    row_ui.allocate_exact_size(
                        vec2(800., metrics::EDITOR_LINE_HEIGHT),
                        Sense::hover(),
                    );
                }
            },
        );
        assert!(output.state.clamped_offset().x > 0.);
        assert!(output.state.clamped_offset().y > 500_000.);
        assert_eq!(viewport.gutter.hit_rect(rect), gutter);
    });
}
