use super::*;

const TEXT: &str = "key: aё🌳бz rest\n";
const START: usize = 6;
const END: usize = 8;

fn before() -> (Editor, Pos2, Pos2) {
    let mut editor = Editor::new(TEXT);
    editor.advance(vec![]);
    editor.position(START, END);
    let frame = editor.advance(vec![]);
    let (render, _) = rendered(&frame, TEXT);
    let mut inside = point(render, START);
    inside.x = (inside.x + point(render, START + 1).x) * 0.5;
    let destination = point(render, TEXT.chars().count() - 1);
    (editor, inside, destination)
}

fn press(editor: &mut Editor, at: Pos2) {
    editor.advance(vec![
        Event::PointerMoved(at),
        button(at, true, Modifiers::NONE),
    ]);
}

fn move_to(editor: &mut Editor, at: Pos2) {
    editor.advance(vec![Event::PointerMoved(at)]);
}

fn release(editor: &mut Editor, at: Pos2, mods: Modifiers) {
    editor.advance(vec![button(at, false, mods)]);
}

#[test]
fn editor_drag_moves_text_atomically_selects_payload_and_restores_reverse_selection_on_undo() {
    let (mut editor, from, to) = before();
    let original = editor.range();
    press(&mut editor, from);
    assert_eq!(editor.range(), original);
    move_to(&mut editor, to);
    assert_eq!(editor.range(), original);
    release(&mut editor, to, Modifiers::NONE);
    assert_eq!(&*editor.document.document.text, TEXT);
    keyboard_edit(&mut editor, vec![]);
    assert_eq!(&*editor.document.document.text, "key: aбz restё🌳\n");
    assert_eq!(editor.selected(), "ё🌳");
    assert_eq!(
        editor.range().primary.index.0,
        "key: aбz rest".chars().count()
    );
    keyboard_edit(
        &mut editor,
        vec![key(Key::Z, Modifiers::COMMAND | Modifiers::CTRL)],
    );
    assert_eq!(&*editor.document.document.text, TEXT);
    assert_eq!(editor.range(), original);
}

#[test]
fn editor_drag_copy_and_inside_drop_never_remove_original() {
    let (mut editor, from, _) = before();
    let frame = editor.advance(vec![]);
    let (render, _) = rendered(&frame, TEXT);
    let destination = point(render, 0);
    press(&mut editor, from);
    move_to(&mut editor, destination);
    release(
        &mut editor,
        destination,
        Modifiers::CTRL | Modifiers::COMMAND,
    );
    keyboard_edit(&mut editor, vec![]);
    assert_eq!(&*editor.document.document.text, "ё🌳key: aё🌳бz rest\n");
    assert_eq!(editor.selected(), "ё🌳");

    let (mut editor, from, to) = before();
    let original = editor.range();
    press(&mut editor, from);
    move_to(&mut editor, to);
    move_to(&mut editor, from);
    release(&mut editor, from, Modifiers::CTRL | Modifiers::COMMAND);
    editor.advance(vec![]);
    assert_eq!(&*editor.document.document.text, TEXT);
    assert_eq!(editor.range(), original);
}

#[test]
fn editor_selection_click_collapses_only_when_released() {
    let (mut editor, from, _) = before();
    let original = editor.range();
    press(&mut editor, from);
    assert_eq!(editor.range(), original);
    release(&mut editor, from, Modifiers::NONE);
    assert!(editor.range().is_empty());
    assert_eq!(&*editor.document.document.text, TEXT);
}

#[test]
fn editor_drag_cancels_escape_outside_modal_focus_loss_and_race() {
    for cancel in 0..5 {
        let (mut editor, from, to) = before();
        press(&mut editor, from);
        move_to(&mut editor, to);
        match cancel {
            0 => {
                editor.advance(vec![key(Key::Escape, Modifiers::NONE)]);
            }
            1 => {
                editor.frame(true, true, false, vec![]);
            }
            2 => {
                editor.frame(false, true, true, vec![]);
            }
            3 => {
                editor.document.document = PreviewText::for_path(
                    TEXT.replace("rest", "different"),
                    std::path::Path::new("test.yml"),
                );
            }
            _ => {}
        }
        let destination = if cancel == 4 { pos2(-20., -20.) } else { to };
        release(&mut editor, destination, Modifiers::NONE);
        editor.advance(vec![]);
        assert_eq!(
            &*editor.document.document.text,
            if cancel == 3 {
                "key: aё🌳бz different\n"
            } else {
                TEXT
            }
        );
    }
}

#[test]
fn editor_drag_without_proven_owner_and_reader_do_not_modify_the_file() {
    let (mut editor, from, to) = before();
    editor.advance(vec![
        Event::PointerMoved(from),
        button(from, true, Modifiers::NONE),
        Event::PointerMoved(to),
        button(to, false, Modifiers::NONE),
    ]);
    keyboard_edit(&mut editor, vec![]);
    // Egui does not confirm a TextEdit owner for this long press+release
    // batch. Cancel rather than inferring a drag from the release location.
    assert_eq!(&*editor.document.document.text, TEXT);

    let (mut editor, from, to) = before();
    editor.document.editable = false;
    press(&mut editor, from);
    move_to(&mut editor, to);
    release(&mut editor, to, Modifiers::NONE);
    editor.advance(vec![]);
    assert_eq!(&*editor.document.document.text, TEXT);
}

#[test]
fn coalesced_mouse_outside_active_press_interval_does_not_become_a_move() {
    let (mut editor, _from, far) = before();
    let frame = editor.advance(vec![]);
    let (render, _) = rendered(&frame, TEXT);
    let mut press_at = point(render, END);
    press_at.x -= 0.3;
    let mut release_at = point(render, END);
    release_at.x += 4.5;
    editor.advance(vec![
        Event::PointerMoved(far),
        Event::PointerMoved(press_at),
        button(press_at, true, Modifiers::NONE),
        button(release_at, false, Modifiers::NONE),
        Event::PointerMoved(far),
    ]);
    editor.advance(vec![]);
    assert_eq!(&*editor.document.document.text, TEXT);
}

#[test]
fn two_gestures_in_one_frame_never_commit_a_previous_target() {
    let (mut editor, from, to) = before();
    press(&mut editor, from);
    move_to(&mut editor, to);
    editor.advance(vec![
        button(to, false, Modifiers::NONE),
        button(from, true, Modifiers::NONE),
        button(from, false, Modifiers::NONE),
    ]);
    editor.advance(vec![]);
    assert_eq!(&*editor.document.document.text, TEXT);
}

#[test]
fn queued_drop_has_precedence_over_the_next_keyboard_undo() {
    let (mut editor, from, to) = before();
    press(&mut editor, from);
    move_to(&mut editor, to);
    release(&mut editor, to, Modifiers::NONE);
    keyboard_edit(
        &mut editor,
        vec![key(Key::Z, Modifiers::CTRL | Modifiers::COMMAND)],
    );
    assert_eq!(&*editor.document.document.text, TEXT);
}
