use unicode_segmentation::UnicodeSegmentation;

use super::*;

fn buffer(text: &str) -> EditorBuffer {
    EditorBuffer::new(text.to_owned(), TextLimit::default()).unwrap()
}

fn run(buffer: &mut EditorBuffer, command: Command<'_>) -> EditOutcome {
    buffer.dispatch(buffer.revision(), command).unwrap()
}

fn set(buffer: &mut EditorBuffer, ranges: &[Selection], primary: usize) {
    buffer
        .set_selections(buffer.revision(), ranges, primary)
        .unwrap();
}

fn edit(range: Range<usize>, text: &str) -> Replacement<'_> {
    Replacement { range, text }
}

fn assert_lines(buffer: &EditorBuffer) {
    let mut at = 0;
    for (i, line) in buffer.text().split('\n').enumerate() {
        let range = at..at + line.len();
        assert_eq!(buffer.line_range(i), Some(range.clone()));
        for byte in range {
            assert_eq!(buffer.line_at(byte), Some(i));
        }
        at += line.len() + 1;
    }
    assert_eq!(
        buffer.line_at(buffer.text().len()),
        Some(buffer.line_count() - 1)
    );
    assert_eq!(buffer.line_range(buffer.line_count()), None);
    assert_eq!(buffer.line_at(buffer.text().len() + 1), None);
    assert_eq!(buffer.line_count(), buffer.text().split('\n').count());
}

#[test]
fn directional_selection_normalizes_overlap_without_global_cursor_reset() {
    let mut buffer = buffer("0123456789");
    set(
        &mut buffer,
        &[
            Selection::caret(9),
            Selection { anchor: 2, head: 5 },
            Selection { anchor: 8, head: 4 },
            Selection::caret(9),
            Selection::caret(8),
        ],
        2,
    );
    assert_eq!(
        buffer.selections().ranges(),
        &[Selection { anchor: 8, head: 2 }, Selection::caret(9)]
    );
    assert_eq!(buffer.selections().primary_index(), 0);
    run(&mut buffer, Command::Insert("🥝"));
    assert_eq!(buffer.text(), "01🥝8🥝9");
    assert_eq!(
        buffer.selections().ranges(),
        &[Selection::caret(6), Selection::caret(11)]
    );
    run(&mut buffer, Command::Undo);
    assert_eq!(buffer.text(), "0123456789");
    assert_eq!(
        buffer.selections().primary(),
        Selection { anchor: 8, head: 2 }
    );
    run(&mut buffer, Command::Redo);
    assert_eq!(buffer.text(), "01🥝8🥝9");
}

#[test]
fn consecutive_selections_are_distinct_but_adjacent_deletions_undo_in_order() {
    let mut buffer = buffer("лево\nцентр\nправо\n");
    let boundary = "лево\n".len();
    let end = "лево\nцентр\n".len();
    set(
        &mut buffer,
        &[
            Selection {
                anchor: boundary,
                head: 0,
            },
            Selection {
                anchor: boundary,
                head: end,
            },
        ],
        1,
    );
    assert_eq!(buffer.selections().ranges().len(), 2);
    run(&mut buffer, Command::Delete);
    assert_eq!(buffer.text(), "право\n");
    assert_eq!(buffer.selections().ranges(), &[Selection::caret(0)]);
    assert_lines(&buffer);
    run(&mut buffer, Command::Undo);
    assert_eq!(buffer.text(), "лево\nцентр\nправо\n");
    assert_eq!(buffer.selections().primary_index(), 1);
    assert_lines(&buffer);
    run(&mut buffer, Command::Redo);
    assert_eq!(buffer.text(), "право\n");
    assert_lines(&buffer);
}

#[test]
fn validates_each_endpoint_before_merge_and_checks_prospective_selection() {
    let mut buffer = buffer("a🐈z\n");
    let rev = buffer.revision();
    assert_eq!(
        buffer.set_selections(
            rev,
            &[Selection { anchor: 0, head: 5 }, Selection::caret(2)],
            0
        ),
        Err(EditError::InvalidBoundary)
    );
    assert_eq!(
        buffer.set_selections(rev, &[Selection::caret(0)], 1),
        Err(EditError::InvalidSelection)
    );
    assert_eq!(
        buffer.apply(rev, &[edit(0..1, "é")], &[Selection::caret(1)], 0),
        Err(EditError::InvalidBoundary)
    );
    assert_eq!(
        buffer.apply(rev, &[edit(0..5, "")], &[Selection::caret(3)], 0),
        Err(EditError::InvalidBoundary)
    );
    assert_eq!(buffer.text(), "a🐈z\n");
    assert_eq!(buffer.revision(), rev);
    assert_eq!(buffer.history_bytes(), 0);
    assert_eq!(buffer.selections().primary(), Selection::caret(0));
    assert_lines(&buffer);
}

#[test]
fn later_invalid_splice_never_commits_first_splice() {
    let mut buffer = buffer("one\né\nthree\n");
    let rev = buffer.revision();
    for (edits, error) in [
        (
            [edit(0..1, "O"), edit(1..5, "\0")],
            EditError::InvalidBoundary,
        ),
        ([edit(0..1, "O"), edit(1..4, "\0")], EditError::InvalidText),
        (
            [edit(0..4, "A"), edit(3..4, "")],
            EditError::ConflictingEdits,
        ),
        (
            [edit(0..0, "A"), edit(0..0, "B")],
            EditError::ConflictingEdits,
        ),
        (
            [edit(3..3, "A"), edit(1..1, "B")],
            EditError::ConflictingEdits,
        ),
    ] {
        assert_eq!(
            buffer.apply(rev, &edits, &[Selection::caret(0)], 0),
            Err(error)
        );
        assert_eq!(buffer.text(), "one\né\nthree\n");
        assert_eq!(buffer.revision(), rev);
        assert_lines(&buffer);
    }
    let too_many = (0..=MAX_REPLACEMENTS)
        .map(|_| edit(0..0, ""))
        .collect::<Vec<_>>();
    assert_eq!(
        buffer.apply(rev, &too_many, &[Selection::caret(0)], 0),
        Err(EditError::TooManyEdits)
    );
    assert_eq!(run(&mut buffer, Command::Undo), EditOutcome::Unchanged);
}

#[test]
fn old_tokens_rejected_after_reopen_and_undo_even_at_same_bytes() {
    let mut first = buffer("a");
    let old = first.revision();
    run(&mut first, Command::Insert("b"));
    run(&mut first, Command::Undo);
    let at = first.revision();
    assert_eq!(first.text(), "a");
    assert_eq!(
        first.dispatch(old, Command::Delete),
        Err(EditError::StaleRevision)
    );
    assert_eq!(
        first.set_selections(old, &[Selection::caret(0)], 0),
        Err(EditError::StaleRevision)
    );
    let mut second = buffer("a");
    assert_eq!(
        second.dispatch(at, Command::Insert("oops")),
        Err(EditError::StaleRevision)
    );
    assert_eq!(
        second.apply(at, &[edit(0..1, "oops")], &[Selection::caret(0)], 0),
        Err(EditError::StaleRevision)
    );
    assert_ne!(first.revision(), second.revision());
    assert_eq!(second.text(), "a");
    assert_eq!(run(&mut first, Command::Redo), EditOutcome::TextChanged);
}

#[test]
fn consumes_mixed_commands_in_the_supplied_order() {
    let mut buffer = buffer("00");
    set(&mut buffer, &[Selection::caret(1)], 0);
    for command in [
        Command::Insert("始"),
        Command::Backspace,
        Command::Insert("👩‍💻"),
        Command::Delete,
        Command::Undo,
        Command::Undo,
        Command::Redo,
        Command::Insert("\nend"),
    ] {
        run(&mut buffer, command);
    }
    assert_eq!(buffer.text(), "0👩‍💻\nend0");
    assert_lines(&buffer);
    assert_eq!(run(&mut buffer, Command::Redo), EditOutcome::Unchanged);
    assert_eq!(
        buffer.selections().primary(),
        Selection::caret("0👩‍💻\nend".len())
    );
}

#[test]
fn grapheme_delete_covers_actual_clusters_including_internal_scalar_positions() {
    for string in ["a⃝̧👩🏽‍💻🇷🇺🇨🇦क्‍षé\n", "👨‍👩‍👧‍👦́", "", "ab\nвг"]
    {
        let reference: Vec<_> = string
            .grapheme_indices(true)
            .map(|(start, grapheme)| start..start + grapheme.len())
            .collect();
        for byte in string.char_indices().map(|(b, _)| b).chain([string.len()]) {
            for backward in [false, true] {
                let mut buffer = buffer(string);
                set(&mut buffer, &[Selection::caret(byte)], 0);
                let mut expected = string.to_owned();
                if let Some(range) = reference.iter().find(|r| {
                    if backward {
                        r.start < byte && byte <= r.end
                    } else {
                        r.start <= byte && byte < r.end
                    }
                }) {
                    expected.replace_range(range.clone(), "");
                }
                run(
                    &mut buffer,
                    if backward {
                        Command::Backspace
                    } else {
                        Command::Delete
                    },
                );
                assert_eq!(buffer.text(), expected, "byte {byte}; backward {backward}");
                assert_lines(&buffer);
            }
        }
    }
}

#[test]
fn two_carets_inside_one_grapheme_delete_only_once() {
    let mut buffer = buffer("0👩‍💻1");
    set(&mut buffer, &[Selection::caret(5), Selection::caret(8)], 1);
    run(&mut buffer, Command::Delete);
    assert_eq!(buffer.text(), "01");
    assert_eq!(buffer.selections().ranges(), &[Selection::caret(1)]);
    run(&mut buffer, Command::Undo);
    assert_eq!(buffer.text(), "0👩‍💻1");
    assert_eq!(buffer.selections().primary(), Selection::caret(8));
}

#[test]
fn crlf_and_bom_byte_budget_matches_normalized_document_without_mutation_on_limit() {
    // "a\n" -> 3 encoded bytes + BOM = 6.
    let mut buffer = EditorBuffer::new("a\n".into(), TextLimit::new(8, true, true)).unwrap();
    set(&mut buffer, &[Selection::caret(2)], 0);
    let rev = buffer.revision();
    assert_eq!(
        buffer.dispatch(rev, Command::Insert("é\n")),
        Err(EditError::FileTooLarge)
    );
    assert_eq!(
        buffer.dispatch(rev, Command::Insert("\r\n")),
        Err(EditError::InvalidText)
    );
    assert_eq!(buffer.text(), "a\n");
    run(&mut buffer, Command::Insert("é"));
    assert_eq!(buffer.text(), "a\né");
    run(&mut buffer, Command::Undo);
    run(&mut buffer, Command::Insert("\n"));
    assert_eq!(buffer.text(), "a\n\n");
    assert_lines(&buffer);
    assert!(matches!(
        EditorBuffer::new("\r\n".into(), TextLimit::default()),
        Err(EditError::InvalidText)
    ));
    assert!(matches!(
        EditorBuffer::new("\n".into(), TextLimit::new(4, true, true)),
        Err(EditError::FileTooLarge)
    ));
}

#[test]
fn unchanged_transaction_preserves_redo_even_when_splices_differ() {
    let mut buffer = buffer("abc");
    run(&mut buffer, Command::Insert("x"));
    run(&mut buffer, Command::Undo);
    let rev = buffer.revision();
    let outcome = buffer.apply(
        rev,
        &[edit(0..1, ""), edit(1..1, "a")],
        &[Selection::caret(1)],
        0,
    );
    assert_eq!(outcome, Ok(EditOutcome::SelectionChanged));
    assert_eq!(buffer.revision(), rev);
    assert_eq!(buffer.text(), "abc");
    assert_eq!(buffer.selections().primary(), Selection::caret(1));
    run(&mut buffer, Command::Redo);
    assert_eq!(buffer.text(), "xabc");
}

#[test]
fn unchanged_selection_and_failed_edit_do_not_destroy_redo() {
    let mut buffer = buffer("a");
    run(&mut buffer, Command::Insert("x"));
    run(&mut buffer, Command::Undo);
    let rev = buffer.revision();
    assert_eq!(
        buffer.apply(rev, &[edit(0..1, "a")], &[Selection::caret(0)], 0),
        Ok(EditOutcome::Unchanged)
    );
    assert_eq!(
        buffer.apply(rev, &[edit(0..1, "\0")], &[Selection::caret(0)], 0),
        Err(EditError::InvalidText)
    );
    set(&mut buffer, &[Selection::caret(1)], 0);
    run(&mut buffer, Command::Redo);
    assert_eq!(buffer.text(), "xa");
    assert_eq!(buffer.selections().primary(), Selection::caret(1));
}

#[test]
fn snapshot_is_cheap_to_read_and_stable_across_unrelated_revision() {
    let mut buffer = buffer("а\nб");
    let snapshot = buffer.view().clone();
    assert_eq!(snapshot.text().as_ptr(), buffer.text().as_ptr());
    assert_eq!(snapshot.revision(), buffer.revision());
    run(&mut buffer, Command::Insert("zz\n"));
    assert_eq!(buffer.text(), "zz\nа\nб");
    assert_eq!(snapshot.text(), "а\nб");
    assert_eq!(snapshot.line_range(1), Some(3..5));
    assert_eq!(snapshot.line_count(), 2);
    assert_eq!(buffer.line_count(), 3);
    assert_ne!(snapshot.revision(), buffer.revision());
    assert_lines(&buffer);
}

#[test]
fn large_document_edits_keep_reserved_text_and_index_in_place_without_snapshot() {
    let mut text = String::with_capacity(MAX_TEXT_BYTES);
    for _ in 0..24_500 {
        text.push_str("some-configuration-setting: 123456\n");
    }
    let mut buffer = EditorBuffer::new(text, TextLimit::default()).unwrap();
    let initial = buffer.text().as_ptr();
    for offset in [0, 1000, buffer.text().len() - 1] {
        set(&mut buffer, &[Selection::caret(offset)], 0);
        run(&mut buffer, Command::Insert("x\n"));
        assert_eq!(buffer.text().as_ptr(), initial);
        assert_lines(&buffer);
        run(&mut buffer, Command::Undo);
        assert_eq!(buffer.text().as_ptr(), initial);
        assert_lines(&buffer);
    }
    assert!(buffer.history_bytes() < 8192);
    assert!(buffer.retained_bytes() >= buffer.text().len());
}

#[test]
fn undo_budget_is_atomic_at_exact_entry_size_with_multiple_selections() {
    // Полный режим; прежнюю правку можно отменить и повторить после отказа.
    let mut buffer = EditorBuffer::new(
        "xy".into(),
        TextLimit::new(MAX_FULL_EDIT_BYTES, false, false),
    )
    .unwrap();
    let before = [Selection::caret(0), Selection::caret(2)];
    set(&mut buffer, &before, 1);
    let at = buffer.revision();
    buffer.apply(at, &[edit(0..1, "z")], &before, 1).unwrap();
    let revision = buffer.revision();
    let history = buffer.history.usage();
    let selected_bytes = std::mem::size_of_val(&before);
    let allowed = MAX_UNDO_BYTES - size_of::<Entry>() - size_of::<Delta>() - 2 * selected_bytes;
    let mut value = "x".repeat(255);
    value.push('\n');
    let mut text = value.repeat(allowed.div_ceil(value.len()));
    text.truncate(allowed);
    text.push('x');
    assert_eq!(
        buffer.apply(revision, &[edit(2..2, &text)], &before, 1),
        Err(EditError::BudgetRejected)
    );
    assert_eq!(buffer.revision(), revision);
    assert_eq!(buffer.text(), "zy");
    assert_eq!(buffer.history.usage(), history);
    assert_eq!(buffer.selections().ranges(), before);
    run(&mut buffer, Command::Undo);
    assert_eq!(buffer.text(), "xy");
    run(&mut buffer, Command::Redo);
    assert_eq!(buffer.text(), "zy");
    text.pop();
    buffer
        .apply(buffer.revision(), &[edit(2..2, &text)], &before, 1)
        .unwrap();
    assert_eq!(buffer.history.usage(), (1, MAX_UNDO_BYTES));
    run(&mut buffer, Command::Undo);
    assert_eq!(buffer.text(), "zy");
    run(&mut buffer, Command::Redo);
    assert_eq!(&buffer.text()[2..], text);
}

#[test]
fn history_budget_limits_both_large_patches_and_small_entries() {
    let mut buffer = self::buffer("");
    for _ in 0..300 {
        run(&mut buffer, Command::Insert("x"));
    }
    assert_eq!(buffer.history.usage().0, 256);
    for _ in 0..256 {
        assert_eq!(run(&mut buffer, Command::Undo), EditOutcome::TextChanged);
    }
    assert_eq!(buffer.text().len(), 44);
    assert_eq!(run(&mut buffer, Command::Undo), EditOutcome::Unchanged);
    let x = "x".repeat(MAX_TEXT_BYTES);
    let y = "y".repeat(MAX_TEXT_BYTES);
    let mut buffer = EditorBuffer::new(x.clone(), TextLimit::default()).unwrap();
    for next in [&y, &x, &y, &x] {
        set(
            &mut buffer,
            &[Selection {
                anchor: MAX_TEXT_BYTES,
                head: 0,
            }],
            0,
        );
        run(&mut buffer, Command::Insert(next));
    }
    assert_eq!(buffer.history.usage().0, 1);
    assert!(buffer.history.usage().1 < 4 * 1024 * 1024);
    run(&mut buffer, Command::Undo);
    assert_eq!(buffer.text(), y);
    assert_eq!(run(&mut buffer, Command::Undo), EditOutcome::Unchanged);
}

#[test]
fn reference_string_and_line_index_agree_on_bulk_edit_undo_and_redo() {
    let mut rng = 91_u32;
    let mut random = |bound: usize| {
        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (rng >> 8) as usize % bound
    };
    let fragments = ["", "ёж", "\n", "👩‍💻\n🌱", "y\n\n", "label: z", "Ω"];
    for _ in 0..360 {
        let original: String = (0..6).map(|_| fragments[random(fragments.len())]).collect();
        let bounds: Vec<_> = original
            .char_indices()
            .map(|(byte, _)| byte)
            .chain([original.len()])
            .collect();
        let mut buffer = buffer(&original);
        let mut edits = Vec::new();
        let mut from = random(bounds.len());
        while from < bounds.len() {
            let to = from + random(bounds.len() - from);
            edits.push(edit(
                bounds[from]..bounds[to],
                fragments[random(fragments.len())],
            ));
            from = to.max(from + 1);
        }
        let mut expected = original.clone();
        for edit in edits.iter().rev() {
            expected.replace_range(edit.range.clone(), edit.text);
        }
        let mut after: Vec<_> = expected
            .char_indices()
            .map(|(pos, _)| Selection::caret(pos))
            .collect();
        after.push(Selection::caret(expected.len()));
        let mut sample = Vec::new();
        for _ in 0..4 {
            sample.push(after[random(after.len())]);
        }
        let outcome = buffer.apply(buffer.revision(), &edits, &sample, 2).unwrap();
        assert_eq!(buffer.text(), expected);
        assert_lines(&buffer);
        if original != expected {
            assert_eq!(outcome, EditOutcome::TextChanged);
            let final_selection = buffer.selections().clone();
            assert_eq!(run(&mut buffer, Command::Undo), EditOutcome::TextChanged);
            assert_eq!(buffer.text(), original);
            assert_eq!(buffer.selections().primary(), Selection::caret(0));
            assert_lines(&buffer);
            assert_eq!(run(&mut buffer, Command::Redo), EditOutcome::TextChanged);
            assert_eq!(buffer.text(), expected);
            assert_eq!(buffer.selections(), &final_selection);
            assert_lines(&buffer);
        } else {
            assert_ne!(outcome, EditOutcome::TextChanged);
            assert_eq!(run(&mut buffer, Command::Undo), EditOutcome::Unchanged);
        }
    }
}

#[test]
fn multi_edit_and_inverse_do_not_mutate_shared_snapshots() {
    let source = "alpha\nbeta\n";
    let mut buffer = buffer(source);
    let original = buffer.view().clone();
    buffer
        .apply(
            buffer.revision(),
            &[edit(0..5, "ёж\nдва"), edit(6..10, "🐈")],
            &[Selection::caret(0)],
            0,
        )
        .unwrap();
    let edited = buffer.view().clone();
    run(&mut buffer, Command::Undo);
    assert_eq!(original.text(), source);
    assert_eq!(original.line_range(1), Some(6..10));
    assert_eq!(edited.text(), "ёж\nдва\n🐈\n");
    assert_eq!(edited.line_count(), 4);
    assert_eq!(buffer.text(), source);
    assert_lines(&buffer);
    run(&mut buffer, Command::Redo);
    assert_eq!(buffer.text(), edited.text());
    assert_lines(&buffer);
}

#[test]
fn guard_sees_joined_line_and_rejects_before_text_or_history_change() {
    let mut buffer = buffer("éé\n🐈\nz");
    let r = buffer.revision();
    set(&mut buffer, &[Selection::caret("éé".len())], 0);
    assert_eq!(
        buffer.dispatch_guarded(r, Command::Delete, |impact| {
            assert_eq!(impact.lines, 2);
            assert_eq!(impact.max_edited_line_columns, 3);
            false
        }),
        Err(EditError::BudgetRejected)
    );
    assert_eq!(buffer.revision(), r);
    assert_eq!(buffer.text(), "éé\n🐈\nz");
    assert_eq!(buffer.selections().primary(), Selection::caret(4));
    assert_eq!(run(&mut buffer, Command::Undo), EditOutcome::Unchanged);
    assert_eq!(run(&mut buffer, Command::Delete), EditOutcome::TextChanged);
    assert_eq!(
        buffer.dispatch_guarded(buffer.revision(), Command::Undo, |impact| {
            assert_eq!(impact.lines, 3);
            false
        }),
        Err(EditError::BudgetRejected)
    );
    assert_eq!(buffer.text(), "éé🐈\nz");
    assert_eq!(run(&mut buffer, Command::Undo), EditOutcome::TextChanged);
    assert_eq!(buffer.text(), "éé\n🐈\nz");
}

#[test]
fn raw_read_only_preserves_mixed_bytes_and_never_accepts_mutating_dispatch() {
    let source = "\u{feff}ключ\r\nёж\nlast\rtail\r\n";
    assert!(matches!(
        EditorBuffer::new(source.into(), TextLimit::default()),
        Err(EditError::InvalidText)
    ));
    let mut buffer = EditorBuffer::new_read_only(source.into()).unwrap();
    assert!(buffer.is_read_only());
    assert_eq!(buffer.text(), source);
    let visual: Vec<_> = (0..buffer.line_count())
        .map(|i| &buffer.text()[buffer.line_range(i).unwrap()])
        .collect();
    assert_eq!(visual, vec!["\u{feff}ключ", "ёж", "last\rtail", ""]);
    assert_eq!(buffer.line_at(source.find('\r').unwrap()), Some(0));
    let revision = buffer.revision();
    let selected = Selection {
        anchor: source.len(),
        head: source.find("ёж").unwrap(),
    };
    assert_eq!(
        buffer.set_selections(revision, &[selected], 0),
        Ok(EditOutcome::SelectionChanged)
    );
    for command in [
        Command::Insert("x"),
        Command::Backspace,
        Command::Delete,
        Command::Undo,
        Command::Redo,
    ] {
        assert_eq!(
            buffer.dispatch_guarded(revision, command, |_| panic!(
                "read-only cannot reserve edit"
            )),
            Err(EditError::ReadOnly)
        );
    }
    assert_eq!(
        buffer.apply_guarded(
            revision,
            &[Replacement {
                range: 0..0,
                text: "x"
            }],
            &[Selection::caret(1)],
            0,
            |_| panic!("read-only cannot reserve edit")
        ),
        Err(EditError::ReadOnly)
    );
    assert_eq!(
        buffer.apply(revision, &[], &[selected], 0),
        Err(EditError::ReadOnly)
    );
    assert_eq!(buffer.text(), source);
    assert_eq!(buffer.revision(), revision);
    assert_eq!(buffer.selections().primary(), selected);
    assert_eq!(buffer.history.usage(), (0, 0));
    assert!(matches!(
        EditorBuffer::new_read_only("\0".into()),
        Err(EditError::InvalidText)
    ));
}

#[test]
fn precise_rebase_preserves_unedited_bytes_between_deltas_of_undo_and_redo() {
    let mut buffer = buffer("abc\n123\nxyz");
    let old = buffer.revision();
    buffer
        .apply(
            old,
            &[edit(0..1, "A!"), edit(8..9, "Y")],
            &[Selection::caret(10)],
            0,
        )
        .unwrap();
    let edited = buffer.revision();
    assert_eq!(
        buffer.rebase_unchanged_range(old, 4..7),
        Some(SourceRangeRebase {
            range: 5..8,
            touches_left: false,
            touches_right: false,
        })
    );
    assert_eq!(
        buffer.rebase_unchanged_range(old, 1..8),
        Some(SourceRangeRebase {
            range: 2..9,
            touches_left: true,
            touches_right: true,
        })
    );
    assert!(buffer.rebase_unchanged_range(old, 0..2).is_none());
    assert!(buffer.rebase_unchanged_range(edited, 5..8).is_none());
    run(&mut buffer, Command::Undo);
    let undone = buffer.revision();
    assert_eq!(
        buffer.rebase_unchanged_range(edited, 5..8).unwrap().range,
        4..7
    );
    assert!(buffer.rebase_unchanged_range(old, 4..7).is_none());
    run(&mut buffer, Command::Redo);
    let restored = buffer.revision();
    assert_eq!(
        buffer.rebase_unchanged_range(undone, 4..7).unwrap().range,
        5..8
    );
    buffer
        .apply(restored, &[edit(6..6, "X")], &[Selection::caret(7)], 0)
        .unwrap();
    assert!(buffer.rebase_unchanged_range(restored, 5..8).is_none());
}

#[test]
fn accepted_change_envelope_is_exact_for_batch_undo_redo_and_ignores_selection_only() {
    let mut buffer = buffer("abc\n123\nxyz");
    let old = buffer.revision();
    buffer
        .apply(
            old,
            &[edit(0..1, "A!"), edit(8..9, "Y")],
            &[Selection::caret(10)],
            0,
        )
        .unwrap();
    let current = buffer.revision();
    let change = buffer.change_from(old).unwrap();
    assert_eq!(change.old, 0..9);
    assert_eq!(change.inserted_len, 10);
    assert_eq!(change.to, current);
    assert!(buffer.change_from(current).is_none());
    run(&mut buffer, Command::Undo);
    let undo = buffer.revision();
    let change = buffer.change_from(current).unwrap();
    assert_eq!(change.old, 0..10);
    assert_eq!(change.inserted_len, 9);
    assert_eq!(buffer.text(), "abc\n123\nxyz");
    run(&mut buffer, Command::Redo);
    assert_eq!(buffer.change_from(undo).unwrap().old, 0..9);
    assert_eq!(buffer.change_from(undo).unwrap().inserted_len, 10);
    let redo = buffer.revision();
    set(&mut buffer, &[Selection::caret(0)], 0);
    assert!(buffer.change_from(redo).is_none());
}
