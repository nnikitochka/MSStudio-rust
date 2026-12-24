use super::*;
mod diagnostic;
mod dnd;
use crate::{
    localization::Localization,
    presentation::EditorDocument,
    theme::ISLAND_DARK,
    ui::{
        Studio,
        editor::editable::{EditorUpdate, widget_id},
        widgets::color,
    },
    workspace::{FileId, PreviewText, TextEncoding},
};
use eframe::egui::{
    Context, Event, FullOutput, Key, Modifiers, OutputCommand, PointerButton, RawInput, UiBuilder,
    os::OperatingSystem,
};

struct Editor {
    context: Context,
    studio: Studio,
    rect: Rect,
    document: EditorDocument,
    time: f64,
    native_scale: f32,
}

impl Editor {
    fn new(source: &str) -> Self {
        Self::for_path(source, "test.yml")
    }

    fn for_path(source: &str, path: &str) -> Self {
        let context = Context::default();
        context.set_os(OperatingSystem::Nix);
        Self {
            studio: Studio::demo(&context, Localization::russian(), false, false, false),
            context,
            rect: Rect::from_min_size(pos2(0., 0.), vec2(640., 400.)),
            document: EditorDocument {
                epoch: 1,
                id: FileId::Live(1),
                generation: 1,
                editable: true,
                experimental: None,
                encoding: Some(TextEncoding::Lf { bom: false }),
                document: PreviewText::for_path(source.to_owned(), std::path::Path::new(path)),
                caret: (1, 1),
                scroll: None,
                restore_scroll: false,
                reveal_caret: false,
            },
            time: 0.,
            native_scale: 1.,
        }
    }

    fn frame(
        &mut self,
        focused: bool,
        active: bool,
        enabled: bool,
        events: Vec<Event>,
    ) -> FullOutput {
        let (output, update) = self.frame_with_update(focused, active, enabled, events);
        assert!(
            update.is_none(),
            "selection changed the underlying document"
        );
        output
    }

    fn frame_with_update(
        &mut self,
        focused: bool,
        active: bool,
        enabled: bool,
        mut events: Vec<Event>,
    ) -> (FullOutput, Option<EditorUpdate>) {
        self.time += 0.02;
        let modifiers = events
            .iter()
            .find_map(|event| match event {
                Event::PointerButton { modifiers, .. } | Event::Key { modifiers, .. } => {
                    Some(*modifiers)
                }
                _ => None,
            })
            .unwrap_or_default();
        events.insert(0, Event::ModifiersChanged(modifiers));
        let mut viewports = RawInput::default().viewports;
        viewports
            .get_mut(&eframe::egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(self.native_scale);
        let mut update = None;
        let output = self.context.run_ui(
            RawInput {
                screen_rect: Some(self.rect),
                time: Some(self.time),
                focused,
                viewports,
                events,
                ..Default::default()
            },
            |ui| {
                let mut render = |ui: &mut Ui| {
                    update = self.studio.editable_document(
                        ui,
                        self.rect,
                        &self.document,
                        active,
                        &mut Vec::new(),
                    );
                };
                if enabled {
                    render(ui)
                } else {
                    ui.scope_builder(UiBuilder::new().disabled(), |ui| {
                        ui.set_opacity(1.);
                        render(ui);
                    });
                }
            },
        );
        (output, update)
    }

    fn advance(&mut self, events: Vec<Event>) -> FullOutput {
        self.frame(true, true, true, events)
    }

    fn range(&self) -> CCursorRange {
        TextEditState::load(&self.context, widget_id(1, FileId::Live(1), 1))
            .unwrap()
            .cursor
            .char_range()
            .unwrap()
    }

    fn position(&mut self, primary: usize, anchor: usize) {
        let id = widget_id(1, FileId::Live(1), 1);
        let mut state = TextEditState::load(&self.context, id).unwrap();
        state.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(anchor),
            CCursor::new(primary),
        )));
        state.store(&self.context, id);
    }

    fn selected(&self) -> &str {
        self.range().slice_str(&self.document.document.text)
    }

    fn click(&mut self, pos: Pos2, modifiers: Modifiers) {
        self.advance(vec![Event::PointerMoved(pos), button(pos, true, modifiers)]);
        self.advance(vec![button(pos, false, modifiers)]);
    }
}

fn button(pos: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn find_text<'a>(
    shape: &'a Shape,
    source: &str,
) -> Option<(&'a eframe::egui::epaint::TextShape, Option<&'a Mesh>)> {
    match shape {
        Shape::Text(text) if text.galley.text() == source => Some((text, None)),
        Shape::Vec(shapes) => shapes
            .iter()
            .find_map(|shape| find_text(shape, source))
            .map(|(text, mesh)| {
                let mesh = mesh.or_else(|| {
                    shapes.iter().find_map(|shape| match shape {
                        Shape::Mesh(mesh) => Some(mesh.as_ref()),
                        _ => None,
                    })
                });
                (text, mesh)
            }),
        _ => None,
    }
}

fn rendered<'a>(
    output: &'a FullOutput,
    source: &str,
) -> (&'a eframe::egui::epaint::TextShape, Option<&'a Mesh>) {
    output
        .shapes
        .iter()
        .find_map(|shape| find_text(&shape.shape, source))
        .expect("текст редактора")
}

fn point(text: &eframe::egui::epaint::TextShape, index: usize) -> Pos2 {
    let rect = text.galley.pos_from_cursor(CCursor::new(index));
    text.pos + vec2(rect.left(), rect.center().y)
}

#[test]
fn islands_selection_keeps_glyph_colors_and_range_when_unfocused() {
    let source = "key: 42\nname: привет\n";
    let mut editor = Editor::new(source);
    let baseline = editor.advance(vec![]);
    let (baseline, _) = rendered(&baseline, source);
    editor.position(13, 1);
    for (window_focused, panel_focused, enabled, expected) in [
        (true, true, true, ISLAND_DARK.editor.selection),
        (false, true, true, ISLAND_DARK.editor.inactive_selection),
        (true, false, true, ISLAND_DARK.editor.inactive_selection),
        (true, true, false, ISLAND_DARK.editor.inactive_selection),
        (true, true, true, ISLAND_DARK.editor.selection),
    ] {
        let output = editor.frame(window_focused, panel_focused, enabled, vec![]);
        let (text, mesh) = rendered(&output, source);
        assert_eq!(text.galley.rows.len(), baseline.galley.rows.len());
        for (row, old) in text.galley.rows.iter().zip(&baseline.galley.rows) {
            assert!(
                row.visuals
                    .mesh
                    .vertices
                    .iter()
                    .map(|v| (v.pos, v.color))
                    .eq(old.visuals.mesh.vertices.iter().map(|v| (v.pos, v.color))),
                "исходные глифы и цвета не заменены (window={window_focused}, panel={panel_focused}, enabled={enabled})"
            );
        }
        let expected = color(expected).gamma_multiply(text.opacity_factor);
        assert!(
            mesh.unwrap()
                .vertices
                .iter()
                .any(|vertex| vertex.color == expected)
        );
        assert_eq!(editor.range().primary.index.0, 13);
        assert_eq!(editor.range().secondary.index.0, 1);
    }
}

#[test]
fn extended_selection_preserves_anchor_and_uses_smart_line_edges_and_words() {
    let source = "  привет: alpha_2  \n🙂след\n";
    let mut editor = Editor::new(source);
    editor.advance(vec![]);
    editor.position(5, 5);
    let shift = Modifiers::SHIFT;
    editor.advance(vec![key(Key::Home, shift)]);
    assert_eq!(editor.selected(), "при");
    editor.advance(vec![key(Key::Home, shift)]);
    assert_eq!(editor.selected(), "  при");
    editor.advance(vec![key(Key::End, shift)]);
    assert_eq!(editor.selected(), "вет: alpha_2");
    editor.advance(vec![key(Key::End, shift)]);
    assert_eq!(editor.selected(), "вет: alpha_2  ");
    assert_eq!(editor.range().secondary.index.0, 5);

    editor.position(2, 2);
    let ctrl_shift = Modifiers::CTRL | shift;
    editor.advance(vec![key(Key::ArrowRight, ctrl_shift)]);
    assert_eq!(editor.selected(), "привет");
    editor.advance(vec![key(Key::ArrowRight, ctrl_shift)]);
    assert_eq!(editor.selected(), "привет:");
    editor.advance(vec![key(Key::ArrowLeft, ctrl_shift)]);
    assert_eq!(editor.selected(), "привет");
    editor.advance(vec![key(Key::End, ctrl_shift)]);
    assert_eq!(editor.selected(), &source[2..]);
    editor.advance(vec![key(Key::A, Modifiers::COMMAND)]);
    let output = editor.advance(vec![Event::Copy]);
    assert!(
        output
            .platform_output
            .commands
            .iter()
            .any(|command| matches!(command, OutputCommand::CopyText(text) if text == source))
    );
}

#[test]
fn pointer_drag_and_clicks_select_char_word_and_one_complete_row() {
    let source = "alpha привет наш\n\n\ntail\n";
    let mut editor = Editor::new(source);
    let output = editor.advance(vec![]);
    let (text, _) = rendered(&output, source);
    let first = point(text, 1);
    let second = point(text, 10);
    editor.advance(vec![
        Event::PointerMoved(first),
        button(first, true, Modifiers::NONE),
    ]);
    editor.advance(vec![Event::PointerMoved(second)]);
    editor.advance(vec![button(second, false, Modifiers::NONE)]);
    assert_eq!(editor.selected(), "lpha прив");
    editor.click(point(text, 0), Modifiers::SHIFT);
    assert_eq!(editor.selected(), "a");
    assert_eq!(editor.range().primary.index.0, 0);

    editor.time += 1.;
    let word = point(text, 9);
    editor.click(word, Modifiers::NONE);
    editor.click(word, Modifiers::NONE);
    assert_eq!(editor.selected(), "привет");
    editor.click(word, Modifiers::NONE);
    assert_eq!(editor.selected(), "alpha привет наш\n");

    editor.time += 1.;
    let blank = point(text, "alpha привет наш\n".chars().count()) + vec2(1., 0.);
    for _ in 0..3 {
        editor.click(blank, Modifiers::NONE);
    }
    assert_eq!(
        editor.selected(),
        "\n",
        "одна пустая строка, а не все соседние переводы"
    );
}

fn glyph_point(text: &eframe::egui::epaint::TextShape, source: &str, byte: usize, x: f32) -> Pos2 {
    let index = source[..byte].chars().count();
    let left = point(text, index);
    let right = point(text, index + 1);
    pos2(left.x + (right.x - left.x) * x, left.y)
}

fn double_click(editor: &mut Editor, at: Pos2) -> FullOutput {
    editor.time += 1.;
    editor.click(at, Modifiers::NONE);
    editor.advance(vec![button(at, true, Modifiers::NONE)]);
    editor.advance(vec![button(at, false, Modifiers::NONE)])
}

#[test]
fn double_click_selects_whole_parsed_number_in_all_config_formats() {
    for (path, source, literal) in [
        ("test.yml", "ключ: -1\n", "-1"),
        ("test.toml", "n=-12.5e-2\n", "-12.5e-2"),
        ("test.json", r#"{"ключ":[-1,-12.5e-2]}"#, "-12.5e-2"),
        ("test.properties", "n=-1   \n", "-1"),
        ("test.conf", r#"ключ=[-1,-12.5e-2]"#, "-12.5e-2"),
        ("test.toml", "n=+42\n", "+42"),
    ] {
        let mut editor = Editor::for_path(source, path);
        let baseline = editor.advance(vec![]);
        let (text, _) = rendered(&baseline, source);
        let start = source.find(literal).unwrap();
        let end = start + literal.len() - 1;
        for (byte, x) in [(start, 0.2), (start, 0.8), (end, 0.2), (end, 0.8)]
            .into_iter()
            .chain(literal.find('.').map(|i| (start + i, 0.5)))
        {
            let at = glyph_point(text, source, byte, x);
            let output = double_click(&mut editor, at);
            assert_eq!(editor.selected(), literal, "{path}: {byte} ({x})");
            let settled = output
                .platform_output
                .commands
                .iter()
                .filter_map(|command| match command {
                    OutputCommand::TextSelectionSettled(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(settled, [literal], "{path}: {byte} ({x})");
            let output = editor.advance(vec![Event::Copy]);
            assert!(output.platform_output.commands.iter().any(
                |command| matches!(command, OutputCommand::CopyText(text) if text == literal)
            ));
        }
    }
}

fn click_glyph(editor: &mut Editor, source: &str, glyph: &str, x: f32) {
    let baseline = editor.advance(vec![]);
    let (text, _) = rendered(&baseline, source);
    let at = glyph_point(text, source, source.find(glyph).unwrap(), x);
    double_click(editor, at);
}

#[test]
fn double_click_respects_number_token_boundaries_and_current_analysis() {
    for (path, source, hit) in [
        ("test.yml", "s: \"-1\"\n", "1"),
        ("test.yml", "-1: value\n", "1"),
        ("test.yml", "# -1\n", "1"),
        ("test.yml", "tag: plugin-1\n", "1"),
        ("test.json", "[-1,-2]", ","),
        ("test.properties", "n=-1   \n", "   "),
    ] {
        let mut editor = Editor::for_path(source, path);
        let mut plain = Editor::for_path(source, "test.txt");
        for x in [0.2, 0.8] {
            click_glyph(&mut editor, source, hit, x);
            click_glyph(&mut plain, source, hit, x);
            assert_eq!(editor.range(), plain.range(), "{path}: {source} ({x})");
        }
    }

    let mut editor = Editor::new("n: -1\n");
    let source = "# новая строка\nn: -1\n";
    editor.document.document = editor.document.document.edited(source.into());
    assert!(editor.document.document.highlight_analysis().is_some());
    assert!(editor.document.document.analysis().is_none());
    let mut plain = Editor::for_path(source, "test.txt");
    for x in [0.2, 0.8] {
        click_glyph(&mut editor, source, "1", x);
        click_glyph(&mut plain, source, "1", x);
        assert_eq!(editor.range(), plain.range());
    }
}

#[test]
fn triple_click_after_numeric_double_click_keeps_the_whole_line() {
    let source = "n: -1\n";
    let mut editor = Editor::new(source);
    let baseline = editor.advance(vec![]);
    let (text, _) = rendered(&baseline, source);
    let at = glyph_point(text, source, source.find('-').unwrap(), 0.2);
    double_click(&mut editor, at);
    assert_eq!(editor.selected(), "-1");
    editor.click(at, Modifiers::NONE);
    assert_eq!(editor.selected(), source);
}

#[test]
fn triple_press_drag_keeps_each_line_ending_in_both_directions() {
    let source = "first\nsecond\nthird\nlast";
    let mut editor = Editor::new(source);
    let output = editor.advance(vec![]);
    let (text, _) = rendered(&output, source);
    let anchor = point(text, 8);
    for (target, expected) in [
        (point(text, 1), "first\nsecond\n"),
        (point(text, 15), "second\nthird\n"),
    ] {
        editor.time += 1.;
        editor.click(anchor, Modifiers::NONE);
        editor.click(anchor, Modifiers::NONE);
        editor.advance(vec![button(anchor, true, Modifiers::NONE)]);
        editor.advance(vec![Event::PointerMoved(target)]);
        editor.advance(vec![button(target, false, Modifiers::NONE)]);
        assert_eq!(editor.selected(), expected);
        assert!(
            editor
                .advance(vec![Event::Copy])
                .platform_output
                .commands
                .iter()
                .any(
                    |command| matches!(command, OutputCommand::CopyText(text) if text == expected)
                )
        );
    }
}

#[test]
fn word_selection_keeps_combining_marks_and_stops_at_neighbor_line() {
    let source = "  серве\u{301}р_1\n  ключ";
    let mut editor = Editor::new(source);
    editor.advance(vec![]);
    editor.position(2, 2);
    let mods = Modifiers::CTRL | Modifiers::SHIFT;
    editor.advance(vec![key(Key::ArrowRight, mods)]);
    assert_eq!(editor.selected(), "серве\u{301}р_1");
    editor.advance(vec![key(Key::ArrowRight, mods)]);
    assert_eq!(editor.selected(), "серве\u{301}р_1\n");
    editor.advance(vec![key(Key::ArrowLeft, mods)]);
    assert_eq!(editor.selected(), "серве\u{301}р_1");
    editor.position(5, 5);
    let output = editor.advance(vec![key(Key::Home, Modifiers::SHIFT), Event::Copy]);
    assert!(
        output
            .platform_output
            .commands
            .iter()
            .any(|command| matches!(command, OutputCommand::CopyText(text) if text == "сер"))
    );
}

#[test]
fn shift_page_moves_a_viewport_without_losing_anchor_or_column() {
    let source = (0..100)
        .map(|row| format!("key{row:02}: value\n"))
        .collect::<String>();
    let mut editor = Editor::new(&source);
    let output = editor.advance(vec![]);
    let (text, _) = rendered(&output, &source);
    editor.position(3, 3);
    editor.advance(vec![key(Key::PageDown, Modifiers::SHIFT)]);
    let range = editor.range();
    let target = text.galley.layout_from_cursor(range.primary);
    assert!(
        (18..=22).contains(&target.row),
        "viewport row {}",
        target.row
    );
    assert_eq!(target.column.0, 3);
    assert_eq!(range.secondary.index.0, 3);
    editor.advance(vec![key(Key::PageUp, Modifiers::SHIFT)]);
    assert_eq!(editor.range().primary.index.0, 3);
    assert!(editor.selected().is_empty());
}

#[test]
fn newline_selection_draws_one_m_cell_with_rounded_edges() {
    let source = "а\nб";
    let mut editor = Editor::new(source);
    let output = editor.advance(vec![]);
    let (text, _) = rendered(&output, source);
    let expected_cell = text.galley.rows[0].size.x;
    editor.position(2, 1);
    let output = editor.advance(vec![]);
    let (text, mesh) = rendered(&output, source);
    let mesh = mesh.expect("перевод строки получает собственную заливку");
    let left = point(text, 1).x;
    let top = text.pos.y + text.galley.rows[0].rect().top();
    let center = mesh
        .vertices
        .iter()
        .filter(|v| v.color == color(ISLAND_DARK.editor.selection))
        .collect::<Vec<_>>();
    let right = center
        .iter()
        .map(|v| v.pos.x)
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        (right - left - expected_cell).abs() <= 1.0,
        "{right} {left} {expected_cell}"
    );
    let first_at_top = mesh
        .vertices
        .iter()
        .filter(|v| v.color == color(ISLAND_DARK.editor.selection) && (v.pos.y - top).abs() < 0.01)
        .map(|v| v.pos.x)
        .fold(f32::INFINITY, f32::min);
    assert!(
        first_at_top > left + 2. && first_at_top.is_finite(),
        "внешний угол скруглён, {first_at_top} {left}"
    );
}

#[test]
fn held_drag_keeps_one_rounded_selection_through_empty_ime_events() {
    let source = "alpha: 12345\nkey: red\nvalue: output";
    let mut editor = Editor::new(source);
    let initial = editor.advance(vec![]);
    let (baseline, _) = rendered(&initial, source);
    let anchor = point(baseline, 1);
    editor.advance(vec![
        Event::PointerMoved(anchor),
        button(anchor, true, Modifiers::NONE),
    ]);
    for (index, empty_preedit) in [
        (6, false),
        (9, true),
        (15, false),
        (15, true),
        (26, false),
        (16, true),
        (8, false),
        (1, false),
        (0, true),
        (0, false),
    ] {
        let target = point(baseline, index);
        let mut events = vec![Event::PointerMoved(target)];
        if empty_preedit {
            let reset = if index % 2 == 0 {
                eframe::egui::ImeEvent::Commit(String::new())
            } else {
                eframe::egui::ImeEvent::Preedit {
                    text: String::new(),
                    active_range_chars: None,
                }
            };
            events.push(Event::Ime(reset));
        }
        let output = editor.advance(events);
        let range = editor.range();
        assert_eq!(range.primary.index.0, index);
        assert_eq!(range.secondary.index.0, 1, "якорь не перемещается");
        let (text, mesh) = rendered(&output, source);
        if index == 1 {
            assert!(mesh.is_none(), "проход через якорь обнуляет диапазон");
        } else {
            let mesh = mesh.expect("под мышью всегда рисуется только скруглённое выделение");
            assert!(
                mesh.vertices
                    .iter()
                    .any(|vertex| vertex.color == color(ISLAND_DARK.editor.selection))
            );
        }
        let stationary = editor.advance(vec![]);
        assert_eq!(
            rendered(&stationary, source).1,
            mesh,
            "удержание не меняет форму"
        );
        assert_eq!(editor.range(), range);
        for (row, original) in text.galley.rows.iter().zip(&baseline.galley.rows) {
            assert_eq!(
                row.visuals.mesh, original.visuals.mesh,
                "нативная заливка не встраивается в глифы"
            );
        }
    }
    let offscreen = pos2(anchor.x, editor.rect.bottom() + 16.);
    let output = editor.advance(vec![Event::PointerMoved(offscreen)]);
    assert_eq!(editor.range().primary.index.0, source.chars().count());
    assert_eq!(editor.range().secondary.index.0, 1);
    let held = rendered(&output, source)
        .1
        .expect("видимая часть выделения");
    let released = editor.advance(vec![button(offscreen, false, Modifiers::NONE)]);
    assert_eq!(rendered(&released, source).1, Some(held));
}

#[test]
fn real_ime_preview_and_empty_cancellation_do_not_persist() {
    use eframe::egui::ImeEvent;
    let source = "abc";
    let mut editor = Editor::new(source);
    editor.advance(vec![]);
    for cancel in [
        ImeEvent::Preedit {
            text: String::new(),
            active_range_chars: None,
        },
        ImeEvent::Commit(String::new()),
    ] {
        editor.position(2, 1);
        let before = editor.range();
        let preview = editor.advance(vec![Event::Ime(ImeEvent::Preedit {
            text: "字".to_owned(),
            active_range_chars: Some(0..1),
        })]);
        assert!(super::super::editable::composition_active(
            &editor.context,
            &editor.document
        ));
        assert!(
            rendered(&preview, "a字c").1.is_none(),
            "IME рисует штатное подчёркивание"
        );
        // frame() требует отсутствия EditorUpdate, то есть автосохранения нет.
        editor.advance(vec![Event::Ime(cancel)]);
        assert!(!super::super::editable::composition_active(
            &editor.context,
            &editor.document
        ));
        assert_eq!(editor.range(), before);
        let restored = editor.advance(vec![]);
        assert!(rendered(&restored, source).1.is_some());
    }
}

#[test]
fn narrow_idea_steps_keep_full_vertical_run_and_continuous_seam() {
    // Малый перепад 2px даёт по 1px внешнего/внутреннего X-радиуса.
    // Высота обеих дуг такая же, как при широком внешнем угле: 4px.
    let upper = Rect::from_min_max(pos2(0., 0.), pos2(20., 24.));
    let lower = Rect::from_min_max(pos2(0., 24.), pos2(18., 48.));
    let mut mesh = Mesh::default();
    for (rect, above, below) in [(upper, None, Some(lower)), (lower, Some(upper), None)] {
        let corner_at = |edge, neighbor, left| corner(edge, neighbor, left, 4., rect.width());
        add_row(
            &mut mesh,
            rect,
            Corners {
                upper_left: corner_at(rect.left(), above, true),
                upper_right: corner_at(rect.right(), above, false),
                lower_left: corner_at(rect.left(), below, true),
                lower_right: corner_at(rect.right(), below, false),
            },
            Color32::BLUE,
            0.,
        );
    }
    let right = |y: f32| {
        mesh.vertices
            .iter()
            .filter(|vertex| (vertex.pos.y - y).abs() < 0.001 && vertex.color == Color32::BLUE)
            .map(|vertex| vertex.pos.x)
            .fold(0., f32::max)
    };
    assert_eq!(right(20.), 20.);
    assert_eq!(right(23.), 19.75);
    assert_eq!(right(24.), 19.);
    assert_eq!(right(25.), 18.25);
    assert_eq!(right(28.), 18.);
}

#[test]
fn screenshot_selection_has_one_straight_left_join_and_an_isolated_newline() {
    let source = "  plugin-profiling: false\n  connection-throttle: 4000\n  query-plugins: true\n  deprecated-verbose: default\n  shutdown-message: Server closed";
    let anchor = source.find("\n  query-plugins").unwrap();
    let end = source.find("\n  shutdown-message").unwrap();
    let eps = 0.001;
    for scale in [1., 1.2, 1.25, 1.375, 1.5, 2.] {
        let mut editor = Editor::new(source);
        editor.native_scale = scale;
        editor.advance(vec![]);
        editor.position(anchor, end);
        let output = editor.advance(vec![]);
        assert_eq!(editor.range().primary.index.0, anchor);
        assert_eq!(editor.range().secondary.index.0, end);
        let (text, mesh) = rendered(&output, source);
        let mesh = mesh.expect("отрисовка выделения");
        let [first, upper, lower] = [1, 2, 3].map(|i| &text.galley.rows[i]);
        let y_seam = text.pos.y + lower.pos.y;
        let y_upper = text.pos.y + upper.pos.y;
        let line_height = lower.pos.y - upper.pos.y;
        let radius = line_height / 6.;
        let left = text.pos.x + upper.pos.x;
        let opaque = color(ISLAND_DARK.editor.selection);
        let feather = 0.5 / scale;
        let x_at = |y: f32| {
            mesh.vertices
                .iter()
                .filter(move |v| v.color == opaque && (v.pos.y - y).abs() < eps)
                .map(|v| v.pos.x)
        };
        let left_at = |y| x_at(y).fold(f32::INFINITY, f32::min);
        assert!(
            (line_height - 22.).abs() <= feather + eps,
            "высота строки по IDEA при {scale}"
        );
        let lower_radius = (text.galley.rows[4].pos.y - lower.pos.y) / 6.;
        for y in [y_seam - radius / 4., y_seam, y_seam + lower_radius / 4.] {
            assert!(
                (left_at(y) - (left + feather)).abs() < eps,
                "левый стык не скругляется с обеих сторон при {scale}"
            );
        }
        assert!(
            left_at(y_upper) > left + radius,
            "верхний угол query-plugins остаётся внешним"
        );
        assert!(
            left_at(text.pos.y + first.pos.y) > left + first.size.x,
            "начальный LF остаётся отдельной узкой областью"
        );
        let upper_right = left + upper.size.x + first.glyphs[0].advance_width;
        assert!(
            x_at(y_seam).any(|x| (x - (upper_right + radius - feather)).abs() < eps),
            "правый угол query-plugins расширяется к нижней строке при {scale}"
        );
        let lower_right = left + lower.size.x;
        assert!(
            x_at(y_seam).any(|x| (x - (lower_right - lower_radius - feather)).abs() < eps),
            "правый угол deprecated-verbose остаётся внешним при {scale}"
        );
    }
}

fn editor_caret(output: &FullOutput) -> Option<&eframe::egui::epaint::PathShape> {
    let fill = color(ISLAND_DARK.editor.caret);
    output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Path(path) if path.fill == fill => Some(path),
            _ => None,
        })
}

#[test]
fn editor_caret_blinks_only_with_focus_and_restarts_at_new_position() {
    let source = "key: 42\nname: привет\n";
    let mut editor = Editor::new(source);
    editor.native_scale = 1.25;
    let initial = editor.advance(vec![]);
    let anchor = point(rendered(&initial, source).0, 0).x;
    let first = editor_caret(&initial).expect("каретка сразу видима");
    assert_eq!(
        first.points.iter().map(|p| p.x).reduce(f32::min),
        Some(anchor)
    );

    editor.time += 0.51;
    let hidden = editor.advance(vec![]);
    assert!(editor_caret(&hidden).is_none());
    editor.time += 0.50;
    let shown = editor.advance(vec![]);
    assert!(editor_caret(&shown).is_some());
    editor.time += 0.5;
    let moved = editor.advance(vec![key(Key::ArrowRight, Modifiers::NONE)]);
    let glyph = point(rendered(&moved, source).0, 1).x;
    let path = editor_caret(&moved).expect("движение будит каретку");
    let left = path.points.iter().map(|p| p.x).reduce(f32::min).unwrap();
    assert!((left - (glyph - 0.8)).abs() < 0.001);

    for (window_focused, panel_focused, enabled) in [
        (false, true, true),
        (true, false, true),
        (true, true, false),
    ] {
        editor.time += 0.7;
        assert!(
            editor_caret(&editor.frame(window_focused, panel_focused, enabled, vec![])).is_none()
        );
        assert!(editor_caret(&editor.advance(vec![])).is_some());
    }
}

#[test]
fn only_caret_blinks_while_selected_words_are_unchanged() {
    let source = "key: 42\nname: test\n";
    let mut editor = Editor::new(source);
    editor.advance(vec![]);
    editor.position(13, 1);
    let shown = editor.advance(vec![]);
    assert!(editor_caret(&shown).is_some());
    let first = rendered(&shown, source).1.unwrap();
    editor.time += 0.51;
    let hidden = editor.advance(vec![]);
    assert!(editor_caret(&hidden).is_none());
    let second = rendered(&hidden, source).1.unwrap();
    assert_eq!(first.indices, second.indices);
    assert_eq!(first.vertices, second.vertices);
}

#[test]
fn read_only_text_caret_moves_and_blinks_without_editing() {
    let source = "ключ: 42\n";
    let mut editor = Editor::new(source);
    editor.document.editable = false;
    assert!(editor_caret(&editor.advance(vec![])).is_some());
    editor.time += 0.51;
    assert!(editor_caret(&editor.advance(vec![])).is_none());
    let moved = editor.advance(vec![
        key(Key::ArrowRight, Modifiers::NONE),
        Event::Text("locked".into()),
    ]);
    assert!(editor_caret(&moved).is_some());
    assert_eq!(editor.range().primary.index.0, 1);
    rendered(&moved, source);
}

#[test]
fn ctrl_w_expands_and_copies_in_event_order_without_moving_the_caret() {
    let source = "server:\n  name: \"привет мир\"\n  port: 25565\nother: true\n";
    let mut editor = Editor::new(source);
    editor.advance(vec![]);
    let anchor = source[..source.find("вет").unwrap()].chars().count();
    editor.position(anchor, anchor);

    let out = editor.advance(vec![
        key(Key::W, Modifiers::CTRL),
        Event::Copy,
        key(Key::W, Modifiers::CTRL),
        Event::Copy,
    ]);
    let copies: Vec<_> = out
        .platform_output
        .commands
        .into_iter()
        .filter_map(|command| match command {
            OutputCommand::CopyText(text) => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(copies, ["привет", "\"привет мир\""]);
    let id = widget_id(1, FileId::Live(1), 1);
    assert_eq!(
        expand::anchor(&editor.context, id, editor.range()).index.0,
        anchor
    );

    let mut repeated = key(Key::W, Modifiers::CTRL);
    if let Event::Key { repeat, .. } = &mut repeated {
        *repeat = true;
    }
    editor.advance(vec![repeated.clone()]);
    assert_eq!(editor.selected(), "name: \"привет мир\"");
    for _ in 0..8 {
        editor.advance(vec![repeated.clone()]);
    }
    assert_eq!(editor.selected(), source);
    editor.advance(vec![repeated]);
    assert_eq!(editor.selected(), source);

    let shrink = key(Key::W, Modifiers::CTRL | Modifiers::SHIFT);
    for _ in 0..6 {
        editor.advance(vec![shrink.clone()]);
    }
    assert_eq!(editor.selected(), "привет");
    editor.advance(vec![shrink.clone()]);
    editor.advance(vec![shrink]);
    assert!(editor.range().is_empty());
    assert_eq!(editor.range().primary.index.0, anchor);
}

#[test]
fn ctrl_w_does_not_delete_from_any_editor_focus_or_alternate_modifier() {
    let source = "alpha: beta\n";
    let mut editor = Editor::new(source);
    editor.advance(vec![]);
    for (focused, active, enabled, mods) in [
        (true, false, true, Modifiers::CTRL),
        (false, true, true, Modifiers::CTRL),
        (true, true, false, Modifiers::CTRL),
        (true, true, true, Modifiers::CTRL | Modifiers::ALT),
    ] {
        editor.position(6, 1);
        editor.frame(focused, active, enabled, vec![key(Key::W, mods)]);
        assert_eq!(editor.selected(), "lpha:");
    }

    editor.document.editable = false;
    editor.position(2, 2);
    editor.advance(vec![key(Key::W, Modifiers::CTRL)]);
    assert_eq!(editor.selected(), "alpha");
}

#[test]
fn ctrl_w_after_edit_uses_current_text_and_never_reorders_coalesced_edits() {
    let source = "alpha: old\n";
    let mut editor = Editor::new(source);
    editor.advance(vec![]);
    editor.position(10, 7);
    let (out, update) = editor.frame_with_update(
        true,
        true,
        true,
        vec![
            Event::Text("café".to_owned()),
            key(Key::W, Modifiers::CTRL),
            Event::Copy,
        ],
    );
    let Some(EditorUpdate::Changed { document, .. }) = update else {
        panic!("editor did not report the typed change");
    };
    assert_eq!(&*document.text, "alpha: café\n");
    assert!(document.analysis().is_none());
    assert!(
        out.platform_output
            .commands
            .contains(&OutputCommand::CopyText("café".into()))
    );

    editor.document.document = document;
    editor.position(11, 11);
    let (_, update) = editor.frame_with_update(
        true,
        true,
        true,
        vec![
            Event::Text("-one".to_owned()),
            key(Key::W, Modifiers::CTRL),
            Event::Text("-two".to_owned()),
        ],
    );
    let Some(EditorUpdate::Changed { document, .. }) = update else {
        panic!("editor did not report the two typed changes");
    };
    assert_eq!(&*document.text, "alpha: café-one-two\n");
}

fn keyboard_edit(editor: &mut Editor, events: Vec<Event>) -> FullOutput {
    let (output, update) = editor.frame_with_update(true, true, true, events);
    match update {
        Some(EditorUpdate::Changed {
            document, caret, ..
        }) => {
            editor.document.document = document;
            editor.document.caret = caret;
        }
        Some(EditorUpdate::Rejected(_)) => panic!("исправная правка была отклонена"),
        None => (),
    }
    output
}

#[test]
fn editor_tab_indents_logical_lines_without_deleting_text() {
    let source = "alpha: 1\nёж: 2\nlast: 3\n";
    let mut editor = Editor::new(source);
    editor.advance(vec![]);
    let stop = "alpha: 1\nёж: 2\n".chars().count();
    editor.position(0, stop);
    keyboard_edit(&mut editor, vec![key(Key::Tab, Modifiers::NONE)]);
    assert_eq!(
        &*editor.document.document.text,
        "  alpha: 1\n  ёж: 2\nlast: 3\n"
    );
    assert_eq!(editor.range().primary.index.0, 0);
    assert_eq!(editor.range().secondary.index.0, stop + 4);
    assert_eq!(editor.selected(), "  alpha: 1\n  ёж: 2\n");
    keyboard_edit(&mut editor, vec![key(Key::Tab, Modifiers::SHIFT)]);
    assert_eq!(&*editor.document.document.text, source);
    assert_eq!(editor.range().primary.index.0, 0);
    assert_eq!(editor.range().secondary.index.0, stop);
}

#[test]
fn editor_edit_command_is_one_undo_step_and_redo_preserves_selection_direction() {
    let mut editor = Editor::new("x: 🚀\ny: old\n");
    editor.advance(vec![]);
    editor.position(1, 5);
    keyboard_edit(&mut editor, vec![key(Key::Tab, Modifiers::NONE)]);
    assert_eq!(&*editor.document.document.text, "  x: 🚀\ny: old\n");
    assert_eq!(editor.range().primary.index.0, 3);
    assert_eq!(editor.range().secondary.index.0, 7);
    keyboard_edit(
        &mut editor,
        vec![key(Key::Z, Modifiers::CTRL | Modifiers::COMMAND)],
    );
    assert_eq!(&*editor.document.document.text, "x: 🚀\ny: old\n");
    assert_eq!(editor.range().primary.index.0, 1);
    assert_eq!(editor.range().secondary.index.0, 5);
    keyboard_edit(
        &mut editor,
        vec![key(
            Key::Z,
            Modifiers::CTRL | Modifiers::SHIFT | Modifiers::COMMAND,
        )],
    );
    assert_eq!(&*editor.document.document.text, "  x: 🚀\ny: old\n");
}

#[test]
fn editor_shortcuts_keep_text_paste_and_navigation_in_input_order() {
    let mut editor = Editor::new("");
    editor.advance(vec![]);
    keyboard_edit(
        &mut editor,
        vec![
            key(Key::A, Modifiers::NONE),
            Event::Text("a".to_owned()),
            key(Key::Tab, Modifiers::NONE),
            Event::Paste("🐈".to_owned()),
            key(Key::ArrowLeft, Modifiers::NONE),
            Event::Text("й".to_owned()),
            key(Key::Enter, Modifiers::NONE),
            Event::Text("z".to_owned()),
        ],
    );
    assert_eq!(&*editor.document.document.text, "a й\nz🐈");
}

#[test]
fn editor_line_shortcuts_copy_duplicate_move_and_delete() {
    let mods = Modifiers::CTRL | Modifiers::COMMAND;
    let mut editor = Editor::new("первый\nвторой\nтретий");
    editor.advance(vec![]);
    editor.position(2, 2);
    let output = keyboard_edit(&mut editor, vec![Event::Copy]);
    assert!(
        output
            .platform_output
            .commands
            .contains(&OutputCommand::CopyText("первый\n".into()))
    );
    keyboard_edit(&mut editor, vec![key(Key::D, mods)]);
    assert_eq!(
        &*editor.document.document.text,
        "первый\nпервый\nвторой\nтретий"
    );
    assert_eq!(editor.range().primary.index.0, 9);
    keyboard_edit(
        &mut editor,
        vec![key(Key::ArrowDown, Modifiers::SHIFT | Modifiers::ALT)],
    );
    assert_eq!(
        &*editor.document.document.text,
        "первый\nвторой\nпервый\nтретий"
    );
    assert_eq!(editor.range().primary.index.0, 16);
    keyboard_edit(&mut editor, vec![key(Key::Y, mods)]);
    assert_eq!(&*editor.document.document.text, "первый\nвторой\nтретий");
    let output = keyboard_edit(&mut editor, vec![Event::Cut]);
    assert!(
        output
            .platform_output
            .commands
            .contains(&OutputCommand::CopyText("третий\n".into()))
    );
    assert_eq!(&*editor.document.document.text, "первый\nвторой\n");
}

#[test]
fn editor_edit_shortcuts_do_not_touch_frozen_read_only_or_ime_text() {
    let mut editor = Editor::new("x: old\n");
    let mods = Modifiers::CTRL | Modifiers::COMMAND;
    editor.advance(vec![]);
    editor.position(6, 3);
    let shortcuts = [
        key(Key::Tab, Modifiers::NONE),
        key(Key::D, mods),
        key(Key::Y, mods),
    ];
    let (_, frozen) = editor.frame_with_update(true, true, false, shortcuts.to_vec());
    assert!(frozen.is_none(), "замороженный редактор изменил текст");
    editor.document.editable = false;
    let (_, read_only) = editor.frame_with_update(true, true, true, shortcuts.to_vec());
    assert!(read_only.is_none(), "read-only изменил текст");
    assert_eq!(editor.selected(), "old");
    editor.document.editable = true;
    let (_, ime) = editor.frame_with_update(
        true,
        true,
        true,
        vec![
            Event::Ime(eframe::egui::ImeEvent::Preedit {
                text: "中".into(),
                active_range_chars: None,
            }),
            key(Key::Tab, Modifiers::NONE),
        ],
    );
    match ime {
        None => (),
        Some(EditorUpdate::Changed { document, .. }) => panic!(
            "незавершённый IME-ввод отправлен на диск: {:?}",
            document.text
        ),
        Some(EditorUpdate::Rejected(_)) => panic!("незавершённый IME-ввод отклонён"),
    }
    assert_eq!(&*editor.document.document.text, "x: old\n");
}

#[test]
fn editor_enter_matches_local_config_fixtures_and_preserves_literal_data() {
    let cases = [
        ("config.yml", "top:\n  - hello^", "top:\n  - hello\n  - ^"),
        ("config.yml", "top:\n  - item1\n  - ^", "top:\n  - item1\n^"),
        ("config.yml", "top:\n  - key:^", "top:\n  - key:\n      ^"),
        ("config.yml", "top:\n  key: |^", "top:\n  key: |\n    ^"),
        (
            "config.yml",
            "motd: &desc |\n  текст\n    - ^",
            "motd: &desc |\n  текст\n    - \n    ^",
        ),
        (
            "config.yml",
            "motd: |\n  - hello^",
            "motd: |\n  - hello\n  ^",
        ),
        (
            "config.yml",
            "motd: |\n  # fallback:^",
            "motd: |\n  # fallback:\n  ^",
        ),
        (
            "config.yml",
            "motd: 'start\n  - ^end'",
            "motd: 'start\n  - \n  ^end'",
        ),
        ("config.json", "{^}", "{\n  ^\n}"),
        (
            "config.json",
            "  \"name\": \"x{^\"",
            "  \"name\": \"x{\n  ^\"",
        ),
        (
            "config.toml",
            "[table]^\nitems = []",
            "[table]\n^\nitems = []",
        ),
        ("config.toml", "items = [^", "items = [\n    ^"),
        (
            "config.toml",
            "v = '''\n  data [^\n'''",
            "v = '''\n  data [\n  ^\n'''",
        ),
        (
            "config.properties",
            "xxx.yyy=zz^ttt",
            "xxx.yyy=zz\\\n  ^ttt",
        ),
        (
            "config.properties",
            "# co^mm\nxxx.yyy=zzzzzzz",
            "# co\n# ^mm\nxxx.yyy=zzzzzzz",
        ),
        (
            "config.properties",
            "xxx.yyy=zzzzzzz\\^",
            "xxx.yyy=zzzzzzz\\\n  ^",
        ),
        ("config.properties", "xxx.y^yy=zzttt", "xxx.y\n^yy=zzttt"),
        (
            "config.properties",
            "xxx.yyy=zzzzzzz^",
            "xxx.yyy=zzzzzzz\n^",
        ),
        ("config.conf", "a {^", "a {\n  ^"),
        (
            "config.conf",
            "v = \"\"\"\n  data [^\n\"\"\"",
            "v = \"\"\"\n  data [\n  ^\n\"\"\"",
        ),
    ];
    for (path, before, after) in cases {
        let (left, right) = before.split_once('^').expect("маркер каретки");
        let (expected_left, expected_right) = after.split_once('^').expect("маркер каретки");
        let mut editor = Editor::for_path(&format!("{left}{right}"), path);
        editor.advance(vec![]);
        editor.position(left.chars().count(), left.chars().count());
        keyboard_edit(&mut editor, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(
            &*editor.document.document.text,
            format!("{expected_left}{expected_right}"),
            "{path}: {before:?}"
        );
        assert_eq!(
            editor.range().primary.index.0,
            expected_left.chars().count(),
            "{path}: {before:?}"
        );
    }
}

#[test]
fn editor_pasted_newline_precedes_tab_and_divergent_edit_invalidates_redo() {
    let mut editor = Editor::new("ab");
    editor.advance(vec![]);
    editor.position(1, 1);
    keyboard_edit(
        &mut editor,
        vec![Event::Paste("\n".into()), key(Key::Tab, Modifiers::NONE)],
    );
    assert_eq!(&*editor.document.document.text, "a\n  b");
    let cmd = Modifiers::CTRL | Modifiers::COMMAND;
    keyboard_edit(&mut editor, vec![key(Key::Z, cmd)]);
    assert_eq!(&*editor.document.document.text, "a\nb");
    keyboard_edit(&mut editor, vec![key(Key::D, cmd)]);
    assert_eq!(&*editor.document.document.text, "a\nb\nb");
    keyboard_edit(&mut editor, vec![key(Key::Z, cmd | Modifiers::SHIFT)]);
    assert_eq!(&*editor.document.document.text, "a\nb\nb");
}

mod gutter;

#[test]
fn editor_comment_toggles_mixed_selected_lines_reversibly() {
    let source = "  path: café\n#old\n\nlast: 2\n";
    for path in ["test.yml", "test.toml", "test.properties", "test.conf"] {
        let mut editor = Editor::for_path(source, path);
        editor.advance(vec![]);
        let before = "  path: café\n#old\n\n".chars().count();
        let after = "#  path: café\n##old\n#\n".chars().count();
        let command = key(Key::Slash, Modifiers::CTRL | Modifiers::COMMAND);
        editor.position(0, before);
        keyboard_edit(&mut editor, vec![command.clone()]);
        assert_eq!(
            &*editor.document.document.text, "#  path: café\n##old\n#\nlast: 2\n",
            "{path}"
        );
        assert_eq!(editor.range().primary.index.0, 0);
        assert_eq!(editor.range().secondary.index.0, after);
        // Самостоятельная проекция ещё не содержит токенов нового комментария.
        assert!(editor.document.document.analysis().is_none());
        keyboard_edit(&mut editor, vec![command]);
        assert_eq!(&*editor.document.document.text, source, "{path}");
        assert_eq!(editor.range().primary.index.0, 0);
        assert_eq!(editor.range().secondary.index.0, before);
        keyboard_edit(
            &mut editor,
            vec![key(Key::Z, Modifiers::CTRL | Modifiers::COMMAND)],
        );
        assert_eq!(
            &*editor.document.document.text,
            "#  path: café\n##old\n#\nlast: 2\n"
        );
        keyboard_edit(
            &mut editor,
            vec![key(
                Key::Z,
                Modifiers::CTRL | Modifiers::SHIFT | Modifiers::COMMAND,
            )],
        );
        assert_eq!(&*editor.document.document.text, source);
    }
}

#[test]
fn editor_comment_uses_local_idea_prefixes_and_caret_rules() {
    let cases = [
        (
            "config.properties",
            "aa=bb\n^cc=dd\nvv=dd",
            "aa=bb\n#cc=dd\n^vv=dd",
        ),
        (
            "config.properties",
            "aa=bb\n^#cc=dd\nvv=dd",
            "aa=bb\ncc=dd\n^vv=dd",
        ),
        ("config.properties", "! ^a comment", " ^a comment"),
        (
            "config.properties",
            "#comment\\\n^key=x",
            "#comment\\\n#^key=x",
        ),
        (
            "config.yml",
            "  ^path: ok\nsecond: x",
            "#  path: ok\nse^cond: x",
        ),
        ("config.yml", "^", "#^"),
        ("config.yml", "a: 1\n  ^", "a: 1\n#  ^"),
        ("config.toml", "a=1\n^b=42", "a=1\n#^b=42"),
        ("config.conf", "  ^// enabled: true", "  ^ enabled: true"),
    ];
    for (path, before, after) in cases {
        let (left, right) = before.split_once('^').expect("маркер каретки");
        let (expected_left, expected_right) = after.split_once('^').expect("маркер каретки");
        let mut editor = Editor::for_path(&format!("{left}{right}"), path);
        editor.advance(vec![]);
        editor.position(left.chars().count(), left.chars().count());
        keyboard_edit(
            &mut editor,
            vec![key(Key::Slash, Modifiers::CTRL | Modifiers::COMMAND)],
        );
        assert_eq!(
            &*editor.document.document.text,
            format!("{expected_left}{expected_right}"),
            "{path}: {before:?}"
        );
        assert_eq!(
            editor.range().primary.index.0,
            expected_left.chars().count(),
            "{path}: {before:?}"
        );
    }
}

#[test]
fn editor_comment_leaves_literal_continuations_and_strict_json_unchanged() {
    let cases = [
        ("test.yml", "root: |\n  текст\n    #literal\nend: 1"),
        ("test.yml", "root: &tag >-\n  #literal\nend: 1"),
        ("test.yml", "root: 'long\n  #literal'\nend: 1"),
        ("test.yml", "x: [a,'line\n  #literal']"),
        ("test.yml", "x: {\"key\":\"line\n  #literal\"}"),
        ("test.yml", "x: [abc:#foo,\"line\n  #literal\"]"),
        ("test.toml", "v = '''\n  #literal\n'''\nend = 1"),
        ("test.toml", "v = \"\"\"\n  #literal\n\"\"\"\nend = 1"),
        ("test.conf", "v = \"\"\"\n  //literal\n\"\"\"\nend = 1"),
        ("test.properties", "key=foo\\\n  #literal\nend=1"),
        ("test.properties", "key=foo\\\n  !literal\nend=1"),
        ("test.json", "{ \"a\": 1 }"),
        ("test.txt", "#plain text"),
    ];
    for (path, source) in cases {
        let mut editor = Editor::for_path(source, path);
        editor.advance(vec![]);
        editor.position(source.chars().count(), 0);
        let command = key(Key::Slash, Modifiers::CTRL | Modifiers::COMMAND);
        editor.advance(vec![command.clone()]);
        assert_eq!(&*editor.document.document.text, source, "{path}");
        // Повтор на проекции не имеет права считать префикс доказанным токеном.
        editor.document.document = editor.document.document.edited(source.into());
        let index = source
            .find("literal")
            .map_or(0, |index| source[..index].chars().count());
        editor.position(index, index);
        editor.advance(vec![command]);
        assert_eq!(&*editor.document.document.text, source, "{path}");
    }
}

#[test]
fn editor_comment_respects_read_only_and_frozen_editor() {
    let mut editor = Editor::new("x: old\n");
    editor.advance(vec![]);
    editor.position(6, 3);
    let command = key(Key::Slash, Modifiers::CTRL | Modifiers::COMMAND);
    editor.frame(true, true, false, vec![command.clone()]);
    editor.document.editable = false;
    editor.advance(vec![command]);
    assert_eq!(editor.selected(), "old");
}

#[test]
fn editor_comment_handles_selected_trailing_blank_and_yaml_plain_apostrophe() {
    let source = "#a=b\n\n";
    let mut editor = Editor::for_path(source, "test.properties");
    editor.advance(vec![]);
    editor.position(source.chars().count(), 0);
    keyboard_edit(
        &mut editor,
        vec![key(Key::Slash, Modifiers::CTRL | Modifiers::COMMAND)],
    );
    assert_eq!(&*editor.document.document.text, "a=b\n\n");

    let source = "motd: Thanks 'friend\nnext: ok\n";
    let mut editor = Editor::new(source);
    editor.advance(vec![]);
    let start = "motd: Thanks 'friend\n".chars().count();
    editor.position(start, start);
    keyboard_edit(
        &mut editor,
        vec![key(Key::Slash, Modifiers::CTRL | Modifiers::COMMAND)],
    );
    assert_eq!(
        &*editor.document.document.text,
        "motd: Thanks 'friend\n#next: ok\n"
    );
}

fn pair_text(editor: &mut Editor, text: &str) {
    keyboard_edit(editor, vec![Event::Text(text.into())]);
}

#[test]
fn editor_generated_pairs_close_and_overtype_without_file_change() {
    for (path, old, left, right) in [
        ("config.yml", "root: ", "[", "]"),
        ("config.yml", "root: ", "'", "'"),
        ("config.yml", "root: ", "\"", "\""),
        ("config.toml", "root = ", "{", "}"),
        ("config.toml", "root = ", "'", "'"),
        ("config.json", "", "{", "}"),
        ("config.json", "{\"root\": ", "\"", "\""),
        ("config.conf", "root = ", "[", "]"),
        ("config.conf", "root = ", "\"", "\""),
    ] {
        let mut editor = Editor::for_path(old, path);
        editor.advance(vec![]);
        editor.position(old.chars().count(), old.chars().count());
        pair_text(&mut editor, left);
        let expected = format!("{old}{left}{right}");
        assert_eq!(&*editor.document.document.text, expected, "{path}");
        assert_eq!(editor.range().primary.index.0, old.chars().count() + 1);
        editor.advance(vec![Event::Text(right.into())]);
        assert_eq!(editor.range().primary.index.0, old.chars().count() + 2);
    }
}

#[test]
fn editor_pairs_track_native_unicode_paste_and_nested_rapid_input() {
    let mut editor = Editor::for_path("", "config.json");
    editor.advance(vec![]);
    keyboard_edit(
        &mut editor,
        vec![
            Event::Text("[".into()),
            Event::Text("{".into()),
            Event::Text("}".into()),
            Event::Text("]".into()),
        ],
    );
    assert_eq!(&*editor.document.document.text, "[{}]");
    assert_eq!(editor.range().primary.index.0, 4);
    let mut editor = Editor::for_path("root: ", "config.yml");
    editor.advance(vec![]);
    editor.position(6, 6);
    pair_text(&mut editor, "\"");
    pair_text(&mut editor, "ёж");
    keyboard_edit(&mut editor, vec![Event::Paste("🐈".into())]);
    assert_eq!(&*editor.document.document.text, "root: \"ёж🐈\"");
    editor.advance(vec![Event::Text("\"".into())]);
    assert_eq!(editor.range().primary.index.0, 11);
}

#[test]
fn editor_backspace_removes_only_generated_empty_pairs() {
    let backspace = key(Key::Backspace, Modifiers::NONE);
    let mut editor = Editor::for_path("", "config.json");
    editor.advance(vec![]);
    keyboard_edit(
        &mut editor,
        vec![Event::Text("{".into()), Event::Text("{".into())],
    );
    assert_eq!(&*editor.document.document.text, "{{}}");
    keyboard_edit(&mut editor, vec![backspace.clone()]);
    assert_eq!(&*editor.document.document.text, "{}");
    keyboard_edit(&mut editor, vec![backspace.clone()]);
    assert_eq!(&*editor.document.document.text, "");
    for stored in ["{}", "[]", "\"\""] {
        let mut editor = Editor::for_path(stored, "config.json");
        editor.advance(vec![]);
        editor.position(1, 1);
        keyboard_edit(&mut editor, vec![backspace.clone()]);
        assert_eq!(&*editor.document.document.text, &stored[1..], "{stored}");
    }
    let mut editor = Editor::for_path("[]", "config.json");
    editor.advance(vec![]);
    editor.position(1, 1);
    pair_text(&mut editor, "]");
    assert_eq!(&*editor.document.document.text, "[]]");
}

#[test]
fn editor_pairs_escape_quote_and_balance_inner_content() {
    let mut editor = Editor::for_path("", "config.json");
    editor.advance(vec![]);
    pair_text(&mut editor, "\"");
    pair_text(&mut editor, "\\");
    pair_text(&mut editor, "\"");
    assert_eq!(&*editor.document.document.text, "\"\\\"\"");
    editor.advance(vec![Event::Text("\"".into())]);
    assert_eq!(editor.range().primary.index.0, 4);

    let mut editor = Editor::for_path("", "config.json");
    editor.advance(vec![]);
    pair_text(&mut editor, "[");
    keyboard_edit(&mut editor, vec![Event::Paste("[".into())]);
    pair_text(&mut editor, "]");
    assert_eq!(&*editor.document.document.text, "[[]]");
    editor.advance(vec![Event::Text("]".into())]);
    assert_eq!(editor.range().primary.index.0, 4);
}

#[test]
fn editor_pairs_preserve_reverse_unicode_surround_selection() {
    for (source, end) in [("root: café", 10), ("root: 'café'", 12)] {
        let mut editor = Editor::new(source);
        editor.advance(vec![]);
        editor.position(6, end);
        pair_text(&mut editor, "\"");
        assert_eq!(&*editor.document.document.text, "root: \"café\"");
        assert_eq!(editor.selected(), "café");
        assert_eq!(editor.range().primary.index.0, 7);
        assert_eq!(editor.range().secondary.index.0, 11);
    }
}

#[test]
fn editor_pairs_do_not_autocomplete_literal_comments_or_unsupported_formats() {
    for (path, before, input, after) in [
        ("config.yml", "motd: hello ^", "[", "motd: hello [^"),
        (
            "config.yml",
            "title: Hello\n  ^world",
            "{",
            "title: Hello\n  {^world",
        ),
        ("config.yml", "motd: https:^", "[", "motd: https:[^"),
        (
            "config.yml",
            "motd: |\n  текст ^",
            "\"",
            "motd: |\n  текст \"^",
        ),
        ("config.yml", "root: ^\"", "\"", "root: \"^\""),
        (
            "config.yml",
            "x: [abc:#foo,\"line\n  #literal^\"]",
            "[",
            "x: [abc:#foo,\"line\n  #literal[^\"]",
        ),
        ("config.yml", "# comment ^", "{", "# comment {^"),
        (
            "config.toml",
            "v = '''\n  literal ^\n'''",
            "{",
            "v = '''\n  literal {^\n'''",
        ),
        ("config.toml", "v = \"\"^", "\"", "v = \"\"\"^"),
        (
            "config.json",
            "{\"name\":\"literal ^\"}",
            "[",
            "{\"name\":\"literal [^\"}",
        ),
        ("config.json", "^", "'", "'^"),
        (
            "config.conf",
            "root = \"\"\"\n  literal ^\n\"\"\"",
            "[",
            "root = \"\"\"\n  literal [^\n\"\"\"",
        ),
        ("config.conf", "root = $^", "{", "root = ${^"),
        ("config.properties", "root=^", "[", "root=[^"),
        ("plain.txt", "^", "{", "{^"),
    ] {
        let (left, right) = before.split_once('^').expect("маркер");
        let (expected_left, expected_right) = after.split_once('^').expect("маркер");
        let source = format!("{left}{right}");
        for projected in [false, true] {
            let mut editor = Editor::for_path(&source, path);
            if projected {
                editor.document.document = editor.document.document.edited(source.clone().into());
            }
            editor.advance(vec![]);
            editor.position(left.chars().count(), left.chars().count());
            pair_text(&mut editor, input);
            assert_eq!(
                &*editor.document.document.text,
                format!("{expected_left}{expected_right}"),
                "{path}: {before:?} projected={projected}"
            );
            assert_eq!(
                editor.range().primary.index.0,
                expected_left.chars().count(),
                "{path}: {before:?}"
            );
        }
    }
}

#[test]
fn editor_pair_provenance_clears_on_navigation_undo_and_external_snapshot() {
    let mut editor = Editor::for_path("", "config.json");
    editor.advance(vec![]);
    pair_text(&mut editor, "[");
    editor.advance(vec![key(Key::ArrowRight, Modifiers::NONE)]);
    editor.advance(vec![key(Key::ArrowLeft, Modifiers::NONE)]);
    keyboard_edit(&mut editor, vec![key(Key::Backspace, Modifiers::NONE)]);
    assert_eq!(&*editor.document.document.text, "]");

    let mut editor = Editor::for_path("", "config.json");
    editor.advance(vec![]);
    pair_text(&mut editor, "[");
    let cmd = Modifiers::CTRL | Modifiers::COMMAND;
    keyboard_edit(&mut editor, vec![key(Key::Z, cmd)]);
    assert_eq!(&*editor.document.document.text, "");
    keyboard_edit(&mut editor, vec![key(Key::Z, cmd | Modifiers::SHIFT)]);
    assert_eq!(&*editor.document.document.text, "[]");
    pair_text(&mut editor, "]");
    assert_eq!(&*editor.document.document.text, "[]]");

    let mut editor = Editor::for_path("", "config.json");
    editor.advance(vec![]);
    pair_text(&mut editor, "[");
    editor.document.document =
        PreviewText::for_path("[1]".into(), std::path::Path::new("config.json"));
    editor.position(2, 2);
    pair_text(&mut editor, "]");
    assert_eq!(&*editor.document.document.text, "[1]]");
}

#[test]
fn editor_pair_rules_are_inactive_in_paste_ime_viewer_and_modal() {
    let mut editor = Editor::for_path("", "config.json");
    editor.advance(vec![]);
    keyboard_edit(&mut editor, vec![Event::Paste("[".into())]);
    assert_eq!(&*editor.document.document.text, "[");
    keyboard_edit(&mut editor, vec![Event::Paste("{}".into())]);
    assert_eq!(&*editor.document.document.text, "[{}");
    editor.frame(true, true, false, vec![Event::Text("[".into())]);
    editor.document.editable = false;
    editor.advance(vec![Event::Text("[".into())]);
    assert_eq!(&*editor.document.document.text, "[{}");
    editor.document.editable = true;
    editor.frame(
        true,
        true,
        true,
        vec![Event::Ime(eframe::egui::ImeEvent::Preedit {
            text: "{".into(),
            active_range_chars: None,
        })],
    );
    keyboard_edit(
        &mut editor,
        vec![Event::Ime(eframe::egui::ImeEvent::Commit("{".into()))],
    );
    assert_eq!(&*editor.document.document.text, "[{}{");
}

#[test]
fn editor_pairs_accept_real_winit_key_and_text_order() {
    let mut editor = Editor::for_path("", "config.json");
    editor.advance(vec![]);
    keyboard_edit(
        &mut editor,
        vec![
            key(Key::OpenBracket, Modifiers::NONE),
            Event::Text("[".into()),
            key(Key::Space, Modifiers::NONE),
            Event::Text(" ".into()),
            key(Key::OpenCurlyBracket, Modifiers::SHIFT),
            Event::Text("{".into()),
            key(Key::Quote, Modifiers::SHIFT),
            Event::Text("\"".into()),
        ],
    );
    assert_eq!(&*editor.document.document.text, "[ {\"\"}]");
    assert_eq!(editor.range().primary.index.0, 4);
    editor.advance(vec![
        key(Key::Quote, Modifiers::SHIFT),
        Event::Text("\"".into()),
        key(Key::CloseCurlyBracket, Modifiers::SHIFT),
        Event::Text("}".into()),
        key(Key::CloseBracket, Modifiers::NONE),
        Event::Text("]".into()),
    ]);
    assert_eq!(editor.range().primary.index.0, 7);
}
