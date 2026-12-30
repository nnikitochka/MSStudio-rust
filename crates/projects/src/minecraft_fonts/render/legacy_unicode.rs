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
                let width = end - left;
                let height = legacy::CELL_SIDE;
                let Some(remaining) = pixel_budget.checked_sub(width * height) else {
                    break;
                };
                *pixel_budget = remaining;
                let cp = ch as usize;
                let x = (cp & 15) * height + left;
                let y = ((cp & 255) >> 4) * height;
                let mut rgba = Vec::with_capacity(width * height * 4);
                for row in y..y + height {
                    for col in x..x + width {
                        rgba.extend_from_slice(&atlas.get_pixel(col as u32, row as u32).0);
                    }
                }
                // Unicode-атлас имеет oversample=2; размеры берутся из метрик,
                // даже если отдельный глиф полностью прозрачен.
                result.insert(
                    ch,
                    Glyph {
                        width,
                        height,
                        ascent: 14,
                        // FontRenderer округляет возвращённый шаг вниз,
                        // а UnicodeTextureGlyphProvider сразу делит целыми.
                        advance: ((width / 2 + 1) * 2) as f32,
                        bold_offset: if classic { 2 } else { 1 },
                        rgba,
                    },
                );
            }
        })
        .ok()?;
    Some(result)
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
