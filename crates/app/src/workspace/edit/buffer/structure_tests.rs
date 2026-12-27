use std::path::Path;

use super::{
    EditorInput as E, EditorMove as M, command_tests::Fixture,
    diagnostic::DiagnosticDirection as D, *,
};

fn expand() -> E {
    E::ExpandSelection { shrink: false }
}

fn shrink() -> E {
    E::ExpandSelection { shrink: true }
}

fn displayed(f: &Fixture) -> usize {
    f.workspace
        .editor_buffer_view(f.file)
        .unwrap()
        .displayed_caret
}

#[test]
fn structural_selection_matches_existing_planner_in_all_formats_and_returns_to_original_caret() {
    for (path, marked) in [
        (
            "config.yml",
            "server:\n  name: \"при|вет мир\"\n  port: 25565\nother: true\n",
        ),
        ("config.toml", "serde = \"1|.0.104\"\n"),
        ("config.toml", "key = \"foo |\\u002D bar\"\n"),
        ("config.json", "{\"name\": {\"n\": -1|2}}"),
        ("config.json", "[\n  \"\\tree \\nod|e\"\n]"),
        (
            "server.properties",
            "server.name=Пр|ивет мир\nserver.port=25565\n",
        ),
        ("server.conf", "server { name = \"hel|lo world\" }\n"),
        ("readme.txt", "Фраза с пр|иветом.\n\nНовый абзац."),
        ("broken.toml", "name = \"unfi|nished"),
        ("config.yml", "section: |[one, two]\n# comment\n"),
        ("config.yml", "# fir|st comment\n# second comment\na: 1\n"),
        ("config.json", "{\"name\": \"hel|lo world\", \"bad\": }"),
    ] {
        let origin = marked.find('|').unwrap();
        let source = marked.replacen('|', "", 1);
        let reference = PreviewText::for_path(source.clone(), Path::new(path));
        let mut f = Fixture::new(path, &source);
        f.select(Selection::caret(origin));
        let revision = f.revision();
        let mut expected = origin..origin;
        let mut count = 0;
        while let Some(range) = reference.selection_step(origin, expected.clone(), false) {
            assert!(count < 32, "{path}");
            count += 1;
            f.run(vec![expand()]);
            assert_eq!(
                f.snapshot().1,
                Selection {
                    anchor: range.start,
                    head: range.end
                },
                "{path}"
            );
            assert_eq!(displayed(&f), origin, "{path}");
            assert_eq!(f.revision(), revision);
            expected = range;
        }
        assert!(count > 0, "{path}");
        assert_eq!(expected, 0..source.len(), "{path}");
        assert!(!f.run(vec![expand()]).changed);
        while let Some(range) = reference.selection_step(origin, expected.clone(), true) {
            f.run(vec![shrink()]);
            assert_eq!(
                f.snapshot().1,
                Selection {
                    anchor: range.start,
                    head: range.end
                },
                "{path}"
            );
            assert_eq!(displayed(&f), origin, "{path}");
            expected = range;
        }
        assert_eq!(expected, origin..origin, "{path}");
        assert_eq!(f.snapshot(), (source, Selection::caret(origin)));
        assert_eq!(f.revision(), revision);
        assert!(!f.workspace.edit_dirty(f.file));
        assert!(!f.run(vec![E::Undo]).changed);
    }
}

#[test]
fn structural_batches_use_current_utf8_text_and_copy_before_or_after_expansion() {
    let source = "server:\n  name: \"привет мир\"\n  port: 25565\n";
    let origin = source.find("вет").unwrap();
    let mut f = Fixture::new("config.yml", source);
    f.select(Selection::caret(origin));
    let copied = f.run(vec![expand(), E::Copy, expand()]);
    assert_eq!(copied.clipboard.as_deref(), Some("привет"));
    assert_eq!(&f.snapshot().0[f.snapshot().1.range()], "\"привет мир\"");
    let copied = f.run(vec![E::Copy, expand(), E::Copy]);
    assert_eq!(copied.clipboard.as_deref(), Some("name: \"привет мир\""));
    assert_eq!(displayed(&f), origin);
    assert!(!copied.text_changed && !f.workspace.edit_dirty(f.file));

    // Новый текст и байты уже в текущем документе, старый AST не участвует.
    let mut f = Fixture::new("config.yml", "alpha: old\n");
    f.select(Selection {
        anchor: 7,
        head: 10,
    });
    let result = f.run(vec![E::Type("café".into()), expand(), E::Copy]);
    assert_eq!(f.snapshot().0, "alpha: café\n");
    assert_eq!(result.clipboard.as_deref(), Some("café"));
    assert_eq!(displayed(&f), "alpha: café".len());
    assert!(f.workspace.document(f.file).unwrap().analysis().is_none());

    // Формат известен и без нового анализа: YAML не превращается в plain
    // text, где диапазоны слов могут включать дефисы и апострофы.
    f.select(Selection::caret("alpha: café".len()));
    let result = f.run(vec![E::Type("-ёж".into()), expand(), E::Copy]);
    assert_eq!(result.clipboard.as_deref(), Some("ёж"));
    assert_eq!(displayed(&f), "alpha: café-ёж".len());
    f.run(vec![E::Type("new".into())]);
    assert_eq!(
        f.snapshot(),
        (
            "alpha: café-new\n".into(),
            Selection::caret("alpha: café-new".len())
        )
    );
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot().0, "alpha: café-ёж\n");
}

#[test]
fn reverse_selection_direction_displayed_caret_and_tab_return_are_independent() {
    let source = "alpha: hello world\nlast: ok\n";
    let word = "alpha: ".len().."alpha: hello".len();
    let initial = Selection {
        anchor: word.end,
        head: word.start + 2,
    };
    let mut f = Fixture::new("config.yml", source);
    f.select(initial);
    f.run(vec![expand()]);
    let expanded = f.snapshot().1;
    assert!(expanded.head < expanded.anchor);
    assert_eq!(displayed(&f), initial.head);
    assert_eq!(f.workspace.caret(f.file), (1, initial.head + 1));
    let revision = f.revision();
    assert!(f.workspace.open(FileId::ServerProperties));
    assert!(f.workspace.open(f.file));
    assert_eq!(f.snapshot().1, expanded);
    assert_eq!(displayed(&f), initial.head);
    assert_eq!(f.revision(), revision);

    // Стрелка использует настоящее направленное выделение, после неё
    // отдельная внутренняя каретка больше не применяется.
    f.run(vec![E::Move {
        direction: M::Right,
        extend: false,
    }]);
    assert_eq!(f.snapshot().1, Selection::caret(expanded.range().end));
    assert_eq!(displayed(&f), expanded.range().end);
    assert_eq!(f.revision(), revision);

    f.select(initial);
    f.run(vec![expand()]);
    let range = f.snapshot().1;
    let result = f.run(vec![E::SetSelection {
        anchor: range.anchor,
        head: range.head,
    }]);
    assert_eq!(displayed(&f), range.head);
    assert_eq!(f.snapshot().1, range);
    assert_eq!(result.changed, initial.head != range.head);
}

#[test]
fn f2_reuses_the_original_structural_caret_and_refused_edits_keep_the_trace() {
    let source = "name=\\uXYZQ\n";
    let origin = source.find('\\').unwrap();
    let mut f = Fixture::new("server.properties", source);
    f.select(Selection::caret(origin));
    f.run(vec![expand()]);
    let expanded = f.snapshot().1;
    assert!(expanded.head != origin);
    assert_eq!(displayed(&f), origin);
    let revision = f.revision();
    let result = f.run(vec![E::Diagnostic(D::Next)]);
    assert!(result.reveal_caret && !result.text_changed);
    assert_eq!(f.snapshot().1, expanded);
    assert_eq!(displayed(&f), origin);

    let invalid = f.input(vec![E::Insert("\0".into())]);
    let denied = f.workspace.apply_editor_batch(invalid, Instant::now());
    assert_eq!(denied.error, Some(EditError::InvalidText));
    assert_eq!(f.snapshot().1, expanded);
    assert_eq!(displayed(&f), origin);
    assert_eq!(f.revision(), revision);

    let stale = f.input(vec![expand()]);
    f.run(vec![E::Type("ok".into())]);
    let latest = f.snapshot();
    assert_eq!(displayed(&f), latest.1.head);
    let denied = f.workspace.apply_editor_batch(stale, Instant::now());
    assert_eq!(denied.error, Some(EditError::StaleRevision));
    assert_eq!(displayed(&f), latest.1.head);
    assert_eq!(f.snapshot(), latest);
}
