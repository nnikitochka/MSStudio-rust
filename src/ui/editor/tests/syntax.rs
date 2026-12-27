use super::*;

#[test]
fn sample_highlights_keep_unicode_boundaries() {
    let text = r#"fun пример() = "Привет" // комментарий"#;
    let ranges = highlights(text, &ISLAND_DARK.editor);
    assert_eq!(
        ranges
            .iter()
            .map(|(range, _)| &text[range.clone()])
            .collect::<Vec<_>>(),
        ["fun", "пример", "\"Привет\"", "// комментарий"],
    );
}

#[test]
fn live_preview_without_analyzer_is_neutral_plain_text() {
    let source = r#"fun пример() = "Привет 42" // не Kotlin"#;
    let document = PreviewText::for_path(source.to_owned(), std::path::Path::new("note.custom"));
    let palette = &ISLAND_DARK.editor;
    let job = document_layout(&document, source, 0, palette, false);
    assert_eq!(job.text, source);
    assert_eq!(job.sections.len(), 1);
    assert_eq!(job.sections[0].format.color, color(palette.text));
}
