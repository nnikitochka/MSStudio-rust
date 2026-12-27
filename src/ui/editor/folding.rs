//! View-only sparse fold mapping. Fold descriptors and canonical byte ranges
//! belong to the analysis/workspace; this module shapes only requested rows.
use std::{ops::Range, sync::Arc};

use eframe::egui::{
    self, FontId, Galley, Painter, Pos2, Rect, TextFormat,
    text::{CharIndex, LayoutJob},
    vec2,
};
use msstudio::{
    editor_engine::DocumentSnapshot,
    folding::{CollectionStyle, FoldLabel, FoldProjection, MarkdownLabel, RowPart},
};

use super::{color, document_layout, markdown, viewport::VisualLine};
use crate::{
    localization::{Key, Localization},
    presentation::{Action, EditorDocument},
    theme::EditorPalette,
    workspace::TextSource,
};

pub(super) fn projection(active: &EditorDocument) -> Option<&Arc<FoldProjection>> {
    active
        .folding
        .as_ref()
        .map(|view| &view.projection)
        .filter(|projection| projection.effective_regions().next().is_some())
}

pub(super) fn snapshot(active: &EditorDocument) -> Option<&DocumentSnapshot> {
    match &active.document.text {
        TextSource::Buffer(snapshot) => Some(snapshot),
        _ => None,
    }
}

pub(super) fn row_count(active: &EditorDocument) -> usize {
    projection(active).map_or_else(|| active.document.line_count(), |p| p.line_count())
}

pub(super) fn physical(active: &EditorDocument, visual: usize) -> usize {
    projection(active)
        .and_then(|p| p.physical_row(visual))
        .unwrap_or(visual)
}

pub(super) fn visual(active: &EditorDocument, physical: usize) -> usize {
    projection(active)
        .and_then(|p| p.visual_row(physical))
        .unwrap_or(physical)
}

fn plural(language: Localization, count: u32, keys: [Key; 3]) -> &'static str {
    let last = count % 10;
    let teen = count % 100;
    language.text(
        keys[if (11..=14).contains(&teen) {
            2
        } else if last == 1 {
            0
        } else if (2..=4).contains(&last) {
            1
        } else {
            2
        }],
    )
}

pub(super) fn label(language: Localization, label: &FoldLabel) -> String {
    match label {
        FoldLabel::Fixed(text) => (*text).to_owned(),
        FoldLabel::Text(text) => text.to_string(),
        FoldLabel::Collection {
            style,
            count,
            prefix,
        } => {
            use CollectionStyle::*;
            let keys = match style {
                JsonObject | YamlMapping => [Key::FoldKeyOne, Key::FoldKeyFew, Key::FoldKeyMany],
                JsonArray | YamlBlockSequence | YamlFlowSequence => {
                    [Key::FoldItemOne, Key::FoldItemFew, Key::FoldItemMany]
                }
            };
            let unit = plural(language, *count, keys);
            let (left, right) = match style {
                JsonObject => ("{ ", " }"),
                JsonArray => ("[ ", " ]"),
                YamlMapping => ("{", "}"),
                YamlBlockSequence => ("<", ">"),
                YamlFlowSequence => ("[", "]"),
            };
            format!(
                "{}{left}{count} {unit}{right}",
                prefix.as_deref().unwrap_or("")
            )
        }
        FoldLabel::Markdown { label, excerpt } => {
            let name = match label {
                MarkdownLabel::Heading(level) => return format!("h{level}: {excerpt}"),
                MarkdownLabel::OrderedList => Key::FoldOrderedList,
                MarkdownLabel::UnorderedList => Key::FoldUnorderedList,
                MarkdownLabel::Quote => Key::FoldQuote,
                MarkdownLabel::Table => Key::FoldTable,
            };
            format!("{}: {}", language.text(name), excerpt)
        }
    }
}

#[derive(Clone)]
struct Part {
    source: Range<usize>,
    glyphs: Range<usize>,
    rendered: Range<usize>,
    start_col: usize,
    end_col: usize,
    kind: PartKind,
}
#[derive(Clone)]
enum PartKind {
    Source {
        markdown: Option<(Arc<markdown::SourceMap>, usize)>,
    },
    Placeholder,
    Preview {
        bitmap: Option<super::color_preview::BitmapLayout>,
        boundaries: Arc<[msstudio_app::workspace::color_preview_value::SourceBoundary]>,
    },
}

/// One row only. Keep sparse segments, not the hidden text or one entry per
/// hidden byte. The Galley owns rendered fragments shared with existing UI.
pub(super) struct RowMap {
    pub last: usize,
    pub live: bool,
    pub height: f32,
    pub inset: f32,
    source: Range<usize>,
    parts: Vec<Part>,
}
impl RowMap {
    pub(super) fn range(&self) -> Range<usize> {
        self.source.clone()
    }
    /// Начала значений на реально видимых фрагментах. У свёртки виден
    /// только сам открывающий токен, но не значения скрытых потомков.
    pub(super) fn visible_value_starts(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        self.parts.iter().map(|part| match &part.kind {
            PartKind::Placeholder | PartKind::Preview { .. } => {
                part.source.start..(part.source.start + 1).min(part.source.end)
            }
            _ => part.source.clone(),
        })
    }
    fn to_display(part: &Part, byte: usize, rendered: &str) -> Option<usize> {
        if byte < part.source.start || byte > part.source.end {
            return None;
        }
        match &part.kind {
            PartKind::Placeholder => {
                if byte == part.source.start {
                    Some(part.glyphs.start)
                } else if byte == part.source.end {
                    Some(part.glyphs.end)
                } else {
                    None
                }
            }
            PartKind::Preview {
                boundaries,
                bitmap: None,
            } => {
                let relative = byte - part.source.start;
                let visible = boundaries
                    .partition_point(|b| usize::from(b.byte) < relative)
                    .min(boundaries.len() - 1);
                Some(part.glyphs.start + 1 + visible)
            }
            PartKind::Preview {
                bitmap: Some(_), ..
            } => {
                // Геометрия растровых глифов вычисляется отдельно, не по
                // невидимым пробелам, резервирующим место в текстовой строке.
                if byte == part.source.start {
                    Some(part.glyphs.start)
                } else if byte == part.source.end {
                    Some(part.glyphs.end)
                } else {
                    None
                }
            }
            PartKind::Source {
                markdown: Some((map, base)),
            } => Some(
                part.glyphs.start
                    + map
                        .cursor(byte)?
                        .saturating_sub(*base)
                        .min(part.glyphs.len()),
            ),
            PartKind::Source { markdown: None } => {
                let offset = byte - part.source.start;
                let text = &rendered[part.rendered.clone()];
                Some(part.glyphs.start + text.get(..offset)?.chars().count())
            }
        }
    }
    pub(super) fn cursor(&self, byte: usize, rendered: &str) -> Option<usize> {
        self.parts
            .iter()
            .find_map(|p| Self::to_display(p, byte, rendered))
    }
    pub(super) fn hit(&self, index: usize, rendered: &str) -> (usize, usize) {
        let Some(p) = self
            .parts
            .iter()
            .find(|p| index < p.glyphs.end && index >= p.glyphs.start)
            .or_else(|| self.parts.last())
        else {
            return (self.source.start, 1);
        };
        let local = index.saturating_sub(p.glyphs.start).min(p.glyphs.len());
        match &p.kind {
            PartKind::Placeholder => {
                if local * 2 < p.glyphs.len() {
                    (p.source.start, p.start_col)
                } else {
                    (p.source.end, p.end_col)
                }
            }
            PartKind::Preview { boundaries, .. } => {
                // Текстовый inlay имеет один пробел отступа с каждой стороны.
                let at = local.saturating_sub(1).min(boundaries.len() - 1);
                let boundary = boundaries[at];
                (
                    p.source.start + usize::from(boundary.byte),
                    p.start_col + usize::from(boundary.column),
                )
            }
            PartKind::Source {
                markdown: Some((map, base)),
            } => {
                let (byte, _) = map.source_at(*base + local);
                let byte = byte.clamp(p.source.start, p.source.end);
                map.boundary(byte).unwrap_or((byte, p.start_col))
            }
            PartKind::Source { markdown: None } => {
                let fragment = &rendered[p.rendered.clone()];
                let byte = fragment
                    .char_indices()
                    .map(|(i, _)| i)
                    .chain(std::iter::once(fragment.len()))
                    .nth(local)
                    .unwrap_or(fragment.len());
                (p.source.start + byte, p.start_col + local)
            }
        }
    }
    pub(super) fn raster_rect(&self, galley: &Galley, byte: usize) -> Option<Rect> {
        for p in &self.parts {
            let PartKind::Preview {
                bitmap: Some(bitmap),
                boundaries,
            } = &p.kind
            else {
                continue;
            };
            if byte < p.source.start || byte > p.source.end {
                continue;
            }
            let relative = byte - p.source.start;
            let index = boundaries
                .partition_point(|b| usize::from(b.byte) < relative)
                .min(boundaries.len() - 1);
            let mark = glyph_rects(galley, p.glyphs.clone(), Pos2::ZERO)
                .into_iter()
                .next()?;
            let x = bitmap.caret_x(mark, index)?;
            return Some(mark.with_min_x(x).with_max_x(x));
        }
        None
    }
    pub(super) fn raster_hit(
        &self,
        galley: &Galley,
        pointer: Pos2,
        origin: Pos2,
    ) -> Option<(usize, usize)> {
        for p in &self.parts {
            let PartKind::Preview {
                bitmap: Some(bitmap),
                boundaries,
            } = &p.kind
            else {
                continue;
            };
            for rect in glyph_rects(galley, p.glyphs.clone(), origin) {
                if rect.left() <= pointer.x && pointer.x <= rect.right() {
                    let boundary = *boundaries.get(bitmap.hit(rect, pointer.x))?;
                    return Some((
                        p.source.start + usize::from(boundary.byte),
                        p.start_col + usize::from(boundary.column),
                    ));
                }
            }
        }
        None
    }
    pub(super) fn source_glyph_index(&self, byte: usize, rendered: &str) -> Option<usize> {
        let part = self
            .parts
            .iter()
            .find(|p| p.source.contains(&byte) && matches!(p.kind, PartKind::Source { .. }))?;
        Self::to_display(part, byte, rendered).filter(|at| part.glyphs.contains(at))
    }
    pub(super) fn glyph(&self, index: usize, rendered: &str) -> Option<usize> {
        let p = self.parts.iter().find(|p| p.glyphs.contains(&index))?;
        match &p.kind {
            PartKind::Placeholder | PartKind::Preview { .. } => None,
            PartKind::Source {
                markdown: Some((map, base)),
            } => map
                .glyph_at(*base + index - p.glyphs.start)
                .filter(|at| p.source.contains(at)),
            _ => Some(self.hit(index, rendered).0),
        }
    }
    pub(super) fn placeholders(&self) -> impl Iterator<Item = (Range<usize>, Range<usize>)> + '_ {
        self.parts
            .iter()
            .filter(|p| matches!(p.kind, PartKind::Placeholder))
            .map(|p| (p.source.clone(), p.glyphs.clone()))
    }
    pub(super) fn decorate_previews(
        &self,
        painter: &Painter,
        galley: &Galley,
        origin: Pos2,
        row: Rect,
        palette: &EditorPalette,
    ) {
        let background = color(crate::theme::ISLAND_DARK.island);
        let foreground = color(palette.text);
        let mix = |a: u8, b: u8| (f32::from(a) * 0.92 + f32::from(b) * 0.08).round() as u8;
        let tint = egui::Color32::from_rgb(
            mix(background.r(), foreground.r()),
            mix(background.g(), foreground.g()),
            mix(background.b(), foreground.b()),
        );
        for part in self
            .parts
            .iter()
            .filter(|p| matches!(p.kind, PartKind::Preview { .. }))
        {
            for mark in glyph_rects(galley, part.glyphs.clone(), origin) {
                painter.rect_filled(
                    mark.with_min_y(row.top() + 2.)
                        .with_max_y(row.bottom() - 2.),
                    4.,
                    tint,
                );
            }
        }
    }
    pub(super) fn paint_previews(&self, painter: &Painter, galley: &Galley, origin: Pos2) {
        for part in &self.parts {
            if let PartKind::Preview {
                bitmap: Some(bitmap),
                ..
            } = &part.kind
            {
                for mark in glyph_rects(galley, part.glyphs.clone(), origin) {
                    bitmap.paint(painter, mark);
                }
            }
        }
    }
    pub(super) fn match_rects(
        &self,
        selected: Range<usize>,
        galley: &Galley,
        origin: Pos2,
        newline: f32,
    ) -> Vec<Rect> {
        let mut intervals: Vec<Range<usize>> = Vec::new();
        for p in &self.parts {
            let start = selected.start.max(p.source.start);
            let end = selected.end.min(p.source.end);
            if start >= end {
                continue;
            }
            let glyphs = match &p.kind {
                PartKind::Placeholder | PartKind::Preview { .. } => p.glyphs.clone(),
                _ => {
                    let Some(a) = Self::to_display(p, start, galley.text()) else {
                        continue;
                    };
                    let Some(b) = Self::to_display(p, end, galley.text()) else {
                        continue;
                    };
                    a..b
                }
            };
            if let Some(last) = intervals.last_mut().filter(|last| last.end >= glyphs.start) {
                last.end = last.end.max(glyphs.end);
            } else if !glyphs.is_empty() {
                intervals.push(glyphs);
            }
        }
        let mut rects = Vec::new();
        for range in intervals {
            rects.extend(glyph_rects(galley, range, origin));
        }
        if newline > 0. {
            let tail = galley.pos_from_cursor(galley.end());
            rects.push(Rect::from_min_size(
                origin + tail.min.to_vec2(),
                vec2(newline, tail.height()),
            ));
        }
        rects
    }
}

pub(super) fn glyph_rects(galley: &Galley, range: Range<usize>, origin: Pos2) -> Vec<Rect> {
    let mut at = 0;
    let mut rects = Vec::new();
    for row in &galley.rows {
        let count = row.char_count_excluding_newline().0;
        let left = range.start.max(at);
        let right = range.end.min(at + count);
        if left < right {
            let x1 = row.pos.x + row.x_offset(CharIndex(left - at));
            let x2 = row.pos.x + row.x_offset(CharIndex(right - at));
            rects.push(Rect::from_min_max(
                origin + vec2(x1, row.pos.y),
                origin + vec2(x2, row.pos.y + row.height()),
            ));
        }
        at += count;
        if at >= range.end {
            break;
        }
    }
    rects
}

fn byte_at(text: &str, chars: usize) -> usize {
    text.char_indices()
        .map(|(i, _)| i)
        .nth(chars)
        .unwrap_or(text.len())
}

fn append_fragment(job: &mut LayoutJob, original: &LayoutJob, bytes: Range<usize>) {
    for section in &original.sections {
        let start = bytes.start.max(section.byte_range.start.0);
        let end = bytes.end.min(section.byte_range.end.0);
        if start < end {
            job.append(
                &original.text[start..end],
                if start == section.byte_range.start.0 {
                    section.leading_space
                } else {
                    0.
                },
                section.format.clone(),
            );
            if let Some(last) = job.sections.last_mut() {
                last.wrap_indent = section.wrap_indent;
            }
        }
    }
}

/// Разделяем только подтверждённые значения; остальной текст и подсветка
/// сохраняются. Попадание в проекцию переводится в точную позицию
/// исходника и раскрывает значение для обычного редактирования.
fn inline_row(
    painter: &Painter,
    active: &EditorDocument,
    physical: usize,
    palette: &EditorPalette,
) -> Option<VisualLine> {
    let (cached, focused) = super::color_preview::row(painter.ctx(), active, physical)?;
    let doc = &active.document;
    let range = doc.line_range(physical);
    let primary = active.editor_buffer.as_ref()?.primary;
    let contains = |r: &Range<usize>, byte: usize| r.start <= byte && byte <= r.end;
    let values = cached.values().iter().filter(|value| {
        let r = range.start + value.range.start..range.start + value.range.end;
        !focused || (!contains(&r, primary.head) && !contains(&r, primary.anchor))
    });
    let mut values = values.peekable();
    values.peek()?;
    let typography = super::typography::Typography::from_context(painter.ctx());
    let original = typography.scale_job(document_layout(
        doc,
        &doc.text[range.clone()],
        range.start,
        palette,
        false,
    ));
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let mut map = RowMap {
        last: physical,
        live: false,
        height: typography.line_height(),
        inset: 0.,
        source: range.clone(),
        parts: Vec::new(),
    };
    let mut glyphs = 0;
    let mut cursor = 0;
    let mut push = |job: &LayoutJob, start_display: usize, local: Range<usize>, kind: PartKind| {
        let source = range.start + local.start..range.start + local.end;
        let count = job.text[start_display..].chars().count();
        map.parts.push(Part {
            start_col: doc.line_column(source.start).1,
            end_col: doc.line_column(source.end).1,
            source,
            glyphs: glyphs..glyphs + count,
            rendered: start_display..job.text.len(),
            kind,
        });
        glyphs += count;
    };
    for value in values {
        let start = job.text.len();
        if cursor < value.interior.start {
            append_fragment(&mut job, &original, cursor..value.interior.start);
            push(
                &job,
                start,
                cursor..value.interior.start,
                PartKind::Source { markdown: None },
            );
        }
        let start = job.text.len();
        let bitmap = value.append(painter, &mut job, typography);
        push(
            &job,
            start,
            value.interior.clone(),
            PartKind::Preview {
                bitmap,
                boundaries: value.boundaries.clone(),
            },
        );
        cursor = value.interior.end;
    }
    if cursor < range.len() {
        let start = job.text.len();
        append_fragment(&mut job, &original, cursor..range.len());
        push(
            &job,
            start,
            cursor..range.len(),
            PartKind::Source { markdown: None },
        );
    }
    // Растровая вставка резервирует полную высоту строки. Обычные
    // глифы и текстовые вставки центрируются внутри той же рамки,
    // иначе стандартный Align::BOTTOM сдвигает ключи и кавычки вниз.
    for section in &mut job.sections {
        section.format.valign = eframe::egui::Align::Center;
    }
    Some(VisualLine::folded(painter.layout_job(job), map))
}

/// Non-folded rows reuse the existing exact source or Markdown live path.
/// Only an effective collapsed row composes a new row from visible fragments.
pub(super) fn layout(
    painter: &Painter,
    active: &EditorDocument,
    row: usize,
    column: Option<usize>,
    live: Option<markdown::View>,
    palette: &EditorPalette,
    language: Localization,
) -> VisualLine {
    let source_row = physical(active, row);
    let ordinary = || {
        live.map_or_else(
            || {
                if let Some(inline) = inline_row(painter, active, source_row, palette) {
                    return inline;
                }
                VisualLine::layout(
                    painter,
                    &active.document,
                    source_row,
                    column,
                    palette,
                    active.epoch == 0,
                )
            },
            |view| view.layout(painter, &active.document, source_row, palette),
        )
    };
    let Some(projected) = projection(active).and_then(|p| p.row(snapshot(active)?, row)) else {
        return ordinary();
    };
    if !projected
        .parts()
        .any(|part| matches!(part, RowPart::Placeholder(_)))
    {
        return ordinary();
    }
    let doc = &active.document;
    let typography = super::typography::Typography::from_context(painter.ctx());
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let mut map = RowMap {
        last: projected.last,
        live: live.is_some(),
        height: typography.line_height(),
        inset: 0.,
        source: doc.line_range(projected.first).start..doc.line_range(projected.last).end,
        parts: Vec::new(),
    };
    let mut glyphs = 0;
    let mut live_source: Option<(usize, VisualLine)> = None;
    let mut vertical_padding = 0.;
    if let Some(view) = live {
        let line = view.layout(painter, doc, projected.first, palette);
        map.inset = line.layout_inset();
        vertical_padding = (line.height() - line.galley.size().y).max(0.);
        job.wrap.max_width = (view.width - map.inset * 2.).max(1.);
        live_source = Some((projected.first, line));
    }
    for part in projected.parts() {
        let start_display = job.text.len();
        let start_glyph = glyphs;
        let (source, kind) = match part {
            RowPart::Source(range) => {
                if let Some(view) = live {
                    let physical = doc.line_index(range.start);
                    if live_source
                        .as_ref()
                        .is_none_or(|(line, _)| *line != physical)
                    {
                        live_source =
                            Some((physical, view.layout(painter, doc, physical, palette)));
                    }
                    let base = &live_source.as_ref().expect("mapped live row").1;
                    if let Some(source_map) = base.markdown_map()
                        && let (Some(a), Some(b)) =
                            (source_map.cursor(range.start), source_map.cursor(range.end))
                    {
                        let text = base.galley.text();
                        append_fragment(
                            &mut job,
                            &base.galley.job,
                            byte_at(text, a)..byte_at(text, b),
                        );
                        (
                            range,
                            PartKind::Source {
                                markdown: Some((source_map.clone(), a)),
                            },
                        )
                    } else {
                        let raw = document_layout(
                            doc,
                            &doc.text[range.clone()],
                            range.start,
                            palette,
                            false,
                        );
                        let raw = typography.scale_job(raw);
                        append_fragment(&mut job, &raw, 0..raw.text.len());
                        (range, PartKind::Source { markdown: None })
                    }
                } else {
                    let physical = doc.line_index(range.start);
                    if let Some((_, spans)) = doc.markdown().and_then(|md| md.line(physical)) {
                        let base = doc.line_range(physical);
                        let raw = typography.scale_job(markdown::source_job(
                            &doc.text[base.clone()],
                            spans,
                            palette,
                        ));
                        append_fragment(
                            &mut job,
                            &raw,
                            range.start - base.start..range.end - base.start,
                        );
                    } else {
                        let raw = document_layout(
                            doc,
                            &doc.text[range.clone()],
                            range.start,
                            palette,
                            false,
                        );
                        let raw = typography.scale_job(raw);
                        append_fragment(&mut job, &raw, 0..raw.text.len());
                    }
                    (range, PartKind::Source { markdown: None })
                }
            }
            RowPart::Placeholder(region) => {
                job.append(
                    &label(language, &region.label),
                    0.,
                    TextFormat {
                        font_id: FontId::monospace(typography.font_size()),
                        color: color(palette.folded_text),
                        background: egui::Color32::TRANSPARENT,
                        ..Default::default()
                    },
                );
                (region.range(), PartKind::Placeholder)
            }
        };
        glyphs += job.text[start_display..].chars().count();
        let start_col = doc.line_column(source.start).1;
        let end_col = doc.line_column(source.end).1;
        map.parts.push(Part {
            source,
            glyphs: start_glyph..glyphs,
            rendered: start_display..job.text.len(),
            start_col,
            end_col,
            kind,
        });
    }
    let galley = painter.layout_job(job);
    if live.is_some() {
        map.height = (galley.size().y + vertical_padding).max(typography.line_height());
    }
    VisualLine::folded(galley, map)
}

pub(super) fn expand_action(active: &EditorDocument, range: Range<usize>) -> Option<Action> {
    let view = active.folding.as_ref()?;
    Some(Action::ExpandFold(
        active.id,
        active.epoch,
        active.generation,
        view.revision,
        u32::try_from(range.start).ok()?,
        u32::try_from(range.end).ok()?,
    ))
}

#[derive(Clone, Copy)]
pub(super) enum Marker {
    Collapsed,
    Top,
}
pub(super) struct Anchor {
    pub region: usize,
    pub marker: Marker,
    pub height: usize,
}

/// Default NewUI hides expanded-bottom markers. One marker per visual start
/// row: prefer collapsed, otherwise the smallest enclosing visible region.
pub(super) fn anchors(
    active: &EditorDocument,
    rows: Range<usize>,
) -> std::collections::BTreeMap<usize, Anchor> {
    let mut result = std::collections::BTreeMap::new();
    let Some(view) = active.folding.as_ref().filter(|view| view.current) else {
        return result;
    };
    if rows.is_empty() {
        return result;
    }
    let doc = &active.document;
    let first = physical(active, rows.start);
    let last = snapshot(active)
        .and_then(|snapshot| view.projection.row(snapshot, rows.end - 1))
        .map_or_else(|| physical(active, rows.end - 1), |row| row.last);
    let start = doc.line_range(first).start;
    let end = doc.line_range(last).end;
    let regions = view.index.regions();
    let mut cursor = regions.partition_point(|region| region.range().start < start);
    while let Some(region) = regions.get(cursor).filter(|r| r.range().start <= end) {
        let id = cursor;
        cursor += 1;
        let range = region.range();
        let collapsed = view.is_collapsed(region);
        if !collapsed {
            if let Some(hidden) = view.projection.hidden_at(range.start) {
                // Jump over arbitrarily many hidden nested anchors.
                cursor =
                    cursor.max(regions.partition_point(|r| r.range().start < hidden.range().end));
                continue;
            }
            if view
                .projection
                .hidden_at(range.start.saturating_add(1))
                .is_some()
            {
                continue;
            }
        }
        let first = doc.line_index(range.start);
        let last = doc.line_index(range.end);
        let a = view.projection.visual_row(first).unwrap_or(first);
        let b = view.projection.visual_row(last).unwrap_or(last);
        let height = b.saturating_sub(a);
        if !rows.contains(&a) {
            continue;
        }
        if result.get(&a).is_none_or(|old: &Anchor| {
            !matches!(old.marker, Marker::Collapsed) && (collapsed || height < old.height)
        }) {
            result.insert(
                a,
                Anchor {
                    region: id,
                    marker: if collapsed {
                        Marker::Collapsed
                    } else {
                        Marker::Top
                    },
                    height,
                },
            );
        }
    }
    result
}

pub(super) fn marker_action(active: &EditorDocument, anchor: &Anchor) -> Option<Action> {
    let view = active.folding.as_ref()?;
    if view.current {
        Some(Action::ToggleFold(
            active.id,
            active.epoch,
            active.generation,
            view.revision,
            view.index.token(),
            u32::try_from(anchor.region).ok()?,
        ))
    } else if matches!(anchor.marker, Marker::Collapsed) {
        expand_action(active, view.index.regions().get(anchor.region)?.range())
    } else {
        None
    }
}

/// Both ordinary visible suffixes and prefixes retain exact link identity.
pub(super) fn link_hit<'a>(
    visual: &VisualLine,
    links: &'a [Range<usize>],
    origin: Pos2,
    clip: Rect,
    pointer: Pos2,
) -> Option<super::links::LinkHit<'a>> {
    if !clip.contains(pointer) {
        return None;
    }
    if visual.fold_map().is_none() {
        return (!visual.is_markdown())
            .then(|| {
                super::links::hit(
                    &visual.galley,
                    visual.range().start,
                    links,
                    origin,
                    clip,
                    pointer,
                )
            })
            .flatten();
    }
    let byte = visual.glyph_byte(pointer, origin)?;
    let range = links
        .get(links.partition_point(|range| range.end <= byte))
        .filter(|range| range.contains(&byte))?;
    let rect = visual
        .range_rects(range.clone(), origin, 0.)
        .into_iter()
        .map(|rect| rect.intersect(clip))
        .find(|rect| rect.contains(pointer))?;
    Some(super::links::LinkHit { range, rect })
}

pub(super) fn row_range(active: &EditorDocument, row: usize) -> Option<Range<usize>> {
    let projected = projection(active)?.row(snapshot(active)?, row)?;
    Some(
        active.document.line_range(projected.first).start
            ..active.document.line_range(projected.last).end,
    )
}

#[derive(Clone)]
struct ScrollAnchor {
    owner: egui::Id,
    revision: msstudio::editor_engine::Revision,
    projection: Option<std::sync::Weak<FoldProjection>>,
    physical: usize,
    within: f32,
    live: bool,
}

pub(super) fn same_projection(
    a: &Option<std::sync::Weak<FoldProjection>>,
    b: &Option<std::sync::Weak<FoldProjection>>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.ptr_eq(b),
        _ => false,
    }
}

/// Preserve the previously visible physical line when folds change above it.
/// No prior document or galley is retained, and normal scrolling is untouched.
pub(super) fn restored_y(
    ui: &egui::Ui,
    active: &EditorDocument,
    owner: egui::Id,
    geometry: Option<&std::sync::Mutex<markdown::Geometry>>,
) -> Option<f32> {
    let model = active.editor_buffer.as_ref()?;
    let anchor = ui
        .ctx()
        .data(|d| d.get_temp::<ScrollAnchor>(egui::Id::unique("active-fold-scroll")))?;
    let current = projection(active).map(Arc::downgrade);
    if anchor.owner != owner
        || anchor.revision != model.revision
        || same_projection(&anchor.projection, &current)
        || anchor.live != geometry.is_some()
    {
        return None;
    }
    let row = visual(active, anchor.physical).min(row_count(active).saturating_sub(1));
    let top = geometry.map_or(
        row as f32 * super::typography::Typography::from_context(ui.ctx()).line_height(),
        |g| g.lock().unwrap().top(row),
    );
    Some((top + anchor.within + f32::from(super::viewport::CONTENT_TOP)).max(0.))
}

pub(super) fn remember_scroll(
    ui: &egui::Ui,
    active: &EditorDocument,
    owner: egui::Id,
    geometry: Option<&std::sync::Mutex<markdown::Geometry>>,
    offset: f32,
) {
    let Some(model) = active.editor_buffer.as_ref() else {
        return;
    };
    // Capture only when the file can actually fold (including expanded state).
    if active.folding.is_none() {
        ui.ctx()
            .data_mut(|d| d.remove::<ScrollAnchor>(egui::Id::unique("active-fold-scroll")));
        return;
    }
    let y = offset - f32::from(super::viewport::CONTENT_TOP);
    let (row, within) = if let Some(geometry) = geometry {
        let g = geometry.lock().unwrap();
        let row = g.row_at(y.max(0.));
        (row, y - g.top(row))
    } else {
        let row = (y.max(0.) / super::typography::Typography::from_context(ui.ctx()).line_height())
            .floor() as usize;
        let row = row.min(row_count(active).saturating_sub(1));
        (
            row,
            y - row as f32 * super::typography::Typography::from_context(ui.ctx()).line_height(),
        )
    };
    let anchor = ScrollAnchor {
        owner,
        revision: model.revision,
        projection: projection(active).map(Arc::downgrade),
        physical: physical(active, row),
        within,
        live: geometry.is_some(),
    };
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::unique("active-fold-scroll"), anchor));
}

pub(super) fn adjacent_boundary(
    active: &EditorDocument,
    at: usize,
    direction: i32,
) -> Option<usize> {
    let projection = projection(active)?;
    // hidden_at is a binary lookup, including arbitrary numbers of folds.
    let inside = if direction < 0 {
        at.checked_sub(1)?
    } else {
        at.checked_add(1)?
    };
    let range = projection.hidden_at(inside)?.range();
    if direction < 0 && range.end == at {
        Some(range.start)
    } else if direction > 0 && range.start == at {
        Some(range.end)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{localization::Localization, theme::ISLAND_DARK, ui::Studio};
    use eframe::egui::{Context, RawInput};

    #[test]
    fn collapsed_row_contains_exact_visible_suffix_and_atomic_source_mapping() {
        let ctx = Context::default();
        let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let source = "{ \"items\": [\n  1,\n  2\n], \"next\": \"ключ🚀\" }\n";
        let (mut workspace, mut active) =
            super::super::test_fixture::editor(source, "probe.json", true);
        let view = workspace.editor_folding(active.id).unwrap();
        let id = view
            .index
            .regions()
            .iter()
            .position(|r| {
                matches!(
                    r.label,
                    FoldLabel::Collection {
                        style: CollectionStyle::JsonArray,
                        ..
                    }
                )
            })
            .unwrap();
        assert!(workspace.toggle_editor_fold(
            active.id,
            active.epoch,
            active.generation,
            view.revision,
            view.index.token(),
            id
        ));
        active.folding = workspace.editor_folding(active.id);
        let range = active
            .folding
            .as_ref()
            .unwrap()
            .projection
            .effective_regions()
            .next()
            .unwrap()
            .range();
        assert_eq!(row_count(&active), 2);
        ctx.run_ui(RawInput::default(), |ui| {
            let line = layout(
                ui.painter(),
                &active,
                0,
                None,
                None,
                &ISLAND_DARK.editor,
                Localization::russian(),
            );
            let map = line.fold_map().unwrap();
            assert!(line.galley.text().contains("next"));
            assert!(line.galley.text().contains("ключ🚀"));
            assert_eq!(map.last, 3);
            let rendered = line.galley.text();
            let (placeholder, glyphs) = map.placeholders().next().unwrap();
            assert_eq!(placeholder, range);
            assert_eq!(map.hit(glyphs.start, rendered).0, range.start);
            assert_eq!(map.hit(glyphs.end - 1, rendered).0, range.end);
            assert!(map.glyph(glyphs.start, rendered).is_none());
            assert!(map.cursor(range.start + 1, rendered).is_none());
            let suffix = source.find("ключ🚀").unwrap();
            let index = map.cursor(suffix, rendered).unwrap();
            assert_eq!(map.hit(index, rendered).0, suffix);
            assert_eq!(map.glyph(index, rendered), Some(suffix));
            assert!(!line.range_rects(range.clone(), Pos2::ZERO, 0.).is_empty());
            let allocated =
                Rect::from_min_size(Pos2::ZERO, vec2(line.galley.size().x, line.height()));
            assert_eq!(
                line.unwrapped_row_band(allocated),
                Some(allocated.y_range())
            );
            assert!(map.source_glyph_index(range.start + 1, rendered).is_none());
            assert!(matches!(
                expand_action(&active, range.clone()),
                Some(Action::ExpandFold(..))
            ));
        })
        .drop_without_applying_deltas();
        assert_eq!(active.document.text.as_ref(), source);
        // Pending analysis may clear the whole FoldView at the same revision.
        ctx.run_ui(RawInput::default(), |ui| {
            let owner = egui::Id::unique("fold-scroll-regression");
            remember_scroll(ui, &active, owner, None, 12.);
            active.folding = None;
            assert!(restored_y(ui, &active, owner, None).is_some());
            remember_scroll(ui, &active, owner, None, 30.);
            assert!(restored_y(ui, &active, owner, None).is_none());
        })
        .drop_without_applying_deltas();
    }
}
