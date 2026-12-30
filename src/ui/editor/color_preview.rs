//! Встроенная визуальная проекция литералов. Исходный буфер принадлежит
//! редактору; ограниченный кэш видимых строк заполняется вне рендера.
use super::{BOLD_BRACE_FONT, typography::Typography};
use crate::{
    presentation::EditorDocument,
    theme::ISLAND_DARK,
    workspace::{PreviewText, SyntaxFormat, TextSource},
};
use eframe::egui::{
    self, Color32, Context, FontFamily, FontId, Id, Painter, Rect, TextureHandle, pos2, vec2,
};
use msstudio::{minecraft_fonts::render::PreviewFallback, text_colors::Span};
use msstudio_app::workspace::color_preview_value::{ListMember, SourceBoundary, literal_list_at};
use std::{
    collections::BTreeSet,
    ops::Range,
    sync::{Arc, Mutex},
};

mod cache;
pub(super) mod list_backdrop;
mod runtime;
use cache::Cache;
pub(in crate::ui) use runtime::Runtime;
const CONFIG: &str = "color-preview-config";
const CACHE: &str = "color-preview-rows";
const REQUEST: &str = "color-preview-request";
const CUSTOM_FONT: &str = "msstudio-color-preview-custom";
pub(super) const MAX_ROWS: usize = 128;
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
    split_list_backdrops: bool,
    resources_pending: bool,
    analysis_pending: Option<Id>,
}
#[derive(Clone)]
struct Batch {
    generation: u64,
    owner: Id,
    document: PreviewText,
    rows: BTreeSet<usize>,
    visible: BTreeSet<usize>,
    onscreen: BTreeSet<usize>,
    bitmap_budget: usize,
    summarize: Vec<LongList>,
    active_lists: BTreeSet<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct LongList {
    start: usize,
    end: usize,
}

#[derive(Clone, Copy)]
pub(super) struct ListSummary {
    pub first: usize,
    pub last: usize,
    pub left: (usize, [u16; 2]),
    pub widest: (usize, [u16; 2]),
    pub has_preview: bool,
}

struct Styled {
    text: String,
    spans: Vec<Span>,
}
pub(super) struct BitmapView {
    texture: TextureHandle,
    width: u32,
    height: u32,
    obfuscation: Option<crate::ui::obfuscation::GameInk>,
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
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ListKey {
    pub(super) revision: msstudio::editor_engine::Revision,
    pub(super) member: ListMember,
    literal: [u16; 2],
    interior: [u16; 2],
}

impl ListKey {
    pub(super) fn bounds(self, doc: &PreviewText) -> Range<usize> {
        doc.line_index(self.member.list_start as usize)
            ..doc.line_index(self.member.list_end.saturating_sub(1) as usize) + 1
    }

    pub(super) fn range(self, doc: &PreviewText, line: usize) -> Range<usize> {
        self.absolute(doc, line, self.literal)
    }

    pub(super) fn interior(self, doc: &PreviewText, line: usize) -> Range<usize> {
        self.absolute(doc, line, self.interior)
    }

    fn absolute(self, doc: &PreviewText, line: usize, range: [u16; 2]) -> Range<usize> {
        let start = doc.line_range(line).start;
        start + usize::from(range[0])..start + usize::from(range[1])
    }
}

pub(super) struct Row {
    raw: String,
    values: Vec<Value>,
    pub(super) list: Option<ListKey>,
}
type SharedCache = Arc<Mutex<Cache>>;
fn set_config(ctx: &Context, config: FrameConfig) {
    ctx.data_mut(|d| d.insert_temp(Id::unique(CONFIG), config));
}
fn advance_generation(ctx: &Context, generation: u64, enabled: bool) {
    ctx.data_mut(|d| {
        d.remove::<Batch>(Id::unique(REQUEST));
        if !enabled {
            d.remove::<SharedCache>(Id::unique(CACHE));
        } else if let Some(cache) = d.get_temp::<SharedCache>(Id::unique(CACHE)) {
            cache.lock().unwrap().advance_generation(generation);
        }
    });
}
pub(super) fn owner(doc: &EditorDocument) -> Id {
    super::surface::widget_id(doc.epoch, doc.id, doc.generation)
}
fn config(ctx: &Context) -> FrameConfig {
    ctx.data(|d| d.get_temp::<FrameConfig>(Id::unique(CONFIG)))
        .unwrap_or_default()
}
fn supported(active: &EditorDocument) -> bool {
    active.document_editable
        && active.nbt_edit.is_none()
        && active.editor_buffer.is_some()
        && matches!(active.document.text, TextSource::Buffer(_))
        && active
            .document
            .syntax_format()
            .is_some_and(|format| !matches!(format, SyntaxFormat::Script(_)))
}

// IME может рисовать только поверх уже видимого документа; не даём
// старой композиции или чистому Preedit обойти первый ограничитель.
pub(super) fn can_compose(ctx: &Context, active: &EditorDocument) -> bool {
    let c = config(ctx);
    if !c.enabled || !supported(active) {
        return true;
    }
    let frame = ctx.cumulative_frame_nr();
    ctx.data(|d| d.get_temp::<SharedCache>(Id::unique(CACHE)))
        .is_some_and(|cache| {
            cache
                .lock()
                .unwrap()
                .painted_before(c.generation, owner(active), frame)
        })
}

// Один активный владелец, недавние строки не держат снимки документов.
pub(super) fn begin(ctx: &Context, active: &EditorDocument, focused: bool) {
    let c = config(ctx);
    if !c.enabled || !supported(active) {
        return;
    }
    let Some(format) = active.document.syntax_format() else {
        return;
    };
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| {
        let shared = d.get_temp_mut_or_insert_with::<SharedCache>(Id::unique(CACHE), || {
            Arc::new(Mutex::new(Cache::new(c.generation)))
        });
        shared
            .lock()
            .unwrap()
            .begin(c.generation, active, format, frame, focused);
    });
}

fn release_unseen(ctx: &Context) {
    let frame = ctx.cumulative_frame_nr();
    if let Some(cache) = ctx.data(|d| d.get_temp::<SharedCache>(Id::unique(CACHE))) {
        cache.lock().unwrap().release_unseen(frame);
    }
}

pub(super) fn release(data: &mut egui::util::IdTypeMap, owner: Id) {
    if let Some(cache) = data.get_temp::<SharedCache>(Id::unique(CACHE)) {
        cache.lock().unwrap().release(owner);
    }
    if data
        .get_temp::<Batch>(Id::unique(REQUEST))
        .is_some_and(|batch| batch.owner == owner)
    {
        data.remove::<Batch>(Id::unique(REQUEST));
    }
}

fn candidate(c: FrameConfig, active: &EditorDocument, physical: usize) -> bool {
    let raw = active.document.line(physical);
    // Пока выясняем наличие внешнего шрифта, plain_values всё ещё
    // применим для ресурса, который может оказаться доступен.
    !raw.is_empty()
        && raw.len() <= MAX_ROW_BYTES
        && (c.include_plain || raw.contains(['&', '§', '<', '#', '\\']))
}

fn list_at_line(document: &PreviewText, physical: usize) -> Option<LongList> {
    let line = document.line_range(physical);
    let source = &document.text[line.clone()];
    let first = line.end - source.trim_start().len();
    let list = literal_list_at(document, first)?;
    Some(LongList {
        start: list.start,
        end: list.end,
    })
}

impl LongList {
    fn lines(self, doc: &PreviewText) -> Range<usize> {
        doc.line_index(self.start)..doc.line_index(self.end - 1) + 1
    }
}

// Документы не растеризуются целиком: только короткий список в пределах
// уже действующего бюджета видимых строк. Видимый текст всегда приоритетен.
fn preview_rows(
    c: FrameConfig,
    active: &EditorDocument,
    physical: impl Iterator<Item = usize>,
    cache: &Cache,
) -> (
    BTreeSet<usize>,
    BTreeSet<usize>,
    Vec<LongList>,
    BTreeSet<u32>,
) {
    let mut visible = BTreeSet::new();
    let mut lists = BTreeSet::new();
    for row in physical {
        let list = list_at_line(&active.document, row);
        if list.is_some() || candidate(c, active, row) || cache.pending_list(row) {
            visible.insert(row);
            lists.extend(list);
            if visible.len() == MAX_ROWS {
                break;
            }
        }
    }
    let onscreen = visible.clone();
    let mut summarize = Vec::new();
    let mut active_lists = BTreeSet::new();
    for list in lists {
        let lines = list.lines(&active.document);
        if lines.len() <= MAX_ROWS
            && visible.len() + lines.clone().filter(|line| !visible.contains(line)).count()
                <= MAX_ROWS
        {
            visible.extend(lines);
        }
        if !cache.summarized(list) {
            summarize.push(list);
        } else if cache.summary_for(list).is_some() {
            active_lists.insert(list.start as u32);
        }
    }
    (visible, onscreen, summarize, active_lists)
}

// Один набор кандидатов на viewport: с включённым предпросмотром
// первый показ получает их вместе, прокрутка готовит только новые строки.
pub(super) fn prepare_visible(
    ctx: &Context,
    active: &EditorDocument,
    physical_rows: impl Iterator<Item = usize>,
) -> bool {
    let c = config(ctx);
    if !c.enabled || !supported(active) {
        return true;
    }
    let owner = owner(active);
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|data| {
        let Some(cache) = data.get_temp::<SharedCache>(Id::unique(CACHE)) else {
            return true;
        };
        let mut cache = cache.lock().unwrap();
        if !cache.accepts(c.generation, owner, &active.document) {
            return true;
        }
        let opening = cache.opening(frame);
        let (visible, onscreen, summarize, active_lists) =
            preview_rows(c, active, physical_rows, &cache);
        if !visible.is_empty() {
            let analyzed = active.document.analysis().is_some();
            if c.resources_pending || (!analyzed && c.analysis_pending == Some(owner)) {
                return !opening;
            }
            if analyzed
                && (!summarize.is_empty() || visible.iter().any(|&row| !cache.confirmed(row)))
            {
                // Первый пакет атомарно заменяет частично готовый экран,
                // следующие сохраняют готовый растр той же видимой области.
                let (rows, bitmap_budget) = if opening {
                    (visible.clone(), MAX_BITMAP_BYTES)
                } else {
                    let retained = visible
                        .iter()
                        .map(|&line| cache.confirmed_bitmap_bytes(line))
                        .sum();
                    let missing = visible
                        .iter()
                        .copied()
                        .filter(|&line| !cache.confirmed(line))
                        .collect();
                    (missing, MAX_BITMAP_BYTES.saturating_sub(retained))
                };
                data.insert_temp(
                    Id::unique(REQUEST),
                    Batch {
                        generation: c.generation,
                        owner,
                        document: active.document.clone(),
                        rows,
                        visible,
                        onscreen,
                        bitmap_budget,
                        summarize,
                        active_lists,
                    },
                );
                return !opening;
            }
        }
        if opening {
            cache.initial_ready(frame);
        }
        // Если в новом поколении видимых кандидатов нет, пустая
        // проекция тоже готова: старый шрифт и plain-значения убираются.
        cache.commit_generation();
        data.remove::<Batch>(Id::unique(REQUEST));
        true
    })
}

#[cfg(test)]
fn request(ctx: &Context, active: &EditorDocument, physical: usize) {
    prepare_visible(ctx, active, std::iter::once(physical));
}

fn take_request(ctx: &Context) -> Option<Batch> {
    ctx.data_mut(|d| {
        let id = Id::unique(REQUEST);
        let b = d.get_temp::<Batch>(id);
        d.remove::<Batch>(id);
        b
    })
}
fn accepts_batch(ctx: &Context, batch: &Batch) -> bool {
    ctx.data(|d| d.get_temp::<SharedCache>(Id::unique(CACHE)))
        .is_some_and(|cache| {
            cache
                .lock()
                .unwrap()
                .accepts(batch.generation, batch.owner, &batch.document)
        })
}

fn publish(
    ctx: &Context,
    batch: &Batch,
    rows: Vec<(usize, Row)>,
    summaries: Vec<(u32, Option<ListSummary>)>,
) {
    let visible = ctx
        .data(|d| d.get_temp::<SharedCache>(Id::unique(CACHE)))
        .is_some_and(|cache| {
            cache
                .lock()
                .unwrap()
                .publish_with_summaries(batch, rows, summaries)
        });
    if visible {
        ctx.request_repaint();
    }
}

pub(super) fn row(
    ctx: &Context,
    active: &EditorDocument,
    physical: usize,
) -> Option<(Arc<Row>, bool)> {
    let c = config(ctx);
    if !c.enabled || !supported(active) {
        return None;
    }
    ctx.data(|d| {
        let cache = d.get_temp::<SharedCache>(Id::unique(CACHE))?;
        let cache = cache.lock().unwrap();
        if !cache.accepts(c.generation, owner(active), &active.document) {
            return None;
        }
        cache.row(physical, active.document.line(physical))
    })
}

// Геометрическое предпочтение: подготовленные значения и доказательства
// списка не меняются, поэтому не запускаем новый разбор или растеризацию.
pub(super) fn group_list_rows(ctx: &Context) -> bool {
    let c = config(ctx);
    c.enabled && !c.split_list_backdrops
}

pub(super) fn list_lines(ctx: &Context, active: &EditorDocument) -> Vec<usize> {
    let c = config(ctx);
    if !c.enabled || c.split_list_backdrops || !supported(active) {
        return Vec::new();
    }
    ctx.data(|d| {
        let Some(cache) = d.get_temp::<SharedCache>(Id::unique(CACHE)) else {
            return Vec::new();
        };
        let cache = cache.lock().unwrap();
        if !cache.accepts(c.generation, owner(active), &active.document) {
            return Vec::new();
        }
        cache.list_lines().collect()
    })
}

// Разрыв общего фона определяется той же реальной кареткой и
// теми же исходными границами, что раскрытие цветового значения.
pub(super) fn revealed_list_rows(ctx: &Context, active: &EditorDocument) -> [Option<usize>; 2] {
    let c = config(ctx);
    if !c.enabled
        || c.split_list_backdrops
        || !supported(active)
        || !ctx.data(|data| {
            data.get_temp::<SharedCache>(Id::unique(CACHE))
                .is_some_and(|cache| {
                    let cache = cache.lock().unwrap();
                    cache.accepts(c.generation, owner(active), &active.document) && cache.focused()
                })
        })
    {
        return [None; 2];
    }
    let Some(model) = active.editor_buffer.as_ref() else {
        return [None; 2];
    };
    let at = |byte| {
        let line = active.document.line_index(byte);
        let Some((row, focused)) = row(ctx, active, line) else {
            // Изменённая под кареткой строка уже рисуется как исходник.
            // Не продолжать соседний фон через неё до нового пакета.
            return Some(line);
        };
        row.list?;
        let [value] = row.values() else {
            return None;
        };
        let start = active.document.line_range(line).start;
        value.revealed(active, start, focused).then_some(line)
    };
    [at(model.primary.head), at(model.primary.anchor)]
}

pub(super) fn list_epoch(ctx: &Context) -> (u64, u64) {
    ctx.data(|d| {
        let c = d
            .get_temp::<FrameConfig>(Id::unique(CONFIG))
            .unwrap_or_default();
        let epoch = d
            .get_temp::<SharedCache>(Id::unique(CACHE))
            .map_or(0, |cache| cache.lock().unwrap().extent_epoch);
        (c.generation, epoch)
    })
}

pub(super) fn list_summary(ctx: &Context, key: ListKey) -> Option<ListSummary> {
    ctx.data(|d| {
        let cache = d.get_temp::<SharedCache>(Id::unique(CACHE))?;
        let cache = cache.lock().unwrap();
        cache.summary(key)
    })
}

pub(super) fn list_row(
    ctx: &Context,
    active: &EditorDocument,
    physical: usize,
) -> Option<(ListKey, bool)> {
    if !group_list_rows(ctx) {
        return None;
    }
    let (row, _) = row(ctx, active, physical)?;
    Some((row.list?, !row.values.is_empty()))
}

impl Row {
    fn bitmap_bytes(&self) -> usize {
        self.values
            .iter()
            .filter_map(|v| v.bitmap.as_ref())
            .map(|b| {
                b.width as usize * b.height as usize * 4
                    + b.obfuscation.as_ref().map_or(0, |ink| ink.texture_bytes())
            })
            .sum()
    }

    fn retained_cpu_bytes(&self) -> usize {
        use std::mem::size_of;
        size_of::<Self>()
            + self.raw.capacity()
            + self.values.capacity() * size_of::<Value>()
            + self
                .values
                .iter()
                .map(|value| {
                    value.styled.text.capacity()
                        + value.styled.spans.capacity() * size_of::<Span>()
                        + value.boundaries.len() * size_of::<SourceBoundary>()
                        + value.bitmap.as_ref().map_or(0, |bitmap| {
                            size_of::<BitmapView>()
                                + bitmap
                                    .obfuscation
                                    .as_ref()
                                    .map_or(0, |ink| ink.retained_bytes())
                                + bitmap.fallbacks.capacity() * size_of::<PreviewFallback>()
                                + bitmap.caret_x.capacity() * size_of::<f32>()
                        })
                })
                .sum::<usize>()
    }

    pub(super) fn values(&self) -> &[Value] {
        &self.values
    }
}
pub(super) fn preview_padding(typography: Typography) -> f32 {
    4. * typography.factor()
}

impl Value {
    pub(super) fn revealed(
        &self,
        active: &EditorDocument,
        line_start: usize,
        focused: bool,
    ) -> bool {
        focused
            && active.editor_buffer.as_ref().is_some_and(|model| {
                let outer = line_start + self.range.start..=line_start + self.range.end;
                outer.contains(&model.primary.head) || outer.contains(&model.primary.anchor)
            })
    }

    pub(super) fn append(
        &self,
        painter: &Painter,
        job: &mut egui::text::LayoutJob,
        typography: Typography,
        native_mask: &mut crate::ui::obfuscation::native::Mask,
    ) -> Option<BitmapLayout> {
        let font = FontId::monospace(typography.font_size());
        let padding = preview_padding(typography);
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
        let offset = job.text.len();
        for span in self
            .styled
            .spans
            .iter()
            .filter(|span| span.style.obfuscated)
        {
            native_mask.mark(offset + span.range.start..offset + span.range.end);
        }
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
        if let Some(ink) = &self.view.obfuscation {
            ink.paint(&painter, rect, scale);
        }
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
