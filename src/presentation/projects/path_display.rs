use std::path::Path;

// Нативный путь передаётся исполнителю без потерь; в подтверждении
// управляющие и непредставимые байты видны как escape, а не U+FFFD.
pub(super) fn display_path(path: &Path) -> String {
    use unicode_general_category::{GeneralCategory, get_general_category};
    let needs_escape =
        |c: char| c.is_control() || get_general_category(c) == GeneralCategory::Format;
    if let Some(text) = path.to_str().filter(|s| !s.chars().any(needs_escape)) {
        return text.to_owned();
    }
    let mut display = String::new();
    for c in format!("{path:?}").chars() {
        if needs_escape(c) {
            display.extend(c.escape_unicode());
        } else {
            display.push(c);
        }
    }
    display
}
