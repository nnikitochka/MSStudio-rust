//! Выбор только запрошенных глифов, в порядке провайдеров игрового шрифта.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
};

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

use crate::minecraft_fonts::{FontBundle, FontProvider};

use super::{PIXELS_PER_UNIT, PreviewError, legacy_unicode, unihex};

pub(super) const MAX_PROVIDERS: usize = 64;
const MAX_BITMAP_BYTES: usize = 2 * 1024 * 1024;
const MAX_ATLAS_SIDE: u32 = 1024;
const MAX_ATLAS_ALLOCATION: u64 = 8 * 1024 * 1024;
pub(super) const MAX_ATLAS_PIXELS: usize = 2 * 1024 * 1024;
const MAX_GRID_AXIS: usize = 128;
const MAX_GRID_CELLS: usize = 4096;
const MAX_GLYPH_SIDE: usize = 64;
const MAX_RETAINED_PIXELS: usize = 256 * 1024;

pub(super) struct Glyph {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) ascent: i32,
    pub(super) advance: f32,
    pub(super) bold_offset: i32,
    pub(super) rgba: Vec<u8>,
}

impl Glyph {
    pub(super) fn space(advance: f32) -> Self {
        Self {
            width: 0,
            height: 0,
            ascent: 0,
            advance,
            bold_offset: 0,
            rgba: Vec::new(),
        }
    }

    pub(super) fn advance(&self, bold: bool) -> f32 {
        self.advance + if bold { self.bold_offset as f32 } else { 0. }
    }

    pub(super) fn shear(&self, italic: bool) -> i32 {
        if italic && self.height != 0 {
            (self.ascent.max(0) + 2) / 4
        } else {
            0
        }
    }
}

pub(super) fn resolve(
    bundle: &FontBundle,
    wanted: &mut BTreeSet<char>,
) -> Result<BTreeMap<char, Glyph>, PreviewError> {
    if bundle.providers.len() > MAX_PROVIDERS {
        return Err(PreviewError::ResourceLimit);
    }
    let mut found = BTreeMap::new();
    let mut atlas_budget = MAX_ATLAS_PIXELS;
    let mut pixel_budget = MAX_RETAINED_PIXELS;
    let mut hex_budget = unihex::MAX_HEX_STREAM;
    let mut legacy_page_budget = 256;
    for provider in &bundle.providers {
        if wanted.is_empty() {
            break;
        }
        let next = match provider {
            FontProvider::Space { advances } => wanted
                .iter()
                .filter_map(|&ch| {
                    let advance = *advances.get(&ch)?;
                    if !advance.is_finite() || advance.abs() > 32. {
                        return None;
                    }
                    Some((ch, Glyph::space(advance * PIXELS_PER_UNIT)))
                })
                .collect(),
            provider @ FontProvider::Bitmap { .. } => {
                let mut glyphs = BTreeMap::new();
                let result = visit_bitmap(
                    provider,
                    |ch| wanted.contains(&ch),
                    false,
                    &mut atlas_budget,
                    |ch, glyph| {
                        glyphs.insert(ch, glyph);
                        Some(())
                    },
                    &mut pixel_budget,
                );
                result.map_or_else(BTreeMap::new, |_| glyphs)
            }
            FontProvider::LegacyUnicode {
                sizes,
                pages,
                classic,
            } => legacy_unicode::decode(
                sizes,
                pages,
                *classic,
                wanted,
                &mut legacy_page_budget,
                &mut pixel_budget,
            )
            .unwrap_or_default(),
            FontProvider::Unihex {
                zip,
                size_overrides,
            } => unihex::decode(
                zip,
                size_overrides,
                wanted,
                &mut hex_budget,
                &mut pixel_budget,
            )
            .unwrap_or_default(),
        };
        for (ch, glyph) in next {
            wanted.remove(&ch);
            found.insert(ch, glyph);
        }
    }
    Ok(found)
}

pub(super) fn visit_bitmap(
    provider: &FontProvider,
    wanted: impl Fn(char) -> bool,
    classic_nul: bool,
    atlas_budget: &mut usize,
    mut emit: impl FnMut(char, Glyph) -> Option<()>,
    pixel_budget: &mut usize,
) -> Option<bool> {
    let FontProvider::Bitmap {
        png,
        height,
        ascent,
        chars,
    } = provider
    else {
        return None;
    };
    let (height, ascent) = (*height, *ascent);
    let rows = chars.len();
    let columns = chars.first()?.chars().count();
    if png.len() > MAX_BITMAP_BYTES
        || !(1..=32).contains(&height)
        || ascent > height as i16
        || ascent < -32
        || !(1..=MAX_GRID_AXIS).contains(&rows)
        || !(1..=MAX_GRID_AXIS).contains(&columns)
        || rows * columns > MAX_GRID_CELLS
    {
        return None;
    }
    let mut positions = BTreeMap::new();
    for (row, glyphs) in chars.iter().enumerate() {
        let mut count = 0;
        for (column, ch) in glyphs.chars().enumerate() {
            if column == columns {
                return None;
            }
            count += 1;
            if classic_nul && ch == '\0' {
                // FontRenderer 1.12.2 рисует первый NUL через indexOf, хотя
                // его ширину для случайной выборки узнаёт из glyph_sizes.
                positions.entry(ch).or_insert((column, row));
            } else if ch != '\0' && wanted(ch) {
                // BitmapProvider сохраняет последнее вхождение code point
                // внутри одного атласа, но первый провайдер имеет приоритет.
                positions.insert(ch, (column, row));
            }
        }
        if count != columns {
            return None;
        }
    }
    if positions.is_empty() {
        return Some(true);
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_ATLAS_SIDE);
    limits.max_image_height = Some(MAX_ATLAS_SIDE);
    limits.max_alloc = Some(MAX_ATLAS_ALLOCATION);
    let mut reader = ImageReader::with_format(Cursor::new(png), ImageFormat::Png);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().ok()?;
    let (png_width, png_height) = decoder.dimensions();
    let (png_width, png_height) = (png_width as usize, png_height as usize);
    if png_width == 0
        || png_height == 0
        || !png_width.is_multiple_of(columns)
        || !png_height.is_multiple_of(rows)
    {
        return None;
    }
    let pixels = png_width.checked_mul(png_height)?;
    let decode_bytes = decoder.total_bytes();
    if decode_bytes.checked_add((pixels * 4) as u64)? > MAX_ATLAS_ALLOCATION {
        return None;
    }
    *atlas_budget = atlas_budget.checked_sub(pixels)?;
    limits.reserve(decode_bytes).ok()?;
    decoder.set_limits(limits).ok()?;
    let atlas = DynamicImage::from_decoder(decoder).ok()?.into_rgba8();
    let (cell_w, cell_h) = (png_width / columns, png_height / rows);
    let scale = f32::from(height) / cell_h as f32;
    let target_h = usize::from(height) * PIXELS_PER_UNIT as usize;
    for (ch, (column, row)) in positions {
        let (left, top) = (column * cell_w, row * cell_h);
        // В оригинальном BitmapProvider ширина продвижения определяется
        // последним ненулевым alpha-столбцом, а не размером PNG-ячейки.
        let ink = (0..cell_w)
            .rev()
            .find(|&x| {
                (0..cell_h).any(|y| atlas.get_pixel((left + x) as u32, (top + y) as u32)[3] != 0)
            })
            .map_or(0, |x| x + 1);
        let advance = ((ink as f32 * scale).round() + 1.) * PIXELS_PER_UNIT;
        if ink == 0 {
            emit(ch, Glyph::space(advance))?;
            continue;
        }
        let target_w = (ink as f32 * scale * PIXELS_PER_UNIT).round().max(1.) as usize;
        if target_w > MAX_GLYPH_SIDE || target_h > MAX_GLYPH_SIDE {
            continue;
        }
        let Some(remaining) = pixel_budget.checked_sub(target_w * target_h) else {
            return Some(false);
        };
        *pixel_budget = remaining;
        let mut rgba = Vec::with_capacity(target_w * target_h * 4);
        for y in 0..target_h {
            let sy = top + ((y * cell_h + cell_h / 2) / target_h).min(cell_h - 1);
            for x in 0..target_w {
                let sx = left + ((x * ink + ink / 2) / target_w).min(ink - 1);
                rgba.extend_from_slice(&atlas.get_pixel(sx as u32, sy as u32).0);
            }
        }
        emit(
            ch,
            Glyph {
                width: target_w,
                height: target_h,
                ascent: i32::from(ascent) * PIXELS_PER_UNIT as i32,
                advance,
                bold_offset: PIXELS_PER_UNIT as i32,
                rgba,
            },
        )?;
    }
    Some(true)
}
