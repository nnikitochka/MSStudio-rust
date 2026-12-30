//! Анимация меняет только чернила маски, после раскладки исходного текста.
//! Один стабильный растр несёт весь остальной текст и оформление.
use eframe::egui::{
    self, Color32, Context, Id, Mesh, Painter, Rect, Shape, TextureHandle, TextureOptions, pos2,
    vec2,
};
use msstudio::minecraft_fonts::render::{
    InkAtlas, ObfuscatedCell, ObfuscatedInk, ObfuscationSprite, obfuscation_index,
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

pub(super) mod native;

pub(super) fn set_animation(ctx: &Context, enabled: bool) {
    let id = Id::unique("minecraft-obfuscated-animation");
    ctx.data_mut(|d| {
        if enabled != d.get_temp::<bool>(id).unwrap_or(true) {
            d.insert_temp(id, enabled);
        }
    });
}

pub(super) fn frame(painter: &Painter, rect: Rect) -> Option<u64> {
    if !painter.is_visible() || !rect.intersect(painter.clip_rect()).is_positive() {
        return None;
    }
    let ctx = painter.ctx();
    if !ctx
        .data(|d| d.get_temp::<bool>(Id::unique("minecraft-obfuscated-animation")))
        .unwrap_or(true)
        || !ctx.input(|i| i.focused && i.viewport().minimized != Some(true))
    {
        return Some(0);
    }
    // Клиент выбирает при отрисовке, не по игровому tick. IDE сама
    // запрашивает не более 60 кадров/с только пока видна меняющаяся маска.
    ctx.request_repaint_after(Duration::from_secs_f64(1.0 / 60.));
    Some(ctx.cumulative_frame_nr().wrapping_add(1))
}

#[derive(Clone, Copy, PartialEq)]
struct Key {
    phase: u64,
    rect: Rect,
    clip: Rect,
    scale: f32,
}

#[derive(Default)]
struct Layer {
    key: Option<Key>,
    texture: Option<TextureHandle>,
    mesh: Option<Arc<Mesh>>,
}

pub(super) struct GameInk {
    ink: ObfuscatedInk,
    seed: u64,
    layer: Mutex<Layer>,
}

impl GameInk {
    pub(super) fn new(ink: ObfuscatedInk) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            ink,
            seed: NEXT
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_mul(0xd1342543de82ef95),
            layer: Mutex::default(),
        }
    }

    pub(super) fn texture_bytes(&self) -> usize {
        self.ink.texture_bytes()
    }

    pub(super) fn retained_bytes(&self) -> usize {
        let state = self.layer.lock().unwrap();
        self.ink.cells.capacity() * size_of::<ObfuscatedCell>()
            + state.mesh.as_ref().map_or(0, |m| {
                m.vertices.capacity() * size_of::<egui::epaint::Vertex>()
                    + m.indices.capacity() * size_of::<u32>()
            })
    }

    pub(super) fn paint(&self, painter: &Painter, rect: Rect, scale: f32) {
        let clip = rect.intersect(painter.clip_rect());
        if !painter.is_visible() || !clip.is_positive() || scale <= 0. {
            return;
        }
        let visible = |cell: &ObfuscatedCell| {
            let source_cell = Rect::from_min_max(
                rect.min + vec2(cell.x.min(cell.end) as f32, cell.top as f32) * scale,
                rect.min
                    + vec2(
                        cell.x.max(cell.end).max(cell.x + 1) as f32,
                        cell.bottom as f32,
                    ) * scale,
            );
            source_cell.intersect(clip).is_positive()
        };
        let mut visible_cells = self
            .ink
            .cells
            .iter()
            .filter(|cell| visible(cell))
            .peekable();
        if visible_cells.peek().is_none() {
            return;
        }
        let animated = visible_cells.clone().any(|c| {
            self.ink.catalog.bucket_len(c.bucket) > 1
                && self.ink.catalog.bucket_extent(c.bucket) != [0, 0]
        });
        let phase = if animated {
            frame(painter, rect).unwrap_or(0)
        } else {
            0
        };
        let key = Key {
            phase,
            rect,
            clip,
            scale,
        };
        let mut layer = self.layer.lock().unwrap();
        if layer.key != Some(key) {
            let mut atlas = FrameAtlas::default();
            let mut cells = Vec::new();
            for cell in visible_cells {
                let index = obfuscation_index(
                    phase,
                    (if phase == 0 { 0 } else { self.seed }).wrapping_add(u64::from(cell.source)),
                    self.ink.catalog.bucket_len(cell.bucket),
                );
                let sprite = atlas.add((cell.bucket, index), || {
                    self.ink.catalog.sprite(cell.bucket, index)
                });
                cells.push((cell, sprite));
            }
            layer.update(painter.ctx(), key, self.ink.atlas, atlas, &cells);
        }
        if let Some(mesh) = &layer.mesh {
            painter
                .with_clip_rect(clip)
                .add(Shape::mesh(Arc::clone(mesh)));
        }
    }
}

/// Атлас только глифов, действительно выбранных для видимой маски кадра.
/// Нет растеризации строки/фона, декодирования ZIP или отдельных upload на знак.
#[derive(Default)]
struct FrameAtlas<'a> {
    sprites: Vec<Sprite<'a>>,
    indices: HashMap<(i32, usize), usize>,
}
enum Sprite<'a> {
    Font(ObfuscationSprite<'a>),
    Missing,
}

impl<'a> FrameAtlas<'a> {
    fn add(
        &mut self,
        key: (i32, usize),
        get: impl FnOnce() -> Option<ObfuscationSprite<'a>>,
    ) -> usize {
        *self.indices.entry(key).or_insert_with(|| {
            let index = self.sprites.len();
            self.sprites
                .push(get().map_or(Sprite::Missing, Sprite::Font));
            index
        })
    }
}

impl Sprite<'_> {
    fn metrics(&self) -> (usize, usize, i32, i32) {
        match self {
            Self::Font(s) => (s.width, s.height, s.ascent, s.bold_offset),
            // SpecialGlyphs.MISSING: ширина 5, высота 8, bearingTop 7
            // в игровых единицах; растр MS Studio двойного разрешения.
            Self::Missing => (10, 16, 14, 2),
        }
    }

    fn row(&self, y: usize, target: &mut [u8]) {
        match self {
            Self::Font(s) => s.write_row(y, target),
            Self::Missing => {
                for (x, pixel) in target.chunks_exact_mut(4).enumerate() {
                    let alpha = if !(2..8).contains(&x) || !(2..14).contains(&y) {
                        255
                    } else {
                        0
                    };
                    pixel.copy_from_slice(&[255, 255, 255, alpha]);
                }
            }
        }
    }
}

impl Layer {
    fn update(
        &mut self,
        ctx: &Context,
        key: Key,
        layout: InkAtlas,
        atlas: FrameAtlas<'_>,
        cells: &[(&ObfuscatedCell, usize)],
    ) {
        let mut width = 1;
        let mut height = 1;
        for (index, s) in atlas.sprites.iter().enumerate() {
            let [x, y] = layout.slot(index);
            let (w, h, _, _) = s.metrics();
            if w > 0 && h > 0 {
                width = width.max(x + w);
                height = height.max(y + h);
            }
        }
        let mut rgba = vec![0; width * height * 4];
        rgba[..4].fill(255);
        for (index, s) in atlas.sprites.iter().enumerate() {
            let [x, y] = layout.slot(index);
            let (w, h, _, _) = s.metrics();
            if w == 0 || h == 0 {
                continue;
            }
            for row in 0..h {
                let start = ((row + y) * width + x) * 4;
                s.row(row, &mut rgba[start..start + w * 4]);
            }
        }
        let image = egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba);
        if self.texture.is_none() {
            let blank = egui::ColorImage::filled(layout.size, Color32::TRANSPARENT);
            self.texture =
                Some(ctx.load_texture("minecraft-mask-ink", blank, TextureOptions::NEAREST));
        }
        let texture = self.texture.as_mut().unwrap();
        texture.set_partial([0, 0], image, TextureOptions::NEAREST);
        let [tw, th] = texture.resolution();
        let mut mesh = Mesh::with_texture(texture.id());
        let uv = |x: usize, y: usize| pos2(x as f32 / tw as f32, y as f32 / th as f32);
        let at_white = pos2(0.5 / tw as f32, 0.5 / th as f32);
        let white = Rect::from_min_max(at_white, at_white);
        let pos = |x: i32, y: i32| key.rect.min + vec2(x as f32, y as f32) * key.scale;
        for &(c, index) in cells {
            let [u, v] = layout.slot(index);
            let (w, h, ascent, bold_offset) = atlas.sprites[index].metrics();
            let tint = Color32::from_rgb(c.foreground[0], c.foreground[1], c.foreground[2]);
            let shear = |row: usize| {
                if c.italic {
                    ((ascent - row as i32).max(0) + 2) / 4
                } else {
                    0
                }
            };
            let mut row = 0;
            while row < h && w > 0 {
                let shift = shear(row);
                let mut end = if c.italic { row + 1 } else { h };
                while end < h && shear(end) == shift {
                    end += 1;
                }
                let at = pos(c.x + shift, c.baseline - ascent + row as i32);
                let dest = Rect::from_min_size(at, vec2(w as f32, (end - row) as f32) * key.scale);
                let src = Rect::from_min_max(uv(u, v + row), uv(u + w, v + end));
                mesh.add_rect_with_uv(dest, src, tint);
                if c.bold && bold_offset != 0 {
                    mesh.add_rect_with_uv(
                        dest.translate(vec2(bold_offset as f32 * key.scale, 0.)),
                        src,
                        tint,
                    );
                }
                row = end;
            }
            for (enabled, dy) in [(c.underline, 2), (c.strike, -6)] {
                if enabled && c.end > c.x {
                    mesh.add_rect_with_uv(
                        Rect::from_min_max(
                            pos(c.x, c.baseline + dy),
                            pos(c.end, c.baseline + dy + 2),
                        ),
                        white,
                        tint,
                    );
                }
            }
        }
        self.mesh = Some(Arc::new(mesh));
        self.key = Some(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;

    #[test]
    fn obfuscation_reuses_one_gpu_atlas_without_uploads_when_static_or_clipped() {
        use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
        use msstudio::minecraft_fonts::{FontBundle, FontProvider, render::PreviewGlyphs};
        use msstudio::text_colors::{FormatPolicy, parse};

        let mut pixels = [0u8; 6 * 2 * 4];
        for (x, y) in [(0, 0), (1, 0), (3, 1), (4, 1), (5, 0)] {
            pixels[(y * 6 + x) * 4..(y * 6 + x + 1) * 4].fill(255);
        }
        let mut png = Vec::new();
        PngEncoder::new(&mut png)
            .write_image(&pixels, 6, 2, ExtendedColorType::Rgba8)
            .unwrap();
        let bundle = FontBundle {
            version: "fixture".into(),
            partial: false,
            needs_legacy_upgrade: false,
            obfuscation: Default::default(),
            providers: vec![FontProvider::Bitmap {
                png: png.into(),
                height: 2,
                ascent: 2,
                chars: vec!["ABC".into()],
            }],
        };
        let source = format!("&k{}", "ABC".repeat(75));
        let styled = parse(&source, FormatPolicy::LOGS);
        let glyphs = PreviewGlyphs::new(&bundle, "ABC".chars())
            .unwrap()
            .with_obfuscation(&bundle);
        let raster = glyphs
            .render_inline(&styled.text, &styled.spans, [255; 3], 2048, 4_000_000)
            .unwrap();
        let bytes = raster.texture_bytes();
        assert!(bytes > raster.rgba.len());
        assert!(
            glyphs
                .render_inline(&styled.text, &styled.spans, [255; 3], 2048, bytes - 1)
                .is_err()
        );
        let ink = GameInk::new(raster.obfuscation.unwrap());
        let ctx = Context::default();
        let mut identity = None;
        for n in 0..15 {
            let enabled = n < 10;
            let clipped = n >= 13;
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                set_animation(ui.ctx(), enabled);
                let mut target = Rect::from_min_size(
                    pos2(1., 1.),
                    vec2(raster.width as f32, raster.height as f32),
                );
                if clipped {
                    target = target.translate(vec2(1e6, 0.));
                }
                ink.paint(ui.painter(), target, 1.);
            });
            let lock = ink.layer.lock().unwrap();
            let texture = lock.texture.as_ref().unwrap();
            assert_eq!(
                ink.texture_bytes(),
                texture.resolution().iter().product::<usize>() * 4
            );
            let id = *identity.get_or_insert(texture.id());
            assert_eq!(id, texture.id());
            let uploads = out
                .textures_delta
                .set
                .get(&id)
                .map_or(0, |changes| changes.len());
            if n > 10 {
                assert_eq!(uploads, 0);
            } else {
                assert!(uploads > 0);
            }
            drop(lock);
            out.drop_without_applying_deltas();
        }
    }

    #[test]
    fn obfuscation_wakes_only_visible_enabled_focused_paint() {
        let ctx = Context::default();
        for (enabled, visible, focused) in [
            (true, true, true),
            (false, true, true),
            (true, false, true),
            (true, true, false),
        ] {
            let input = egui::RawInput {
                focused,
                ..Default::default()
            };
            let mut last = None;
            // После изменения focus дать egui завершить системный repaint.
            for _ in 0..4 {
                let output = ctx.run_headless_ui(input.clone(), |ui| {
                    set_animation(ui.ctx(), enabled);
                    let rect = if visible {
                        ui.clip_rect()
                    } else {
                        ui.clip_rect().translate(vec2(1e6, 1e6))
                    };
                    last = frame(ui.painter(), rect);
                });
                if !enabled && visible {
                    assert_eq!(last, Some(0));
                }
                if !visible {
                    assert_eq!(last, None);
                }
                if enabled && visible && focused {
                    assert!(last.is_some_and(|phase| phase > 0));
                    assert!(
                        output
                            .viewport_output
                            .get(&egui::ViewportId::ROOT)
                            .unwrap()
                            .repaint_delay
                            <= Duration::from_secs_f64(1.0 / 60.0)
                    );
                }
            }
        }
        let output = ctx.run_headless_ui(egui::RawInput::default(), |ui| {
            set_animation(ui.ctx(), false);
            assert_eq!(frame(ui.painter(), ui.clip_rect()), Some(0));
        });
        // Смена input.focused сама может будить окно; на следующем
        // неподвижном кадре точная служебная причина — уже не наша.
        output.drop_without_applying_deltas();
        for _ in 0..3 {
            ctx.run_headless_ui(egui::RawInput::default(), |ui| {
                assert_eq!(frame(ui.painter(), ui.clip_rect()), Some(0));
            })
            .drop_without_applying_deltas();
        }
        let settled = ctx.run_headless_ui(egui::RawInput::default(), |ui| {
            assert_eq!(frame(ui.painter(), ui.clip_rect()), Some(0));
        });
        assert_eq!(
            settled
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .unwrap()
                .repaint_delay,
            Duration::MAX
        );
    }
}
