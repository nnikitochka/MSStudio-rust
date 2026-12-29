use super::*;
use crate::ui::test_support::HeadlessContextExt;
#[test]
fn markdown_extent_ends_after_last_real_wrapped_row() {
    use super::super::viewport::{Viewport, content_height, max_scroll_y};
    let ctx = Context::default();
    let _studio = crate::ui::Studio::demo(
        &ctx,
        crate::localization::Localization::russian(),
        false,
        false,
        false,
    );
    let mut geometry = Geometry::measured(60);
    // Имитируем уже измеренные строки разной высоты: обычные,
    // заголовки и перенесённые абзацы.
    for index in 0..geometry.count() {
        geometry.set(index, [23., 42., 67.][index % 3]);
    }
    let total = geometry.total();
    let geometry = Mutex::new(geometry);
    let input = eframe::egui::RawInput {
        screen_rect: Some(Rect::from_min_size(
            eframe::egui::Pos2::ZERO,
            vec2(580., 340.),
        )),
        ..Default::default()
    };
    ctx.run_headless_ui(input, |ui| {
        let rect = Rect::from_min_size(pos2(20., 25.), vec2(440., 260.));
        let viewport = Viewport::new(ui, rect, 60, &ISLAND_DARK.editor);
        let height = viewport.gutter.content().height();
        let maximum = max_scroll_y(total, height, viewport.typography);
        let (mut child, area) =
            viewport.scroller(ui, "test-markdown-bottom", Id::unique("md-bottom"), None);
        let mut last = None;
        let output = viewport.show_variable(
            ui,
            &mut child,
            area.scroll_offset(vec2(0., maximum)),
            &geometry,
            viewport.gutter.content().width(),
            |content, rows| {
                for index in rows {
                    let h = {
                        let g = geometry.lock().unwrap();
                        g.top(index + 1) - g.top(index)
                    };
                    let (row, _) = content.allocate_exact_size(
                        vec2(content.available_width(), h),
                        eframe::egui::Sense::hover(),
                    );
                    if index == 59 {
                        last = Some(row.bottom());
                    }
                }
            },
        );
        let end = last.expect("the last wrapped row is visible");
        assert!(
            (output.content_size.y - content_height(total, height, viewport.typography)).abs()
                <= 1.1
        );
        assert!((output.state.clamped_offset().y - maximum).abs() <= 1.1);
        assert!((output.inner_rect.bottom() - end - 110.).abs() <= 1.5);
    })
    .drop_without_applying_deltas();
}

#[test]
fn exact_reveal_wrapping_table_hit_and_task_undo() {
    use super::super::test_fixture::{editor, select, sync};
    use crate::{
        localization::Localization,
        presentation::{EditorBatch, EditorInput},
        ui::Studio,
    };
    let ctx = Context::default();
    let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let source = "plain **жирный** and *italic* then words words words words words words words\n- [ ] task\n\n| Header | Count |\n| --- | ---: |\n| Apple | 42 |\n";
    let (mut workspace, mut active) = editor(source, "fixture.md", true);
    select(&mut workspace, &mut active, Selection::caret(2));
    let out = ctx.run_headless_ui(eframe::egui::RawInput::default(), |ui| {
        let v = View::new(&active, 180., true).layout(
            ui.painter(),
            &active.document,
            0,
            &ISLAND_DARK.editor,
        );
        assert!(!v.galley.text().contains("**") && !v.galley.text().contains("*italic*"));
        assert!(v.galley.rows.len() > 2);
        let allocated = Rect::from_min_size(pos2(0., 0.), vec2(v.galley.size().x, v.height()));
        assert!(v.unwrapped_row_band(allocated).is_none());
        let wrap = v.galley.rows[1].rect().left_center();
        let at = v.hit(wrap, eframe::egui::Pos2::ZERO).0;
        assert!(source.is_char_boundary(at));
        assert!(v.local_rect(at).unwrap().top() >= v.galley.rows[1].rect().top() - 0.1);
        let table = View::new(&active, 500., true).layout(
            ui.painter(),
            &active.document,
            5,
            &ISLAND_DARK.editor,
        );
        assert_eq!(table.galley.text(), "Apple42");
        let at = table
            .hit(
                pos2(2., table.galley.size().y * 0.5),
                eframe::egui::Pos2::ZERO,
            )
            .0;
        assert_eq!(&source[at..at + 5], "Apple");
        let glyph = &table.galley.rows[0].glyphs[4];
        let right = pos2(
            glyph.pos.x + glyph.advance_width * 0.9,
            table.galley.rows[0].rect().center().y,
        );
        assert_eq!(table.hit(right, eframe::egui::Pos2::ZERO).0, at + 5);
        let glyph = &table.galley.rows[0].glyphs[5];
        let left = pos2(
            glyph.pos.x + glyph.advance_width * 0.1,
            table.galley.rows[0].rect().center().y,
        );
        let pos = table.hit(left, eframe::egui::Pos2::ZERO).0;
        assert_eq!(&source[pos..pos + 2], "42");

        let task = View::new(&active, 500., true).layout(
            ui.painter(),
            &active.document,
            1,
            &ISLAND_DARK.editor,
        );
        assert_eq!(task.task_rect(eframe::egui::Pos2::ZERO).unwrap().2, ' ');
    });
    out.drop_without_applying_deltas();
    select(
        &mut workspace,
        &mut active,
        Selection::caret(source.find("жирный").unwrap() + 2),
    );
    let out = ctx.run_headless_ui(eframe::egui::RawInput::default(), |ui| {
        let v = View::new(&active, 500., true).layout(
            ui.painter(),
            &active.document,
            0,
            &ISLAND_DARK.editor,
        );
        assert!(v.galley.text().contains("**жирный**"));
        assert!(!v.galley.text().contains("*italic*"));
    });
    out.drop_without_applying_deltas();
    let task_byte = source.find("[ ]").unwrap() + 1;
    let selection = active.editor_buffer.as_ref().unwrap().primary;
    let command = |active: &EditorDocument, cmd| EditorBatch {
        id: active.id,
        epoch: active.epoch,
        generation: active.generation,
        revision: active.editor_buffer.as_ref().unwrap().revision,
        commands: vec![cmd],
    };
    let result = workspace.apply_editor_batch(
        command(
            &active,
            EditorInput::ToggleMarkdownTask {
                at: task_byte,
                expected: ' ',
            },
        ),
        std::time::Instant::now(),
    );
    assert_eq!(result.error, None);
    sync(&workspace, &mut active);
    assert!(active.document.text.contains("- [x] task"));
    assert_eq!(active.editor_buffer.as_ref().unwrap().primary, selection);
    let result = workspace.apply_editor_batch(
        command(&active, EditorInput::Undo),
        std::time::Instant::now(),
    );
    assert_eq!(result.error, None);
    sync(&workspace, &mut active);
    assert_eq!(&*active.document.text, source);
}
#[test]
fn double_click_beyond_preview_selects_visible_tail_not_hidden_markers() {
    let ctx = Context::default();
    let _studio = crate::ui::Studio::demo(
        &ctx,
        crate::localization::Localization::russian(),
        false,
        false,
        false,
    );
    let (mut workspace, mut document) =
        super::super::test_fixture::editor("**word**\nnext", "readme.md", true);
    super::super::test_fixture::select(&mut workspace, &mut document, Selection::caret(10));
    let out = ctx.run_headless_ui(eframe::egui::RawInput::default(), |ui| {
        let line = View::new(&document, 400., true).layout(
            ui.painter(),
            &document.document,
            0,
            &ISLAND_DARK.editor,
        );
        assert_eq!(line.galley.text(), "word");
        assert_eq!(
            line.glyph_byte(
                pos2(line.galley.size().x + 20., line.galley.size().y * 0.5),
                eframe::egui::Pos2::ZERO
            ),
            Some(5)
        );
    });
    out.drop_without_applying_deltas();
}
#[test]
fn hidden_and_generated_boundaries_are_source_utf8() {
    let text = "# **Привет**";
    let mut map = SourceMap::new(text, 9);
    map.emit(0..4, 0, false);
    map.emit(4..text.len() - 2, 6, true);
    map.emit(text.len() - 2..text.len(), 0, false);
    assert_eq!(map.source_at(0), (13, 5));
    assert_eq!(map.source_at(6).0, 9 + text.len() - 2);
    for b in text.char_indices().map(|(i, _)| i).chain([text.len()]) {
        assert!(map.cursor(9 + b).is_some());
    }
    assert!(map.cursor(14).is_none());
}
