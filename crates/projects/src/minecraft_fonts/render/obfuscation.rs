//! Маска меняет только нарисованный глиф. Исходный текст, перенос,
//! продвижения и координаты ввода были определены до выбора его замены.
use super::{GlyphSamples, ObfuscationCatalog, ObfuscationSprite};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct LoadedObfuscation {
    pub(super) catalog: Arc<ObfuscationCatalog>,
    pub(super) partial: bool,
}

impl LoadedObfuscation {
    pub(super) fn from_bundle(bundle: &crate::minecraft_fonts::FontBundle) -> Self {
        match ObfuscationCatalog::open(bundle) {
            Ok(catalog) => Self {
                catalog,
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
    /// Первый кадр создаётся тем же фоновым заданием, что и растр. При
    /// передаче текстуры в UI эта временная выборка сразу освобождается.
    pub first_frame: Option<InkImage>,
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
        let max_cols = (1023 / tile[0].max(1)).max(1);
        let rows = cells.len().div_ceil(max_cols).max(1);
        let columns = cells.len().div_ceil(rows).max(1);
        // Белый texel для декораций резервируется независимо от glyph ink.
        let size = [
            1 + columns * tile[0],
            (cells.len().div_ceil(columns) * tile[1]).max(1),
        ];
        Self {
            catalog,
            cells,
            first_frame: None,
            atlas: InkAtlas {
                tile,
                columns,
                size,
            },
        }
    }
    pub(super) fn prepare_first_frame(&mut self) {
        let bytes = self.texture_bytes();
        // Запас не больше общего бюджета изображений. Отсутствие памяти
        // не превращает структуру с произвольным атласом в огромный буфер.
        if bytes > 4_000_000 {
            return;
        }
        let mut frame = InkImage { parts: Vec::new() };
        let keys = self
            .cells
            .iter()
            .map(|c| {
                (
                    c.bucket,
                    obfuscation_index(0, u64::from(c.source), self.catalog.bucket_len(c.bucket)),
                )
            })
            .collect::<Vec<_>>();
        let mut start = 0;
        while start < keys.len() {
            let mut end = (start + 64).min(keys.len());
            let samples = loop {
                match self.catalog.sample(&keys[start..end], 16_000) {
                    Ok(s) => break Some(s),
                    Err(_) if end - start > 1 => end = start + (end - start) / 2,
                    Err(_) => break None,
                }
            };
            frame.parts.push((start, end, samples));
            start = end;
        }
        self.first_frame = Some(frame);
    }
    pub fn texture_bytes(&self) -> usize {
        self.atlas.size[0] * self.atlas.size[1] * 4
    }
}

impl InkAtlas {
    pub fn cell_size(&self) -> [usize; 2] {
        self.tile
    }

    pub fn fits(&self, extent: [usize; 2], s: ObfuscationSprite<'_>) -> bool {
        s.width <= extent[0].min(self.tile[0]) && s.height <= extent[1].min(self.tile[1])
    }
    /// Преобразуем только выбранный компактный спрайт, не распаковывая всю строку.
    pub fn write(
        &self,
        image: &mut [u8],
        stride: usize,
        at: [usize; 2],
        extent: [usize; 2],
        sprite: Option<ObfuscationSprite<'_>>,
    ) -> InkMetrics {
        let (metrics, sprite) = self.measured(extent, sprite);
        let w = usize::from(metrics.width);
        let h = usize::from(metrics.height);
        if w == 0 || h == 0 {
            return metrics;
        }
        let Some(right) = at[0].checked_add(w).filter(|right| *right <= stride) else {
            return InkMetrics::default();
        };
        let end = at[1]
            .checked_add(h - 1)
            .and_then(|row| row.checked_mul(stride))
            .and_then(|start| start.checked_add(right))
            .and_then(|n| n.checked_mul(4));
        if !end.is_some_and(|end| end <= image.len()) {
            return InkMetrics::default();
        }
        self.draw_rows(metrics, sprite, |y, row| {
            let off = ((at[1] + y) * stride + at[0]) * 4;
            image[off..off + row.len()].copy_from_slice(row);
        });
        metrics
    }
    pub fn measured<'a>(
        &self,
        extent: [usize; 2],
        sprite: Option<ObfuscationSprite<'a>>,
    ) -> (InkMetrics, Option<ObfuscationSprite<'a>>) {
        let extent = [extent[0].min(self.tile[0]), extent[1].min(self.tile[1])];
        let sprite = sprite.filter(|&s| self.fits(extent, s));
        let metrics = sprite.map_or_else(
            || InkMetrics {
                width: extent[0].min(10) as u8,
                height: extent[1].min(16) as u8,
                ascent: 14,
                bold_offset: 2,
            },
            |s| InkMetrics {
                width: s.width as u8,
                height: s.height as u8,
                ascent: s.ascent as i8,
                bold_offset: s.bold_offset as i8,
            },
        );
        (metrics, sprite)
    }

    pub fn draw_rows(
        &self,
        metrics: InkMetrics,
        sprite: Option<ObfuscationSprite<'_>>,
        mut row: impl FnMut(usize, &[u8]),
    ) {
        // Все поддерживаемые провайдеры ограничивают размеры маски 64×64.
        // Размер принятых метрик независимо ограничивается проверенным tile.
        let w = usize::from(metrics.width);
        let h = usize::from(metrics.height);
        let mut scratch = [0u8; 255 * 4];
        let bytes = &mut scratch[..w * 4];
        for y in 0..h {
            if let Some(s) = sprite {
                s.write_row(y, bytes);
            } else {
                for (x, pixel) in bytes.chunks_exact_mut(4).enumerate() {
                    let a = if x < 2 || x + 2 >= w || y < 2 || y + 2 >= h {
                        255
                    } else {
                        0
                    };
                    pixel.copy_from_slice(&[255, 255, 255, a]);
                }
            }
            row(y, bytes);
        }
    }
    pub fn slot(&self, index: usize) -> [usize; 2] {
        [
            1 + (index % self.columns) * self.tile[0],
            (index / self.columns) * self.tile[1],
        ]
    }
}

#[derive(Debug)]
pub struct InkImage {
    parts: Vec<(usize, usize, Option<GlyphSamples>)>,
}

impl InkImage {
    pub fn bytes(&self) -> usize {
        self.parts.capacity() * size_of::<(usize, usize, Option<GlyphSamples>)>()
            + self
                .parts
                .iter()
                .filter_map(|(_, _, s)| s.as_ref())
                .map(GlyphSamples::bytes)
                .sum::<usize>()
    }

    /// Показывает готовые однобитные/цветные маски первого кадра. Вызов
    /// не читает диск и не требует отдельного RGBA-буфера на всё изображение.
    pub fn visit(
        &self,
        ink: &ObfuscatedInk,
        mut emit: impl FnMut(usize, [usize; 2], Option<ObfuscationSprite<'_>>),
    ) {
        for (start, end, samples) in &self.parts {
            for (i, c) in ink.cells[*start..*end].iter().enumerate() {
                let key =
                    obfuscation_index(0, u64::from(c.source), ink.catalog.bucket_len(c.bucket));
                emit(
                    start + i,
                    ink.catalog.bucket_extent(c.bucket),
                    samples.as_ref().and_then(|s| s.sprite(c.bucket, key)),
                );
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InkMetrics {
    pub width: u8,
    pub height: u8,
    pub ascent: i8,
    pub bold_offset: i8,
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
