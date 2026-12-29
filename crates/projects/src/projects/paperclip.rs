//! Встроенная декларация старого Paperclip; общая для метаданных и Bukkit-каталогов.
use std::{io, path::Path};

use crate::project_files::safe_open;

pub(super) const OVERRIDE: &str = "paperclip.properties";

/// Внешние параметры могут изменить встроенный патч. Доказуем только случай,
/// когда файла нет; отказ доступа или небезопасный путь не разрешают fallback.
pub(super) fn has_default_settings(root: &Path) -> io::Result<bool> {
    match safe_open::open_regular_file(root, Path::new(OVERRIDE)) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(true),
        Ok(_) => Ok(false),
        Err(err) => Err(err),
    }
}

pub(super) const PATCH: &[u8] = b"patch.properties";
pub(super) const MAX_PATCH_METADATA: u64 = 16 * 1024;

pub(super) struct Declaration<'a> {
    pub(super) version: &'a str,
    pub(super) digest: [u8; 32],
}

pub(super) fn declaration(bytes: &[u8]) -> Option<Declaration<'_>> {
    let (mut version, mut digest) = (None, None);
    for line in std::str::from_utf8(bytes).ok()?.lines() {
        let line = line.trim_start_matches([' ', '\t', '\x0c']);
        if line.is_empty() || line.starts_with(['#', '!']) {
            continue;
        }
        // Только буквальная форма, записываемая Paperclip. Не интерпретируем
        // экранированные ключи, продолжения строк и произвольные пути из JAR.
        let (key, value) = line.split_once('=')?;
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric())
            || value.ends_with('\\')
        {
            return None;
        }
        match key {
            "version" if version.replace(value).is_some() => return None,
            "patchedHash"
                if digest
                    .replace(super::artifact_zip::parse_sha256(value)?)
                    .is_some() =>
            {
                return None;
            }
            _ => {}
        }
    }
    let version = version?;
    if version.len() > 40
        || !version.contains('.')
        || !version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some(Declaration {
        version,
        digest: digest?,
    })
}
