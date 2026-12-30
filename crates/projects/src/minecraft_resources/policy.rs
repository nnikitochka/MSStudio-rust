//! Границы категорий индекса и логических путей, а не произвольные URL.
// Обычные ресурсы сохраняют прежний бюджет; Unicode имеет отдельный
// строго ограниченный набор имён (метрики и не более 256 страниц).
pub(crate) const FONT_JSON_LIMIT: u64 = 128 * 1024;
const IMAGE_LIMIT: u64 = 512 * 1024;
const HEX_LIMIT: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_FONT_ENTRIES: usize = 96;
pub(crate) const LEGACY_SIZES: &str = "minecraft/font/glyph_sizes.bin";
pub(crate) const LEGACY_SIZES_LEN: usize = 65_536;
pub(crate) const MAX_LEGACY_ENTRIES: usize = 257;
pub(crate) const MAX_TOTAL_FONT_ENTRIES: usize = MAX_FONT_ENTRIES + MAX_LEGACY_ENTRIES;

pub(crate) fn legacy_page(name: &str) -> Option<u8> {
    let hex = name
        .strip_prefix("minecraft/textures/font/unicode_page_")?
        .strip_suffix(".png")?;
    if hex.len() != 2
        || !hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    u8::from_str_radix(hex, 16).ok()
}

pub(crate) fn legacy_resource(name: &str) -> bool {
    name == LEGACY_SIZES || legacy_page(name).is_some()
}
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
    if name == LEGACY_SIZES {
        Some(LEGACY_SIZES_LEN as u64)
    } else if legacy_page(name).is_some() {
        Some(IMAGE_LIMIT)
    } else if name.starts_with("minecraft/font/") && name.ends_with(".json") {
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
