use super::{EditorInput as E, command_tests::Fixture, *};

#[test]
fn comment_link_requires_exact_authoritative_range_and_preserves_selection_history() {
    let source = "# https://example.invalid/a\nkey: 'https://example.invalid/value'\n";
    let mut f = Fixture::new("config.yml", source);
    f.select(Selection {
        anchor: 18,
        head: 5,
    });
    let before = f.snapshot();
    let revision = f.revision();
    let actual = 2..2 + "https://example.invalid/a".len();
    let denied = [actual.start + 1..actual.end, 0..source.len()];
    for range in denied {
        assert!(f.run(vec![E::OpenCommentLink { range }]).link.is_none());
    }
    let value = source.find("https://example.invalid/value").unwrap();
    let range = value..value + "https://example.invalid/value".len();
    assert!(f.run(vec![E::OpenCommentLink { range }]).link.is_none());

    let ok = f.run(vec![E::OpenCommentLink {
        range: actual.clone(),
    }]);
    assert_eq!(ok.link.as_deref(), Some("https://example.invalid/a"));
    assert!(!ok.changed && !ok.text_changed);
    assert_eq!(f.snapshot(), before);
    assert_eq!(f.revision(), revision);
    assert!(!f.workspace.edit_dirty(f.file));
    assert!(!f.run(vec![E::Undo]).changed);

    let mixed = f.input(vec![
        E::OpenCommentLink {
            range: actual.clone(),
        },
        E::Insert("x".into()),
    ]);
    let denied = f.workspace.apply_experimental_input(mixed, Instant::now());
    assert_eq!(denied.error, Some(EditError::StaleRevision));
    assert!(denied.link.is_none());
    assert_eq!(f.snapshot(), before);

    let delayed = f.input(vec![E::OpenCommentLink {
        range: actual.clone(),
    }]);
    f.run(vec![
        E::SetCaret {
            byte: source.len(),
            extend: false,
        },
        E::Insert("# new\n".into()),
    ]);
    assert_eq!(
        f.workspace
            .apply_experimental_input(delayed, Instant::now())
            .error,
        Some(EditError::StaleRevision)
    );
    // Ссылка по-прежнему видна (проекция цвета), но подлинность
    // подтверждает только новый authoritative разбор этого текста.
    assert!(
        f.run(vec![E::OpenCommentLink { range: actual }])
            .link
            .is_none()
    );
}
