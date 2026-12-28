//! Границы категорий индекса и логических путей, а не произвольные URL.
// Размеры и число объектов шрифтов оставлены прежними.
pub(crate) const FONT_JSON_LIMIT: u64 = 128 * 1024;
const IMAGE_LIMIT: u64 = 512 * 1024;
const HEX_LIMIT: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_FONT_ENTRIES: usize = 96;
pub(crate) const MAX_SOUND_INDEX_ENTRIES: usize = 10_000;

pub(crate) fn safe_path(path: &str) -> bool {
    path.len() <= 192
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
                })
        })
}

pub(crate) fn font_resource_limit(name: &str) -> Option<u64> {
    if !safe_path(name) {
        return None;
    }
    if name.starts_with("minecraft/font/") && name.ends_with(".json") {
        Some(FONT_JSON_LIMIT)
    } else if name.starts_with("minecraft/textures/font/")
        && name.ends_with(".png")
        && !name.contains("/unicode_page_")
    {
        Some(IMAGE_LIMIT)
    } else if name.starts_with("minecraft/font/") && name.ends_with(".zip") {
        Some(HEX_LIMIT)
    } else {
        None
    }
}

/// Только метаданные стандартного пространства имён, включая имена музыки;
/// наличие в индексе не даёт разрешения получать/проигрывать такой объект.
pub(crate) fn sound_metadata(name: &str) -> bool {
    name == "minecraft/sounds.json"
        || (safe_path(name) && name.starts_with("minecraft/sounds/") && name.ends_with(".ogg"))
}
