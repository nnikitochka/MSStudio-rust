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

#[test]
fn editor_todo_keeps_clipped_unicode_comment_text_and_real_italic_font() {
    use eframe::egui::FontFamily;

    let source = "subject = \"# TODO literal\"  # мимо TODO: сделать";
    let document = PreviewText::for_path(source.to_owned(), std::path::Path::new("note.toml"));
    let palette = &ISLAND_DARK.editor;
    let offset = source.find("мимо").unwrap();
    let job = document_layout(&document, &source[offset..], offset, palette, false);
    assert_eq!(job.text, "мимо TODO: сделать");
    assert_eq!(job.sections.len(), 2);
    assert_eq!(job.sections[0].format.color, color(palette.comment));
    assert_eq!(job.sections[0].format.font_id.family, FontFamily::Monospace);
    assert_eq!(job.sections[1].format.color, color(palette.todo));
    assert_eq!(
        job.sections[1].format.font_id.family,
        super::super::typography::comment_italic_family()
    );
    assert!(!job.sections[1].format.italics);
}
