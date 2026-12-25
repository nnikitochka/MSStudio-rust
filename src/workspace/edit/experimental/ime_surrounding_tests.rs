use super::{EditorInput as E, command_tests::Fixture, *};

fn erase(source: Selection, before_chars: usize, after_chars: usize) -> E {
    E::DeleteSurrounding {
        source,
        before_chars,
        after_chars,
    }
}

#[test]
fn ime_removes_scalar_counts_around_directed_selection_one_undo() {
    let source = "aé🦀XYβ😊z";
    let at = source.find("XY").unwrap();
    let selected = Selection {
        anchor: at + 2,
        head: at,
    };
    let mut f = Fixture::new("x.txt", source);
    f.select(selected);
    let response = f.run(vec![erase(selected, 2, 2)]);
    assert!(response.surrounding_applied && response.text_changed && response.clipboard.is_none());
    assert_eq!(
        f.snapshot(),
        ("aXYz".into(), Selection { anchor: 3, head: 1 })
    );
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), (source.into(), selected));
    assert!(!f.run(vec![E::Undo]).changed);
    f.run(vec![E::Redo]);
    assert_eq!(f.snapshot().0, "aXYz");
}

#[test]
fn ime_surrounding_clamps_counts_and_keeps_exact_codepoints_not_whole_graphemes() {
    let source = "α👩🏽‍💻Y";
    let at = source.find('Y').unwrap();
    let mut f = Fixture::new("x.txt", source);
    let selected = Selection::caret(at);
    f.select(selected);
    f.run(vec![erase(selected, 1, 0)]);
    assert_eq!(f.snapshot(), ("α👩🏽‍Y".into(), Selection::caret("α👩🏽‍".len())));
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), (source.into(), selected));
    f.run(vec![erase(selected, usize::MAX, usize::MAX)]);
    assert_eq!(f.snapshot(), ("".into(), Selection::caret(0)));
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), (source.into(), selected));
    let unused = f.run(vec![erase(selected, 0, 0)]);
    assert!(unused.surrounding_applied && !unused.changed && !unused.text_changed);
    assert!(!f.run(vec![E::Undo]).changed);
}

#[test]
fn ime_refuses_ambiguous_or_stale_batch_before_side_effects_and_accepts_matching_commit() {
    let source = "aéXYβz";
    let at = source.find("XY").unwrap();
    let old = Selection {
        anchor: at,
        head: at + 2,
    };
    let selected = Selection {
        anchor: at + 2,
        head: at,
    };
    let mut f = Fixture::new("x.txt", source);
    f.select(selected);
    for commands in [
        vec![erase(old, 1, 1)],
        vec![E::Copy, erase(selected, 1, 1)],
        vec![E::Insert("x".into()), erase(selected, 1, 1)],
        vec![erase(selected, 1, 1), erase(selected, 1, 1)],
        vec![erase(selected, 1, 1), E::Insert("ordinary paste".into())],
        vec![
            erase(selected, 1, 1),
            E::ImeCommit("x".into()),
            E::ImeCommit("y".into()),
        ],
    ] {
        let input = f.input(commands);
        let denied = f.workspace.apply_experimental_input(input, Instant::now());
        assert_eq!(denied.error, Some(EditError::StaleRevision));
        assert!(!denied.surrounding_applied && denied.clipboard.is_none() && !denied.changed);
        assert_eq!(f.snapshot(), (source.into(), selected));
    }
    let stale = f.input(vec![erase(selected, 1, 1)]);
    f.run(vec![E::Insert("changed".into())]);
    assert_eq!(
        f.workspace
            .apply_experimental_input(stale, Instant::now())
            .error,
        Some(EditError::StaleRevision)
    );
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), (source.into(), selected));
    f.run(vec![
        E::EndTyping,
        erase(selected, 1, 1),
        E::ImeCommit("Ж".into()),
    ]);
    assert_eq!(f.snapshot().0, "aЖz");
    f.run(vec![E::Undo]);
    assert_eq!(
        f.snapshot(),
        ("aXYz".into(), Selection { anchor: 3, head: 1 })
    );
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), (source.into(), selected));
}

#[test]
fn rejected_ime_join_does_not_apply_the_later_commit() {
    let half = MAX_EDITOR_LINE_COLUMNS / 2 + 1;
    let text = format!("{}\n{}", "a".repeat(half), "b".repeat(half));
    let selected = Selection::caret(half);
    let mut f = Fixture::new("x.txt", &text);
    f.select(selected);
    let revision = f.revision();
    let input = f.input(vec![
        erase(selected, 0, 1),
        E::ImeCommit("must not be inserted".into()),
    ]);
    let denied = f.workspace.apply_experimental_input(input, Instant::now());
    assert_eq!(denied.error, Some(EditError::BudgetRejected));
    assert!(!denied.surrounding_applied && !denied.changed);
    assert_eq!(f.snapshot(), (text, selected));
    assert_eq!(f.revision(), revision);
    assert!(!f.workspace.edit_dirty(f.file));
    assert!(!f.run(vec![E::Undo]).changed);
}

#[test]
fn protocol_newline_commit_is_not_a_second_enter_but_multiline_text_is_not_discarded() {
    let mut f = Fixture::new("x.txt", "keep");
    let selected = Selection { anchor: 4, head: 0 };
    f.select(selected);
    let rev = f.revision();
    for value in ["\n", "\r"] {
        let feedback = f.run(vec![E::ImeCommit(value.into())]);
        assert!(!feedback.changed);
        assert_eq!(f.snapshot(), ("keep".into(), selected));
        assert_eq!(f.revision(), rev);
    }
    f.run(vec![E::ImeCommit("a\nb".into())]);
    assert_eq!(f.snapshot().0, "a\nb");
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), ("keep".into(), selected));
    assert!(!f.run(vec![E::Undo]).changed);
}
