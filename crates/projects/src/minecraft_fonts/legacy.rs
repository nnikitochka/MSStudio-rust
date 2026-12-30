//! Страницы старого Unicode-шрифта. Готовый пакет удерживает только
//! таблицу метрик; PNG читаются с диска в worker по необходимости.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Seek},
    sync::{Arc, Mutex},
};

use zip::{
    read::{Config, ZipReadOptions},
    unstable::read::ZipIterable,
};

use crate::minecraft_resources::policy::{
    MAX_TOTAL_FONT_ENTRIES, font_resource_limit, legacy_page,
};

use super::FontError;

pub(super) const ATLAS_SIDE: usize = 256;
pub(super) const CELL_SIDE: usize = 16;

#[derive(Clone, Debug)]
pub struct LegacyPages(Storage);

#[derive(Clone, Debug)]
enum Storage {
    Memory(BTreeMap<u8, Arc<[u8]>>),
    Cache(Arc<Mutex<File>>),
}

impl LegacyPages {
    pub(super) fn memory(pages: BTreeMap<u8, Arc<[u8]>>) -> Self {
        Self(Storage::Memory(pages))
    }

    pub(super) fn use_cache(&mut self, file: Arc<Mutex<File>>) {
        self.0 = Storage::Cache(file);
    }

    /// Читаем одну сжатую страницу за раз и сразу отдаём вызывающему.
    /// Дескриптор закреплён за тем же архивом, что и таблица метрик,
    /// поэтому атомарная замена пути не смешивает две генерации.
    pub(super) fn visit(
        &self,
        wanted: &BTreeSet<u8>,
        mut page: impl FnMut(u8, &[u8]),
    ) -> Result<(), FontError> {
        let Storage::Cache(file) = &self.0 else {
            if let Storage::Memory(pages) = &self.0 {
                for &number in wanted {
                    if let Some(data) = pages.get(&number) {
                        page(number, data);
                    }
                }
            }
            return Ok(());
        };
        let mut file = file.lock().map_err(|_| FontError::Storage)?;
        file.rewind().map_err(|_| FontError::Storage)?;
        let mut archive =
            ZipIterable::try_new(&mut *file, Config::default()).map_err(|_| FontError::Format)?;
        if archive.len() > MAX_TOTAL_FONT_ENTRIES + 1 {
            return Err(FontError::Limit);
        }
        let entries = archive.files().map_err(|_| FontError::Format)?;
        let mut seen = BTreeSet::new();
        let mut bytes = Vec::new();
        while let Some(entry) = entries.next() {
            let entry = entry.map_err(|_| FontError::Format)?;
            let Ok(name) = std::str::from_utf8(entry.name_raw()) else {
                return Err(FontError::Format);
            };
            let Some(number) = legacy_page(name).filter(|number| wanted.contains(number)) else {
                continue;
            };
            if !seen.insert(number) {
                return Err(FontError::Integrity);
            }
            let max = font_resource_limit(name).ok_or(FontError::Format)?;
            if !entry.is_file()
                || entry.size() == 0
                || entry.size() > max
                || entry.compressed_size() > max
            {
                return Err(FontError::Limit);
            }
            let size = entry.size();
            bytes.clear();
            entry
                .with_reader(
                    entries.reader_mut(),
                    ZipReadOptions::new().enforce_header_consistency(true),
                )
                .map_err(|_| FontError::Format)?
                .take(size + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| FontError::Format)?;
            if bytes.len() as u64 != size {
                return Err(FontError::Integrity);
            }
            page(number, &bytes);
            // Каталог уже проверен при открытии или публикации пакета.
            if seen.len() == wanted.len() {
                break;
            }
        }
        if &seen != wanted {
            return Err(FontError::Integrity);
        }
        Ok(())
    }
}

pub(super) fn page_name(number: u8) -> String {
    format!("minecraft/textures/font/unicode_page_{number:02x}.png")
}

/// Старый UnicodeTextureGlyphProvider использует полуинтервал,
/// закодированный в двух полубайтах. Нуль означает отсутствие глифа.
pub(super) fn bounds(byte: u8) -> Option<(usize, usize)> {
    let left = usize::from(byte >> 4);
    let end = usize::from(byte & 15) + 1;
    (byte != 0 && left < end).then_some((left, end))
}

pub(super) fn needed_pages(sizes: &[u8]) -> impl Iterator<Item = u8> + '_ {
    sizes
        .chunks_exact(256)
        .enumerate()
        .filter_map(|(page, values)| {
            values
                .iter()
                .any(|&value| bounds(value).is_some())
                .then_some(page as u8)
        })
}

pub(super) fn valid_page_header(png: &[u8]) -> bool {
    png.starts_with(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR")
        && png.get(16..24) == Some(&[0, 0, 1, 0, 0, 0, 1, 0])
}
