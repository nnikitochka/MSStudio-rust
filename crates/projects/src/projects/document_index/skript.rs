use crate::project_files::safe_open;
use std::{ffi::OsStr, path::Path};

/// Отдельный игровой корень, штатный каталог ScriptLoader. Суффикс .sk сам по
/// себе включает лишь подсветку открытого файла, но не разрешение соседей.
pub fn is_enabled_skript(relative: &Path) -> bool {
    if !safe_open::valid_relative_path(relative)
        || !relative
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("sk"))
    {
        return false;
    }
    let mut parts = relative.iter();
    for dir in ["plugins", "Skript", "scripts"] {
        if !parts.next().is_some_and(|actual| {
            if cfg!(windows) {
                actual.eq_ignore_ascii_case(dir)
            } else {
                actual == OsStr::new(dir)
            }
        }) {
            return false;
        }
    }
    let mut rest = parts.peekable();
    rest.peek().is_some()
        && rest.all(|part| !matches!(part.as_encoded_bytes().first(), Some(b'.' | b'-')))
}
