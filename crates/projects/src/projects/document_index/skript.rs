use crate::project_files::safe_open;
use std::{ffi::OsStr, path::Path};

const ROOT: [&str; 3] = ["plugins", "Skript", "scripts"];

fn relative_to_scripts(relative: &Path) -> bool {
    if !safe_open::valid_relative_path(relative) {
        return false;
    }
    let mut parts = relative.iter();
    ROOT.iter().all(|dir| {
        parts.next().is_some_and(|actual| {
            if cfg!(windows) {
                actual.eq_ignore_ascii_case(dir)
            } else {
                actual == OsStr::new(dir)
            }
        })
    })
}

/// На Windows Notify сообщает FILE_ACTION_MODIFIED без типа файлового объекта.
/// Скрытие каталога требует сверки его скриптов-потомков, не перечитывания
/// всего дерева. Подсказка не является доказательством видимости.
pub fn is_skript_tree_hint(relative: &Path) -> bool {
    relative_to_scripts(relative)
        && relative
            .iter()
            .skip(ROOT.len())
            .all(|part| !matches!(part.as_encoded_bytes().first(), Some(b'-')))
}

/// Отдельный игровой корень, штатный каталог ScriptLoader. Суффикс .sk сам по
/// себе включает лишь подсветку открытого файла, но не разрешение соседей.
pub fn is_enabled_skript(relative: &Path) -> bool {
    if !relative_to_scripts(relative)
        || !relative
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("sk"))
    {
        return false;
    }
    let mut rest = relative.iter().skip(ROOT.len()).peekable();
    if rest.peek().is_none() {
        return false;
    }
    while let Some(part) = rest.next() {
        // Java File.isHidden() проверяет имя на Unix, DOS-атрибут на Windows.
        // У каталога точка и дефис дополнительно исключены фильтром ScriptLoader.
        match part.as_encoded_bytes().first() {
            Some(b'-') => return false,
            Some(b'.') if !cfg!(windows) || rest.peek().is_some() => return false,
            _ => {}
        }
    }
    true
}

#[cfg(windows)]
pub(super) fn open_visible_file(
    root: &Path,
    relative: &Path,
) -> std::io::Result<Option<std::fs::File>> {
    use crate::project_files::safe_open::windows::{FileOptions, PinnedDir};
    use std::{io, os::windows::fs::MetadataExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    if !is_enabled_skript(relative) {
        return Ok(None);
    }
    let mut dir = PinnedDir::open(root)?;
    let mut parts = relative.iter().enumerate().peekable();
    while let Some((depth, name)) = parts.next() {
        if parts.peek().is_some() {
            dir = dir.child(name)?;
            // ScriptLoader применяет фильтр к дочерним элементам scripts/,
            // не к plugins/Skript/scripts и его родителям.
            if depth >= ROOT.len()
                && dir.handle().metadata()?.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
            {
                return Ok(None);
            }
        } else {
            let file = dir.open_file(
                name,
                FileOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE),
            )?;
            return Ok(
                (file.metadata()?.file_attributes() & FILE_ATTRIBUTE_HIDDEN == 0).then_some(file),
            );
        }
    }
    Err(io::ErrorKind::InvalidInput.into())
}

/// Проверка доступных Windows-атрибутов на фоне, до наложения живого буфера.
/// На других ОС уже достаточно подтверждённых путей из инвентаря.
pub fn skript_disk_visible(root: &Path, relative: &Path) -> std::io::Result<bool> {
    #[cfg(windows)]
    {
        open_visible_file(root, relative).map(|file| file.is_some())
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Ok(is_enabled_skript(relative))
    }
}
