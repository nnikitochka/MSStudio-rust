use super::*;

const BROKEN: &str = "имя=\\uXYZQ\nостальное=good\nдва=\\uYQXZ\n";

fn positions(source: &str) -> (usize, usize) {
    let offsets: Vec<_> = source
        .match_indices("\\u")
        .map(|(byte, _)| source[..byte].chars().count())
        .collect();
    (offsets[0], offsets[1])
}

#[test]
fn diagnostic_navigation_in_read_only_editor_uses_only_reported_error() {
    let mut editor = Editor::for_path(BROKEN, "probe.properties");
    editor.document.editable = false;
    let (first, _) = positions(BROKEN);
    editor.advance(vec![]);
    editor.advance(vec![key(Key::F2, Modifiers::NONE)]);
    assert_eq!(editor.range().primary.index.0, first);
    editor.advance(vec![key(Key::F2, Modifiers::NONE)]);
    assert_eq!(editor.range().primary.index.0, first);
    editor.advance(vec![key(Key::F2, Modifiers::NONE)]);
    assert_eq!(editor.range().primary.index.0, first);
    editor.advance(vec![key(Key::F2, Modifiers::SHIFT)]);
    assert_eq!(editor.range().primary.index.0, first);
    assert_eq!(&*editor.document.document.text, BROKEN);
}

#[test]
fn diagnostic_shortcut_respects_order_with_input_and_current_analysis() {
    let (first, _) = positions(BROKEN);
    let mut editor = Editor::for_path(BROKEN, "probe.properties");
    editor.advance(vec![]);
    keyboard_edit(
        &mut editor,
        vec![key(Key::F2, Modifiers::NONE), Event::Text("x".into())],
    );
    let expected: String = BROKEN
        .chars()
        .take(first)
        .chain(['x'])
        .chain(BROKEN.chars().skip(first))
        .collect();
    assert_eq!(editor.document.document.text.as_ref(), &expected);

    let mut editor = Editor::for_path(BROKEN, "probe.properties");
    editor.advance(vec![]);
    keyboard_edit(
        &mut editor,
        vec![Event::Text("x".into()), key(Key::F2, Modifiers::NONE)],
    );
    assert_eq!(editor.document.document.text.as_ref(), format!("x{BROKEN}"));
    assert_eq!(editor.range().primary.index.0, 1);
    assert!(editor.document.document.analysis().is_none());
}

#[test]
fn diagnostic_shortcut_does_not_cross_modal_and_ime_boundaries() {
    let mut editor = Editor::for_path(BROKEN, "probe.properties");
    editor.advance(vec![]);
    editor.frame(true, true, false, vec![key(Key::F2, Modifiers::NONE)]);
    assert_eq!(editor.range().primary.index.0, 0);
    editor.advance(vec![
        Event::Ime(eframe::egui::ImeEvent::Preedit {
            text: "è".into(),
            active_range_chars: None,
        }),
        key(Key::F2, Modifiers::NONE),
    ]);
    assert_eq!(editor.document.document.text.as_ref(), BROKEN);
}

#[test]
fn repeated_diagnostic_at_same_offset_leaves_reverse_selection_intact() {
    let source = "имя=\\uXYZQ\n";
    let at = source.chars().position(|ch| ch == '\\').unwrap();
    let mut editor = Editor::for_path(source, "probe.properties");
    editor.advance(vec![]);
    editor.position(at, at + 2);
    let original = editor.range();
    editor.advance(vec![key(Key::F2, Modifiers::NONE)]);
    assert_eq!(editor.range(), original);
}

#[test]
fn diagnostic_starts_at_structural_selection_visual_anchor() {
    let source = "name=\\uXYZQ\n";
    let at = source.chars().position(|ch| ch == '\\').unwrap();
    let mut editor = Editor::for_path(source, "probe.properties");
    editor.advance(vec![]);
    editor.position(at, at);
    editor.advance(vec![key(Key::W, Modifiers::CTRL)]);
    let selection = editor.range();
    assert!(!selection.is_empty() && selection.primary.index.0 != at);
    editor.advance(vec![key(Key::F2, Modifiers::NONE)]);
    assert_eq!(editor.range(), selection);
}
