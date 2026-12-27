//! Markdown is a view of the existing document, not another text buffer.
//! Only the visible logical lines are laid out; the source map is disposable.

use std::{
    collections::VecDeque,
    ops::Range,
    sync::{Arc, Mutex},
};

use eframe::egui::{
    Color32, Context, FontFamily, FontId, Id, Painter, Rect, Stroke, Ui, pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};
use msstudio::{
    editor_engine::Selection,
    markdown::{Block, Display, Span, Style},
};

use super::{color, viewport::VisualLine};
use crate::{
    presentation::EditorDocument,
    theme::{EditorPalette, ISLAND_DARK, MarkdownPalette, metrics},
    workspace::PreviewText,
};

const SIDE: f32 = 12.;
const BODY: f32 = 14.;
const BASE: f32 = 23.;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Mode {
    #[default]
    Live,
    Source,
}
fn mode_id(owner: Id) -> Id {
    owner.with("markdown-mode")
}

pub(super) fn mode(ctx: &Context, owner: Id) -> Mode {
    ctx.data(|d| d.get_temp::<Mode>(mode_id(owner)))
        .unwrap_or_default()
}
pub(super) fn set_mode(ctx: &Context, owner: Id, mode: Mode) {
    ctx.data_mut(|d| {
        d.insert_temp(mode_id(owner), mode);
        d.insert_temp(owner.with("markdown-mode-reveal"), true);
    });
}
pub(super) fn take_mode_reveal(ctx: &Context, owner: Id) -> bool {
    ctx.data_mut(|d| {
        let id = owner.with("markdown-mode-reveal");
        let value = d.get_temp::<bool>(id).unwrap_or(false);
        d.remove::<bool>(id);
        value
    })
}
pub(super) fn clear_font_layout(ctx: &eframe::egui::Context) {
    ctx.data_mut(|data| {
        data.remove::<Arc<Mutex<RowCache>>>(Id::unique("markdown-visible-galleys"));
        data.remove::<CachedGeometry>(Id::unique("markdown-geometry"));
    });
}

pub(super) fn release(data: &mut eframe::egui::util::IdTypeMap, owner: Id) {
    data.remove::<Mode>(mode_id(owner));
    data.remove::<bool>(owner.with("markdown-mode-reveal"));
    // No offscreen Galley retained when the owning document closes.
    let key = Id::unique("markdown-visible-galleys");
    if data
        .get_temp::<Arc<Mutex<RowCache>>>(key)
        .is_some_and(|c| c.lock().unwrap().owner == Some(owner))
    {
        data.remove::<Arc<Mutex<RowCache>>>(key);
    }
    // One active geometry only, not a document-sized cache per tab.
    let key = Id::unique("markdown-geometry");
    if data
        .get_temp::<CachedGeometry>(key)
        .is_some_and(|c| c.owner == owner)
    {
        data.remove::<CachedGeometry>(key);
    }
}

/// A map of actual source character boundaries to projected character
/// boundaries, and a deterministic inverse. A whole hidden token has
/// one display boundary, but clicking never returns a byte inside it.
#[derive(Clone)]
pub(super) struct SourceMap {
    source: Range<usize>,
    bytes: Vec<usize>,
    forward: Vec<usize>,
    back: Vec<usize>,
}

impl SourceMap {
    fn new(source: &str, offset: usize) -> Self {
        let bytes: Vec<_> = source
            .char_indices()
            .map(|(i, _)| offset + i)
            .chain(std::iter::once(offset + source.len()))
            .collect();
        Self {
            source: offset..offset + source.len(),
            forward: vec![0; bytes.len()],
            bytes,
            back: vec![0],
        }
    }

    fn emit(&mut self, range: Range<usize>, visible: usize, exact: bool) {
        let start = self
            .bytes
            .binary_search(&(self.source.start + range.start))
            .expect("source boundary");
        let end = self
            .bytes
            .binary_search(&(self.source.start + range.end))
            .expect("source boundary");
        let cursor = self.back.len() - 1;
        if visible == 0 {
            self.forward[start..=end].fill(cursor);
        } else if exact {
            debug_assert_eq!(end - start, visible);
            self.back[cursor] = start;
            for (i, boundary) in self.forward[start..=end].iter_mut().enumerate() {
                *boundary = cursor + i;
            }
            self.back.extend(start + 1..=end);
        } else {
            // Generated bullet / checkbox occupies a source token.
            self.back[cursor] = start;
            self.forward[start..end].fill(cursor);
            self.forward[end] = cursor + visible;
            self.back.extend(std::iter::repeat_n(start, visible - 1));
            self.back.push(end);
        }
    }

    pub(super) fn range(&self) -> Range<usize> {
        self.source.clone()
    }
    pub(super) fn cursor(&self, byte: usize) -> Option<usize> {
        self.bytes
            .binary_search(&byte)
            .ok()
            .map(|i| self.forward[i])
    }
    pub(super) fn column_cursor(&self, column: usize) -> Option<usize> {
        self.forward.get(column).copied()
    }
    pub(super) fn source_at(&self, cursor: usize) -> (usize, usize) {
        let index = self.back[cursor.min(self.back.len() - 1)];
        (self.bytes[index], index + 1)
    }
    pub(super) fn boundary(&self, byte: usize) -> Option<(usize, usize)> {
        self.bytes
            .binary_search(&byte)
            .ok()
            .map(|column| (byte, column + 1))
    }
    pub(super) fn glyph_at(&self, cursor: usize) -> Option<usize> {
        let col = *self.back.get(cursor)?;
        (cursor + 1 < self.back.len()).then_some(self.bytes[col])
    }
}

#[derive(Clone, Copy)]
pub(super) struct View {
    owner: Id,
    revision: msstudio::editor_engine::Revision,
    pub width: f32,
    pub selection: Selection,
    pub reveal: bool,
}

impl View {
    pub fn new(active: &EditorDocument, width: f32, focused: bool) -> Self {
        let selection = active.editor_buffer.as_ref().map_or_else(
            || {
                let line = active.document.line_range(
                    active
                        .caret
                        .0
                        .saturating_sub(1)
                        .min(active.document.line_count() - 1),
                );
                Selection::caret(line.start)
            },
            |m| m.primary,
        );
        Self {
            owner: super::surface::widget_id(active.epoch, active.id, active.generation),
            revision: active
                .editor_buffer
                .as_ref()
                .expect("bounded editor")
                .revision,
            width,
            selection,
            reveal: focused || selection.anchor != selection.head,
        }
    }

    fn reveals(self, range: &Range<usize>) -> bool {
        let selection = self.selection.range();
        self.reveal
            && if selection.is_empty() {
                range.start <= selection.start && selection.start <= range.end
            } else {
                selection.start < range.end && range.start < selection.end
            }
    }

    pub fn layout(
        self,
        painter: &Painter,
        document: &PreviewText,
        index: usize,
        palette: &EditorPalette,
    ) -> VisualLine {
        let ctx = painter.ctx();
        let key = Id::unique("markdown-visible-galleys");
        let source_key = document.markdown_key();
        let range = document.line_range(index);
        if range.len() > 8192 {
            return self.layout_uncached(painter, document, index, palette);
        }
        let selected = self.selection.range();
        let disclose = if self.reveal && selected.start <= range.end && range.start <= selected.end
        {
            Some((
                selected.start.saturating_sub(range.start),
                selected.end.min(range.end) - range.start,
            ))
        } else {
            None
        };
        // Fence disclosure can depend on other lines.
        let fence = document
            .markdown()
            .and_then(|d| d.line(index))
            .and_then(|(l, _)| l.fence_lines.as_ref())
            .is_some_and(|g| {
                self.reveals(
                    &(document.line_range(g.start as usize).start
                        ..document.line_range(g.end as usize - 1).end),
                )
            });
        let row_key = (index, disclose, fence, selected.is_empty());
        let cache = ctx.data_mut(|d| {
            if let Some(cache) = d.get_temp::<Arc<Mutex<RowCache>>>(key) {
                cache
            } else {
                let cache = Arc::new(Mutex::new(RowCache::default()));
                d.insert_temp(key, cache.clone());
                cache
            }
        });
        let mut cache = cache.lock().unwrap();
        let width = (
            self.width.to_bits(),
            painter.pixels_per_point().to_bits(),
            super::typography::Typography::from_context(ctx)
                .factor()
                .to_bits(),
        );
        if cache.owner != Some(self.owner)
            || cache.revision != Some(self.revision)
            || cache.width != width
            || !same_metadata(&cache.metadata, &source_key)
        {
            *cache = RowCache {
                owner: Some(self.owner),
                revision: Some(self.revision),
                width,
                metadata: source_key,
                ..Default::default()
            };
        }
        if let Some(i) = cache.rows.iter().position(|row| row.0 == row_key) {
            let entry = cache.rows.remove(i).unwrap();
            let line = entry.1.clone();
            cache.rows.push_back(entry);
            return line;
        }
        let line = self.layout_uncached(painter, document, index, palette);
        let bytes = range.len();
        if bytes <= 4096 {
            while cache.rows.len() >= 64 || cache.bytes + bytes > 32 * 1024 {
                if let Some((_, _, old)) = cache.rows.pop_front() {
                    cache.bytes -= old;
                } else {
                    break;
                }
            }
            cache.bytes += bytes;
            cache.rows.push_back((row_key, line.clone(), bytes));
        }
        line
    }

    fn layout_uncached(
        self,
        painter: &Painter,
        document: &PreviewText,
        index: usize,
        palette: &EditorPalette,
    ) -> VisualLine {
        let range = document.line_range(index);
        let source = &document.text[range.clone()];
        let record = document.markdown().and_then(|d| d.line(index));
        let (block, spans) = record.map_or((Block::Literal, &[][..]), |(line, spans)| {
            (line.block, spans)
        });
        let fence_reveal = record
            .and_then(|(line, _)| line.fence_lines.as_ref())
            .is_some_and(|group| {
                let first = document.line_range(group.start as usize).start;
                let last = document.line_range(group.end as usize - 1).end;
                self.reveals(&(first..last))
            });
        // Oversized lines are already given a safe ordinary preview window.
        if source.len() > 8192 {
            return VisualLine::layout(painter, document, index, None, palette, false);
        }
        let table = record.and_then(|(line, _)| line.table.as_deref());
        if let Some(table) = table
            && !self.reveals(&range)
            && let Some(line) = table_layout(painter, source, range.start, spans, table, block)
        {
            return line;
        }
        let mut job = LayoutJob::default();
        let mp = &ISLAND_DARK.markdown;
        let mut map = SourceMap::new(source, range.start);
        let mut task = None;
        let scale = super::typography::Typography::from_context(painter.ctx()).factor();
        let mut append = |r: Range<usize>, style: Style, display: Display, group: Range<usize>| {
            let reveal = table.is_some()
                || fence_reveal
                || self.reveals(&(range.start + group.start..range.start + group.end));
            let raw = &source[r.clone()];
            let projected = if reveal {
                raw
            } else {
                match display {
                    Display::Text => raw,
                    Display::Hidden => "",
                    Display::Bullet => "•  ",
                    Display::Unchecked => "☐  ",
                    Display::Checked => "☑  ",
                }
            };
            if !reveal
                && matches!(display, Display::Checked | Display::Unchecked)
                && let Some((at, ch)) = document.markdown().and_then(|md| md.task(index, source))
            {
                task = Some((range.start + at, ch, range.start + r.start));
            }
            let exact = projected == raw;
            let mut format = font(block, style, mp, reveal);
            format.font_id.size *= scale;
            if !reveal && matches!(display, Display::Unchecked | Display::Checked) {
                format.color = Color32::TRANSPARENT;
            }
            job.append(projected, 0., format);
            map.emit(r, projected.chars().count(), exact);
        };
        walk(source, spans, &mut append);
        if job.text.is_empty() {
            // Keep a valid Galley/caret even when a structural line hides all
            // source bytes. No synthetic invisible character in the map.
            job.sections.clear();
        }
        job.wrap.max_width = (self.width - SIDE * 2. - block_indent(block)).max(32.);
        job.wrap.break_anywhere = false;
        job.break_on_newline = false;
        let galley = painter.layout_job(job);
        let margin = vertical_margin(block);
        let height = (galley.size().y + margin * scale).max(base_height(block) * scale);
        VisualLine::markdown(galley, map, block, height, SIDE + block_indent(block), task)
    }
}

type RowKey = (usize, Option<(usize, usize)>, bool, bool);
#[derive(Default)]
struct RowCache {
    owner: Option<Id>,
    revision: Option<msstudio::editor_engine::Revision>,
    width: (u32, u32, u32),
    metadata: Option<std::sync::Weak<msstudio::markdown::Document>>,
    rows: VecDeque<(RowKey, VisualLine, usize)>,
    bytes: usize,
}
fn same_metadata(
    a: &Option<std::sync::Weak<msstudio::markdown::Document>>,
    b: &Option<std::sync::Weak<msstudio::markdown::Document>>,
) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.ptr_eq(b),
        (None, None) => true,
        _ => false,
    }
}
#[derive(Clone)]
pub(super) struct TableVisual {
    pub width: f32,
    cells: Vec<TableCell>,
    header: bool,
    rule: bool,
}
#[derive(Clone)]
struct TableCell {
    left: f32,
    right: f32,
    text_left: f32,
    text_right: f32,
    source: Range<usize>,
}
impl TableVisual {
    pub(super) fn cell_range(&self, x: f32) -> Option<Range<usize>> {
        self.cells
            .iter()
            .find(|c| c.left <= x && x <= c.right)
            .map(|c| c.source.clone())
    }
    pub(super) fn padding_hit(&self, x: f32) -> Option<usize> {
        let cell = self.cells.iter().find(|c| c.left <= x && x <= c.right)?;
        if self.rule || x < cell.text_left || cell.source.is_empty() {
            Some(cell.source.start)
        } else if x > cell.text_right {
            Some(cell.source.end)
        } else {
            None
        }
    }
    pub(super) fn paint(&self, painter: &Painter, row: Rect, inset: f32) {
        let left = row.left() + inset;
        let rect = row.with_min_x(left).with_max_x(left + self.width);
        let p = &ISLAND_DARK.markdown;
        if self.header {
            painter.rect_filled(rect, 0., color(p.code));
        }
        let stroke = Stroke::new(1., color(p.divider));
        painter.line_segment([rect.left_bottom(), rect.right_bottom()], stroke);
        if self.rule {
            return;
        }
        if self.header {
            painter.line_segment([rect.left_top(), rect.right_top()], stroke);
        }
        for x in std::iter::once(left).chain(self.cells.iter().map(|c| left + c.right)) {
            painter.line_segment([pos2(x, row.top()), pos2(x, row.bottom())], stroke);
        }
    }
}

fn table_layout(
    painter: &Painter,
    source: &str,
    offset: usize,
    spans: &[Span],
    table: &msstudio::markdown::TableRow,
    block: Block,
) -> Option<VisualLine> {
    use msstudio::markdown::Alignment;
    let scale = super::typography::Typography::from_context(painter.ctx()).factor();
    let header = block == Block::TableHeader;
    let rule = block == Block::TableRule;
    let mut map = SourceMap::new(source, offset);
    let mut job = LayoutJob::default();
    let mut at = 0;
    let mut edge = 0.;
    let mut current_x = 0.;
    let mut cells = Vec::new();
    for (column, r) in table.columns.iter().zip(&table.cells) {
        let width = (column.units as f32 * 10.5 + 26.).max(80.) * scale;
        map.emit(at..r.start, 0, false);
        let mut cell_job = LayoutJob::default();
        let mut cursor = r.start;
        if rule {
            map.emit(r.clone(), 0, false);
        } else {
            let mut emit = |range: Range<usize>, style: Style, display: Display| {
                let raw = &source[range.clone()];
                let text = if display == Display::Hidden { "" } else { raw };
                if !text.is_empty() {
                    let mut style = font(Block::Text, style, &ISLAND_DARK.markdown, false);
                    style.font_id.size *= scale;
                    cell_job.append(text, 0., style);
                }
                map.emit(range, text.chars().count(), raw == text);
            };
            for span in spans
                .iter()
                .filter(|s| s.bytes().start >= r.start && s.bytes().end <= r.end)
            {
                let range = span.bytes();
                if cursor < range.start {
                    emit(cursor..range.start, Style::default(), Display::Text);
                }
                cursor = range.end;
                emit(range, span.style, span.display);
            }
            if cursor < r.end {
                emit(cursor..r.end, Style::default(), Display::Text);
            }
        }
        let measured = if cell_job.text.is_empty() {
            0.
        } else {
            painter.layout_job(cell_job.clone()).size().x
        };
        // An unexpectedly wide glyph is not clipped or allowed to bleed
        // into another cell. Fall back to the full editable source row.
        if measured + 26. * scale > width + 0.5 {
            return None;
        }
        let text_x = edge
            + match column.alignment {
                Alignment::Left => 13. * scale,
                Alignment::Center => (width - measured) * 0.5,
                Alignment::Right => width - measured - 13. * scale,
            };
        let mut first = true;
        for section in &cell_job.sections {
            let slice = &cell_job.text[section.byte_range.start.0..section.byte_range.end.0];
            if slice.is_empty() {
                continue;
            }
            job.append(
                slice,
                if first {
                    (text_x - current_x).max(0.)
                } else {
                    section.leading_space
                },
                section.format.clone(),
            );
            first = false;
        }
        if !first {
            current_x = text_x + measured;
        }
        cells.push(TableCell {
            left: edge,
            right: edge + width,
            text_left: text_x,
            text_right: text_x + measured,
            source: offset + r.start..offset + r.end,
        });
        edge += width;
        at = r.end;
    }
    map.emit(at..source.len(), 0, false);
    job.wrap.max_width = f32::INFINITY;
    job.break_on_newline = false;
    let galley = painter.layout_job(job);
    let height = if rule {
        2.
    } else {
        (galley.size().y + 12. * scale).max(30. * scale)
    };
    Some(
        VisualLine::markdown(galley, map, block, height, SIDE, None).with_table(TableVisual {
            width: edge,
            cells,
            header,
            rule,
        }),
    )
}

fn walk(
    source: &str,
    spans: &[Span],
    mut emit: impl FnMut(Range<usize>, Style, Display, Range<usize>),
) {
    let mut at = 0;
    for span in spans {
        let r = span.bytes();
        if r.start < at || source.get(r.clone()).is_none() {
            continue;
        }
        if at < r.start {
            emit(at..r.start, Style::default(), Display::Text, at..r.start);
        }
        at = r.end;
        emit(r, span.style, span.display, span.reveal_range());
    }
    if at < source.len() {
        emit(
            at..source.len(),
            Style::default(),
            Display::Text,
            at..source.len(),
        );
    }
}

fn size(block: Block) -> f32 {
    match block {
        Block::Heading(1) => 30.8,
        Block::Heading(2) => 25.2,
        Block::Heading(3) => 18.2,
        Block::Heading(_) => 14.,
        Block::Code | Block::Fence => 12.,
        _ => BODY,
    }
}
fn base_height(block: Block) -> f32 {
    match block {
        Block::Heading(_) => size(block) * 1.3 + 12.,
        Block::Fence => 20.,
        Block::TableRule => 2.,
        Block::TableHeader | Block::TableBody => 30.,
        Block::Blank => 16.,
        Block::Rule => 24.,
        _ => BASE,
    }
}
fn vertical_margin(block: Block) -> f32 {
    match block {
        Block::Heading(_) => 12.,
        Block::Fence | Block::Code => 5.,
        _ => 5.,
    }
}
fn block_indent(block: Block) -> f32 {
    match block {
        Block::Quote => 16.,
        Block::List => 14.,
        Block::Code | Block::Fence => 12.,
        _ => 0.,
    }
}

fn font(block: Block, style: Style, palette: &MarkdownPalette, _reveal: bool) -> TextFormat {
    let code = style.contains(Style::CODE)
        || matches!(
            block,
            Block::Code
                | Block::Fence
                | Block::Literal
                | Block::TableCandidate
                | Block::TableHeader
                | Block::TableRule
                | Block::TableBody
        );
    let bold = style.contains(Style::BOLD) || matches!(block, Block::Heading(_));
    let syntax = style.contains(Style::SYNTAX);
    let family = if code {
        FontFamily::Monospace
    } else if bold {
        FontFamily::Name("inter-reference-bold".into())
    } else {
        FontFamily::Proportional
    };
    let fg = if syntax {
        palette.syntax
    } else if style.contains(Style::LINK) {
        palette.link
    } else {
        palette.text
    };
    TextFormat {
        font_id: FontId::new(
            if style.contains(Style::CODE) {
                size(block) * 0.9
            } else {
                size(block)
            },
            family,
        ),
        color: color(fg),
        italics: style.contains(Style::ITALIC),
        underline: if style.contains(Style::LINK) {
            Stroke::new(1., color(fg))
        } else {
            Stroke::NONE
        },
        strikethrough: if style.contains(Style::STRIKE) {
            Stroke::new(1., color(fg))
        } else {
            Stroke::NONE
        },
        background: if style.contains(Style::MARK) {
            color(palette.highlight)
        } else if style.contains(Style::CODE) {
            color(palette.code)
        } else {
            Color32::TRANSPARENT
        },
        ..Default::default()
    }
}

/// Source mode uses exactly the same spans but never conceals or changes
/// glyph dimensions, even for headings.
pub(super) fn source_job(source: &str, spans: &[Span], palette: &EditorPalette) -> LayoutJob {
    let mut job = LayoutJob::default();
    walk(source, spans, |r, style, _, _| {
        let mut format = font(Block::Text, style, &ISLAND_DARK.markdown, true);
        format.font_id = FontId::monospace(metrics::BODY_SIZE);
        if !style.contains(Style::SYNTAX)
            && !style.contains(Style::LINK)
            && !style.contains(Style::CODE)
        {
            format.color = color(palette.text);
        }
        job.append(&source[r], 0., format);
    });
    job
}

pub(super) fn decorate(painter: &Painter, block: Block, row: Rect) {
    let p = &ISLAND_DARK.markdown;
    let rect = row.shrink2(vec2(SIDE * 0.5, 0.));
    match block {
        Block::Code | Block::Fence => {
            painter.rect_filled(rect, 0., color(p.code));
        }
        Block::Quote => {
            painter.rect_filled(rect, 0., color(p.code));
            painter.rect_filled(rect.with_max_x(rect.left() + 2.), 0., color(p.quote));
        }
        Block::Rule => {
            painter.line_segment(
                [
                    pos2(rect.left(), rect.center().y),
                    pos2(rect.right(), rect.center().y),
                ],
                Stroke::new(1., color(p.divider)),
            );
        }
        _ => {}
    }
}

pub(super) fn paint_task(painter: &Painter, rect: Rect, ch: char) {
    let rect = Rect::from_center_size(rect.center(), vec2(14., 14.));
    let p = &ISLAND_DARK.markdown;
    if ch == ' ' {
        painter.rect_stroke(
            rect,
            3.,
            Stroke::new(1., color(p.syntax)),
            eframe::egui::StrokeKind::Inside,
        );
    } else {
        painter.rect_filled(rect, 3., color(p.link));
        let c = rect.center();
        painter.line_segment(
            [c + vec2(-4., 0.), c + vec2(-1., 3.)],
            Stroke::new(1.7, color(ISLAND_DARK.island)),
        );
        painter.line_segment(
            [c + vec2(-1., 3.), c + vec2(4., -3.)],
            Stroke::new(1.7, color(ISLAND_DARK.island)),
        );
    }
}

// One active Fenwick tree of measured/estimated logical row heights. Width,
// owner, width and row count are part of the key; geometry is approximate
// until a row is seen again after an edit; no retained Galley cache.
// Estimates are corrected only by laying out visible rows. Prefix lookup and
// individual corrections are O(log n), all offscreen rows remain unshaped.
pub(super) struct Geometry {
    heights: Vec<f32>,
    tree: Vec<f32>,
}
impl Geometry {
    fn new(active: &EditorDocument, view: View, scale: f32) -> Self {
        let doc = &active.document;
        let count = super::folding::row_count(active);
        let mut g = Self {
            heights: vec![0.; count],
            tree: vec![0.; count + 1],
        };
        for index in 0..count {
            let physical = super::folding::physical(active, index);
            let (block, cols) = doc
                .markdown()
                .and_then(|m| m.line(physical))
                .map_or((Block::Literal, 0), |(line, _)| (line.block, line.columns));
            let per_row = ((view.width - SIDE * 2. - block_indent(block))
                / (size(block) * 0.55 * scale))
                .max(1.);
            let rows = (cols as f32 / per_row).ceil().max(1.);
            g.set(
                index,
                (base_height(block) + (rows - 1.) * size(block) * 1.35) * scale,
            );
        }
        g
    }
    pub fn set(&mut self, index: usize, height: f32) {
        let delta = height - self.heights[index];
        if delta.abs() < 0.01 {
            return;
        }
        self.heights[index] = height;
        let mut i = index + 1;
        while i < self.tree.len() {
            self.tree[i] += delta;
            i += i & (!i + 1);
        }
    }
    pub fn count(&self) -> usize {
        self.heights.len()
    }
    pub fn top(&self, index: usize) -> f32 {
        let mut i = index.min(self.heights.len());
        let mut y = 0.;
        while i > 0 {
            y += self.tree[i];
            i &= i - 1;
        }
        y
    }
    pub fn total(&self) -> f32 {
        self.top(self.heights.len())
    }
    pub fn row_at(&self, y: f32) -> usize {
        let mut left = 0;
        let mut right = self.heights.len();
        while left < right {
            let mid = (left + right) / 2;
            if self.top(mid + 1) <= y {
                left = mid + 1;
            } else {
                right = mid;
            }
        }
        left.min(self.heights.len().saturating_sub(1))
    }
}
#[derive(Clone)]
struct CachedGeometry {
    owner: Id,
    width: u32,
    scale: u32,
    text_scale: u32,
    projection: Option<std::sync::Weak<msstudio::folding::FoldProjection>>,
    data: Arc<Mutex<Geometry>>,
}
pub(super) fn geometry(
    ui: &Ui,
    owner: Id,
    active: &EditorDocument,
    view: View,
) -> Arc<Mutex<Geometry>> {
    let width = view.width.to_bits();
    let scale = ui.pixels_per_point().to_bits();
    let text_scale = super::typography::Typography::from_context(ui.ctx()).factor();
    let key = Id::unique("markdown-geometry");
    let projection = super::folding::projection(active).map(Arc::downgrade);
    ui.ctx().data_mut(|d| {
        if let Some(cache) = d.get_temp::<CachedGeometry>(key)
            && cache.owner == owner
            && cache.width == width
            && cache.scale == scale
            && cache.text_scale == text_scale.to_bits()
            && cache.data.lock().unwrap().count() == super::folding::row_count(active)
            && match (&cache.projection, &projection) {
                (None, None) => true,
                (Some(a), Some(b)) => a.ptr_eq(b),
                _ => false,
            }
        {
            return cache.data;
        }
        let data = Arc::new(Mutex::new(Geometry::new(active, view, text_scale)));
        d.insert_temp(
            key,
            CachedGeometry {
                owner,
                width,
                scale,
                text_scale: text_scale.to_bits(),
                projection,
                data: data.clone(),
            },
        );
        data
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    #[test]
    fn markdown_extent_ends_after_last_real_wrapped_row() {
        use super::super::viewport::{Viewport, content_height, max_scroll_y};
        let ctx = Context::default();
        let _studio = crate::ui::Studio::demo(
            &ctx,
            crate::localization::Localization::russian(),
            false,
            false,
            false,
        );
        let mut geometry = Geometry {
            heights: vec![0.; 60],
            tree: vec![0.; 61],
        };
        // Имитируем уже измеренные строки разной высоты: обычные,
        // заголовки и перенесённые абзацы.
        for index in 0..geometry.count() {
            geometry.set(index, [23., 42., 67.][index % 3]);
        }
        let total = geometry.total();
        let geometry = Mutex::new(geometry);
        let input = eframe::egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                eframe::egui::Pos2::ZERO,
                vec2(580., 340.),
            )),
            ..Default::default()
        };
        ctx.run_headless_ui(input, |ui| {
            let rect = Rect::from_min_size(pos2(20., 25.), vec2(440., 260.));
            let viewport = Viewport::new(ui, rect, 60, &ISLAND_DARK.editor);
            let height = viewport.gutter.content().height();
            let maximum = max_scroll_y(total, height, viewport.typography);
            let (mut child, area) =
                viewport.scroller(ui, "test-markdown-bottom", Id::unique("md-bottom"), None);
            let mut last = None;
            let output = viewport.show_markdown(
                ui,
                &mut child,
                area.scroll_offset(vec2(0., maximum)),
                &geometry,
                |content, rows| {
                    for index in rows {
                        let h = geometry.lock().unwrap().heights[index];
                        let (row, _) = content.allocate_exact_size(
                            vec2(content.available_width(), h),
                            eframe::egui::Sense::hover(),
                        );
                        if index == 59 {
                            last = Some(row.bottom());
                        }
                    }
                },
            );
            let end = last.expect("the last wrapped row is visible");
            assert!(
                (output.content_size.y - content_height(total, height, viewport.typography)).abs()
                    <= 1.1
            );
            assert!((output.state.clamped_offset().y - maximum).abs() <= 1.1);
            assert!((output.inner_rect.bottom() - end - 110.).abs() <= 1.5);
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn exact_reveal_wrapping_table_hit_and_task_undo() {
        use super::super::test_fixture::{editor, select, sync};
        use crate::{
            localization::Localization,
            presentation::{EditorBatch, EditorInput},
            ui::Studio,
        };
        let ctx = Context::default();
        let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let source = "plain **жирный** and *italic* then words words words words words words words\n- [ ] task\n\n| Header | Count |\n| --- | ---: |\n| Apple | 42 |\n";
        let (mut workspace, mut active) = editor(source, "fixture.md", true);
        select(&mut workspace, &mut active, Selection::caret(2));
        let out = ctx.run_headless_ui(eframe::egui::RawInput::default(), |ui| {
            let v = View::new(&active, 180., true).layout(
                ui.painter(),
                &active.document,
                0,
                &ISLAND_DARK.editor,
            );
            assert!(!v.galley.text().contains("**") && !v.galley.text().contains("*italic*"));
            assert!(v.galley.rows.len() > 2);
            let allocated = Rect::from_min_size(pos2(0., 0.), vec2(v.galley.size().x, v.height()));
            assert!(v.unwrapped_row_band(allocated).is_none());
            let wrap = v.galley.rows[1].rect().left_center();
            let at = v.hit(wrap, eframe::egui::Pos2::ZERO).0;
            assert!(source.is_char_boundary(at));
            assert!(v.local_rect(at).unwrap().top() >= v.galley.rows[1].rect().top() - 0.1);
            let table = View::new(&active, 500., true).layout(
                ui.painter(),
                &active.document,
                5,
                &ISLAND_DARK.editor,
            );
            assert_eq!(table.galley.text(), "Apple42");
            let at = table
                .hit(
                    pos2(2., table.galley.size().y * 0.5),
                    eframe::egui::Pos2::ZERO,
                )
                .0;
            assert_eq!(&source[at..at + 5], "Apple");
            let glyph = &table.galley.rows[0].glyphs[4];
            let right = pos2(
                glyph.pos.x + glyph.advance_width * 0.9,
                table.galley.rows[0].rect().center().y,
            );
            assert_eq!(table.hit(right, eframe::egui::Pos2::ZERO).0, at + 5);
            let glyph = &table.galley.rows[0].glyphs[5];
            let left = pos2(
                glyph.pos.x + glyph.advance_width * 0.1,
                table.galley.rows[0].rect().center().y,
            );
            let pos = table.hit(left, eframe::egui::Pos2::ZERO).0;
            assert_eq!(&source[pos..pos + 2], "42");

            let task = View::new(&active, 500., true).layout(
                ui.painter(),
                &active.document,
                1,
                &ISLAND_DARK.editor,
            );
            assert_eq!(task.task_rect(eframe::egui::Pos2::ZERO).unwrap().2, ' ');
        });
        out.drop_without_applying_deltas();
        select(
            &mut workspace,
            &mut active,
            Selection::caret(source.find("жирный").unwrap() + 2),
        );
        let out = ctx.run_headless_ui(eframe::egui::RawInput::default(), |ui| {
            let v = View::new(&active, 500., true).layout(
                ui.painter(),
                &active.document,
                0,
                &ISLAND_DARK.editor,
            );
            assert!(v.galley.text().contains("**жирный**"));
            assert!(!v.galley.text().contains("*italic*"));
        });
        out.drop_without_applying_deltas();
        let task_byte = source.find("[ ]").unwrap() + 1;
        let selection = active.editor_buffer.as_ref().unwrap().primary;
        let command = |active: &EditorDocument, cmd| EditorBatch {
            id: active.id,
            epoch: active.epoch,
            generation: active.generation,
            revision: active.editor_buffer.as_ref().unwrap().revision,
            commands: vec![cmd],
        };
        let result = workspace.apply_editor_batch(
            command(
                &active,
                EditorInput::ToggleMarkdownTask {
                    at: task_byte,
                    expected: ' ',
                },
            ),
            std::time::Instant::now(),
        );
        assert_eq!(result.error, None);
        sync(&workspace, &mut active);
        assert!(active.document.text.contains("- [x] task"));
        assert_eq!(active.editor_buffer.as_ref().unwrap().primary, selection);
        let result = workspace.apply_editor_batch(
            command(&active, EditorInput::Undo),
            std::time::Instant::now(),
        );
        assert_eq!(result.error, None);
        sync(&workspace, &mut active);
        assert_eq!(&*active.document.text, source);
    }
    #[test]
    fn double_click_beyond_preview_selects_visible_tail_not_hidden_markers() {
        let ctx = Context::default();
        let _studio = crate::ui::Studio::demo(
            &ctx,
            crate::localization::Localization::russian(),
            false,
            false,
            false,
        );
        let (mut workspace, mut document) =
            super::super::test_fixture::editor("**word**\nnext", "readme.md", true);
        super::super::test_fixture::select(&mut workspace, &mut document, Selection::caret(10));
        let out = ctx.run_headless_ui(eframe::egui::RawInput::default(), |ui| {
            let line = View::new(&document, 400., true).layout(
                ui.painter(),
                &document.document,
                0,
                &ISLAND_DARK.editor,
            );
            assert_eq!(line.galley.text(), "word");
            assert_eq!(
                line.glyph_byte(
                    pos2(line.galley.size().x + 20., line.galley.size().y * 0.5),
                    eframe::egui::Pos2::ZERO
                ),
                Some(5)
            );
        });
        out.drop_without_applying_deltas();
    }
    #[test]
    fn hidden_and_generated_boundaries_are_source_utf8() {
        let text = "# **Привет**";
        let mut map = SourceMap::new(text, 9);
        map.emit(0..4, 0, false);
        map.emit(4..text.len() - 2, 6, true);
        map.emit(text.len() - 2..text.len(), 0, false);
        assert_eq!(map.source_at(0), (13, 5));
        assert_eq!(map.source_at(6).0, 9 + text.len() - 2);
        for b in text.char_indices().map(|(i, _)| i).chain([text.len()]) {
            assert!(map.cursor(9 + b).is_some());
        }
        assert!(map.cursor(14).is_none());
    }
}
