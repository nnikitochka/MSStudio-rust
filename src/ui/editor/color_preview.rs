//! Встроенная визуальная проекция литералов. Исходный буфер принадлежит
//! редактору; ограниченный кэш видимых строк заполняется вне рендера.
use super::{BOLD_BRACE_FONT, typography::Typography};
use crate::{
    presentation::EditorDocument,
    theme::ISLAND_DARK,
    workspace::{PreviewText, TextSource},
};
use eframe::egui::{
    self, Color32, Context, FontFamily, FontId, Id, Painter, Rect, TextureHandle, pos2, vec2,
};
use msstudio::{
    editor_engine::Selection, minecraft_fonts::render::PreviewFallback, text_colors::Span,
};
use msstudio_app::workspace::color_preview_value::SourceBoundary;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::{Arc, Mutex},
};

mod runtime;
pub(in crate::ui) use runtime::Runtime;
const CONFIG: &str = "color-preview-config";
const CACHE: &str = "color-preview-rows";
const REQUEST: &str = "color-preview-request";
const CUSTOM_FONT: &str = "msstudio-color-preview-custom";
const MAX_ROWS: usize = 128;
const MAX_ROW_BYTES: usize = 8192;
const MAX_BITMAP_BYTES: usize = 4_000_000;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PreviewMode {
    #[default]
    Ide,
    Minecraft,
    Custom,
}
#[derive(Clone, Copy, Default)]
struct FrameConfig {
    generation: u64,
    enabled: bool,
    mode: PreviewMode,
    include_plain: bool,
}
#[derive(Clone)]
struct Batch {
    generation: u64,
    owner: Id,
    document: PreviewText,
    rows: BTreeSet<usize>,
}
struct Styled {
    text: String,
    spans: Vec<Span>,
}
pub(super) struct BitmapView {
    texture: TextureHandle,
    width: u32,
    height: u32,
    fallbacks: Vec<PreviewFallback>,
    caret_x: Vec<f32>,
}
#[derive(Clone)]
pub(super) struct BitmapLayout {
    view: Arc<BitmapView>,
    scale: f32,
    padding: f32,
}
pub(super) struct Value {
    // Относительно начала исходной строки; кавычки остаются в исходном оформлении.
    pub range: Range<usize>,
    pub interior: Range<usize>,
    styled: Styled,
    pub boundaries: Arc<[SourceBoundary]>,
    bitmap: Option<Arc<BitmapView>>,
}
pub(super) struct Row {
    raw: String,
    values: Vec<Value>,
}
struct Cache {
    generation: u64,
    owner: Id,
    source: TextSource,
    rows: BTreeMap<usize, Arc<Row>>,
    confirmed: BTreeSet<usize>,
    seen_frame: u64,
    selection: Selection,
}
type SharedCache = Arc<Mutex<Cache>>;
fn set_config(ctx: &Context, config: FrameConfig) {
    ctx.data_mut(|d| d.insert_temp(Id::unique(CONFIG), config));
}
fn clear(ctx: &Context) {
    ctx.data_mut(|d| {
        d.remove::<Batch>(Id::unique(REQUEST));
        d.remove::<SharedCache>(Id::unique(CACHE));
    });
}
fn owner(doc: &EditorDocument) -> Id {
    super::surface::widget_id(doc.epoch, doc.id, doc.generation)
}
fn config(ctx: &Context) -> FrameConfig {
    ctx.data(|d| d.get_temp::<FrameConfig>(Id::unique(CONFIG)))
        .unwrap_or_default()
}
fn supported(active: &EditorDocument) -> bool {
    active.editable
        && active.nbt_edit.is_none()
        && active.document.syntax_format().is_some()
        && !active.document.is_markdown()
}

pub(super) fn enabled_for(ctx: &Context, active: &EditorDocument) -> bool {
    config(ctx).enabled && supported(active)
}

// Один активный документ. Смена владельца и ревизии проверяется до
// раскладки, даже если в новом файле вообще нет разметки.
pub(super) fn begin(ctx: &Context, active: &EditorDocument, press_selection: Option<Selection>) {
    let c = config(ctx);
    if !c.enabled || !supported(active) {
        clear(ctx);
        return;
    }
    let Some(selection) =
        press_selection.or_else(|| active.editor_buffer.as_ref().map(|model| model.primary))
    else {
        clear(ctx);
        return;
    };
    let owner = owner(active);
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| {
        let id = Id::unique(CACHE);
        let shared = d.get_temp_mut_or_insert_with::<SharedCache>(id, || {
            Arc::new(Mutex::new(Cache {
                generation: c.generation,
                owner,
                source: active.document.text.clone(),
                rows: BTreeMap::new(),
                confirmed: BTreeSet::new(),
                seen_frame: 0,
                selection,
            }))
        });
        let mut cache = shared.lock().unwrap();
        if cache.generation != c.generation || cache.owner != owner {
            cache.generation = c.generation;
            cache.owner = owner;
            cache.source = active.document.text.clone();
            cache.rows.clear();
            cache.confirmed.clear();
        }
        if !cache.source.same_identity(&active.document.text) {
            cache.source = active.document.text.clone();
            cache.confirmed.clear();
            // Неизменившаяся геометрия может оставаться до нового анализа.
            cache.rows.retain(|&row, entry| {
                row < active.document.line_count() && active.document.line(row) == entry.raw
            });
        }
        cache.seen_frame = frame;
        cache.selection = selection;
    });
}
fn release_unseen(ctx: &Context) {
    let seen = ctx
        .data(|d| d.get_temp::<SharedCache>(Id::unique(CACHE)))
        .is_some_and(|c| c.lock().unwrap().seen_frame == ctx.cumulative_frame_nr());
    if !seen {
        clear(ctx);
    }
}

// Запросы только для реального viewport, не для измерения ширины.
pub(super) fn request(ctx: &Context, active: &EditorDocument, physical: usize) {
    if active.document.analysis().is_none() {
        return;
    }
    let c = config(ctx);
    if !c.enabled || !supported(active) {
        return;
    }
    let raw = active.document.line(physical);
    if raw.is_empty()
        || raw.len() > MAX_ROW_BYTES
        || !c.include_plain && !raw.contains(['&', '§', '<', '#', '\\'])
    {
        return;
    }
    let owner = owner(active);
    ctx.data_mut(|d| {
        let Some(cache) = d.get_temp::<SharedCache>(Id::unique(CACHE)) else {
            return;
        };
        if cache.lock().unwrap().confirmed.contains(&physical) {
            return;
        }
        let batch = d.get_temp_mut_or_insert_with::<Batch>(Id::unique(REQUEST), || Batch {
            generation: c.generation,
            owner,
            document: active.document.clone(),
            rows: BTreeSet::new(),
        });
        if batch.rows.len() < MAX_ROWS {
            batch.rows.insert(physical);
        }
    });
}

fn take_request(ctx: &Context) -> Option<Batch> {
    ctx.data_mut(|d| {
        let id = Id::unique(REQUEST);
        let b = d.get_temp::<Batch>(id);
        d.remove::<Batch>(id);
        b
    })
}
fn publish(ctx: &Context, batch: &Batch, rows: Vec<(usize, Row)>) {
    ctx.data_mut(|d| {
        let Some(shared) = d.get_temp::<SharedCache>(Id::unique(CACHE)) else {
            return;
        };
        let mut cache = shared.lock().unwrap();
        if cache.generation != batch.generation
            || cache.owner != batch.owner
            || !cache.source.same_identity(&batch.document.text)
        {
            return;
        }
        let center = batch.rows.first().copied().unwrap_or(0);
        // Публикуем весь пакет атомарно. Старые offscreen-строки удаляем
        // первыми; GPU-пиксели ограничены отдельно от числа строк.
        let mut bytes: usize = cache.rows.values().map(|r| r.bitmap_bytes()).sum();
        for (row, value) in rows {
            bytes += value.bitmap_bytes();
            cache.confirmed.insert(row);
            if let Some(old) = cache.rows.insert(row, Arc::new(value)) {
                bytes -= old.bitmap_bytes();
            }
        }
        while cache.rows.len() > MAX_ROWS || bytes > MAX_BITMAP_BYTES {
            let far = *cache
                .rows
                .keys()
                .max_by_key(|row| (!batch.rows.contains(row), row.abs_diff(center)))
                .unwrap();
            bytes -= cache.rows.remove(&far).unwrap().bitmap_bytes();
            cache.confirmed.remove(&far);
        }
    });
    ctx.request_repaint();
}

pub(super) fn row(
    ctx: &Context,
    active: &EditorDocument,
    physical: usize,
) -> Option<(Arc<Row>, Selection)> {
    let c = config(ctx);
    if !c.enabled || !supported(active) {
        return None;
    }
    ctx.data(|d| {
        let cache = d.get_temp::<SharedCache>(Id::unique(CACHE))?;
        let cache = cache.lock().unwrap();
        if cache.generation != c.generation || cache.owner != owner(active) {
            return None;
        }
        let row = cache.rows.get(&physical)?;
        (active.document.line(physical) == row.raw && !row.values.is_empty())
            .then(|| (row.clone(), cache.selection))
    })
}

impl Row {
    fn bitmap_bytes(&self) -> usize {
        self.values
            .iter()
            .filter_map(|v| v.bitmap.as_ref())
            .map(|b| b.width as usize * b.height as usize * 4)
            .sum()
    }

    pub(super) fn values(&self) -> &[Value] {
        &self.values
    }
}
impl Value {
    pub(super) fn append(
        &self,
        painter: &Painter,
        job: &mut egui::text::LayoutJob,
        typography: Typography,
    ) -> Option<BitmapLayout> {
        let font = FontId::monospace(typography.font_size());
        let padding = 4. * typography.factor();
        let cell = painter
            .ctx()
            .fonts_mut(|f| f.glyph_width(&font, ' '))
            .max(1.);
        if let Some(bitmap) = &self.bitmap {
            // Штатная текстовая раскладка резервирует место для inlay.
            // Прозрачные пробелы не попадают в исходник или буфер обмена.
            let width = bitmap.width as f32 * bitmap.scale(typography) + 2. * padding;
            let cells = (width / cell).ceil().max(1.) as usize;
            job.append(
                &" ".repeat(cells),
                0.,
                egui::TextFormat {
                    font_id: font,
                    line_height: Some(typography.line_height()),
                    color: Color32::TRANSPARENT,
                    ..Default::default()
                },
            );
            return Some(BitmapLayout {
                view: bitmap.clone(),
                scale: bitmap.scale(typography),
                padding,
            });
        }
        let mut styled = crate::ui::logs::text::job(
            &self.styled.text,
            &self.styled.spans,
            &[],
            None,
            &ISLAND_DARK,
        );
        let c = config(painter.ctx());
        let family = FontFamily::Name(CUSTOM_FONT.into());
        if c.mode == PreviewMode::Custom
            && painter
                .ctx()
                .fonts(|fonts| fonts.definitions().families.contains_key(&family))
        {
            for section in &mut styled.sections {
                section.format.font_id.family = family.clone();
            }
        }
        for section in &mut styled.sections {
            section.format.font_id.size = crate::theme::metrics::BODY_SIZE;
        }
        let styled = typography.scale_job(styled);
        let space = egui::TextFormat {
            font_id: FontId::monospace(font.size * padding / cell),
            color: Color32::TRANSPARENT,
            ..Default::default()
        };
        job.append(" ", 0., space.clone());
        for section in &styled.sections {
            job.append(
                &styled.text[section.byte_range.start.0..section.byte_range.end.0],
                0.,
                section.format.clone(),
            );
        }
        job.append(" ", 0., space);
        None
    }
}
impl BitmapView {
    fn scale(&self, typography: Typography) -> f32 {
        // Высота всех inline-растров одной версии теперь определяется
        // общей рамкой провайдеров, а не символами конкретного сообщения.
        ((typography.line_height() - 4. * typography.factor()) / self.height.max(1) as f32)
            .min(typography.factor())
    }
}
impl BitmapLayout {
    fn rect(&self, target: Rect) -> Rect {
        let size = vec2(self.view.width as f32, self.view.height as f32) * self.scale;
        Rect::from_min_size(
            target.left_center() + vec2(self.padding, -size.y * 0.5),
            size,
        )
    }
    pub(super) fn caret_x(&self, target: Rect, index: usize) -> Option<f32> {
        Some(self.rect(target).left() + self.view.caret_x.get(index)? * self.scale)
    }
    pub(super) fn hit(&self, target: Rect, x: f32) -> usize {
        let local = (x - self.rect(target).left()) / self.scale;
        self.view
            .caret_x
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| (*a - local).abs().total_cmp(&(*b - local).abs()))
            .map_or(0, |(index, _)| index)
    }
    pub(super) fn paint(&self, painter: &Painter, target: Rect) {
        let scale = self.scale;
        let rect = self.rect(target);
        let painter = painter.with_clip_rect(target.intersect(painter.clip_rect()));
        painter.image(
            self.view.texture.id(),
            rect,
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            Color32::WHITE,
        );
        for glyph in &self.view.fallbacks {
            let p = pos2(
                rect.left() + glyph.x * scale,
                rect.top() + glyph.baseline * scale,
            );
            let clip = Rect::from_min_max(
                pos2(p.x, p.y - 18. * scale),
                pos2(p.x + (glyph.advance * scale).max(1.), p.y + 4. * scale),
            )
            .intersect(rect);
            let tint = Color32::from_rgb(glyph.rgb[0], glyph.rgb[1], glyph.rgb[2]);
            let font = if glyph.bold {
                FontId::new(14. * scale, FontFamily::Name(BOLD_BRACE_FONT.into()))
            } else {
                FontId::monospace(14. * scale)
            };
            let mut job = egui::text::LayoutJob::default();
            job.append(
                &glyph.character.to_string(),
                0.,
                egui::TextFormat {
                    font_id: font,
                    color: tint,
                    italics: glyph.italic,
                    ..Default::default()
                },
            );
            let painter = painter.with_clip_rect(clip);
            let galley = painter.layout_job(job);
            painter.galley(p - vec2(0., galley.size().y), galley, tint);
        }
    }
}
