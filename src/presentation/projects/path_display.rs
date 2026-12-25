use std::{ffi::OsStr, path::Path};

// Нативный путь передаётся исполнителю без потерь; в подтверждении
// управляющие и непредставимые байты видны как escape, а не U+FFFD.
/// Для обычных локальных путей Windows показываем привычную форму DOS.
/// Длинные или неоднозначные имена остаются в исходном verbatim-виде.
pub(super) fn path_text(path: &OsStr) -> Option<&str> {
    let value = path.to_str()?;
    #[cfg(windows)]
    if let Some(tail) = value.strip_prefix(r"\\?\")
        && tail.as_bytes().get(1..3) == Some(b":\\")
        && tail.as_bytes()[0].is_ascii_alphabetic()
        && tail.encode_utf16().count() < 260
        && tail[3..]
            .split('\\')
            .all(|part| !part.ends_with('.') && !part.ends_with(' ') && !part.contains(':'))
    {
        return Some(tail);
    }
    Some(value)
}

pub(super) fn display_path(path: &Path) -> String {
    use unicode_general_category::{GeneralCategory, get_general_category};
    let needs_escape =
        |c: char| c.is_control() || get_general_category(c) == GeneralCategory::Format;
    if let Some(text) = path_text(path.as_os_str()).filter(|s| !s.chars().any(needs_escape)) {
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

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn ordinary_local_paths_are_readable_but_ambiguous_names_stay_verbatim() {
        assert_eq!(
            path_text(OsStr::new(r"\\?\C:\server\file.yml")),
            Some(r"C:\server\file.yml")
        );
        for raw in [r"\\?\C:\server\file.", r"\\?\UNC\server\share\x"] {
            assert_eq!(path_text(OsStr::new(raw)), Some(raw));
        }
    }
}
