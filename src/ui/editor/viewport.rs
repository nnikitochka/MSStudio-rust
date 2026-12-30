//! Общая геометрия виртуальной текстовой поверхности. Только текущие
//! строки проходят раскладку; входной документ остаётся заимствованным.

use std::{ops::Range, sync::Arc};

use eframe::egui::{
    Align, Align2, FontId, Galley, Id, Layout, Margin, Painter, Pos2, Rect, ScrollArea, Ui, Vec2,
    pos2, scroll_area::ScrollAreaOutput, text::CCursor, vec2,
};

use crate::{
    theme::{EditorPalette, metrics},
    workspace::{PreviewText, TextSource},
};

use super::{color, document_layout, folding, gutter, markdown, scroll, scroll::IslandScrollArea};

pub(super) mod row_geometry;
pub(super) mod width;
use super::typography::Typography;

/// Для очень длинной строки оставляем ограниченный фрагмент вокруг позиции.
const MAX_PREVIEW_LINE_COLUMNS: usize = 8192;
const END_PADDING: f32 = 8.;
pub(super) const CONTENT_TOP: i8 = 6;
// Обычный минимум ScrollArea ограничиваем фактически видимой областью.
const MIN_SCROLL_HEIGHT: f32 = 64.;

pub(super) struct Viewport {
    pub(super) gutter: gutter::Gutter,
    pub(super) cell_width: f32,
    pub(super) typography: Typography,
    projection_metrics: Option<(usize, usize)>,
}

impl Viewport {
    pub(super) fn new(ui: &Ui, rect: Rect, line_count: usize, palette: &EditorPalette) -> Self {
        let typography = Typography::from_context(ui.ctx());
        let gutter = gutter::Gutter::new(ui, rect, line_count, palette);
        let cell_width = ui
            .painter()
            .layout_no_wrap(
                "M".into(),
                FontId::monospace(typography.font_size()),
                color(palette.text),
            )
            .size()
            .x;
        Self {
            gutter,
            cell_width,
            typography,
            projection_metrics: None,
        }
    }

    pub(super) fn project(&mut self, metrics: (usize, usize)) {
        self.projection_metrics = Some(metrics);
    }

    pub(super) fn scroller(
        &self,
        ui: &mut Ui,
        role: &'static str,
        owner: Id,
        saved_offset: Option<Vec2>,
    ) -> (Ui, ScrollArea) {
        scroll::section(
            ui,
            role,
            owner,
            self.gutter.content(),
            Layout::top_down(Align::Min),
            ScrollArea::both()
                .auto_shrink([false, false])
                .min_scrolled_height(MIN_SCROLL_HEIGHT.min(self.gutter.content().height().max(0.))),
            saved_offset,
        )
    }

    pub(super) fn show(
        &self,
        parent: &Ui,
        child: &mut Ui,
        area: ScrollArea,
        document: &PreviewText,
        content_width: f32,
        draw_rows: impl FnOnce(&mut Ui, Range<usize>),
    ) -> ScrollAreaOutput<()> {
        child.spacing_mut().item_spacing.y = 0.;
        area.content_margin(Margin {
            left: 0,
            right: 0,
            top: CONTENT_TOP,
            bottom: self.typography.bottom_inset(self.gutter.content().height()),
        })
        .show_island_rows(
            child,
            self.typography.line_height(),
            self.projection_metrics
                .map_or_else(|| document.line_count(), |(rows, _)| rows),
            |ui, rows| {
                self.gutter.forward_wheel(parent, ui);
                // Только extent текста, не rounded ширина viewport и не
                // доступная область клика пустого хвоста.
                ui.set_min_width(content_width);
                draw_rows(ui, rows);
            },
        )
    }

    pub(super) fn show_variable(
        &self,
        parent: &Ui,
        child: &mut Ui,
        area: ScrollArea,
        geometry: &std::sync::Mutex<row_geometry::Geometry>,
        content_width: f32,
        draw_rows: impl FnOnce(&mut Ui, Range<usize>),
    ) -> ScrollAreaOutput<()> {
        use eframe::egui::UiBuilder;
        child.spacing_mut().item_spacing.y = 0.;
        area.content_margin(Margin {
            left: 0,
            right: 0,
            top: CONTENT_TOP,
            bottom: self.typography.bottom_inset(self.gutter.content().height()),
        })
        .show_island_viewport(child, |ui, visible| {
            self.gutter.forward_wheel(parent, ui);
            let (first, last, top, total) = {
                let g = geometry.lock().unwrap();
                let first = g.row_at(visible.top());
                let last = (first
                    + (visible.height() / (16. * self.typography.factor())).ceil() as usize
                    + 3)
                .min(g.count());
                (first, last, g.top(first), g.total())
            };
            let base = ui.max_rect();
            let rect = base
                .with_min_y(base.top() + top)
                .with_max_y(base.top() + total);
            ui.scope_builder(UiBuilder::new().max_rect(rect), |content| {
                content.skip_ahead_auto_ids(first);
                content.set_min_width(content_width);
                draw_rows(content, first..last);
            });
            let total = geometry.lock().unwrap().total();
            // set_min_height здесь отсчитывал бы total от курсора после
            // нарисованных строк и создавал второй, ложный пустой документ.
            ui.expand_to_include_y(base.top() + total);
        })
    }

    pub(super) fn reveal_offset(
        &self,
        line: usize,
        visual_x: f32,
        line_count: usize,
        vertical_anchor: f32,
    ) -> Vec2 {
        let rect = self.gutter.content();
        // ScrollArea ограничивает offset только после раскладки. У конца файла
        // заранее ограничиваем reveal, чтобы даже первый кадр не вышел за EOF.
        let max_y = max_scroll_y(
            line_count as f32 * self.typography.line_height(),
            rect.height(),
            self.typography,
        );
        vec2(
            (visual_x - rect.width() * 0.4).max(0.),
            (line as f32 * self.typography.line_height() - rect.height() * vertical_anchor)
                .clamp(0., max_y),
        )
    }
}

/// Same actual extent for rendering, direct reveal and captured drag.
pub(super) fn content_height(
    rows_height: f32,
    viewport_height: f32,
    typography: Typography,
) -> f32 {
    f32::from(CONTENT_TOP) + rows_height + f32::from(typography.bottom_inset(viewport_height))
}

pub(super) fn max_scroll_y(rows_height: f32, viewport_height: f32, typography: Typography) -> f32 {
    (content_height(rows_height, viewport_height, typography) - viewport_height.max(0.)).max(0.)
}

/// At keyboard reveal the caret row must clear a possible floating bar,
/// not merely intersect the viewport at its last pixel.
pub(super) fn caret_bottom_clearance(viewport_height: f32, typography: Typography) -> f32 {
    f32::from(
        typography
            .bottom_inset(viewport_height)
            .min(metrics::PANEL_BOTTOM_INSET),
    )
}

/// Зона пустого хвоста нужна для клика и выделения, но не должна
/// расширять ScrollArea. Размещаем только высоту строки.
pub(super) fn document_row(
    ui: &mut Ui,
    width: f32,
    height: f32,
    sense: eframe::egui::Sense,
) -> (Rect, eframe::egui::Response) {
    let (id, rect) = ui.allocate_space(vec2(0., height));
    let rect = rect.with_max_x(ui.clip_rect().right().max(rect.left() + width));
    (rect, ui.interact(rect, id, sense))
}

/// Реально оставшаяся видимая текстовая область ниже последней
/// нарисованной строки. Никакого дополнительного extent/прокрутки.
pub(super) fn eof_tail(
    bottom: Option<f32>,
    inner: Rect,
    content_size: Vec2,
    visible: Rect,
) -> Option<Rect> {
    let bottom = bottom?;
    let mut rect = inner.intersect(visible);
    rect.min.y = rect.min.y.max(bottom);
    // Плавающие полосы не уменьшают inner_rect. Та же зарезервированная
    // область, что при hit-test PRIMARY/middle paste.
    let strip = metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET;
    if content_size.y > inner.height() {
        rect.max.x = rect.max.x.min(inner.right() - strip);
    }
    if content_size.x > inner.width() {
        rect.max.y = rect.max.y.min(inner.bottom() - strip);
    }
    rect.is_positive().then_some(rect)
}

fn full_rows(document: &PreviewText) -> bool {
    matches!(&document.text, TextSource::Buffer(_))
}

fn text_inset() -> f32 {
    f32::from(gutter::TEXT_INSET)
}

/// Раскладка одной логической строки или окна внутри неё. Галлея —
/// визуализация, но все адреса в API остаются байтами исходного документа.
#[derive(Clone)]
pub(super) struct VisualLine {
    pub(super) galley: Arc<Galley>,
    offset: usize,
    plain_height: f32,
    first_column: usize,
    clipped_right: bool,
    folded: Option<Arc<folding::RowMap>>,
    markdown: Option<(
        Arc<markdown::SourceMap>,
        msstudio::markdown::Block,
        f32,
        f32,
    )>,
    task: Option<(usize, char, usize)>,
    table: Option<Arc<markdown::TableVisual>>,
}

impl VisualLine {
    pub(super) fn layout(
        painter: &Painter,
        document: &PreviewText,
        line: usize,
        focus_column: Option<usize>,
        palette: &EditorPalette,
        demo: bool,
    ) -> Self {
        Self::layout_source(painter, document, line, focus_column, palette, demo, true)
    }

    pub(super) fn layout_source(
        painter: &Painter,
        document: &PreviewText,
        line: usize,
        focus_column: Option<usize>,
        palette: &EditorPalette,
        demo: bool,
        grouped: bool,
    ) -> Self {
        let physical = line;
        let range = document.line_range(line);
        let line = &document.text[range.clone()];
        let (first_column, source, clipped_right, byte) = if full_rows(document) {
            // Workspace допускает к редактированию только ограниченные
            // строки. Не срезаем их по положению каретки: один настоящий
            // X нужен для scrollbar, выбора и hit-test на всей строке.
            (0, line, false, 0)
        } else {
            let first_column = focus_column.map_or(0, window_start);
            // У длинного read-only preview оставляем прежнее ограниченное
            // окно; обычную строку, помещающуюся в него, не обрезаем.
            let first_column =
                if first_column != 0 && line.chars().nth(MAX_PREVIEW_LINE_COLUMNS).is_none() {
                    0
                } else {
                    first_column
                };
            let (source, clipped_right, byte) = window(line, first_column);
            (first_column, source, clipped_right, byte)
        };
        let offset = range.start + byte;
        let job = if first_column == 0
            && !clipped_right
            && let Some((_, spans)) = document
                .markdown()
                .and_then(|md| md.line(document.line_index(offset)))
        {
            markdown::source_job(source, spans, palette)
        } else {
            document_layout(document, source, offset, palette, demo)
        };
        let typography = Typography::from_context(painter.ctx());
        let job = typography.scale_job(job);
        if grouped
            && full_rows(document)
            && first_column == 0
            && !clipped_right
            && super::numeric_preview::enabled(painter.ctx())
            && let Some(visual) = folding::grouped_line(painter, document, physical, &job)
        {
            return visual;
        }
        let galley = painter.layout_job(job);
        Self {
            galley,
            offset,
            plain_height: typography.line_height(),
            first_column,
            clipped_right,
            folded: None,
            markdown: None,
            task: None,
            table: None,
        }
    }

    pub(super) fn markdown(
        galley: Arc<Galley>,
        map: markdown::SourceMap,
        block: msstudio::markdown::Block,
        height: f32,
        inset: f32,
        task: Option<(usize, char, usize)>,
    ) -> Self {
        Self {
            offset: map.range().start,
            plain_height: height,
            galley,
            first_column: 0,
            clipped_right: false,
            folded: None,
            markdown: Some((Arc::new(map), block, height, inset)),
            task,
            table: None,
        }
    }

    pub(super) fn folded(galley: Arc<Galley>, map: folding::RowMap) -> Self {
        Self {
            offset: map.range().start,
            plain_height: map.height,
            galley,
            first_column: 0,
            clipped_right: false,
            folded: Some(Arc::new(map)),
            markdown: None,
            task: None,
            table: None,
        }
    }

    pub(super) fn markdown_map(&self) -> Option<&Arc<markdown::SourceMap>> {
        self.markdown.as_ref().map(|(map, _, _, _)| map)
    }

    pub(super) fn fold_map(&self) -> Option<&folding::RowMap> {
        self.folded.as_deref()
    }
    pub(super) fn is_mapped(&self) -> bool {
        self.is_markdown() || self.folded.is_some()
    }
    pub(super) fn last_source_row(&self, first: usize) -> usize {
        self.folded.as_ref().map_or(first, |m| m.last)
    }

    pub(super) fn with_table(mut self, table: markdown::TableVisual) -> Self {
        self.table = Some(Arc::new(table));
        self
    }

    pub(super) fn task_rect(&self, origin: Pos2) -> Option<(Rect, usize, char)> {
        let (at, ch, start) = self.task?;
        let (map, _, _, _) = self.markdown.as_ref()?;
        let index = map.cursor(start)?;
        let left = self.galley.pos_from_cursor(CCursor::new(index));
        let right = self.galley.pos_from_cursor(CCursor::new(index + 1));
        let rect = Rect::from_min_max(
            origin + left.min.to_vec2(),
            origin + vec2(right.left(), left.bottom()),
        );
        (rect.is_positive()).then_some((rect, at, ch))
    }

    pub(super) fn height(&self) -> f32 {
        self.folded.as_ref().map_or_else(
            || {
                self.markdown
                    .as_ref()
                    .map_or(self.plain_height, |(_, _, h, _)| *h)
            },
            |map| map.height,
        )
    }
    pub(super) fn is_markdown(&self) -> bool {
        self.markdown.is_some() || self.folded.as_ref().is_some_and(|map| map.live)
    }

    pub(super) fn range(&self) -> Range<usize> {
        self.folded.as_ref().map_or_else(
            || {
                self.markdown.as_ref().map_or_else(
                    || self.offset..self.offset + self.galley.text().len(),
                    |(m, _, _, _)| m.range(),
                )
            },
            |map| map.range(),
        )
    }

    pub(super) fn first_fragment(&self) -> bool {
        self.first_column == 0
    }

    fn inset(&self, cell_width: f32) -> f32 {
        if let Some(map) = &self.folded {
            return if map.live { map.inset } else { text_inset() };
        }
        if let Some((_, _, _, inset)) = &self.markdown {
            return *inset;
        }
        text_inset()
            + if self.first_fragment() {
                0.
            } else {
                cell_width + 4.
            }
    }

    pub(super) fn width(&self, cell_width: f32) -> f32 {
        self.inset(cell_width)
            + self
                .table
                .as_ref()
                .map_or(self.galley.size().x, |t| t.width.max(self.galley.size().x))
            + END_PADDING
    }

    pub(super) fn origin(&self, row: Rect, cell_width: f32) -> Pos2 {
        row.left_center() + vec2(self.inset(cell_width), -self.galley.size().y * 0.5)
    }

    /// Обычная строка редактора включает межстрочный шаг. У live Markdown
    /// фактические подстроки и поля блока остаются в собственной раскладке.
    pub(super) fn unwrapped_row_band(&self, row: Rect) -> Option<eframe::egui::Rangef> {
        (!self.is_markdown() && self.galley.rows.len() == 1).then(|| row.y_range())
    }

    /// Относительный X по реальным позициям глифов, не по средней ширине.
    /// Координаты вне окна (или внутри UTF-8 символа) не подменяют конец строки.
    pub(super) fn local_x(&self, byte: usize) -> Option<f32> {
        Some(self.local_rect(byte)?.left())
    }

    pub(super) fn local_rect(&self, byte: usize) -> Option<Rect> {
        let index = if let Some(map) = &self.folded {
            if let Some(rect) = map.raster_rect(&self.galley, byte) {
                return Some(rect);
            }
            map.cursor(byte, self.galley.text())?
        } else if let Some((map, _, _, _)) = &self.markdown {
            map.cursor(byte)?
        } else {
            let source = self.galley.text();
            let at = byte.checked_sub(self.offset)?;
            if !source.is_char_boundary(at) {
                return None;
            }
            source[..at].chars().count()
        };
        let mut cursor = CCursor::new(index);
        cursor.prefer_next_row = self.is_markdown();
        Some(self.galley.pos_from_cursor(cursor))
    }

    pub(super) fn layout_inset(&self) -> f32 {
        self.folded.as_ref().map_or_else(
            || self.markdown.as_ref().map_or(0., |(_, _, _, inset)| *inset),
            |map| if map.live { map.inset } else { 0. },
        )
    }
    pub(super) fn caret_y(&self, byte: usize) -> f32 {
        (self.height() - self.galley.size().y) * 0.5
            + self.local_rect(byte).map_or(0., |r| r.center().y)
    }

    fn shaped_glyph_at(&self, pointer: Pos2, origin: Pos2) -> Option<usize> {
        let local = pointer - origin;
        let mut offset = 0;
        for row in &self.galley.rows {
            if row.min_y() <= local.y && local.y < row.max_y() {
                let index = row.glyphs.iter().position(|glyph| {
                    let left = row.pos.x + glyph.pos.x;
                    left <= local.x && local.x < left + glyph.advance_width
                })?;
                return Some(offset + index);
            }
            offset += row.char_count_including_newline().0;
        }
        None
    }

    pub(super) fn number_at_separator(&self, pointer: Pos2, origin: Pos2) -> Option<Range<usize>> {
        self.fold_map()?
            .number_at_separator(self.shaped_glyph_at(pointer, origin)?)
    }

    pub(super) fn glyph_byte(&self, pointer: Pos2, origin: Pos2) -> Option<usize> {
        if let Some(map) = &self.folded {
            return map.glyph(self.shaped_glyph_at(pointer, origin)?, self.galley.text());
        }
        let (map, _, _, _) = self.markdown.as_ref()?;
        if self
            .table
            .as_ref()
            .is_some_and(|t| t.padding_hit(pointer.x - origin.x).is_some())
        {
            return None;
        }
        let local = pointer - origin;
        let mut offset = 0;
        for (row_index, row) in self.galley.rows.iter().enumerate() {
            if row.min_y() <= local.y && local.y < row.max_y() {
                let found = row.glyphs.iter().enumerate().find(|(_, glyph)| {
                    let left = row.pos.x + glyph.pos.x;
                    left <= local.x && local.x < left + glyph.advance_width
                });
                let index = if let Some((index, _)) = found {
                    index
                } else if self.table.is_none()
                    && row_index + 1 == self.galley.rows.len()
                    && local.x >= row.pos.x + row.size.x
                {
                    // Same end-of-line selection as the raw editor, but
                    // only actual visible text, never a hidden closer.
                    row.glyphs.iter().rposition(|g| !g.chr.is_whitespace())?
                } else {
                    return None;
                };
                let byte = map.glyph_at(offset + index)?;
                if self
                    .table
                    .as_ref()
                    .and_then(|t| t.cell_range(local.x))
                    .is_some_and(|cell| !cell.contains(&byte))
                {
                    return None;
                }
                return Some(byte);
            }
            offset += row.char_count_excluding_newline().0;
        }
        None
    }

    /// Range rectangles in each shaped row. Used by find and selection so
    /// wrapping and concealed syntax never borrow raw-source Galley indices.
    pub(super) fn range_rects(
        &self,
        selected: Range<usize>,
        origin: Pos2,
        newline: f32,
    ) -> Vec<Rect> {
        if let Some(map) = &self.folded {
            return map.match_rects(selected, &self.galley, origin, newline);
        }
        let Some((map, _, _, _)) = &self.markdown else {
            return Vec::new();
        };
        let Some(start) = map.cursor(selected.start) else {
            return Vec::new();
        };
        let Some(end) = map.cursor(selected.end) else {
            return Vec::new();
        };
        let mut result = Vec::new();
        let mut at = 0;
        for (i, row) in self.galley.rows.iter().enumerate() {
            let count = row.char_count_excluding_newline().0;
            let left = start.max(at);
            let right = end.min(at + count);
            let tail = if i + 1 == self.galley.rows.len() {
                newline
            } else {
                0.
            };
            if left < right || (left == right && right == at + count && end >= right && tail > 0.) {
                let x1 = row.pos.x + row.x_offset(eframe::egui::epaint::text::CharIndex(left - at));
                let x2 = row.pos.x
                    + row.x_offset(eframe::egui::epaint::text::CharIndex(right - at))
                    + tail;
                result.push(Rect::from_min_max(
                    origin + vec2(x1, row.pos.y),
                    origin + vec2(x2, row.pos.y + row.height()),
                ));
            }
            at += count;
        }
        result
    }

    /// Общая подложка визуальных фрагментов до выделения и текста.
    /// Закреплённые строки и строки вне IME-вставки используют тот же слой.
    pub(super) fn decorate_inline_previews(&self, painter: &Painter, row: Rect) {
        self.inline_backdrop(painter, row, None);
    }

    pub(super) fn list_edges(&self) -> Option<(f32, f32)> {
        let (left, right) = self.folded.as_ref()?.list_edges(&self.galley)?;
        Some((self.inset(0.) + left, self.inset(0.) + right))
    }

    pub(super) fn source_edges(
        &self,
        doc: &PreviewText,
        literal: &Range<usize>,
        cell_width: f32,
    ) -> Option<(f32, f32)> {
        let visible = self.range();
        if literal.start < visible.start || literal.end > visible.end {
            return None;
        }
        let x = |byte| self.source_caret_x(byte, doc.line_column(byte).1, cell_width);
        let (left, right) = (x(literal.start)?, x(literal.end)?);
        (left <= right).then_some((left, right))
    }

    fn inline_backdrop(&self, painter: &Painter, row: Rect, list: Option<&Range<usize>>) {
        if let Some(map) = self.folded.as_ref() {
            map.decorate_previews(painter, &self.galley, self.origin(row, 0.), row, list);
        }
    }

    pub(super) fn decorate(&self, painter: &Painter, row: Rect, list: Option<&Range<usize>>) {
        self.inline_backdrop(painter, row, list);
        if let Some(table) = &self.table {
            table.paint(painter, row, self.layout_inset());
        } else if let Some((_, block, _, _)) = &self.markdown
            && (*block != msstudio::markdown::Block::Rule || self.galley.text().trim().is_empty())
        {
            markdown::decorate(painter, *block, row);
        }
    }

    pub(super) fn source_caret_x(
        &self,
        byte: usize,
        column: usize,
        cell_width: f32,
    ) -> Option<f32> {
        if self.folded.is_some() {
            Some(self.inset(cell_width) + self.local_x(byte)?)
        } else {
            self.caret_x(column, cell_width)
        }
    }

    /// Координата для прежнего 1-based caret представления в Workspace.
    pub(super) fn caret_x(&self, column: usize, cell_width: f32) -> Option<f32> {
        let index = column.checked_sub(self.first_column + 1)?;
        let index = if let Some((map, _, _, _)) = &self.markdown {
            map.column_cursor(index)?
        } else {
            byte_at_index(self.galley.text(), index)?;
            index
        };
        let mut cursor = CCursor::new(index);
        cursor.prefer_next_row = self.is_markdown();
        Some(self.inset(cell_width) + self.galley.pos_from_cursor(cursor).left())
    }

    /// Ближайшая вставочная позиция в показанном фрагменте. За краем
    /// возвращается граница *окна*, не скрытый конец логической строки.
    /// Результат: абсолютный байт и 1-based колонка старого Workspace.
    pub(super) fn hit(&self, pointer: Pos2, origin: Pos2) -> (usize, usize) {
        if let Some(map) = &self.folded {
            if let Some(hit) = map.gap_hit(&self.galley, pointer, origin) {
                return hit;
            }
            if let Some(hit) = map.raster_hit(&self.galley, pointer, origin) {
                return hit;
            }
            return map.hit(
                self.galley.cursor_from_pos(pointer - origin).index.0,
                self.galley.text(),
            );
        }
        if let Some((map, _, _, _)) = &self.markdown {
            if let Some(at) = self
                .table
                .as_ref()
                .and_then(|t| t.padding_hit(pointer.x - origin.x))
                && let Some(hit) = map.boundary(at)
            {
                return hit;
            }
            let mapped = map.source_at(self.galley.cursor_from_pos(pointer - origin).index.0);
            if let Some(cell) = self
                .table
                .as_ref()
                .and_then(|t| t.cell_range(pointer.x - origin.x))
            {
                return map
                    .boundary(mapped.0.clamp(cell.start, cell.end))
                    .unwrap_or(mapped);
            }
            return mapped;
        }
        let source = self.galley.text();
        let index = if source.is_empty() || pointer.x < origin.x {
            0
        } else {
            self.galley.cursor_from_pos(pointer - origin).index.0
        };
        let (byte, index) = byte_at_index(source, index).map_or_else(
            || (source.len(), source.chars().count()),
            |byte| (byte, index),
        );
        (self.offset + byte, self.first_column + index + 1)
    }

    pub(super) fn paint(
        &self,
        painter: &Painter,
        origin: Pos2,
        row: Rect,
        palette: &EditorPalette,
        hovered_symbol: Option<Rect>,
    ) {
        let ellipsis = |x, align| {
            painter.text(
                pos2(x, row.center().y),
                align,
                "…",
                FontId::monospace(Typography::from_context(painter.ctx()).font_size()),
                color(palette.comment),
            );
        };
        if !self.first_fragment() {
            ellipsis(origin.x - 4., Align2::RIGHT_CENTER);
        }
        if self.clipped_right {
            ellipsis(origin.x + self.galley.size().x + 4., Align2::LEFT_CENTER);
        }
        let display = self.folded.as_ref().map_or_else(
            || self.galley.clone(),
            |map| {
                map.native_mask
                    .display(painter, origin, &self.galley, map.range().start)
            },
        );
        if let Some(link) = hovered_symbol {
            // Paint each glyph once. Drawing a blue copy over antialiased
            // source text would thicken the name while Ctrl is held.
            let clip = painter.clip_rect();
            for slice in [clip.with_max_x(link.left()), clip.with_min_x(link.right())] {
                if slice.is_positive() {
                    painter.with_clip_rect(slice).galley(
                        origin,
                        display.clone(),
                        color(palette.text),
                    );
                }
            }
            painter
                .with_clip_rect(link)
                .galley_with_override_text_color(origin, display.clone(), color(palette.link));
        } else {
            painter.galley(origin, display.clone(), color(palette.text));
        }
        if let Some(map) = &self.folded {
            map.paint_previews(painter, &self.galley, origin);
        }
        if let Some((rect, _, ch)) = self.task_rect(origin) {
            markdown::paint_task(painter, rect, ch);
        }
    }
}

fn byte_at_index(source: &str, index: usize) -> Option<usize> {
    source
        .char_indices()
        .map(|(byte, _)| byte)
        .chain(std::iter::once(source.len()))
        .nth(index)
}

fn window_start(column: usize) -> usize {
    let index = column.saturating_sub(1);
    if index >= MAX_PREVIEW_LINE_COLUMNS - msstudio::config_search::MAX_QUERY_CHARS {
        index.saturating_sub(MAX_PREVIEW_LINE_COLUMNS / 2)
    } else {
        0
    }
}

fn window(line: &str, start_column: usize) -> (&str, bool, usize) {
    let start = byte_at_index(line, start_column).unwrap_or(line.len());
    let remaining = &line[start..];
    let end = byte_at_index(remaining, MAX_PREVIEW_LINE_COLUMNS).unwrap_or(remaining.len());
    (&remaining[..end], end < remaining.len(), start)
}

/// Ограничивает X реальной шириной: не рисуем за новой границей при resize
/// или правке файла. Запрошенная навигация имеет приоритет над сохранённой.
pub(super) fn apply_requested_offset(
    ui: &Ui,
    mut scroll: ScrollArea,
    (role, owner): (&'static str, Id),
    saved: Option<Vec2>,
    mut requested: Option<Vec2>,
    max_x: Option<f32>,
) -> ScrollArea {
    if let Some(max_x) = max_x {
        if let Some(offset) = &mut requested {
            offset.x = offset.x.clamp(0., max_x);
        } else {
            let current =
                eframe::egui::scroll_area::State::load(ui.ctx(), scroll::state_id(role, owner))
                    .map_or(saved.unwrap_or_default().x, |state| {
                        state.clamped_offset().x
                    });
            if current > max_x || max_x == 0. {
                scroll = scroll.horizontal_scroll_offset(current.clamp(0., max_x));
            }
        }
    }
    if let Some(offset) = requested {
        scroll = scroll.scroll_offset(offset);
    }
    scroll
}

#[cfg(test)]
mod tests;
