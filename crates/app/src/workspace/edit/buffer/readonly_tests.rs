use std::path::Path;

use crate::domain::projects::{ProjectError, RecoveryDraft};

use super::{EditorInput as E, EditorMove as M, command_tests::Fixture, *};
use crate::workspace::{EditStatus, LoadedDocument};

const BASELINE: &str = "\u{feff}title: original\r\n";
const DISK: &str = "\u{feff}title: changed outside\r\n";
const DRAFT: &str = "\u{feff}title: локальный\r\nbroken: *missing\r\n";
const VIEW: &str = "title: локальный\nbroken: *missing\n";

fn conflict(draft: &str) -> Fixture {
    let mut workspace = Workspace::demo();
    let file = FileId::PluginDescriptor;
    let loaded = LoadedDocument::new(
        DISK.into(),
        Ok(Some(RecoveryDraft {
            baseline: BASELINE.into(),
            text: draft.into(),
        })),
        Path::new("x.yml"),
    );
    assert!(workspace.insert_loaded(file, loaded));
    assert!(!workspace.can_edit(file));
    assert!(matches!(
        workspace.edit_status(file),
        EditStatus::Failure {
            error: ProjectError::SaveConflict,
            durable: true
        }
    ));
    Fixture { workspace, file }
}

#[test]
fn restored_conflict_navigates_copies_and_reads_syntax_without_changing_draft() {
    let mut f = conflict(DRAFT);
    assert_eq!(f.snapshot().0, VIEW);
    let revision = f.revision();
    f.run(vec![E::Move {
        direction: M::DocumentEnd,
        extend: true,
    }]);
    let selected = f.run(vec![E::Copy, E::PublishSelection]);
    assert_eq!(selected.clipboard.as_deref(), Some(VIEW));
    assert_eq!(selected.primary.as_deref(), Some(VIEW));
    f.run(vec![E::MoveVertical {
        rows: -5,
        page_scroll: true,
        extend: false,
        exact: None,
    }]);
    assert_eq!(f.snapshot().1, Selection::caret(0));
    let diagnostics = f.run(vec![E::Diagnostic(DiagnosticDirection::Next)]);
    assert!(diagnostics.reveal_caret);
    assert!(f.snapshot().1.head >= VIEW.find("broken").unwrap());
    f.run(vec![E::FindJump {
        range: 0..5,
        select: true,
    }]);
    assert_eq!(f.run(vec![E::Copy]).clipboard.as_deref(), Some("title"));
    assert_eq!(f.revision(), revision);
    assert!(!f.workspace.edit_dirty(f.file));
    let state = &f.workspace.edits.states[&f.file];
    assert_eq!(&*state.base, BASELINE);
    assert_eq!(state.written.as_deref(), Some(DRAFT));
    assert!(state.durable());
}

#[test]
fn restored_conflict_rejects_all_text_operations_before_change_or_clipboard_side_effect() {
    let mut f = conflict(DRAFT);
    let original = Selection { anchor: 5, head: 0 };
    f.select(original);
    let revision = f.revision();
    let forbidden = [
        E::PastePrimaryAt {
            source: original,
            target: 0,
            text: "write".into(),
        },
        E::DeleteSurrounding {
            source: original,
            before_chars: 0,
            after_chars: 1,
        },
        E::ImeCommit("x".into()),
        E::Type("x".into()),
        E::Insert("x".into()),
        E::Cut,
        E::Operation(Operation::Cut),
        E::Operation(Operation::Enter),
        E::Operation(Operation::ToggleComment),
        E::ReplaceRange {
            range: 0..5,
            text: "rename".into(),
        },
        E::DropSelection {
            source: original,
            target: VIEW.len(),
            copy: true,
        },
        E::Backspace,
        E::Delete,
        E::DeleteWord { backward: false },
        E::Undo,
        E::Redo,
    ];
    for command in forbidden {
        let response = f.run(vec![command]);
        assert!(!response.changed && !response.text_changed);
        assert!(response.clipboard.is_none());
        assert_eq!(f.snapshot(), (VIEW.into(), original));
    }
    let response = f.run(vec![
        E::Move {
            direction: M::DocumentEnd,
            extend: false,
        },
        E::Cut,
    ]);
    assert!(!response.changed && response.clipboard.is_none());
    assert_eq!(f.snapshot(), (VIEW.into(), original));
    assert_eq!(f.revision(), revision);
    assert!(!f.workspace.edit_dirty(f.file));
    assert_eq!(
        f.workspace.edits.states[&f.file].written.as_deref(),
        Some(DRAFT)
    );
}

#[test]
fn restored_mixed_conflict_remains_exactly_copyable() {
    let source = "\u{feff}ключ: ё\r\nother: 2\nsolitary\rCR";
    let mut f = conflict(source);
    assert_eq!(f.snapshot().0, source);
    let revision = f.revision();
    f.run(vec![E::SelectAll]);
    let response = f.run(vec![E::Copy, E::PublishSelection]);
    assert_eq!(response.clipboard.as_deref(), Some(source));
    assert_eq!(response.primary.as_deref(), Some(source));
    assert_eq!(f.revision(), revision);
    assert!(!f.workspace.edit_dirty(f.file));
}

#[test]
fn ordinary_mixed_text_preserves_raw_copy_find_navigation_and_refuses_every_edit() {
    let source = "\u{feff}title: ё\r\nnext: a\nlast\rword\n";
    let mut workspace = Workspace::demo();
    let file = FileId::PluginDescriptor;
    let loaded = LoadedDocument::new(source.into(), Ok(None), Path::new("x.txt"));
    assert!(workspace.insert_loaded(file, loaded));
    assert_eq!(workspace.edit_status(file), EditStatus::Mixed);
    assert!(!workspace.can_edit(file));
    let mut f = Fixture { workspace, file };
    let revision = f.revision();
    f.run(vec![E::SelectAll]);
    let response = f.run(vec![E::Copy, E::PublishSelection]);
    assert_eq!(response.clipboard.as_deref(), Some(source));
    assert_eq!(response.primary.as_deref(), Some(source));
    let at = source.find("ё").unwrap();
    f.run(vec![E::FindJump {
        range: at..at + "ё".len(),
        select: true,
    }]);
    assert_eq!(f.run(vec![E::Copy]).clipboard.as_deref(), Some("ё"));
    let start = source.find("next").unwrap();
    f.select(Selection::caret(start));
    f.run(vec![E::Move {
        direction: M::WordLeft,
        extend: false,
    }]);
    assert_eq!(f.snapshot().1, Selection::caret(start - 2));
    f.run(vec![
        E::Move {
            direction: M::Right,
            extend: true,
        },
        E::Copy,
    ]);
    let selected = Selection {
        anchor: start - 2,
        head: start,
    };
    assert_eq!(f.snapshot(), (source.into(), selected));
    assert_eq!(f.run(vec![E::Copy]).clipboard.as_deref(), Some("\r\n"));
    for command in [
        E::Insert("x".into()),
        E::Undo,
        E::Redo,
        E::Cut,
        E::ReplaceRange {
            range: 0..3,
            text: "new".into(),
        },
    ] {
        let response = f.run(vec![command]);
        assert!(!response.changed && response.clipboard.is_none());
        assert_eq!(f.snapshot(), (source.into(), selected));
    }
    assert_eq!(f.revision(), revision);
    assert!(!f.workspace.edit_dirty(f.file));
    assert!(f.workspace.next_save(Instant::now(), true).0.is_none());
}
