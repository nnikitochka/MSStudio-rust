use std::path::Path;

use super::{EditorInput as E, EditorMove as M, Operation as Op, *};
use crate::workspace::LoadedDocument;

pub(super) struct Fixture {
    pub(super) workspace: Workspace,
    pub(super) file: FileId,
}

impl Fixture {
    pub(super) fn new(path: &str, text: &str) -> Self {
        let mut workspace = Workspace::demo();
        workspace.configure_experimental_editor(true);
        let file = FileId::PluginDescriptor;
        assert!(workspace.insert_loaded(
            file,
            LoadedDocument::new(text.into(), Ok(None), Path::new(path))
        ));
        Self { workspace, file }
    }

    pub(super) fn input(&self, commands: Vec<E>) -> ExperimentalInput {
        ExperimentalInput {
            id: self.file,
            epoch: self.workspace.epoch(),
            generation: self.workspace.edit_generation(self.file),
            revision: self.revision(),
            commands,
        }
    }

    pub(super) fn run(&mut self, commands: Vec<E>) -> ExperimentalFeedback {
        let input = self.input(commands);
        let result = self
            .workspace
            .apply_experimental_input(input, Instant::now());
        assert_eq!(result.error, None);
        result
    }

    pub(super) fn select(&mut self, selection: Selection) {
        self.run(vec![E::SetSelection {
            anchor: selection.anchor,
            head: selection.head,
        }]);
    }

    fn operation(&mut self, op: Op) -> ExperimentalFeedback {
        self.run(vec![E::Operation(op)])
    }

    pub(super) fn snapshot(&self) -> (String, Selection) {
        (
            self.workspace.document(self.file).unwrap().text.to_string(),
            self.workspace
                .experimental_document(self.file)
                .unwrap()
                .primary,
        )
    }

    pub(super) fn revision(&self) -> Revision {
        self.workspace
            .experimental_document(self.file)
            .unwrap()
            .revision
    }
}

#[test]
fn shared_indent_unindent_and_undo_keep_backwards_utf8_selection() {
    let source = "alpha: 1\nёж: 2\nlast: 3\n";
    let indented = "  alpha: 1\n  ёж: 2\nlast: 3\n";
    let end = "alpha: 1\nёж: 2\n".len();
    let selection = Selection {
        anchor: end,
        head: 0,
    };
    let mut f = Fixture::new("config.yml", source);
    f.select(selection);
    let primary = f.run(vec![E::PublishSelection]);
    assert_eq!(primary.primary.as_deref(), Some(&source[..end]));
    assert!(!primary.changed);
    assert!(!f.workspace.edit_dirty(f.file));
    f.operation(Op::Indent);
    let shifted = Selection {
        anchor: end + 4,
        head: 0,
    };
    assert_eq!(f.snapshot(), (indented.into(), shifted));
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), (source.into(), selection));
    f.run(vec![E::Redo]);
    assert_eq!(f.snapshot(), (indented.into(), shifted));
    f.operation(Op::Unindent);
    assert_eq!(f.snapshot(), (source.into(), selection));
}

#[test]
fn ordered_typing_paste_navigation_and_shared_commands() {
    let mut f = Fixture::new("config.yml", "");
    f.run(vec![
        E::Insert("a".into()),
        E::Operation(Op::Indent),
        E::Insert("🐈".into()),
        E::Move {
            direction: M::Left,
            extend: false,
        },
        E::Insert("й".into()),
        E::Operation(Op::Enter),
        E::Insert("z".into()),
    ]);
    assert_eq!(f.snapshot().0, "a й\nz🐈");
    // Каждое составное редактирование остаётся отдельной обратимой правкой.
    f.run(vec![E::Undo, E::Undo]);
    assert_eq!(f.snapshot().0, "a й🐈");
    f.run(vec![E::Redo, E::Redo]);
    assert_eq!(f.snapshot().0, "a й\nz🐈");

    // Только что набранный '-' не подтверждён старым анализом: Enter
    // не должен удалить такой пункт как ранее существовавший пустой элемент.
    let mut f = Fixture::new("config.yml", "list:\n  ");
    f.select(Selection::caret("list:\n  ".len()));
    f.run(vec![E::Insert("- ".into()), E::Operation(Op::Enter)]);
    assert_eq!(f.snapshot().0, "list:\n  - \n  ");
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot().0, "list:\n  - ");
}

#[test]
fn shared_line_commands_and_clipboard_match_plain_and_selected_rows() {
    let source = "первый\nвторой\nтретий";
    let mut f = Fixture::new("config.yml", source);
    f.select(Selection::caret("пе".len()));
    assert_eq!(f.run(vec![E::Copy]).clipboard.as_deref(), Some("первый\n"));
    assert!(!f.workspace.edit_dirty(f.file));
    f.operation(Op::Duplicate);
    assert_eq!(f.snapshot().0, "первый\nпервый\nвторой\nтретий");
    assert_eq!(f.snapshot().1.head, "первый\nпе".len());
    f.operation(Op::MoveLine { down: true });
    assert_eq!(f.snapshot().0, "первый\nвторой\nпервый\nтретий");
    assert_eq!(f.snapshot().1.head, "первый\nвторой\nпе".len());
    f.operation(Op::DeleteLine);
    assert_eq!(f.snapshot().0, source);
    let cut = f.run(vec![E::Cut]);
    assert_eq!(cut.clipboard.as_deref(), Some("третий\n"));
    assert_eq!(f.snapshot().0, "первый\nвторой\n");
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot().0, source);

    let mut f = Fixture::new("test.txt", "a🚀b");
    let selection = Selection {
        anchor: "a🚀".len(),
        head: 1,
    };
    f.select(selection);
    f.operation(Op::Duplicate);
    assert_eq!(
        f.snapshot(),
        (
            "a🚀🚀b".into(),
            Selection {
                anchor: "a🚀🚀".len(),
                head: "a🚀".len()
            }
        )
    );
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), ("a🚀b".into(), selection));
}

#[test]
fn shared_enter_uses_existing_format_rules_with_atomic_selection_and_undo() {
    let cases = [
        ("config.yml", "top:\n  - hello^", "top:\n  - hello\n  - ^"),
        ("config.yml", "top:\n  - item1\n  - ^", "top:\n  - item1\n^"),
        ("config.yml", "top:\n  - key:^", "top:\n  - key:\n      ^"),
        ("config.yml", "top:\n  key: |^", "top:\n  key: |\n    ^"),
        (
            "config.yml",
            "motd: &desc |\n  текст\n    - ^",
            "motd: &desc |\n  текст\n    - \n    ^",
        ),
        (
            "config.yml",
            "motd: |\n  - hello^",
            "motd: |\n  - hello\n  ^",
        ),
        (
            "config.yml",
            "motd: |\n  # fallback:^",
            "motd: |\n  # fallback:\n  ^",
        ),
        (
            "config.yml",
            "motd: 'start\n  - ^end'",
            "motd: 'start\n  - \n  ^end'",
        ),
        ("config.json", "{^}", "{\n  ^\n}"),
        (
            "config.json",
            "  \"name\": \"x{^\"",
            "  \"name\": \"x{\n  ^\"",
        ),
        (
            "config.toml",
            "[table]^\nitems = []",
            "[table]\n^\nitems = []",
        ),
        ("config.toml", "items = [^", "items = [\n    ^"),
        (
            "config.toml",
            "v = '''\n  data [^\n'''",
            "v = '''\n  data [\n  ^\n'''",
        ),
        (
            "config.properties",
            "xxx.yyy=zz^ttt",
            "xxx.yyy=zz\\\n  ^ttt",
        ),
        (
            "config.properties",
            "# co^mm\nxxx.yyy=zzzzzzz",
            "# co\n# ^mm\nxxx.yyy=zzzzzzz",
        ),
        (
            "config.properties",
            "xxx.yyy=zzzzzzz\\^",
            "xxx.yyy=zzzzzzz\\\n  ^",
        ),
        ("config.properties", "xxx.y^yy=zzttt", "xxx.y\n^yy=zzttt"),
        (
            "config.properties",
            "xxx.yyy=zzzzzzz^",
            "xxx.yyy=zzzzzzz\n^",
        ),
        ("config.conf", "a {^", "a {\n  ^"),
        (
            "config.conf",
            "v = \"\"\"\n  data [^\n\"\"\"",
            "v = \"\"\"\n  data [\n  ^\n\"\"\"",
        ),
    ];
    for (path, before, after) in cases {
        let (left, right) = before.split_once('^').unwrap();
        let (expected_left, expected_right) = after.split_once('^').unwrap();
        let original = format!("{left}{right}");
        let mut f = Fixture::new(path, &original);
        f.select(Selection::caret(left.len()));
        f.operation(Op::Enter);
        let expected = (
            format!("{expected_left}{expected_right}"),
            Selection::caret(expected_left.len()),
        );
        assert_eq!(f.snapshot(), expected, "{path}: {before:?}");
        f.run(vec![E::Undo]);
        assert_eq!(f.snapshot(), (original, Selection::caret(left.len())));
        f.run(vec![E::Redo]);
        assert_eq!(f.snapshot(), expected);
    }
}

#[test]
fn shared_comment_toggles_mixed_selection_and_refuses_multiline_data() {
    for (path, value, last) in [
        ("test.yml", "path: café", "last: 2"),
        ("test.toml", "path = \"café\"", "last = 2"),
        ("test.properties", "path=café", "last=2"),
        ("test.conf", "path: \"café\"", "last: 2"),
    ] {
        let prefix = format!("{value}\n#old\n\n");
        let commented_prefix = format!("#{value}\n##old\n#\n");
        let source = format!("{prefix}{last}\n");
        let commented = format!("{commented_prefix}{last}\n");
        let mut f = Fixture::new(path, &source);
        let initial = Selection {
            anchor: prefix.len(),
            head: 0,
        };
        f.select(initial);
        f.operation(Op::ToggleComment);
        assert_eq!(
            f.snapshot(),
            (
                commented,
                Selection {
                    anchor: commented_prefix.len(),
                    head: 0
                }
            ),
            "{path}"
        );
        f.operation(Op::ToggleComment);
        assert_eq!(f.snapshot(), (source.clone(), initial), "{path}");
        f.run(vec![E::Undo, E::Redo]);
        assert_eq!(f.snapshot(), (source, initial));
    }
    for (path, source) in [
        ("test.yml", "root: |\n  текст\n    #literal\nend: 1"),
        ("test.yml", "root: 'long\n  #literal'\nend: 1"),
        ("test.yml", "x: [abc:#foo,\"line\n  #literal\"]"),
        ("test.toml", "v = '''\n  #literal\n'''\nend = 1"),
        ("test.conf", "v = \"\"\"\n  //literal\n\"\"\"\nend = 1"),
        ("test.properties", "key=foo\\\n  !literal\nend=1"),
        ("test.json", "{ \"a\": 1 }"),
        ("test.txt", "#plain text"),
    ] {
        let mut f = Fixture::new(path, source);
        let selection = Selection {
            anchor: 0,
            head: source.len(),
        };
        f.select(selection);
        let revision = f.revision();
        assert!(!f.operation(Op::ToggleComment).changed, "{path}");
        assert_eq!(f.snapshot(), (source.into(), selection), "{path}");
        assert_eq!(f.revision(), revision);
        assert!(!f.workspace.edit_dirty(f.file));
    }
}

#[test]
fn operation_token_and_budget_never_partially_edit_or_publish_clipboard() {
    let mut f = Fixture::new("config.yml", "🚀 a: 42\n");
    let original = f.snapshot();
    let delayed = f.input(vec![E::Operation(Op::DeleteLine)]);
    let delayed_cut = f.input(vec![E::Operation(Op::Cut)]);
    f.run(vec![E::Insert("x".into())]);
    let current = f.snapshot();
    let feedback = f
        .workspace
        .apply_experimental_input(delayed, Instant::now());
    assert_eq!(feedback.error, Some(EditError::StaleRevision));
    assert!(!feedback.changed);
    assert_eq!(f.snapshot(), current);
    let feedback = f
        .workspace
        .apply_experimental_input(delayed_cut, Instant::now());
    assert_eq!(feedback.error, Some(EditError::StaleRevision));
    assert!(!feedback.changed && feedback.clipboard.is_none());
    assert_eq!(f.snapshot(), current);
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot(), original);

    let source = "x".repeat(MAX_EDITOR_LINE_COLUMNS);
    let mut f = Fixture::new("test.txt", &source);
    f.select(Selection {
        anchor: source.len(),
        head: 0,
    });
    let revision = f.revision();
    let input = f.input(vec![E::Operation(Op::Duplicate)]);
    let denied = f.workspace.apply_experimental_input(input, Instant::now());
    assert_eq!(denied.error, Some(EditError::BudgetRejected));
    assert!(!denied.changed);
    assert!(denied.clipboard.is_none());
    assert_eq!(f.revision(), revision);
    assert_eq!(f.snapshot().0, source);
    assert!(!f.run(vec![E::Undo]).changed);
}
