use super::{EditorInput as E, EditorMove as M, command_tests::Fixture, *};

fn vertical(rows: i32, page_scroll: bool, extend: bool, exact: Option<(Selection, usize)>) -> E {
    E::MoveVertical {
        rows,
        page_scroll,
        extend,
        exact,
    }
}

#[test]
fn short_row_does_not_replace_desired_column_and_horizontal_motion_resets_it() {
    let source = "0123456789\nab\n0123456789\nab\n0123456789";
    let mut f = Fixture::new("x.txt", source);
    f.select(Selection::caret(7));
    let revision = f.revision();
    f.run(vec![vertical(1, false, false, None)]);
    assert_eq!(f.snapshot().1, Selection::caret(13));
    f.run(vec![vertical(1, false, true, None)]);
    assert_eq!(
        f.snapshot().1,
        Selection {
            anchor: 13,
            head: 21
        }
    );
    f.run(vec![vertical(1, false, false, None)]);
    assert_eq!(f.snapshot().1, Selection::caret(27));
    f.run(vec![E::Move {
        direction: M::Left,
        extend: false,
    }]);
    f.run(vec![vertical(1, false, false, None)]);
    assert_eq!(f.snapshot().1, Selection::caret(29));
    assert_eq!(f.revision(), revision);
    assert!(!f.workspace.edit_dirty(f.file));
    assert!(!f.run(vec![E::Undo]).changed);
}

#[test]
fn page_requests_displacement_independently_of_selection_and_clamps_to_document_edges() {
    let source = "abcde\nxy\nabcde\nxy";
    let mut f = Fixture::new("x.txt", source);
    let at = Selection::caret(3);
    f.select(at);
    let revision = f.revision();
    let down = f.run(vec![vertical(2, true, true, None), E::PublishSelection]);
    assert_eq!(down.scroll_rows, 2);
    assert_eq!(down.scroll_revision, Some(revision));
    assert_eq!(
        f.snapshot().1,
        Selection {
            anchor: 3,
            head: 12
        }
    );
    assert_eq!(down.primary.as_deref(), Some(&source[3..12]));
    let eof = f.run(vec![vertical(99, true, true, None)]);
    assert_eq!(eof.scroll_rows, 99);
    assert_eq!(
        f.snapshot().1,
        Selection {
            anchor: 3,
            head: source.len()
        }
    );
    let home = f.run(vec![vertical(-99, true, true, None)]);
    assert_eq!(home.scroll_rows, -99);
    assert_eq!(f.snapshot().1, Selection { anchor: 3, head: 0 });
    let still_home = f.run(vec![vertical(-2, true, true, None)]);
    assert!(still_home.changed);
    assert_eq!(still_home.scroll_rows, -2);
    assert_eq!(f.revision(), revision);
    assert!(!f.workspace.edit_dirty(f.file));
}

#[test]
fn exact_rendered_move_refuses_stale_selection_revision_and_bad_row_or_cluster() {
    let source = "abcd\nx👩‍💻y\nabcd";
    let mut f = Fixture::new("x.txt", source);
    let initial = Selection { anchor: 1, head: 3 };
    f.select(initial);
    let stale = f.input(vec![vertical(1, false, false, Some((initial, 6)))]);
    let reversed = Selection { anchor: 3, head: 1 };
    f.select(reversed);
    let revision = f.revision();
    let denied = f.workspace.apply_experimental_input(stale, Instant::now());
    assert_eq!(denied.error, Some(EditError::StaleRevision));
    assert_eq!(denied.scroll_rows, 0);
    assert_eq!(f.snapshot().1, reversed);
    for target in [0, "abcd\nx👩".len()] {
        let invalid = f.input(vec![vertical(1, true, true, Some((reversed, target)))]);
        let denied = f
            .workspace
            .apply_experimental_input(invalid, Instant::now());
        assert_eq!(denied.error, Some(EditError::InvalidBoundary));
        assert_eq!(denied.scroll_rows, 0);
        assert_eq!(f.snapshot().1, reversed);
    }
    let valid = f.run(vec![vertical(1, true, true, Some((reversed, 6)))]);
    assert_eq!(valid.scroll_rows, 1);
    assert_eq!(
        f.snapshot(),
        (source.into(), Selection { anchor: 3, head: 6 })
    );
    assert_eq!(f.revision(), revision);

    let latest = f.snapshot().1;
    let batch = f.input(vec![
        E::Type("x".into()),
        vertical(-1, false, false, Some((latest, 1))),
        E::Type("must not be applied".into()),
    ]);
    let denied = f.workspace.apply_experimental_input(batch, Instant::now());
    assert_eq!(denied.error, Some(EditError::StaleRevision));
    assert_eq!(denied.scroll_rows, 0);
    assert!(denied.text_changed);
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), (source.into(), latest));
    assert!(!f.run(vec![E::Undo]).changed);
}

#[test]
fn page_displacement_is_stamped_with_final_revision_after_mixed_ordered_input() {
    let mut f = Fixture::new("x.txt", "abc\ndef\nghi");
    let old = f.revision();
    let feedback = f.run(vec![vertical(1, true, false, None), E::Type("x".into())]);
    assert_eq!(feedback.scroll_rows, 1);
    assert_eq!(feedback.scroll_revision, Some(f.revision()));
    assert_ne!(feedback.scroll_revision, Some(old));
    assert_eq!(f.snapshot(), ("abc\nxdef\nghi".into(), Selection::caret(5)));
}

#[test]
fn editor_edges_and_scroll_only_match_idea_without_forgetting_column() {
    let source = "01234\nb\n01234";
    let mut f = Fixture::new("x.txt", source);
    let at = Selection::caret(4);
    let revision = f.revision();
    f.select(at);
    f.run(vec![vertical(-1, false, false, Some((at, 0)))]);
    assert_eq!(f.snapshot().1, Selection::caret(0));
    let scroll = f.run(vec![E::ScrollRows(1)]);
    assert_eq!(scroll.scroll_rows, 1);
    assert_eq!(scroll.scroll_revision, Some(revision));
    assert_eq!(f.snapshot().1, Selection::caret(0));
    f.run(vec![vertical(1, false, false, None)]);
    assert_eq!(f.snapshot().1, Selection::caret(7));
    f.run(vec![vertical(1, false, false, None)]);
    assert_eq!(f.snapshot().1, Selection::caret(12));
    f.run(vec![vertical(1, false, true, None)]);
    assert_eq!(
        f.snapshot().1,
        Selection {
            anchor: 12,
            head: 13
        }
    );
    assert_eq!(f.revision(), revision);
    assert!(!f.workspace.edit_dirty(f.file));
}
