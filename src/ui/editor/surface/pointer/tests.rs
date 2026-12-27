use super::*;
use crate::ui::test_support::HeadlessContextExt;
use crate::{localization::Localization, theme::ISLAND_DARK, ui::Studio};
use eframe::egui::{Context, RawInput, ViewportId, pos2, vec2};
use std::path::Path;

#[test]
fn jitter_after_press_does_not_extend_but_real_drag_does() {
    let mut gesture = Gesture::default();
    let at = pos2(100., 110.);
    let jitter = pos2(102., 111.);
    let moved = pos2(110., 110.);
    // Повторная раскладка может вернуть другой байт даже под той же точкой.
    gesture.press(&Hit::test_at(7), at, 1., (0.5, 6.), false, true);
    assert!(gesture.move_to(&Hit::test_at(1), jitter, 6.).is_none());
    assert_eq!(gesture.lead(), Some(7));
    assert!(!gesture.has_drag_movement(jitter, 6.));
    assert!(gesture.release(jitter, 1.1, 6.));
    assert!(!gesture.dragging());
    assert!(gesture.move_to(&Hit::test_at(2), moved, 6.).is_none());

    gesture.press(&Hit::test_at(7), at, 2., (0.5, 6.), false, true);
    assert!(matches!(
        gesture.move_to(&Hit::test_at(9), moved, 6.),
        Some(EditorInput::SetCaret {
            byte: 9,
            extend: true
        })
    ));
    // После настоящего drag возвращение мыши к исходной точке тоже выделяет.
    assert!(matches!(
        gesture.move_to(&Hit::test_at(7), at, 6.),
        Some(EditorInput::SetCaret {
            byte: 7,
            extend: true
        })
    ));
    assert!(gesture.release(at, 2.1, 6.));
}

#[test]
fn captured_timer_preserves_lead_and_release_at_edge() {
    let mut gesture = Gesture::default();
    let rect = Rect::from_min_size(pos2(40., 70.), vec2(400., 260.));
    let start = pos2(100., 110.);
    let outside = pos2(100., 370.);
    gesture.press(&Hit::test_at(7), start, 1., (0.5, 6.), false, true);
    gesture.set_viewport(rect);
    assert!(gesture.scroll_moved(outside, rect, vec2(0., 0.), vec2(500., 2000.), 1.));
    assert_eq!(gesture.lead(), Some(7));
    assert_eq!(gesture.tick(1.05, true).y, 0);
    assert_eq!(gesture.tick(1.101, true).y, 3);
    assert!(gesture.preserve_timed_release(outside, rect));
    gesture.stop_scroll_axis(1);
    assert!(!gesture.timer_active());
    assert!(gesture.preserve_timed_release(outside, rect));
    assert!(gesture.release(outside, 1.2, 6.));
    assert!(gesture.tick(2., true).repaint.is_none());

    gesture.press(&Hit::test_at(7), start, 2., (0.5, 6.), false, true);
    gesture.set_viewport(rect);
    assert!(gesture.scroll_moved(outside, rect, vec2(0., 0.), vec2(500., 2000.), 2.));
    assert!(!gesture.scroll_moved(start, rect, vec2(0., 0.), vec2(500., 2000.), 2.01));
    assert!(!gesture.preserve_timed_release(start, rect));
    assert!(gesture.tick(5., true).repaint.is_none());
    gesture.set_viewport(rect.translate(vec2(1., 0.)));
    assert!(!gesture.dragging());
}

#[test]
fn word_and_line_timer_lead_is_the_snapped_caret() {
    let mut gesture = Gesture::default();
    let pos = pos2(100., 110.);
    let hit = Hit {
        byte: 3,
        word: 0..10,
        line: 0..20,
        gutter: false,
    };
    gesture.press(&hit, pos, 1., (0.5, 6.), false, true);
    gesture.release(pos, 1.01, 6.);
    gesture.press(&hit, pos, 1.1, (0.5, 6.), false, true);
    assert_eq!(gesture.lead(), Some(10));
    assert!(matches!(
        gesture.move_timed(&hit, pos, 6., -1),
        Some(EditorInput::SetSelection {
            anchor: 10,
            head: 0
        })
    ));
    assert_eq!(gesture.lead(), Some(0));
    gesture.cancel();
    let gutter = Hit {
        gutter: true,
        ..hit
    };
    gesture.press(&gutter, pos, 2., (0.5, 6.), false, true);
    assert_eq!(gesture.lead(), Some(20));
    assert!(matches!(
        gesture.move_timed(&gutter, pos, 6., -1),
        Some(EditorInput::SetSelection {
            anchor: 20,
            head: 0
        })
    ));
    assert_eq!(gesture.lead(), Some(0));
}

#[test]
fn blank_tail_is_canonical_eof_even_without_final_newline_or_with_unicode() {
    for source in ["", "tail", "ключ: 🚀е\u{301}", "first\nlast\n", "line\n\n"] {
        let document = PreviewText::for_path(source.into(), Path::new("a.yml"));
        let hit = Hit::eof(&document);
        assert_eq!(hit.byte, source.len());
        assert_eq!(hit.word, source.len()..source.len());
        assert_eq!(hit.line, source.len()..source.len());
        let mut gesture = Gesture::default();
        let from = pos2(70., 220.);
        assert!(matches!(
            gesture.press(&hit, from, 1., (0.3, 5.), false, true),
            EditorInput::SetCaret { byte, extend: false } if byte == source.len()
        ));
        assert!(matches!(
            gesture.move_to(&Hit::boundary(&document, 0, false), pos2(70., 40.), 5.),
            Some(EditorInput::SetCaret {
                byte: 0,
                extend: true
            })
        ));
    }
}

#[test]
fn numeric_sign_and_digits_share_actual_number_cell_across_formats_at_fractional_scale() {
    let ctx = Context::default();
    let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let mut input = RawInput::default();
    input
        .viewports
        .get_mut(&ViewportId::ROOT)
        .unwrap()
        .native_pixels_per_point = Some(1.25);
    ctx.run_headless_ui(input, |ui| {
        for (file, source) in [
            ("a.yml", "cooldown: -12\n"),
            ("a.toml", "cooldown = -12\n"),
            ("a.properties", "cooldown=-12  \n"),
            ("a.json", "{\"cooldown\": -12}\n"),
            ("a.conf", "cooldown = -12\n"),
        ] {
            let document = PreviewText::for_path(source.into(), Path::new(file));
            let visual =
                VisualLine::layout(ui.painter(), &document, 0, None, &ISLAND_DARK.editor, false);
            let row = Rect::from_min_size(pos2(19.2, 50.4), vec2(320., 22.));
            let origin = visual.origin(row, 8.);
            let start = source.find("-12").unwrap();
            for at in start..start + 3 {
                let x = (visual.local_x(at).unwrap() + visual.local_x(at + 1).unwrap()) * 0.5;
                let hit = Hit::from_visual(
                    &document,
                    &visual,
                    origin,
                    row,
                    pos2(origin.x + x, row.center().y),
                    0,
                    false,
                );
                assert_eq!(&source[hit.word], "-12", "{file} at {at}");
            }
            let gutter =
                Hit::from_visual(&document, &visual, origin, row, row.left_center(), 0, true);
            assert_eq!(gutter.line, 0..source.len());
        }
        let source = "cooldown: \"-12\"";
        let document = PreviewText::for_path(source.into(), Path::new("a.yml"));
        let visual =
            VisualLine::layout(ui.painter(), &document, 0, None, &ISLAND_DARK.editor, false);
        let row = Rect::from_min_size(pos2(0., 0.), vec2(320., 22.));
        let origin = visual.origin(row, 8.);
        let start = source.find("-12").unwrap() + 1;
        let x = (visual.local_x(start).unwrap() + visual.local_x(start + 1).unwrap()) * 0.5;
        let hit = Hit::from_visual(
            &document,
            &visual,
            origin,
            row,
            pos2(origin.x + x, row.center().y),
            0,
            false,
        );
        assert_eq!(&source[hit.word], "12");
    })
    .drop_without_applying_deltas();
}

#[test]
fn number_boundaries_and_stale_highlights_match_plain_hit_testing() {
    let ctx = Context::default();
    let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    ctx.run_headless_ui(RawInput::default(), |ui| {
        let word_at = |document: &PreviewText, at: usize, fraction: f32| {
            let index = document.line_index(at);
            let visual = VisualLine::layout(
                ui.painter(),
                document,
                index,
                None,
                &ISLAND_DARK.editor,
                false,
            );
            let row = Rect::from_min_size(pos2(19., 50.), vec2(320., 22.));
            let origin = visual.origin(row, 8.);
            let next = at + document.text[at..].chars().next().unwrap().len_utf8();
            let left = visual.local_x(at).unwrap();
            let right = visual.local_x(next).unwrap();
            Hit::from_visual(
                document,
                &visual,
                origin,
                row,
                pos2(origin.x + left + (right - left) * fraction, row.center().y),
                index,
                false,
            )
            .word
        };
        for (file, source, glyph) in [
            ("test.yml", "s: \"-1\"\n", "1"),
            ("test.yml", "-1: value\n", "1"),
            ("test.yml", "# -1\n", "1"),
            ("test.yml", "tag: plugin-1\n", "1"),
            ("test.json", "[-1,-2]", ","),
            ("test.properties", "n=-1   \n", "   "),
        ] {
            let analyzed = PreviewText::for_path(source.into(), Path::new(file));
            let plain = PreviewText::for_path(source.into(), Path::new("test.txt"));
            let at = source.find(glyph).unwrap();
            for fraction in [0.2, 0.8] {
                assert_eq!(
                    word_at(&analyzed, at, fraction),
                    word_at(&plain, at, fraction),
                    "{file}: {source} ({fraction})"
                );
            }
        }

        let source = "# новая строка\nn: -1\n";
        let stale = PreviewText::for_path("n: -1\n".into(), Path::new("test.yml"))
            .projected_for_test(source.into());
        assert!(stale.highlight_analysis().is_some());
        assert!(stale.analysis().is_none());
        let plain = PreviewText::for_path(source.into(), Path::new("test.txt"));
        let at = source.find('1').unwrap();
        for fraction in [0.2, 0.8] {
            assert_eq!(word_at(&stale, at, fraction), word_at(&plain, at, fraction));
        }
    })
    .drop_without_applying_deltas();
}

#[test]
fn double_click_after_line_selects_last_token_without_moving_single_click() {
    let ctx = Context::default();
    let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    ctx.run_headless_ui(RawInput::default(), |ui| {
        for (file, source, index, expected) in [
            ("a.yml", "n: -1\r\nnext: word\r\n", 0, "-1"),
            ("a.toml", "n = -12.5e-2", 0, "-12.5e-2"),
            ("a.properties", "n=-1  \t\n", 0, "-1"),
            ("a.json", "[\n  -1\n]\n", 1, "-1"),
            ("a.conf", "n = -1\n", 0, "-1"),
            ("a.json", "[-1]", 0, "]"),
            ("a.yml", "value: \"-1\"\n", 0, "\""),
            ("a.yml", "# number -1\n", 0, "1"),
            ("a.txt", "доброе кафе\u{301}  ", 0, "кафе\u{301}"),
            ("a.txt", "person 👩‍💻", 0, "👩‍💻"),
            ("a.txt", "text\n\nnext", 1, ""),
            ("a.txt", "text\n  \t\nnext", 1, ""),
        ] {
            let document = PreviewText::for_path(source.into(), Path::new(file));
            let visual = VisualLine::layout(
                ui.painter(),
                &document,
                index,
                None,
                &ISLAND_DARK.editor,
                false,
            );
            let row = Rect::from_min_size(pos2(40., 50.), vec2(420., 22.));
            let origin = visual.origin(row, 8.) - vec2(16., 0.);
            // Начало текста сдвинуто влево как при горизонтальной прокрутке.
            let at = pos2(origin.x + visual.galley.size().x + 24., row.center().y);
            let hit = Hit::from_visual(&document, &visual, origin, row, at, index, false);
            let mut gesture = Gesture::default();
            let timings = (0.5, 6.);
            assert!(
                matches!(gesture.press(&hit, at, 0.0, timings, false, true),
                    EditorInput::SetCaret { byte, .. } if byte == document.line_range(index).end),
                "{file}: {source:?}"
            );
            assert!(gesture.release(at, 0.02, 6.));
            let EditorInput::SetSelection { anchor, head } =
                gesture.press(&hit, at, 0.1, timings, false, true)
            else {
                panic!("double click must select {file}: {source:?}");
            };
            assert_eq!(&source[anchor..head], expected, "{file}: {source:?}");
            assert!(gesture.release(at, 0.12, 6.));
            assert!(
                matches!(gesture.press(&hit, at, 0.2, timings, false, true),
                    EditorInput::SetSelection { anchor, head } if (anchor..head) == whole_line(&document, index)),
                "{file}: {source:?}"
            );
        }
    })
    .drop_without_applying_deltas();
}

#[test]
fn line_end_selection_requires_the_real_end_and_current_syntax() {
    let ctx = Context::default();
    let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    ctx.run_headless_ui(RawInput::default(), |ui| {
        let stale = PreviewText::for_path("n: -1\n".into(), Path::new("a.yml"))
            .projected_for_test("n: -2\n".into());
        assert!(stale.analysis().is_none());
        let hit_at = |document: &PreviewText, x: f32, y: f32| {
            let visual =
                VisualLine::layout(ui.painter(), document, 0, None, &ISLAND_DARK.editor, false);
            let row = Rect::from_min_size(pos2(12., 50.), vec2(100_000., 22.));
            let origin = visual.origin(row, 8.);
            Hit::from_visual(document, &visual, origin, row, pos2(x, y), 0, false).word
        };
        assert_eq!(&stale.text[hit_at(&stale, 300., 60.)], "2");
        assert!(hit_at(&stale, 13., 60.).is_empty(), "left inset");
        assert!(hit_at(&stale, 300., 73.).is_empty(), "outside row");

        let clipped = PreviewText::for_path("word ".repeat(1_800), Path::new("a.txt"));
        assert!(hit_at(&clipped, 99_999., 60.).is_empty(), "clipped preview");
    })
    .drop_without_applying_deltas();
}

#[test]
fn double_then_triple_selects_and_drags_whole_line_without_inverting_range() {
    let mut gesture = Gesture::default();
    let first = Hit {
        byte: 7,
        word: 6..9,
        line: 4..12,
        gutter: false,
    };
    let previous = Hit {
        byte: 2,
        word: 2..3,
        line: 0..4,
        gutter: false,
    };
    let next = Hit {
        byte: 13,
        word: 13..14,
        line: 12..17,
        gutter: false,
    };
    let at = pos2(20., 50.);
    let timings = (0.5, 6.);
    assert!(matches!(
        gesture.press(&first, at, 0.0, timings, false, true),
        EditorInput::SetCaret { byte: 7, .. }
    ));
    assert!(gesture.release(at, 0.02, 6.));
    assert!(matches!(
        gesture.press(&first, at, 0.1, timings, false, true),
        EditorInput::SetSelection { anchor: 6, head: 9 }
    ));
    assert!(gesture.release(at, 0.12, 6.));
    assert!(matches!(
        gesture.press(&first, at, 0.2, timings, false, true),
        EditorInput::SetSelection {
            anchor: 4,
            head: 12
        }
    ));
    assert!(matches!(
        gesture.move_to(&previous, pos2(20., 25.), 6.),
        Some(EditorInput::SetSelection {
            anchor: 12,
            head: 0
        })
    ));
    assert!(matches!(
        gesture.move_to(&next, pos2(20., 80.), 6.),
        Some(EditorInput::SetSelection {
            anchor: 4,
            head: 17
        })
    ));
    assert!(gesture.has_drag_movement(pos2(20., 80.), 6.));
    assert!(gesture.release(pos2(20., 80.), 0.4, 6.));
    assert!(matches!(
        gesture.press(&first, at, 0.45, timings, false, true),
        EditorInput::SetCaret { byte: 7, .. }
    ));
    gesture.cancel();
    let gutter = Hit {
        gutter: true,
        ..first
    };
    assert!(matches!(
        gesture.press(&gutter, at, 0.6, timings, false, false),
        EditorInput::SetSelection {
            anchor: 4,
            head: 12
        }
    ));
}

#[test]
fn ordinary_word_range_does_not_cut_a_zwj_or_combining_grapheme() {
    let source = "a 👩‍💻 е\u{301} x";
    let document = PreviewText::for_path(source.into(), Path::new("a.txt"));
    let start = source.find('👩').unwrap();
    let zwj = source.find('\u{200d}').unwrap();
    let end = source.find('💻').unwrap() + '💻'.len_utf8();
    let line = document.line_range(0);
    let range = word_at(&document, zwj, line.clone());
    assert_eq!(range, start..end);
    let combining = source.find('\u{301}').unwrap();
    let range = word_at(&document, combining, line);
    assert_eq!(&source[range], "е\u{301}");
}
