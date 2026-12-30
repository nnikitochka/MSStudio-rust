//! Точное кадрирование и продвижение глифов UnicodeTextureGlyphProvider
//! (1.13–1.19); старый FontRenderer использует другой шаг жирного начертания.
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
};

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

use crate::{
    minecraft_fonts::{LegacyPages, legacy},
    minecraft_resources::policy::LEGACY_SIZES_LEN,
};

use super::glyphs::Glyph;

pub(super) fn decode(
    sizes: &[u8],
    pages: &LegacyPages,
    classic: bool,
    wanted: &BTreeSet<char>,
    page_budget: &mut usize,
    pixel_budget: &mut usize,
) -> Option<BTreeMap<char, Glyph>> {
    if sizes.len() != LEGACY_SIZES_LEN {
        return None;
    }
    let mut per_page = BTreeMap::<u8, Vec<(char, usize, usize)>>::new();
    for &ch in wanted {
        let cp = ch as usize;
        if let Some((left, end)) = sizes.get(cp).and_then(|&size| legacy::bounds(size)) {
            per_page
                .entry((cp >> 8) as u8)
                .or_default()
                .push((ch, left, end));
        }
    }
    // Не декодируем атласы заранее. Общий предел — 256 страниц по 256²,
    // один декодированный буфер за раз; маски глифов имеют отдельный лимит.
    let requested = per_page
        .keys()
        .take(*page_budget)
        .copied()
        .collect::<BTreeSet<_>>();
    *page_budget -= requested.len();
    let mut result = BTreeMap::new();
    if requested.is_empty() {
        return Some(result);
    }
    pages
        .visit(&requested, |number, png| {
            let Some(atlas) = atlas(png) else {
                return;
            };
            for &(ch, left, end) in &per_page[&number] {
                let cell = PageCell::new(ch, left, end, &atlas);
                let Some(remaining) = pixel_budget.checked_sub(cell.width * legacy::CELL_SIDE)
                else {
                    break;
                };
                *pixel_budget = remaining;
                let mut rgba = Vec::with_capacity(cell.width * legacy::CELL_SIDE * 4);
                for y in 0..legacy::CELL_SIDE {
                    rgba.extend_from_slice(cell.row(y));
                }
                result.insert(
                    ch,
                    Glyph {
                        width: cell.width,
                        height: legacy::CELL_SIDE,
                        ascent: 14,
                        advance: cell.advance(),
                        bold_offset: if classic { 2 } else { 1 },
                        rgba,
                    },
                );
            }
        })
        .ok()?;
    Some(result)
}

pub(super) struct PageCell<'a> {
    atlas: &'a image::RgbaImage,
    first_pixel: usize,
    pub(super) width: usize,
}

impl<'a> PageCell<'a> {
    fn new(ch: char, left: usize, end: usize, atlas: &'a image::RgbaImage) -> Self {
        let cp = ch as usize;
        let x = (cp & 15) * legacy::CELL_SIDE + left;
        let y = ((cp & 255) >> 4) * legacy::CELL_SIDE;
        Self {
            atlas,
            first_pixel: y * legacy::ATLAS_SIDE + x,
            width: end - left,
        }
    }

    pub(super) fn row(&self, y: usize) -> &[u8] {
        let start = (self.first_pixel + y * legacy::ATLAS_SIDE) * 4;
        &self.atlas.as_raw()[start..start + self.width * 4]
    }

    pub(super) fn advance(&self) -> f32 {
        ((self.width / 2 + 1) * 2) as f32
    }
}

// Полный проход требуется только каталогу обфускации, один PNG в памяти за раз.
pub(super) fn visit_all(
    sizes: &[u8],
    pages: &LegacyPages,
    page_budget: &mut usize,
    mut emit: impl FnMut(char, PageCell<'_>) -> Option<()>,
) -> Option<()> {
    if sizes.len() != LEGACY_SIZES_LEN {
        return None;
    }
    let requested = legacy::needed_pages(sizes).collect::<BTreeSet<_>>();
    *page_budget = page_budget.checked_sub(requested.len())?;
    if requested.is_empty() {
        return Some(());
    }
    let mut processed = 0;
    let mut valid = Some(());
    pages
        .visit(&requested, |number, png| {
            valid = valid.and_then(|()| {
                let image = atlas(png)?;
                let start = usize::from(number) * 256;
                for (offset, &size) in sizes[start..start + 256].iter().enumerate() {
                    let Some((left, end)) = legacy::bounds(size) else {
                        continue;
                    };
                    if let Some(ch) = char::from_u32((start + offset) as u32) {
                        emit(ch, PageCell::new(ch, left, end, &image))?;
                    }
                }
                processed += 1;
                Some(())
            });
        })
        .ok()?;
    valid.filter(|_| processed == requested.len())
}

fn atlas(png: &[u8]) -> Option<image::RgbaImage> {
    const SIDE: u32 = legacy::ATLAS_SIDE as u32;
    const MAX_ALLOCATION: u64 = 512 * 1024;
    if png.len() > MAX_ALLOCATION as usize || !legacy::valid_page_header(png) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(SIDE);
    limits.max_image_height = Some(SIDE);
    limits.max_alloc = Some(MAX_ALLOCATION);
    let mut reader = ImageReader::with_format(Cursor::new(png), ImageFormat::Png);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().ok()?;
    if decoder.dimensions() != (SIDE, SIDE)
        || decoder.total_bytes() + u64::from(SIDE * SIDE * 4) > MAX_ALLOCATION
    {
        return None;
    }
    limits.reserve(decoder.total_bytes()).ok()?;
    decoder.set_limits(limits).ok()?;
    Some(DynamicImage::from_decoder(decoder).ok()?.into_rgba8())
}
