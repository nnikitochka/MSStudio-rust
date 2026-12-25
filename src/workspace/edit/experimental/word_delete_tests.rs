use super::{EditorInput as E, command_tests::Fixture, *};

#[test]
fn word_delete_respects_direction_spaces_and_separate_final_line_break() {
    for (text, left, backwards, expected) in [
        ("  Жук, кот\nx", "", false, "Жук, кот\nx"),
        ("  Жук, кот\nx", "  Жук", false, "  Жук кот\nx"),
        ("  Жук, кот\nx", "  Жук, ", true, "  Жуккот\nx"),
        ("  Жук, кот\nx", "  Жук, кот", false, "  Жук, котx"),
        ("a\nx", "a\n", true, "ax"),
        ("a\n  x", "a\n  ", true, "a\nx"),
        ("a\n  x", "a\n", false, "a\nx"),
    ] {
        let mut f = Fixture::new("x.txt", text);
        let cursor = Selection::caret(left.len());
        f.select(cursor);
        assert!(
            f.run(vec![E::DeleteWord {
                backward: backwards
            }])
            .text_changed
        );
        assert_eq!(f.snapshot().0, expected);
        f.run(vec![E::Undo]);
        assert_eq!(f.snapshot(), (text.into(), cursor));
        assert!(!f.run(vec![E::Undo]).changed);
    }
}

#[test]
fn word_delete_keeps_emoji_combining_marks_and_directed_selection_exact() {
    for (text, at, backward, expected) in [
        ("x 👩🏽‍💻 y", "x ".len(), false, "x  y"),
        ("x 👩🏽‍💻 y", "x 👩🏽‍💻".len(), true, "x  y"),
        ("x е\u{301} y", "x е".len(), false, "x  y"),
        ("x е\u{301} y", "x е".len(), true, "x  y"),
    ] {
        let mut f = Fixture::new("x.txt", text);
        let cursor = Selection::caret(at);
        f.select(cursor);
        assert!(f.run(vec![E::DeleteWord { backward }]).text_changed);
        assert_eq!(f.snapshot().0, expected);
        f.run(vec![E::Undo]);
        assert_eq!(f.snapshot(), (text.into(), cursor));
    }
    for backward in [false, true] {
        let text = "aЖукz";
        let selected = Selection {
            anchor: "aЖук".len(),
            head: 1,
        };
        let mut f = Fixture::new("x.txt", text);
        f.select(selected);
        assert!(f.run(vec![E::DeleteWord { backward }]).text_changed);
        assert_eq!(f.snapshot(), ("az".into(), Selection::caret(1)));
        f.run(vec![E::Undo]);
        assert_eq!(f.snapshot(), (text.into(), selected));
    }
}

#[test]
fn word_delete_stops_at_empty_edges_and_rejects_an_oversized_merged_row() {
    let mut f = Fixture::new("x.txt", "a");
    for (at, backward) in [(0, true), (1, false)] {
        let cursor = Selection::caret(at);
        f.select(cursor);
        assert!(!f.run(vec![E::DeleteWord { backward }]).changed);
        assert_eq!(f.snapshot(), ("a".into(), cursor));
        assert!(!f.workspace.edit_dirty(f.file));
    }
    let half = MAX_EDITOR_LINE_COLUMNS / 2 + 1;
    let text = format!("{}\n{}", "a".repeat(half), "b".repeat(half));
    let mut f = Fixture::new("x.txt", &text);
    let cursor = Selection::caret(half);
    f.select(cursor);
    let revision = f.revision();
    let input = f.input(vec![E::DeleteWord { backward: false }]);
    let denied = f.workspace.apply_experimental_input(input, Instant::now());
    assert_eq!(denied.error, Some(EditError::BudgetRejected));
    assert!(!denied.changed);
    assert_eq!(f.revision(), revision);
    assert_eq!(f.snapshot(), (text, cursor));
    assert!(!f.workspace.edit_dirty(f.file));
    assert!(!f.run(vec![E::Undo]).changed);
}
