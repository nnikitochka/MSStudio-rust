use super::{EditorInput as E, command_tests::Fixture, *};

fn paste(source: Selection, target: usize, text: &str) -> E {
    E::PastePrimaryAt {
        source,
        target,
        text: text.into(),
    }
}

#[test]
fn primary_paste_inserts_at_rendered_hit_without_removing_selection_and_one_undo() {
    let source = "alpha\nёж β";
    let mut f = Fixture::new("x.txt", source);
    let selected = Selection { anchor: 5, head: 0 };
    f.select(selected);
    let target = "alpha\nёж".len();
    let feedback = f.run(vec![paste(selected, target, "👇\r\n")]);
    assert!(feedback.text_changed && feedback.clipboard.is_none() && feedback.primary.is_none());
    assert_eq!(
        f.snapshot(),
        (
            "alpha\nёж👇\n β".into(),
            Selection::caret(target + "👇\n".len())
        )
    );
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), (source.into(), selected));
    assert!(!f.run(vec![E::Undo]).changed);
    f.run(vec![E::Redo]);
    assert_eq!(f.snapshot().0, "alpha\nёж👇\n β");
}

#[test]
fn primary_paste_rejects_stale_direction_mixed_batch_and_non_grapheme_hit() {
    let source = "alpha\n👩🏽‍💻";
    let mut f = Fixture::new("x.txt", source);
    let selected = Selection { anchor: 5, head: 0 };
    f.select(selected);
    let delayed = f.input(vec![paste(selected, 0, "stale")]);
    let reversed = Selection { anchor: 0, head: 5 };
    f.select(reversed);
    let denied = f
        .workspace
        .apply_experimental_input(delayed, Instant::now());
    assert_eq!(denied.error, Some(EditError::StaleRevision));
    let invalid = "alpha\n👩".len();
    let input = f.input(vec![paste(reversed, invalid, "text")]);
    let denied = f.workspace.apply_experimental_input(input, Instant::now());
    assert_eq!(denied.error, Some(EditError::InvalidBoundary));
    let mixed = f.input(vec![E::Copy, paste(reversed, 0, "text")]);
    let denied = f.workspace.apply_experimental_input(mixed, Instant::now());
    assert_eq!(denied.error, Some(EditError::StaleRevision));
    assert!(denied.clipboard.is_none() && !denied.changed);
    assert_eq!(f.snapshot(), (source.into(), reversed));
    assert!(!f.run(vec![E::Undo]).changed);
    let stale_revision = f.input(vec![paste(reversed, 0, "stale")]);
    f.run(vec![E::Insert("new".into())]);
    let before = f.snapshot();
    let denied = f
        .workspace
        .apply_experimental_input(stale_revision, Instant::now());
    assert_eq!(denied.error, Some(EditError::StaleRevision));
    assert_eq!(f.snapshot(), before);
}

#[test]
fn primary_limit_or_invalid_text_never_moves_the_previous_selection_or_adds_undo() {
    let source = format!("a\n{}", "x".repeat(MAX_EDITOR_LINE_COLUMNS));
    let mut f = Fixture::new("x.txt", &source);
    let selected = Selection { anchor: 1, head: 0 };
    f.select(selected);
    let revision = f.revision();
    for (text, error) in [
        ("b", EditError::BudgetRejected),
        ("\0", EditError::InvalidText),
    ] {
        let input = f.input(vec![paste(selected, source.len(), text)]);
        let denied = f.workspace.apply_experimental_input(input, Instant::now());
        assert_eq!(denied.error, Some(error));
        assert!(!denied.changed && denied.clipboard.is_none() && denied.primary.is_none());
        assert_eq!(f.snapshot(), (source.clone(), selected));
        assert_eq!(f.revision(), revision);
        assert!(!f.workspace.edit_dirty(f.file));
        assert!(!f.run(vec![E::Undo]).changed);
    }
}
