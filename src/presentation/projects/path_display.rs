use std::{ffi::OsStr, path::Path};

// Нативный путь передаётся исполнителю без потерь; в подтверждении
// управляющие и непредставимые байты видны как escape, а не U+FFFD.
/// Для копирования обычных коротких путей Windows используем DOS-форму.
pub(super) fn path_text(path: &OsStr) -> Option<&str> {
    let value = path.to_str()?;
    #[cfg(windows)]
    if let Some(tail) = dos_display(value)
        && tail.encode_utf16().count() < 260
    {
        return Some(tail);
    }
    Some(value)
}

#[cfg(windows)]
fn dos_display(value: &str) -> Option<&str> {
    let tail = value.strip_prefix(r"\\?\")?;
    (tail.as_bytes().get(1..3) == Some(b":\\")
        && tail.as_bytes()[0].is_ascii_alphabetic()
        && tail[3..]
            .split('\\')
            .all(|part| !part.ends_with('.') && !part.ends_with(' ') && !part.contains(':')))
    .then_some(tail)
}

/// Подписи путей в UI: на Linux оставляем привычный display, а на Windows
/// скрываем служебный локальный verbatim prefix, сохраняя исходный Path.
pub(crate) fn display_native_path(path: &Path) -> String {
    #[cfg(windows)]
    {
        display_path(path)
    }
    #[cfg(not(windows))]
    {
        path.display().to_string()
    }
}

pub(super) fn display_path(path: &Path) -> String {
    use unicode_general_category::{GeneralCategory, get_general_category};
    let needs_escape =
        |c: char| c.is_control() || get_general_category(c) == GeneralCategory::Format;
    let text = path.to_str();
    #[cfg(windows)]
    let text = text.map(|value| dos_display(value).unwrap_or(value));
    if let Some(text) = text.filter(|s| !s.chars().any(needs_escape)) {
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
