use super::*;

fn number_at(output: &FullOutput, line: usize) -> Pos2 {
    let line = line.to_string();
    let label = output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Text(text) if text.galley.text() == line => Some(text),
            _ => None,
        })
        .expect("видимый номер");
    label.pos + label.galley.size() * 0.5
}

fn press(pos: Pos2) -> Vec<Event> {
    vec![Event::PointerMoved(pos), button(pos, true, Modifiers::NONE)]
}

fn selected_primary(output: &FullOutput) -> Vec<&str> {
    output
        .platform_output
        .commands
        .iter()
        .filter_map(|command| match command {
            OutputCommand::TextSelectionSettled(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn gutter_press_drag_reverse_and_release_use_complete_unicode_lines() {
    let source = "alpha\nпривет\n\nlast";
    let mut editor = Editor::new(source);
    let output = editor.advance(vec![]);
    let row1 = number_at(&output, 1);
    let row2 = number_at(&output, 2);
    let row4 = number_at(&output, 4);

    editor.advance(press(row2));
    assert_eq!(editor.selected(), "привет\n");
    assert_eq!(editor.range().secondary.index.0, 6);
    assert_eq!(editor.range().primary.index.0, 13);

    editor.advance(vec![Event::PointerMoved(row1)]);
    assert_eq!(editor.selected(), "alpha\nпривет\n");
    assert_eq!(editor.range().primary.index.0, 0);
    assert_eq!(editor.range().secondary.index.0, 13);

    // Уходим за gutter вправо, но продолжаем выбирать целые строки.
    let outside = pos2(row4.x + 120., row4.y);
    editor.advance(vec![Event::PointerMoved(outside)]);
    assert_eq!(editor.selected(), "привет\n\nlast");
    assert_eq!(editor.range().secondary.index.0, 6);
    assert_eq!(editor.range().primary.index.0, source.chars().count());

    let output = editor.advance(vec![button(outside, false, Modifiers::NONE)]);
    assert_eq!(selected_primary(&output), vec!["привет\n\nlast"]);
    assert_eq!(editor.document.document.text.as_ref(), source);
    let output = editor.advance(vec![Event::Copy]);
    assert!(output.platform_output.commands.iter().any(
        |command| matches!(command, OutputCommand::CopyText(text) if text == "привет\n\nlast")
    ));
}

#[test]
fn gutter_selects_empty_and_final_lines_in_read_only_editor() {
    let source = "first\n\nпоследняя";
    let mut editor = Editor::new(source);
    editor.document.editable = false;
    let output = editor.advance(vec![]);
    let blank = number_at(&output, 2);
    let last = number_at(&output, 3);

    editor.advance(press(blank));
    let output = editor.advance(vec![button(blank, false, Modifiers::NONE)]);
    assert_eq!(editor.selected(), "\n");
    assert_eq!(selected_primary(&output), vec!["\n"]);

    editor.click(last, Modifiers::NONE);
    assert_eq!(editor.selected(), "последняя");
    assert_eq!(editor.range().primary.index.0, source.chars().count());

    let mut eof = Editor::new("one\n");
    let output = eof.advance(vec![]);
    let empty_eof = number_at(&output, 2);
    eof.advance(press(empty_eof));
    let output = eof.advance(vec![button(empty_eof, false, Modifiers::NONE)]);
    assert!(eof.range().is_empty());
    assert_eq!(eof.range().primary.index.0, 4);
    assert!(selected_primary(&output).is_empty());
}

#[test]
fn gutter_press_and_release_in_same_frame_work_even_from_an_inactive_editor() {
    let mut editor = Editor::new("line1\nline2\nline3");
    let output = editor.frame(true, false, true, vec![]);
    let row2 = number_at(&output, 2);
    let mut events = press(row2);
    events.push(button(row2, false, Modifiers::NONE));
    let output = editor.frame(true, false, true, events);
    assert_eq!(editor.selected(), "line2\n");
    assert_eq!(selected_primary(&output), vec!["line2\n"]);

    let row1 = number_at(&output, 1);
    let mut events = press(row2);
    events.push(Event::PointerMoved(row1));
    events.push(button(row1, false, Modifiers::NONE));
    let output = editor.advance(events);
    assert_eq!(editor.selected(), "line1\nline2\n");
    assert_eq!(editor.range().primary.index.0, 0);
    assert_eq!(selected_primary(&output), vec!["line1\nline2\n"]);
    let output = editor.advance(vec![]);
    assert!(selected_primary(&output).is_empty());
}

#[test]
fn gutter_does_not_resume_a_drag_after_modal_or_window_focus_loss() {
    let source = "line1\nline2\nline3";
    for modal in [false, true] {
        let mut editor = Editor::new(source);
        let output = editor.advance(vec![]);
        let row1 = number_at(&output, 1);
        let row2 = number_at(&output, 2);
        editor.advance(press(row2));
        let before = editor.range();
        let hidden = editor.frame(modal, true, !modal, vec![Event::PointerMoved(row1)]);
        assert!(selected_primary(&hidden).is_empty());
        editor.advance(vec![Event::PointerMoved(row1)]);
        editor.advance(vec![button(row1, false, Modifiers::NONE)]);
        assert_eq!(editor.range(), before);
        assert_eq!(editor.document.document.text.as_ref(), source);
    }
}

#[test]
fn gutter_drags_keep_x_scroll_and_extend_beyond_visible_rows() {
    let source = "a".repeat(200) + "\n";
    let mut editor = Editor::new(&source.repeat(100));
    editor.document.scroll = Some([310, 0]);
    editor.document.restore_scroll = true;
    let output = editor.advance(vec![]);
    editor.document.restore_scroll = false;
    let row5 = number_at(&output, 5);
    let owner = widget_id(1, FileId::Live(1), 1);
    let id = crate::ui::scroll::state_id("editor-text", owner);
    let offset = |editor: &Editor| {
        eframe::egui::scroll_area::State::load(&editor.context, id)
            .unwrap()
            .clamped_offset()
    };
    assert_eq!(offset(&editor).x, 310.);
    editor.advance(press(row5));
    let outside = pos2(row5.x, editor.rect.bottom() + 40.);
    editor.advance(vec![Event::PointerMoved(outside)]);
    for _ in 0..5 {
        editor.advance(vec![]);
    }
    editor.advance(vec![button(outside, false, Modifiers::NONE)]);
    assert_eq!(offset(&editor).x, 310.);
    assert!(offset(&editor).y > 0.);
    assert!(editor.selected().lines().count() > 10);
}
