//! Маска меняет только нарисованный глиф. Исходный текст, перенос,
//! продвижения и координаты ввода были определены до выбора его замены.
use super::ObfuscationCatalog;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct LoadedObfuscation {
    pub(super) catalog: Arc<ObfuscationCatalog>,
    pub(super) partial: bool,
}

impl LoadedObfuscation {
    pub(super) fn from_bundle(bundle: &crate::minecraft_fonts::FontBundle) -> Self {
        match ObfuscationCatalog::build(bundle) {
            Ok(catalog) => Self {
                catalog: Arc::new(catalog),
                partial: false,
            },
            Err(_) => Self {
                catalog: Arc::new(ObfuscationCatalog::missing_only(bundle)),
                partial: true,
            },
        }
    }
}

#[derive(Debug)]
pub struct ObfuscatedInk {
    pub catalog: Arc<ObfuscationCatalog>,
    pub cells: Vec<ObfuscatedCell>,
    pub atlas: InkAtlas,
}

#[derive(Clone, Copy, Debug)]
pub struct InkAtlas {
    tile: [usize; 2],
    columns: usize,
    pub size: [usize; 2],
}

impl ObfuscatedInk {
    pub(super) fn new(catalog: Arc<ObfuscationCatalog>, cells: Vec<ObfuscatedCell>) -> Self {
        let mut tile = [0, 0];
        for cell in &cells {
            let [w, h] = catalog.bucket_extent(cell.bucket);
            tile = [tile[0].max(w), tile[1].max(h)];
        }
        let columns = ((cells.len() * tile[1].max(1)) as f64 / tile[0].max(1) as f64)
            .sqrt()
            .ceil() as usize;
        let columns = columns.clamp(1, cells.len().max(1));
        // Белый texel для декораций резервируется независимо от glyph ink.
        let size = [
            1 + columns * tile[0],
            (cells.len().div_ceil(columns) * tile[1]).max(1),
        ];
        Self {
            catalog,
            cells,
            atlas: InkAtlas {
                tile,
                columns,
                size,
            },
        }
    }
    pub fn texture_bytes(&self) -> usize {
        self.atlas.size[0] * self.atlas.size[1] * 4
    }
}

impl InkAtlas {
    pub fn slot(&self, index: usize) -> [usize; 2] {
        [
            1 + (index % self.columns) * self.tile[0],
            (index / self.columns) * self.tile[1],
        ]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ObfuscatedCell {
    pub bucket: i32,
    pub source: u16,
    pub x: i32,
    pub end: i32,
    pub baseline: i32,
    pub top: i32,
    pub bottom: i32,
    pub foreground: [u8; 3],
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

/// Независимый выбор с возвращением для пары кадр/позиция; одна и та же
/// ячейка даёт тот же знак при повторном рисовании внутри кадра.
pub fn obfuscation_index(frame: u64, position: u64, len: usize) -> usize {
    let mut bits = position.wrapping_add(frame.wrapping_mul(0x9e3779b97f4a7c15));
    bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d049bb133111eb);
    let sample = bits ^ (bits >> 31);
    ((u128::from(sample) * len as u128) >> 64) as usize
}
