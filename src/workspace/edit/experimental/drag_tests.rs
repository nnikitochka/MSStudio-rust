use super::{EditorInput as E, command_tests::Fixture, *};

fn drop(source: Selection, target: usize, copy: bool) -> E {
    E::DropSelection {
        source,
        target,
        copy,
    }
}

#[test]
fn drop_move_and_ctrl_copy_use_exact_utf8_selection_and_one_undo() {
    let source = "aё🌳бz";
    for (target, copy, text, head) in [
        (0, false, "ё🌳aбz", 0),
        (source.len(), false, "aбzё🌳", 4),
        (0, true, "ё🌳aё🌳бz", 0),
        (source.len(), true, "aё🌳бzё🌳", source.len()),
    ] {
        let mut f = Fixture::new("config.txt", source);
        let selection = Selection { anchor: 1, head: 7 };
        f.select(selection);
        let result = f.run(vec![drop(selection, target, copy)]);
        assert!(result.changed && result.text_changed);
        assert!(result.clipboard.is_none() && result.primary.is_none());
        let next = Selection {
            anchor: head + selection.range().len(),
            head,
        };
        assert_eq!(f.snapshot(), (text.into(), next));
        assert!(f.workspace.edit_dirty(f.file));
        f.run(vec![E::Undo]);
        assert_eq!(f.snapshot(), (source.into(), selection));
        assert!(!f.run(vec![E::Undo]).changed);
        f.run(vec![E::Redo]);
        assert_eq!(f.snapshot(), (text.into(), next));
    }
}

#[test]
fn own_selection_including_both_edges_never_edits_or_creates_history() {
    let source = "aё🌳бz";
    let mut f = Fixture::new("config.txt", source);
    let selection = Selection { anchor: 7, head: 1 };
    f.select(selection);
    let initial = f.snapshot();
    let revision = f.revision();
    for target in [1, 3, 7] {
        for copy in [true, false] {
            let result = f.run(vec![drop(selection, target, copy)]);
            assert!(!result.changed && !result.text_changed);
            assert_eq!(f.snapshot(), initial);
            assert_eq!(f.revision(), revision);
            assert!(!f.workspace.edit_dirty(f.file));
        }
    }
    assert!(!f.run(vec![E::Undo]).changed);
}

#[test]
fn moving_identical_bytes_only_selects_destination_without_resetting_redo() {
    let mut f = Fixture::new("config.txt", "aaaa");
    f.run(vec![E::Insert("z".into()), E::Undo]);
    let initial = Selection { anchor: 0, head: 1 };
    f.select(initial);
    let revision = f.revision();
    let result = f.run(vec![drop(initial, 4, false)]);
    assert!(result.changed && !result.text_changed);
    assert_eq!(f.revision(), revision);
    assert_eq!(
        f.snapshot(),
        ("aaaa".into(), Selection { anchor: 4, head: 3 })
    );
    assert!(!f.run(vec![E::Undo]).changed);
    assert!(f.run(vec![E::Redo]).text_changed);
    assert_eq!(f.snapshot().0, "zaaaa");
}

#[test]
fn stale_revision_direction_and_ambiguous_batch_do_not_touch_document() {
    let mut f = Fixture::new("config.txt", "aё🌳бz");
    let selection = Selection { anchor: 1, head: 7 };
    f.select(selection);
    let delayed = f.input(vec![drop(selection, 0, false)]);
    let revision = f.revision();
    f.select(Selection { anchor: 7, head: 1 });
    assert_eq!(f.revision(), revision);
    let before = f.snapshot();
    let denied = f
        .workspace
        .apply_experimental_input(delayed, Instant::now());
    assert_eq!(denied.error, Some(EditError::StaleRevision));
    assert!(!denied.changed);
    assert_eq!(f.snapshot(), before);

    let reversed = before.1;
    let valid = f.input(vec![drop(reversed, 0, false)]);
    let mixed = f.input(vec![
        E::Type("x".into()),
        drop(reversed, 0, false),
        E::Delete,
    ]);
    let denied = f.workspace.apply_experimental_input(mixed, Instant::now());
    assert_eq!(denied.error, Some(EditError::StaleRevision));
    assert!(!denied.changed);
    assert_eq!(f.snapshot(), before);
    assert!(!f.workspace.edit_dirty(f.file));
    assert!(!f.run(vec![E::Undo]).changed);

    // Исходный диапазон не меняется, но новая текстовая ревизия
    // всё равно запрещает отложенное отпускание мыши.
    f.run(vec![
        E::Move {
            direction: EditorMove::DocumentEnd,
            extend: false,
        },
        E::Insert("x".into()),
    ]);
    f.select(reversed);
    let current = f.snapshot();
    let denied = f.workspace.apply_experimental_input(valid, Instant::now());
    assert_eq!(denied.error, Some(EditError::StaleRevision));
    assert!(!denied.changed);
    assert_eq!(f.snapshot(), current);
}

#[test]
fn invalid_utf8_target_and_oversized_copy_are_atomic_refusals() {
    let source = format!("ё\n{}", "x".repeat(MAX_EDITOR_LINE_COLUMNS));
    let mut f = Fixture::new("config.txt", &source);
    let selection = Selection { anchor: 0, head: 2 };
    f.select(selection);
    let initial = f.snapshot();
    let revision = f.revision();
    for (at, error) in [
        (1, EditError::InvalidBoundary),
        (source.len() + 1, EditError::InvalidBoundary),
        (source.len(), EditError::BudgetRejected),
    ] {
        let input = f.input(vec![drop(selection, at, true)]);
        let feedback = f.workspace.apply_experimental_input(input, Instant::now());
        assert_eq!(feedback.error, Some(error));
        assert!(!feedback.changed && !feedback.text_changed);
        assert_eq!(f.snapshot(), initial);
        assert_eq!(f.revision(), revision);
        assert!(!f.workspace.edit_dirty(f.file));
    }
    assert!(!f.run(vec![E::Undo]).changed);
}

#[test]
fn long_distance_move_does_not_store_the_untouched_interval_in_history() {
    let payload = "ёлка🚀\n";
    let source = format!("{payload}{}", "long unchanged row of text\n".repeat(12_000));
    let mut f = Fixture::new("config.txt", &source);
    let selection = Selection {
        anchor: payload.len(),
        head: 0,
    };
    f.select(selection);
    let bytes = |f: &Fixture| {
        f.workspace.edits.states[&f.file]
            .experimental
            .as_ref()
            .unwrap()
            .buffer
            .retained_bytes()
    };
    let before = bytes(&f);
    f.run(vec![drop(selection, source.len(), false)]);
    assert!(f.snapshot().0.ends_with(payload));
    assert!(bytes(&f) < before + 4096);
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), (source, selection));
}
