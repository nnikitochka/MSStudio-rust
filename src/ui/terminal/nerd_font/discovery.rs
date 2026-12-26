//! Поиск установленных Nerd Font через системный каталог, только после PUA.
use fontique::{Collection, CollectionOptions, FontStyle, FontWeight, SourceKind};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use std::{
    collections::{BTreeSet, HashSet},
    fs::OpenOptions,
    io::Read,
    path::Path,
};

const LIMIT: u64 = 5 * 1024 * 1024;
const MAX_ADDITIONAL_FAMILIES: usize = 32;
const MAX_FACES_PER_FAMILY: usize = 8;
const REQUIRED_ICONS: [char; 3] = ['\u{e0b0}', '\u{f07c}', '\u{f120}'];

// Прежний приоритет шестёрки семейств; краткие имена — штатные aliases Nerd Fonts.
const PREFERRED_FAMILIES: [&str; 12] = [
    "JetBrainsMonoNL Nerd Font Mono",
    "JetBrainsMonoNL NFM",
    "JetBrainsMono Nerd Font Mono",
    "JetBrainsMono NFM",
    "JetBrainsMonoNL Nerd Font",
    "JetBrainsMonoNL NF",
    "JetBrainsMono Nerd Font",
    "JetBrainsMono NF",
    "CaskaydiaCove Nerd Font Mono",
    "CaskaydiaCove NFM",
    "MesloLGM Nerd Font Mono",
    "MesloLGM NFM",
];

fn additional_families<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut candidates = BTreeSet::new();
    for name in names
        .filter(|name| name.ends_with(" Nerd Font Mono") || name.ends_with(" NFM"))
        .filter(|name| !PREFERRED_FAMILIES.contains(name))
    {
        candidates.insert(name);
        if candidates.len() > MAX_ADDITIONAL_FAMILIES {
            let _ = candidates.pop_last();
        }
    }
    candidates.into_iter().map(str::to_owned).collect()
}

pub(super) fn installed_font() -> Option<Vec<u8>> {
    // Только внутри одноразового рабочего потока; fontique обращается к
    // нативному каталогу и читает метаданные семейства. Не используем SourceCache
    // для загрузки: итоговый буфер читается с ограничением и nofollow.
    let mut collection = Collection::new(CollectionOptions::default());
    let additional = additional_families(collection.family_names());
    let mut seen = HashSet::new();
    for name in PREFERRED_FAMILIES
        .into_iter()
        .chain(additional.iter().map(String::as_str))
    {
        let Some(id) = collection.family_id(name) else {
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        let Some(family) = collection.family(id) else {
            continue;
        };
        // Основное начертание первым, затем другие regular-файлы этого же
        // семейства (например, пользовательская и системная установки).
        let fonts =
            family
                .default_font()
                .into_iter()
                .chain(
                    family
                        .fonts()
                        .iter()
                        .enumerate()
                        .filter_map(|(index, font)| {
                            (index != family.default_font_index()).then_some(font)
                        }),
                );
        let mut sources = HashSet::new();
        for font in fonts
            .filter(|font| {
                font.index() == 0
                    && font.style() == FontStyle::Normal
                    && font.weight() == FontWeight::NORMAL
            })
            .filter(|font| sources.insert(font.source().id()))
            .take(MAX_FACES_PER_FAMILY)
        {
            let SourceKind::Path(path) = font.source().kind() else {
                continue;
            };
            if let Some(bytes) = read_font(path)
                && usable_font(&bytes)
            {
                return Some(bytes);
            }
        }
    }
    None
}

fn read_font(path: &Path) -> Option<Vec<u8>> {
    if !path.is_absolute() {
        return None;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Не следуем конечной ссылке и не блокируемся на подменённом FIFO.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::{
            os::windows::fs::OpenOptionsExt,
            path::{Component, Prefix},
        };
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        if !matches!(
            path.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        ) {
            return None;
        }
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= LIMIT && bytes.starts_with(&[0, 1, 0, 0])).then_some(bytes)
}

fn usable_font(bytes: &[u8]) -> bool {
    // Не доверяем одной сигнатуре TTF или имени семейства. Проверяем выбранный
    // обычный TrueType и наличие реальных контуров типичных терминальных знаков.
    let Ok(font) = FontRef::from_index(bytes, 0) else {
        return false;
    };
    let charmap = font.charmap();
    let outlines = font.outline_glyphs();
    REQUIRED_ICONS.into_iter().all(|character| {
        charmap
            .map(character)
            .is_some_and(|glyph| glyph != GlyphId::NOTDEF && outlines.get(glyph).is_some())
    })
}

#[cfg(test)]
mod tests;
