//! Каталог для игрового &k: первый активный провайдер определяет глиф,
//! а случайная выборка выполняется по округлённому обычному продвижению.
//! В кадре нет чтения ZIP/PNG, расширения всех масок в RGBA или поиска по Unicode.
use std::collections::BTreeMap;
use std::sync::Arc;
mod disk;
use disk::DiskCatalog;
pub use disk::ObfuscationCache;
use std::ops::Range;

use super::{PIXELS_PER_UNIT, PreviewError, glyphs, legacy_unicode, unihex};
use crate::minecraft_fonts::{FontBundle, FontProvider, legacy, resources};

const MAX_GLYPHS: usize = 262_144;
const MAX_INK_BYTES: usize = 16 * 1024 * 1024;
const MAX_BITMAP_OUTPUT_PIXELS: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
enum Coverage {
    Mono,
    Rgba,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    start: u32,
    width: u8,
    height: u8,
    ascent: i8,
    bold_offset: i8,
    bucket: i8,
    encoding: Coverage,
}

impl Entry {
    fn new(width: usize, height: usize, ascent: i32, bold: i32, advance: f32) -> Self {
        Self {
            start: 0,
            width: width as u8,
            height: height as u8,
            ascent: ascent as i8,
            bold_offset: bold as i8,
            bucket: (advance / PIXELS_PER_UNIT).ceil() as i8,
            encoding: Coverage::Mono,
        }
    }

    fn ink_len(self) -> usize {
        let width = usize::from(self.width);
        let height = usize::from(self.height);
        match self.encoding {
            Coverage::Mono => width.div_ceil(8) * height,
            Coverage::Rgba => width * height * 4,
        }
    }

    fn blank(advance: f32) -> Self {
        Self::new(0, 0, 0, 0, advance)
    }
}

#[derive(Clone, Copy, Debug)]
enum FontRules {
    FontSet,
    Classic112,
    ClassicAscii,
}

impl FontRules {
    fn for_version(version: &str) -> Self {
        if version == "1.12.2" {
            Self::Classic112
        } else if resources::classic_version(version) {
            Self::ClassicAscii
        } else {
            Self::FontSet
        }
    }

    fn applies(self, character: char) -> bool {
        match self {
            Self::FontSet => character != ' ',
            Self::Classic112 => resources::CLASSIC_CHARACTERS.contains(character),
            Self::ClassicAscii => (' '..='~').contains(&character),
        }
    }
}

#[derive(Clone, Debug)]
struct Bucket {
    range: Range<usize>,
    extent: [usize; 2],
}

#[derive(Debug)]
enum Storage {
    Memory {
        entries: Box<[Entry]>,
        ink: Box<[u8]>,
    },
    Disk(DiskCatalog),
}

#[derive(Debug)]
struct Backing {
    groups: BTreeMap<i32, Bucket>,
    storage: Storage,
}

#[derive(Debug)]
struct Sample {
    entry: Entry,
    bytes: Box<[u8]>,
}

#[derive(Debug)]
pub struct GlyphSamples {
    sprites: Vec<((i32, usize), Sample)>,
}

impl GlyphSamples {
    pub fn sprite(&self, bucket: i32, index: usize) -> Option<ObfuscationSprite<'_>> {
        let index = self
            .sprites
            .binary_search_by_key(&(bucket, index), |(key, _)| *key)
            .ok()?;
        let sample = &self.sprites[index].1;
        Some(sprite(sample.entry, &sample.bytes))
    }

    pub fn bytes(&self) -> usize {
        self.sprites.capacity() * std::mem::size_of::<((i32, usize), Sample)>()
            + self
                .sprites
                .iter()
                .map(|(_, sample)| sample.bytes.len())
                .sum::<usize>()
    }
}

fn sprite(entry: Entry, ink: &[u8]) -> ObfuscationSprite<'_> {
    ObfuscationSprite {
        width: usize::from(entry.width),
        height: usize::from(entry.height),
        ascent: i32::from(entry.ascent),
        bold_offset: i32::from(entry.bold_offset),
        ink,
        encoding: entry.encoding,
    }
}

#[derive(Debug)]
pub struct ObfuscationCatalog {
    backing: Arc<Backing>,
    rules: FontRules,
}

impl ObfuscationCatalog {
    pub(super) fn build(bundle: &FontBundle) -> Result<Self, PreviewError> {
        Self::from_providers(bundle).ok_or(PreviewError::ResourceLimit)
    }

    pub(super) fn missing_only(bundle: &FontBundle) -> Self {
        Self::new(
            Arc::new(Backing {
                groups: BTreeMap::new(),
                storage: Storage::Memory {
                    entries: Box::default(),
                    ink: Box::default(),
                },
            }),
            FontRules::for_version(&bundle.version),
        )
    }

    fn new(backing: Arc<Backing>, rules: FontRules) -> Self {
        Self { backing, rules }
    }

    pub(super) fn applies_in(bundle: &FontBundle, character: char) -> bool {
        FontRules::for_version(&bundle.version).applies(character)
    }

    /// Маленький индекс, проверяемый один раз при первом видимом &k.
    pub(super) fn open(bundle: &FontBundle) -> Result<Arc<Self>, PreviewError> {
        bundle
            .obfuscation
            .load(bundle)
            .ok_or(PreviewError::ResourceLimit)
    }

    /// Только файловый worker: полный случайный выбор по индексу и лимит
    /// только фактически выбранных масок (включая память таблицы).
    pub fn sample(
        &self,
        keys: &[(i32, usize)],
        byte_limit: usize,
    ) -> Result<GlyphSamples, PreviewError> {
        if keys.len() > disk::MAX_SAMPLES {
            return Err(PreviewError::ResourceLimit);
        }
        let limit = byte_limit.min(disk::SAMPLE_LIMIT);
        let mut keys = keys.to_vec();
        keys.sort_unstable();
        keys.dedup();
        let indices = keys
            .into_iter()
            .filter_map(|key| self.global_index(key.0, key.1).map(|index| (key, index)))
            .collect::<Vec<_>>();
        let mut budget = limit
            .checked_sub(indices.len() * std::mem::size_of::<((i32, usize), Sample)>())
            .ok_or(PreviewError::ResourceLimit)?;
        let sprites = match &self.backing.storage {
            Storage::Memory { entries, ink } => {
                let mut out = Vec::with_capacity(indices.len());
                for (key, index) in indices {
                    let entry = entries[index];
                    let start = entry.start as usize;
                    let len = entry.ink_len();
                    budget = budget.checked_sub(len).ok_or(PreviewError::ResourceLimit)?;
                    out.push((
                        key,
                        Sample {
                            entry,
                            bytes: ink[start..start + len].into(),
                        },
                    ));
                }
                out
            }
            Storage::Disk(disk) => disk
                .sample(indices, budget, &self.backing.groups)
                .ok_or(PreviewError::ResourceLimit)?,
        };
        let result = GlyphSamples { sprites };
        if result.bytes() > limit {
            return Err(PreviewError::ResourceLimit);
        }
        Ok(result)
    }

    fn global_index(&self, bucket: i32, index: usize) -> Option<usize> {
        let group = self.backing.groups.get(&bucket)?;
        if index < group.range.len() {
            Some(group.range.start + index)
        } else {
            None
        }
    }

    fn group(&self, bucket: i32) -> Option<&Bucket> {
        self.backing.groups.get(&bucket)
    }

    fn from_providers(bundle: &FontBundle) -> Option<Self> {
        if bundle.providers.len() > glyphs::MAX_PROVIDERS {
            return None;
        }
        let rules = FontRules::for_version(&bundle.version);
        let nul_advance = matches!(rules, FontRules::Classic112)
            .then(|| {
                bundle.providers.iter().find_map(|provider| {
                    let FontProvider::LegacyUnicode { sizes, .. } = provider else {
                        return None;
                    };
                    sizes.first().map(|&metric| {
                        legacy::bounds(metric)
                            .map_or(0., |(left, end)| (((end - left) / 2 + 1) * 2) as f32)
                    })
                })
            })
            .flatten();
        let mut builder = Builder::new();
        let mut hex_budget = unihex::MAX_HEX_STREAM;
        let mut atlas_budget = glyphs::MAX_ATLAS_PIXELS;
        let mut bitmap_pixels = MAX_BITMAP_OUTPUT_PIXELS;
        let mut page_budget = 256;
        for provider in &bundle.providers {
            builder.provider_start = builder.entries.len();
            match provider {
                FontProvider::Space { advances } => {
                    for (&ch, &advance) in advances {
                        if advance.is_finite() && advance.abs() <= 32. {
                            builder.add(ch, Entry::blank(advance * PIXELS_PER_UNIT), |_, _| {
                                Some(())
                            })?;
                        }
                    }
                }
                provider @ FontProvider::Bitmap { .. } => {
                    if !glyphs::visit_bitmap(
                        provider,
                        |_| true,
                        nul_advance.is_some(),
                        &mut atlas_budget,
                        |ch, glyph| {
                            let entry = Entry::new(
                                glyph.width,
                                glyph.height,
                                glyph.ascent,
                                glyph.bold_offset,
                                if ch == '\0' {
                                    nul_advance?
                                } else {
                                    glyph.advance
                                },
                            );
                            builder.add(ch, entry, |entry, ink| {
                                pack_rgba(entry, ink, |y| {
                                    &glyph.rgba[y * glyph.width * 4..(y + 1) * glyph.width * 4]
                                })
                            })
                        },
                        &mut bitmap_pixels,
                    )? {
                        return None;
                    }
                }
                FontProvider::Unihex {
                    zip,
                    size_overrides,
                } if matches!(rules, FontRules::FontSet) => {
                    unihex::visit(
                        zip,
                        size_overrides,
                        &mut hex_budget,
                        |_| true,
                        |ch, cell| {
                            if cell.blank {
                                return builder
                                    .add(ch, Entry::blank(cell.advance()), |_, _| Some(()));
                            }
                            let entry = Entry::new(cell.width, 16, 14, 1, cell.advance());
                            builder.add(ch, entry, |_, ink| {
                                let stride = cell.width.div_ceil(8);
                                check_room(ink, stride * 16)?;
                                for row in cell.rows {
                                    ink.extend_from_slice(
                                        &(row << cell.left).to_be_bytes()[..stride],
                                    );
                                }
                                Some(())
                            })
                        },
                    )?;
                }
                FontProvider::LegacyUnicode {
                    sizes,
                    pages,
                    classic,
                } if matches!(rules, FontRules::FontSet) => {
                    legacy_unicode::visit_all(sizes, pages, &mut page_budget, |ch, cell| {
                        let entry = Entry::new(
                            cell.width,
                            legacy::CELL_SIDE,
                            14,
                            if *classic { 2 } else { 1 },
                            cell.advance(),
                        );
                        builder.add(ch, entry, |entry, ink| {
                            pack_rgba(entry, ink, |y| cell.row(y))
                        })
                    })?;
                }
                // FontRenderer до 1.13 выбирает замену только из таблицы ASCII-атласа.
                _ => {}
            }
        }
        if nul_advance.is_some() {
            builder.repeat_classic_nul();
        }
        Some(builder.finish(rules))
    }

    pub fn applies_to(&self, character: char) -> bool {
        self.rules.applies(character)
    }

    pub fn bucket_len(&self, bucket: i32) -> usize {
        self.group(bucket).map_or(0, |group| group.range.len())
    }

    pub fn bucket_extent(&self, bucket: i32) -> [usize; 2] {
        self.group(bucket).map_or([10, 16], |group| group.extent)
    }

    #[cfg(test)]
    pub(super) fn sprite(&self, bucket: i32, index: usize) -> Option<ObfuscationSprite<'_>> {
        let index = self.global_index(bucket, index)?;
        let Storage::Memory { entries, ink } = &self.backing.storage else {
            return None;
        };
        let entry = entries[index];
        let start = entry.start as usize;
        Some(sprite(entry, &ink[start..start + entry.ink_len()]))
    }
}

/// Представление выбранного глифа без выделения памяти. Пустая маска
/// отличается от отсутствующей ширины: space-провайдер тоже входит в выборку.
#[derive(Clone, Copy, Debug)]
pub struct ObfuscationSprite<'a> {
    pub width: usize,
    pub height: usize,
    pub ascent: i32,
    pub bold_offset: i32,
    ink: &'a [u8],
    encoding: Coverage,
}

impl ObfuscationSprite<'_> {
    pub fn rgba(&self, x: usize, y: usize) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0; 4];
        }
        match self.encoding {
            Coverage::Mono => {
                let byte = self.ink[y * self.width.div_ceil(8) + x / 8];
                if byte & (0x80 >> (x % 8)) == 0 {
                    [0; 4]
                } else {
                    [255; 4]
                }
            }
            Coverage::Rgba => {
                let offset = (y * self.width + x) * 4;
                self.ink[offset..offset + 4].try_into().unwrap()
            }
        }
    }

    pub fn write_row(&self, y: usize, target: &mut [u8]) {
        if y >= self.height || target.len() < self.width * 4 {
            return;
        }
        let target = &mut target[..self.width * 4];
        match self.encoding {
            Coverage::Mono => {
                let stride = self.width.div_ceil(8);
                let row = &self.ink[y * stride..(y + 1) * stride];
                for (x, pixel) in target.chunks_exact_mut(4).enumerate() {
                    pixel.fill(if row[x / 8] & (0x80 >> (x % 8)) == 0 {
                        0
                    } else {
                        255
                    });
                }
            }
            Coverage::Rgba => {
                target.copy_from_slice(&self.ink[y * self.width * 4..(y + 1) * self.width * 4])
            }
        }
    }
}

fn check_room(ink: &[u8], bytes: usize) -> Option<()> {
    (bytes <= MAX_INK_BYTES.saturating_sub(ink.len())).then_some(())
}

fn pack_rgba<'a>(
    entry: &mut Entry,
    ink: &mut Vec<u8>,
    row: impl Fn(usize) -> &'a [u8],
) -> Option<()> {
    let (width, height) = (usize::from(entry.width), usize::from(entry.height));
    let mono = (0..height).all(|y| row(y).chunks_exact(4).all(|p| p[3] == 0 || p == [255; 4]));
    if mono {
        let stride = width.div_ceil(8);
        check_room(ink, height * stride)?;
        for y in 0..height {
            for group in row(y).chunks(8 * 4) {
                let mut byte = 0u8;
                for (x, pixel) in group.chunks_exact(4).enumerate() {
                    if pixel[3] != 0 {
                        byte |= 0x80 >> x;
                    }
                }
                ink.push(byte);
            }
        }
    } else {
        check_room(ink, width * height * 4)?;
        entry.encoding = Coverage::Rgba;
        for y in 0..height {
            ink.extend_from_slice(row(y));
        }
    }
    Some(())
}

// Редкие страницы по 256 кодовых точек существуют только во время построения.
// Индекс+1 различает «не встречался», дубль в текущем провайдере (последний)
// и уже принятый глиф более приоритетного провайдера.
struct Builder {
    positions: Vec<Option<Box<[u32; 256]>>>,
    entries: Vec<Entry>,
    ink: Vec<u8>,
    provider_start: usize,
}

impl Builder {
    fn new() -> Self {
        Self {
            positions: (0..=char::MAX as usize / 256).map(|_| None).collect(),
            entries: Vec::new(),
            ink: Vec::new(),
            provider_start: 0,
        }
    }

    fn add(
        &mut self,
        ch: char,
        mut entry: Entry,
        pack: impl FnOnce(&mut Entry, &mut Vec<u8>) -> Option<()>,
    ) -> Option<()> {
        let cp = ch as usize;
        let page = self.positions[cp >> 8].get_or_insert_with(|| Box::new([0; 256]));
        let position = &mut page[cp & 255];
        let index = if *position == 0 {
            if self.entries.len() >= MAX_GLYPHS {
                return None;
            }
            self.entries.len()
        } else {
            let previous = (*position - 1) as usize;
            if previous < self.provider_start {
                return Some(());
            }
            previous
        };
        entry.start = self.ink.len() as u32;
        pack(&mut entry, &mut self.ink)?;
        if *position == 0 {
            self.entries.push(entry);
            *position = (index + 1) as u32;
        } else {
            self.entries[index] = entry;
        }
        Some(())
    }

    fn repeat_classic_nul(&mut self) {
        let Some(index) = self.positions[0]
            .as_ref()
            .and_then(|page| page[0].checked_sub(1))
        else {
            return;
        };
        // Игра выбирает *слот* таблицы, а не уникальный char: каждый NUL
        // имеет один bitmap, но увеличивает его вероятность ещё на один слот.
        let copies = resources::CLASSIC_CHARACTERS
            .bytes()
            .filter(|&b| b == 0)
            .count()
            - 1;
        self.entries
            .extend(std::iter::repeat_n(self.entries[index as usize], copies));
    }

    fn finish(mut self, rules: FontRules) -> ObfuscationCatalog {
        drop(self.positions);
        self.entries.sort_unstable_by_key(|entry| entry.bucket);
        let mut groups = BTreeMap::new();
        let mut start = 0;
        for group in self.entries.chunk_by(|a, b| a.bucket == b.bucket) {
            let extent = group.iter().fold([0usize; 2], |[w, h], glyph| {
                [
                    w.max(usize::from(glyph.width)),
                    h.max(usize::from(glyph.height)),
                ]
            });
            groups.insert(
                i32::from(group[0].bucket),
                Bucket {
                    range: start..start + group.len(),
                    extent,
                },
            );
            start += group.len();
        }
        ObfuscationCatalog::new(
            Arc::new(Backing {
                groups,
                storage: Storage::Memory {
                    entries: self.entries.into_boxed_slice(),
                    ink: self.ink.into_boxed_slice(),
                },
            }),
            rules,
        )
    }
}

#[cfg(test)]
mod tests;
