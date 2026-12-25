use std::path::Path;

use super::{EditorInput as E, command_tests::Fixture, *};
use crate::workspace::LoadedDocument;

#[test]
fn editor_uses_same_row_limit_as_ordinary_editor_and_allows_undo_beyond_8192() {
    let source = format!("{}я", " ".repeat(MAX_EDITOR_LINE_COLUMNS - 1));
    let mut f = Fixture::new("x.txt", &source);
    let at = MAX_EDITOR_LINE_COLUMNS - 3;
    f.select(Selection::caret(at));
    let new = format!("{}a{}", &source[..at], &source[at + 1..]);
    f.run(vec![
        E::SetSelection {
            anchor: at,
            head: at + 1,
        },
        E::Type("a".into()),
    ]);
    assert_eq!(f.snapshot(), (new.clone(), Selection::caret(at + 1)));
    assert!(f.workspace.can_edit(f.file));
    let input = f.input(vec![E::Type("more".into())]);
    let denied = f.workspace.apply_experimental_input(input, Instant::now());
    assert_eq!(denied.error, Some(EditError::BudgetRejected));
    assert_eq!(f.snapshot(), (new, Selection::caret(at + 1)));
    f.run(vec![E::Undo]);
    assert_eq!(f.snapshot().0, source);
    assert!(!f.run(vec![E::Undo]).changed);
}

#[test]
fn longer_than_ordinary_editor_remains_read_only_preview() {
    let source = "я".repeat(MAX_EDITOR_LINE_COLUMNS + 1);
    let mut workspace = Workspace::demo();
    workspace.configure_experimental_editor(true);
    let file = FileId::PluginDescriptor;
    assert!(workspace.insert_loaded(
        file,
        LoadedDocument::new(source.clone(), Ok(None), Path::new("x.txt"))
    ));
    assert!(workspace.document(file).unwrap().pathological_editor_size());
    assert!(workspace.experimental_document(file).is_none());
    assert!(!workspace.can_edit(file));
    assert_eq!(&*workspace.document(file).unwrap().text, source);
}
