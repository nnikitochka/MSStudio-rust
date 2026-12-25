use super::{
    EditorInput as E, EditorMove as M, command_tests::Fixture,
    diagnostic::DiagnosticDirection as D, *,
};

fn kind(value: &str) -> E {
    E::Type(value.into())
}

#[test]
fn shared_pairs_generate_and_overtype_without_a_second_edit_or_history() {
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
        let mut f = Fixture::new(path, old);
        f.select(Selection::caret(old.len()));
        let typed = f.run(vec![kind(left)]);
        assert!(typed.text_changed, "{path}");
        let expected = format!("{old}{left}{right}");
        assert_eq!(
            f.snapshot(),
            (expected.clone(), Selection::caret(old.len() + 1)),
            "{path}"
        );
        let revision = f.revision();
        let skipped = f.run(vec![kind(right)]);
        assert!(skipped.changed && !skipped.text_changed, "{path}");
        assert_eq!(f.revision(), revision);
        assert_eq!(f.snapshot(), (expected, Selection::caret(old.len() + 2)));
        f.run(vec![E::Undo]);
        assert_eq!(f.snapshot(), (old.into(), Selection::caret(old.len())));
    }

    let mut f = Fixture::new("config.json", "");
    f.run(vec![kind("["), kind("{"), kind("}"), kind("]")]);
    assert_eq!(f.snapshot(), ("[{}]".into(), Selection::caret(4)));
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), ("[]".into(), Selection::caret(1)));
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), (String::new(), Selection::caret(0)));
}

#[test]
fn pairs_track_utf8_splices_and_delete_only_generated_pairs() {
    let mut f = Fixture::new("config.yml", "root: ");
    f.select(Selection::caret(6));
    f.run(vec![kind("\""), E::Insert("e\u{301}🚀".into())]);
    assert_eq!(f.snapshot().0, "root: \"e\u{301}🚀\"");
    f.run(vec![E::Backspace]);
    assert_eq!(f.snapshot().0, "root: \"e\u{301}\"");
    f.run(vec![E::Backspace]);
    assert_eq!(f.snapshot().0, "root: \"\"");
    f.run(vec![E::Backspace]);
    assert_eq!(f.snapshot(), ("root: ".into(), Selection::caret(6)));

    let mut f = Fixture::new("config.json", "");
    f.run(vec![kind("{"), kind("{"), E::Backspace, E::Backspace]);
    assert_eq!(f.snapshot().0, "");
    for stored in ["{}", "[]", "\"\""] {
        let mut f = Fixture::new("config.json", stored);
        f.select(Selection::caret(1));
        f.run(vec![E::Backspace]);
        assert_eq!(f.snapshot().0, &stored[1..]);
    }
    let mut f = Fixture::new("config.json", "[]");
    f.select(Selection::caret(1));
    f.run(vec![kind("]")]);
    assert_eq!(f.snapshot().0, "[]]");

    let mut f = Fixture::new("config.json", "");
    f.run(vec![E::Insert("{".into())]);
    assert_eq!(f.snapshot().0, "{");
    f.run(vec![E::Insert("}".into())]);
    assert_eq!(f.snapshot().0, "{}");
}

#[test]
fn pairs_preserve_reverse_unicode_selection_and_refuse_literal_context() {
    for value in ["café🚀", "'café🚀'"] {
        let source = format!("root: {value}");
        let mut f = Fixture::new("config.yml", &source);
        f.select(Selection {
            anchor: source.len(),
            head: 6,
        });
        f.run(vec![kind("\"")]);
        assert_eq!(
            f.snapshot(),
            (
                "root: \"café🚀\"".into(),
                Selection {
                    anchor: 7 + "café🚀".len(),
                    head: 7
                }
            )
        );
        f.run(vec![E::Undo]);
        assert_eq!(
            f.snapshot(),
            (
                source.clone(),
                Selection {
                    anchor: source.len(),
                    head: 6
                }
            )
        );
    }
    for (path, source, at, left) in [
        ("config.yml", "root: hello ", "root: hello ", "["),
        ("config.yml", "# comment ", "# comment ", "{"),
        ("config.yml", "root: |\n  текст ", "root: |\n  текст ", "\""),
        (
            "config.toml",
            "v = '''\n  literal \n'''",
            "v = '''\n  literal ",
            "{",
        ),
        (
            "config.json",
            "{\"name\":\"literal \"}",
            "{\"name\":\"literal ",
            "[",
        ),
        ("config.conf", "root = $", "root = $", "{"),
        ("config.properties", "root=", "root=", "["),
        ("plain.txt", "", "", "{"),
    ] {
        let mut f = Fixture::new(path, source);
        f.select(Selection::caret(at.len()));
        f.run(vec![kind(left)]);
        assert_eq!(
            f.snapshot().0,
            format!("{at}{left}{}", &source[at.len()..]),
            "{path}"
        );
    }

    let mut f = Fixture::new("config.json", "");
    f.run(vec![kind("\""), kind("\\"), kind("\""), kind("\"")]);
    assert_eq!(f.snapshot(), ("\"\\\"\"".into(), Selection::caret(4)));
    let mut f = Fixture::new("config.json", "");
    f.run(vec![kind("["), E::Insert("[".into()), kind("]"), kind("]")]);
    assert_eq!(f.snapshot(), ("[[]]".into(), Selection::caret(4)));
}

#[test]
fn pair_provenance_is_not_carried_across_undo_pointer_or_abandoned_typing_session() {
    for stop in [
        vec![E::Undo, E::Redo],
        vec![E::SetCaret {
            byte: 1,
            extend: false,
        }],
        vec![E::EndTyping],
        vec![
            E::Move {
                direction: M::DocumentEnd,
                extend: false,
            },
            E::Move {
                direction: M::Left,
                extend: false,
            },
        ],
    ] {
        let mut f = Fixture::new("config.json", "");
        f.run(vec![kind("[")]);
        f.run(stop);
        f.run(vec![E::Backspace]);
        assert_eq!(f.snapshot().0, "]");
    }
    let mut f = Fixture::new("config.json", "");
    f.run(vec![kind("[")]);
    assert!(f.workspace.open(FileId::ServerProperties));
    assert!(f.workspace.open(f.file));
    f.run(vec![E::Backspace]);
    assert_eq!(f.snapshot().0, "]");
}

#[test]
fn overflowing_pair_or_invalid_replacement_does_not_change_provenance_or_undo() {
    let source = " ".repeat(MAX_EDITOR_LINE_COLUMNS - 1);
    let mut f = Fixture::new("config.json", &source);
    f.select(Selection::caret(source.len()));
    let initial = f.snapshot();
    let revision = f.revision();
    let input = f.input(vec![kind("[")]);
    let denied = f.workspace.apply_experimental_input(input, Instant::now());
    assert_eq!(denied.error, Some(EditError::BudgetRejected));
    assert!(!denied.changed && !denied.text_changed);
    assert_eq!(f.snapshot(), initial);
    assert_eq!(f.revision(), revision);
    assert!(!f.run(vec![E::Undo]).changed);

    let mut f = Fixture::new("config.json", "");
    f.run(vec![kind("[")]);
    let initial = f.snapshot();
    let revision = f.revision();
    let oversized = f.input(vec![E::Insert("x".repeat(MAX_EDIT_BYTES))]);
    let denied = f
        .workspace
        .apply_experimental_input(oversized, Instant::now());
    assert!(denied.error.is_some() && !denied.changed && !denied.text_changed);
    assert_eq!(f.snapshot(), initial);
    assert_eq!(f.revision(), revision);
    f.run(vec![kind("]")]);
    assert_eq!(f.snapshot(), ("[]".into(), Selection::caret(2)));
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot().0, "");
}

#[test]
fn f2_uses_exact_analysis_preserves_selection_and_does_not_save() {
    for (path, source) in [
        ("s.yml", "ключ: *missing\n"),
        ("s.toml", "title = ["),
        ("s.json", "{\"key\": "),
        ("s.conf", "ключ = ["),
        ("s.properties", "имя=\\uXYZQ\n"),
    ] {
        let mut f = Fixture::new(path, source);
        let target = {
            let document = f.workspace.document(f.file).unwrap();
            document
                .analysis()
                .unwrap()
                .diagnostics()
                .find(|diagnostic| diagnostic.kind.is_error())
                .unwrap()
                .range
                .start
        };
        let revision = f.revision();
        assert!(f.run(vec![E::Diagnostic(D::Next)]).reveal_caret);
        assert_eq!(
            f.snapshot(),
            (source.into(), Selection::caret(target)),
            "{path}"
        );
        f.select(Selection {
            anchor: if target == 0 { source.len() } else { 0 },
            head: target,
        });
        let old = f.snapshot();
        let repeated = f.run(vec![E::Diagnostic(D::Previous)]);
        assert!(repeated.reveal_caret && !repeated.text_changed);
        assert_eq!(f.snapshot(), old);
        assert_eq!(f.revision(), revision);
        assert!(!f.workspace.edit_dirty(f.file));
        assert!(!f.run(vec![E::Undo]).changed);

        f.select(Selection::caret(0));
        f.run(vec![E::Diagnostic(D::Next), kind("x")]);
        let mut changed = source.to_owned();
        changed.insert(target, 'x');
        assert_eq!(f.snapshot().0, changed);
        let current = f.snapshot();
        assert!(!f.run(vec![E::Diagnostic(D::Next)]).reveal_caret);
        assert_eq!(f.snapshot(), current);
    }
    let mut f = Fixture::new("s.yml", "ключ: *missing\n");
    f.run(vec![kind("x"), E::Diagnostic(D::Next)]);
    assert_eq!(f.snapshot().1, Selection::caret(1));
}

#[test]
fn find_replacement_and_navigation_are_revision_guarded_and_atomic() {
    let source = "ключ: старый\n";
    let range = "ключ: ".len()..source.len() - 1;
    let mut f = Fixture::new("s.yml", source);
    let initial = f.revision();
    let jump = f.run(vec![E::FindJump {
        range: range.clone(),
        select: true,
    }]);
    assert!(jump.reveal_caret && !jump.text_changed);
    assert_eq!(f.revision(), initial);
    let old = f.snapshot();
    let invalid = f.input(vec![E::ReplaceRange {
        range: 1..range.end,
        text: "bad".into(),
    }]);
    let denied = f
        .workspace
        .apply_experimental_input(invalid, Instant::now());
    assert_eq!(denied.error, Some(EditError::InvalidBoundary));
    assert_eq!(f.snapshot(), old);
    let raw = f.input(vec![E::ReplaceRange {
        range: range.clone(),
        text: "bad\r\nraw".into(),
    }]);
    let denied = f.workspace.apply_experimental_input(raw, Instant::now());
    assert_eq!(denied.error, Some(EditError::InvalidText));
    assert_eq!(f.snapshot(), old);
    let bad_jump = f.input(vec![E::FindJump {
        range: range.start..source.len() + 1,
        select: false,
    }]);
    assert_eq!(
        f.workspace
            .apply_experimental_input(bad_jump, Instant::now())
            .error,
        Some(EditError::InvalidBoundary)
    );
    assert_eq!(f.snapshot(), old);

    let stale = f.input(vec![E::ReplaceRange {
        range: range.clone(),
        text: "lost".into(),
    }]);
    let replaced = f.run(vec![E::ReplaceRange {
        range: range.clone(),
        text: "новый🚀".into(),
    }]);
    assert!(replaced.reveal_caret && replaced.text_changed);
    assert_eq!(replaced.find_resume, Some(range.start + "новый🚀".len()));
    assert_eq!(
        f.snapshot(),
        (
            "ключ: новый🚀\n".into(),
            Selection::caret(range.start + "новый🚀".len())
        )
    );
    let current = f.snapshot();
    assert_eq!(
        f.workspace
            .apply_experimental_input(stale, Instant::now())
            .error,
        Some(EditError::StaleRevision)
    );
    assert_eq!(f.snapshot(), current);
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), old);
    let mixed = f.input(vec![
        E::Type("x".into()),
        E::ReplaceRange {
            range: range.clone(),
            text: "incorrect".into(),
        },
    ]);
    let refused = f.workspace.apply_experimental_input(mixed, Instant::now());
    assert_eq!(refused.error, Some(EditError::StaleRevision));
    assert!(refused.text_changed);
    assert_eq!(refused.find_resume, None);
    assert_eq!(f.snapshot().0, "ключ: x\n");
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), old);

    let no_change = f.run(vec![E::ReplaceRange {
        range: range.clone(),
        text: "старый".into(),
    }]);
    assert!(no_change.changed && !no_change.text_changed);
    assert_eq!(no_change.find_resume, None);
    assert_eq!(f.snapshot().0, source);
}
