//! Замена только отрисованных глифов выбранного шрифта IDE. Координаты,
//! исходный LayoutJob, выделение и hit-test всегда принадлежат обычной галлее.
use std::{ops::Range, sync::Arc};

use eframe::egui::{
    Color32, FontId, Galley, Painter, Pos2, Rect, TextFormat, cache::FramePublisher,
    emath::GuiRounding, epaint::Vertex, text::LayoutJob,
};
use msstudio::minecraft_fonts::render::obfuscation_index;

#[derive(Default)]
pub(in crate::ui) struct Mask {
    ranges: Vec<Range<usize>>,
}

impl Mask {
    pub(in crate::ui) fn mark(&mut self, range: Range<usize>) {
        if !range.is_empty() {
            self.ranges.push(range);
        }
    }

    pub(in crate::ui) fn display(
        &self,
        painter: &Painter,
        origin: Pos2,
        source: &Arc<Galley>,
        seed: usize,
    ) -> Arc<Galley> {
        self.display_with(painter, origin, source, seed, |rect| {
            super::frame(painter, rect)
        })
    }

    fn display_with(
        &self,
        painter: &Painter,
        origin: Pos2,
        source: &Arc<Galley>,
        seed: usize,
        mut next_frame: impl FnMut(Rect) -> Option<u64>,
    ) -> Arc<Galley> {
        let mut result = source.clone();
        let mut ranges = self.ranges.iter();
        let Some(mut range) = ranges.next() else {
            return result;
        };
        let mut section = 0;
        let mut offsets = source.text().char_indices();
        let mut frame = None;
        let mut palettes = Vec::<(FontId, bool, Arc<Palette>)>::new();
        for (row_index, row) in source.rows.iter().enumerate() {
            let at = origin + row.pos.to_vec2();
            let visible = painter
                .clip_rect()
                .intersects(row.rect().translate(origin.to_vec2()));
            for (index, glyph) in row.glyphs.iter().enumerate() {
                let Some((start, _)) = offsets.next() else {
                    return result;
                };
                while start >= range.end {
                    let Some(next) = ranges.next() else {
                        return result;
                    };
                    range = next;
                }
                let rect = glyph.logical_rect().translate(at.to_vec2());
                if !visible
                    || start < range.start
                    || glyph.chr == ' '
                    || glyph.uv_rect.is_nothing()
                    || !rect.intersects(painter.clip_rect())
                    || (source.elided
                        && row_index + 1 == source.rows.len()
                        && index + 1 == row.glyphs.len())
                {
                    continue;
                }
                while section + 1 < source.job.sections.len()
                    && source.job.sections[section].byte_range.end.0 <= start
                {
                    section += 1;
                }
                let format = &source.job.sections[section].format;
                let position = palettes
                    .iter()
                    .position(|(id, italic, _)| id == &format.font_id && *italic == format.italics)
                    .unwrap_or_else(|| {
                        palettes.push((
                            format.font_id.clone(),
                            format.italics,
                            palette(painter, format),
                        ));
                        palettes.len() - 1
                    });
                let candidates = palettes[position].2.matching(glyph.advance_width);
                let replacement = match candidates {
                    [] => continue,
                    [only] => only,
                    many => {
                        let Some(tick) = *frame.get_or_insert_with(|| next_frame(rect)) else {
                            return result;
                        };
                        &many[obfuscation_index(tick, seed.wrapping_add(start) as u64, many.len())]
                    }
                };
                let delta =
                    (glyph.pos - replacement.baseline).round_to_pixels(source.pixels_per_point);
                let display = Arc::make_mut(&mut result);
                let placed = &mut display.rows[row_index];
                let out = Arc::make_mut(&mut placed.row);
                // epaint выставляет first_vertex на начало тесселированного
                // глифа. Меняем только его четыре вершины; фон, подчёркивание,
                // цвет и даже геометрия кернинга остаются от исходного текста.
                let first = glyph.first_vertex as usize;
                if let Some(vertices) = out.visuals.mesh.vertices.get_mut(first..first + 4) {
                    for (dst, src) in vertices.iter_mut().zip(&replacement.quad) {
                        dst.pos = src.pos + delta;
                        dst.uv = src.uv;
                        out.visuals.mesh_bounds.extend_with(dst.pos);
                        display
                            .mesh_bounds
                            .extend_with(dst.pos + placed.pos.to_vec2());
                    }
                    out.glyphs[index].is_color = false;
                }
            }
            if row.ends_with_newline {
                offsets.next();
            }
        }
        result
    }
}

struct Sample {
    width: f32,
    baseline: Pos2,
    quad: [Vertex; 4],
}

struct Palette {
    // Ключ кэша — идентичность растеризованной галлеи. Удерживаем её, чтобы
    // при смене набора шрифтов новый адрес не совпал со старым живым ключом.
    _atlas: Arc<Galley>,
    samples: Vec<Sample>,
}

impl Palette {
    fn matching(&self, width: f32) -> &[Sample] {
        let start = self.samples.partition_point(|entry| entry.width < width);
        let end = self.samples.partition_point(|entry| entry.width <= width);
        &self.samples[start..end]
    }
}

type PaletteCache = FramePublisher<usize, Arc<Palette>>;

fn palette(painter: &Painter, format: &TextFormat) -> Arc<Palette> {
    // Не вытягиваем весь TTF в атлас: устойчивый ASCII-набор в штатном кэше
    // раскладки egui. Он же инвалидирует глифы при смене шрифта, масштаба/DPI.
    const CANDIDATES: &str = r###"!"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\]^_`abcdefghijklmnopqrstuvwxyz{|}~"###;
    let mut job = LayoutJob::default();
    job.append(
        CANDIDATES,
        0.,
        TextFormat {
            font_id: format.font_id.clone(),
            italics: format.italics,
            color: Color32::WHITE,
            ..Default::default()
        },
    );
    let atlas = painter.layout_job(job);
    let id = Arc::as_ptr(&atlas) as usize;
    if let Some(cached) = painter.ctx().memory_mut(|mem| {
        let cache = mem.caches.cache::<PaletteCache>();
        let value = cache.get(&id)?.clone();
        cache.set(id, value.clone());
        Some(value)
    }) {
        return cached;
    }
    let mut samples = painter.ctx().fonts_mut(|fonts| {
        let mut samples = Vec::new();
        for row in &atlas.rows {
            for glyph in &row.glyphs {
                if glyph.uv_rect.is_nothing() || !fonts.has_glyph(&format.font_id, glyph.chr) {
                    continue;
                }
                let first = glyph.first_vertex as usize;
                let Some(quad) = row
                    .visuals
                    .mesh
                    .vertices
                    .get(first..first + 4)
                    .and_then(|vertices| vertices.try_into().ok())
                else {
                    continue;
                };
                samples.push(Sample {
                    width: glyph.advance_width,
                    baseline: glyph.pos,
                    quad,
                });
            }
        }
        samples
    });
    samples.sort_unstable_by(|a, b| a.width.total_cmp(&b.width));
    let palette = Arc::new(Palette {
        _atlas: atlas,
        samples,
    });
    painter
        .ctx()
        .memory_mut(|mem| mem.caches.cache::<PaletteCache>().set(id, palette.clone()));
    palette
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::{Context, RawInput, Stroke, pos2};

    #[test]
    fn native_obfuscation_changes_only_ink_never_source_geometry_or_styles() {
        Context::default()
            .run_headless_ui(RawInput::default(), |ui| {
                let paint = ui.painter();
                let origin = pos2(20., 20.);
                let mut job = LayoutJob::default();
                let plain = TextFormat {
                    font_id: FontId::monospace(14.),
                    ..Default::default()
                };
                job.append("до ", 0., plain.clone());
                job.append(
                    "Шифр 123\nABC",
                    0.,
                    TextFormat {
                        color: Color32::GREEN,
                        italics: true,
                        underline: Stroke::new(1., Color32::RED),
                        ..plain.clone()
                    },
                );
                let mut mask = Mask::default();
                mask.mark("до ".len()..job.text.len());
                job.append(" tail", 0., plain);
                let original = paint.layout_job(job);
                let frame = |tick| mask.display_with(paint, origin, &original, 0, |_| Some(tick));
                let one = frame(17);
                assert!(!Arc::ptr_eq(&one, &original));
                assert!(Arc::ptr_eq(&one.job, &original.job));
                assert_eq!(one.text(), "до Шифр 123\nABC tail");
                assert_eq!(original.rect, one.rect);
                let two = frame(18);
                assert_ne!(
                    one.rows[0].visuals.mesh.vertices,
                    two.rows[0].visuals.mesh.vertices
                );
                assert_eq!(
                    one.rows[0].visuals.mesh.vertices,
                    frame(17).rows[0].visuals.mesh.vertices
                );
                for (original, animated) in original.rows.iter().zip(&two.rows) {
                    assert_eq!(original.pos, animated.pos);
                    assert_eq!(original.glyphs, animated.glyphs);
                    let base = &original.visuals.mesh;
                    let result = &animated.visuals.mesh;
                    assert_eq!(base.indices, result.indices);
                    assert!(
                        base.vertices
                            .iter()
                            .zip(&result.vertices)
                            .all(|(a, b)| a.color == b.color)
                    );
                    for (idx, first) in base.vertices.iter().enumerate() {
                        if !original.visuals.glyph_vertex_range.contains(&idx) {
                            assert_eq!(*first, result.vertices[idx]);
                        }
                    }
                }
                // Обычный префикс, даже при UTF-8 по два байта, остаётся прежним.
                let prefix_end = original.rows[0].glyphs[3].first_vertex as usize;
                assert_eq!(
                    original.rows[0].visuals.mesh.vertices[..prefix_end],
                    two.rows[0].visuals.mesh.vertices[..prefix_end]
                );
                let hidden =
                    paint.with_clip_rect(Rect::from_min_max(pos2(500., 500.), pos2(600., 600.)));
                let result =
                    mask.display_with(&hidden, origin, &original, 0, |_| panic!("invisible"));
                assert!(Arc::ptr_eq(&original, &result));
            })
            .drop_without_applying_deltas();
    }

    #[test]
    fn native_obfuscation_does_not_schedule_for_spaces_or_section_without_ink() {
        Context::default()
            .run_headless_ui(RawInput::default(), |ui| {
                let mut job = LayoutJob::default();
                let mut mask = Mask::default();
                job.append(" visible ", 0., TextFormat::default());
                job.append("   \n ", 0., TextFormat::default());
                mask.mark(" visible ".len()..job.text.len());
                let galley = ui.painter().layout_job(job);
                let out = mask.display_with(ui.painter(), pos2(20., 20.), &galley, 0, |_| {
                    panic!("no visible effect")
                });
                assert!(Arc::ptr_eq(&galley, &out));
            })
            .drop_without_applying_deltas();
    }
}
