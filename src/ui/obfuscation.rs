//! Анимация меняет только чернила маски, после раскладки исходного текста.
//! Один стабильный растр несёт весь остальной текст и оформление.
use eframe::egui::{
    self, Color32, Context, Id, Mesh, Painter, Rect, Shape, TextureHandle, TextureOptions, pos2,
    vec2,
};
use msstudio::minecraft_fonts::render::{
    GlyphSamples, InkImage, InkMetrics, ObfuscatedCell, ObfuscatedInk, obfuscation_index,
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

pub(super) mod native;
mod sampler;

pub(super) fn set_animation(ctx: &Context, enabled: bool) {
    let id = Id::unique("minecraft-obfuscated-animation");
    ctx.data_mut(|d| {
        if enabled != d.get_temp::<bool>(id).unwrap_or(true) {
            d.insert_temp(id, enabled);
        }
    });
}

fn animation_enabled(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(Id::unique("minecraft-obfuscated-animation")))
        .unwrap_or(true)
        && ctx.input(|i| i.focused && i.viewport().minimized != Some(true))
}

pub(super) fn frame(painter: &Painter, rect: Rect) -> Option<u64> {
    if !painter.is_visible() || !rect.intersect(painter.clip_rect()).is_positive() {
        return None;
    }
    let ctx = painter.ctx();
    Some(if animation_enabled(ctx) {
        next_frame(ctx)
    } else {
        0
    })
}

fn next_frame(ctx: &Context) -> u64 {
    // Клиент выбирает при отрисовке, не по игровому tick. IDE сама
    // запрашивает не более 60 кадров/с только пока видна меняющаяся маска.
    ctx.request_repaint_after(Duration::from_secs_f64(1.0 / 60.));
    ctx.cumulative_frame_nr().wrapping_add(1)
}

#[derive(Clone, Copy, PartialEq)]
struct Key {
    rect: Rect,
    clip: Rect,
    scale: f32,
}

#[derive(Default)]
struct Layer {
    key: Option<Key>,
    texture: Option<TextureHandle>,
    metrics: Vec<InkMetrics>,
    first: Option<InkImage>,
    mesh: Option<Arc<Mesh>>,
}

pub(super) struct GameInk {
    ink: ObfuscatedInk,
    seed: u64,
    layer: Mutex<Layer>,
}

impl GameInk {
    pub(super) fn new(mut ink: ObfuscatedInk) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let layer = Layer {
            first: ink.first_frame.take(),
            ..Layer::default()
        };
        Self {
            ink,
            seed: NEXT
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_mul(0xd1342543de82ef95),
            layer: Mutex::new(layer),
        }
    }

    pub(super) fn texture_bytes(&self) -> usize {
        self.ink.texture_bytes()
    }

    pub(super) fn retained_bytes(&self) -> usize {
        let state = self.layer.lock().unwrap();
        state.first.as_ref().map_or(0, InkImage::bytes)
            + self.ink.cells.capacity() * size_of::<ObfuscatedCell>()
            + state.metrics.capacity() * size_of::<InkMetrics>()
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
        let mut rows = self
            .ink
            .cells
            .iter()
            .enumerate()
            .filter(|(_, c)| visible(c))
            .peekable();
        if rows.peek().is_none() {
            return;
        }
        let animated = rows.clone().any(|(_, c)| {
            self.ink.catalog.bucket_len(c.bucket) > 1
                && self.ink.catalog.bucket_extent(c.bucket) != [0, 0]
        });
        let key = Key { rect, clip, scale };
        let mut layer = self.layer.lock().unwrap();
        layer.initialize_visible(painter.ctx(), &self.ink);
        let mut redraw = layer.key != Some(key);
        if animated && animation_enabled(painter.ctx()) {
            let hash = rows.clone().fold(self.seed, |key, (_, c)| {
                key.rotate_left(11).wrapping_mul(0x9e3779b185ebca87) ^ u64::from(c.source)
            });
            let owner = Id::unique(hash);
            if !sampler::muted(painter.ctx(), owner, &self.ink.catalog) {
                let phase = next_frame(painter.ctx());
                let keys = rows
                    .clone()
                    .map(|(_, c)| {
                        (
                            c.bucket,
                            obfuscation_index(
                                phase,
                                self.seed.wrapping_add(u64::from(c.source)),
                                self.ink.catalog.bucket_len(c.bucket),
                            ),
                        )
                    })
                    .collect::<Vec<_>>();
                if let Some(batch) =
                    sampler::ready(painter.ctx(), &self.ink.catalog, owner, &keys, phase)
                {
                    debug_assert!(batch.phase != 0);
                    let updates = rows
                        .clone()
                        .skip(batch.offset)
                        .zip(batch.keys.iter())
                        .map(|((slot, c), &(bucket, index))| {
                            debug_assert_eq!(c.bucket, bucket);
                            (slot, bucket, index)
                        })
                        .collect::<Vec<_>>();
                    redraw |= layer.update(&self.ink, &updates, &batch.glyphs);
                }
            }
        }
        // Даже пока случайные глифы читаются, уже готовый GPU-кадр
        // следует за строкой и учитывает новую видимую область.
        if redraw {
            layer.remesh(&self.ink, key, rows);
        }
        if let Some(mesh) = &layer.mesh {
            painter
                .with_clip_rect(clip)
                .add(Shape::mesh(Arc::clone(mesh)));
        }
    }
}

impl Layer {
    fn initialize_visible(&mut self, ctx: &Context, ink: &ObfuscatedInk) {
        let Some(first) = self.first.take() else {
            return;
        };
        let mut image = egui::ColorImage::filled(ink.atlas.size, Color32::TRANSPARENT);
        let pixels = image.pixels_mut();
        pixels[0] = Color32::WHITE;
        let stride = ink.atlas.size[0];
        self.metrics = vec![InkMetrics::default(); ink.cells.len()];
        first.visit(ink, |slot, extent, sprite| {
            let [x, y] = ink.atlas.slot(slot);
            let (metrics, sprite) = ink.atlas.measured(extent, sprite);
            self.metrics[slot] = metrics;
            ink.atlas.draw_rows(metrics, sprite, |dy, row| {
                let start = (y + dy) * stride + x;
                for (dst, src) in pixels[start..start + row.len() / 4]
                    .iter_mut()
                    .zip(row.chunks_exact(4))
                {
                    *dst = Color32::from_rgba_unmultiplied(src[0], src[1], src[2], src[3]);
                }
            });
        });
        self.texture = Some(ctx.load_texture("minecraft-mask-ink", image, TextureOptions::NEAREST));
    }
    /// Слоты постоянно принадлежат ячейкам. При запоздалой или ограниченной
    /// выборке остальные символы не исчезают и не выдают исходный текст.
    fn update(
        &mut self,
        ink: &ObfuscatedInk,
        mut updates: &[(usize, i32, usize)],
        samples: &GlyphSamples,
    ) -> bool {
        let [tile_w, tile_h] = ink.atlas.cell_size();
        if tile_w == 0 || tile_h == 0 || updates.is_empty() {
            return false;
        }
        // Обновление атомарно: при несогласованных метриках не отправляем
        // частичную текстуру, а оставляем предыдущий корректный кадр.
        if updates.iter().any(|&(slot, bucket, index)| {
            slot >= self.metrics.len()
                || samples
                    .sprite(bucket, index)
                    .is_some_and(|s| !ink.atlas.fits(ink.catalog.bucket_extent(bucket), s))
        }) {
            return false;
        }
        let texture = self.texture.as_mut().expect("атлас уже загружен");
        let mut changed = false;
        while let Some(&(first, _, _)) = updates.first() {
            let [x, y] = ink.atlas.slot(first);
            let n = 1 + updates
                .iter()
                .skip(1)
                .enumerate()
                .take_while(|(i, (slot, _, _))| {
                    *slot == first + *i + 1 && ink.atlas.slot(*slot)[1] == y
                })
                .count();
            let width = n * tile_w;
            let mut rgba = vec![0; width * tile_h * 4];
            for (i, &(slot, bucket, index)) in updates[..n].iter().enumerate() {
                let metrics = ink.atlas.write(
                    &mut rgba,
                    width,
                    [i * tile_w, 0],
                    ink.catalog.bucket_extent(bucket),
                    samples.sprite(bucket, index),
                );
                changed |= self.metrics[slot] != metrics;
                self.metrics[slot] = metrics;
            }
            texture.set_partial(
                [x, y],
                egui::ColorImage::from_rgba_unmultiplied([width, tile_h], &rgba),
                TextureOptions::NEAREST,
            );
            updates = &updates[n..];
        }
        changed
    }

    fn remesh<'a>(
        &mut self,
        ink: &ObfuscatedInk,
        key: Key,
        cells: impl Iterator<Item = (usize, &'a ObfuscatedCell)>,
    ) {
        let layout = ink.atlas;
        let texture = self.texture.as_ref().expect("атлас уже загружен");
        let [tw, th] = texture.resolution();
        let mut mesh = Mesh::with_texture(texture.id());
        let uv = |x: usize, y: usize| pos2(x as f32 / tw as f32, y as f32 / th as f32);
        let at_white = pos2(0.5 / tw as f32, 0.5 / th as f32);
        let white = Rect::from_min_max(at_white, at_white);
        let pos = |x: i32, y: i32| key.rect.min + vec2(x as f32, y as f32) * key.scale;
        for (index, c) in cells {
            let [u, v] = layout.slot(index);
            let m = self.metrics[index];
            let (w, h, ascent, bold_offset) = (
                usize::from(m.width),
                usize::from(m.height),
                i32::from(m.ascent),
                i32::from(m.bold_offset),
            );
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
        let ctx = Context::default();
        let ink = GameInk::new(raster.obfuscation.unwrap());
        assert!(ink.layer.lock().unwrap().texture.is_none());
        ctx.run_headless_ui(egui::RawInput::default(), |ui| {
            ink.paint(
                ui.painter(),
                Rect::from_min_size(pos2(1e6, 0.), vec2(200., 20.)),
                1.,
            );
        })
        .drop_without_applying_deltas();
        assert!(
            ink.layer.lock().unwrap().texture.is_none(),
            "prefetched row не создаёт текстуру"
        );
        let mut identity = None;
        let mut active_uploads = 0;
        for n in 0..40 {
            let enabled = n < 30;
            let clipped = n >= 36;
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
            if !enabled || clipped {
                assert_eq!(uploads, 0, "не загружаем маску для OFF/невидимого значения");
            } else if n > 0 && uploads != 0 {
                active_uploads += 1;
            }
            drop(lock);
            out.drop_without_applying_deltas();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(active_uploads >= 3, "фоновые выборки должны попадать в GPU");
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
