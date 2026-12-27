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

    pub(super) fn show_markdown(
        &self,
        parent: &Ui,
        child: &mut Ui,
        area: ScrollArea,
        geometry: &std::sync::Mutex<markdown::Geometry>,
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
                content.set_min_width(self.gutter.content().width());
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
        let galley = painter.layout_job(typography.scale_job(job));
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

    pub(super) fn glyph_byte(&self, pointer: Pos2, origin: Pos2) -> Option<usize> {
        if let Some(map) = &self.folded {
            let local = pointer - origin;
            let mut offset = 0;
            for row in &self.galley.rows {
                if row.min_y() <= local.y && local.y < row.max_y() {
                    let index = row.glyphs.iter().position(|glyph| {
                        let left = row.pos.x + glyph.pos.x;
                        left <= local.x && local.x < left + glyph.advance_width
                    })?;
                    return map.glyph(offset + index, self.galley.text());
                }
                offset += row.char_count_including_newline().0;
            }
            return None;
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

    pub(super) fn decorate(&self, painter: &Painter, row: Rect) {
        if let Some(map) = &self.folded {
            map.decorate_previews(
                painter,
                &self.galley,
                self.origin(row, 0.),
                row,
                &crate::theme::ISLAND_DARK.editor,
            );
        }
        if let Some(table) = &self.table {
            table.paint(painter, row, self.layout_inset());
            return;
        }
        if let Some((_, block, _, _)) = &self.markdown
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
        painter.galley(origin, self.galley.clone(), color(palette.text));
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

#[cfg(test)]
mod tests {
    use crate::ui::test_support::HeadlessContextExt;
    use std::path::Path;

    use eframe::egui::{Context, RawInput, Sense, ViewportId};

    use crate::{localization::Localization, theme::ISLAND_DARK, ui::Studio};

    use super::*;

    #[test]
    fn eof_tail_uses_actual_last_row_and_excludes_gutter_and_floating_bars() {
        let inner = Rect::from_min_max(pos2(80., 30.), pos2(420., 300.));
        let clip = Rect::from_min_max(pos2(85., 35.), pos2(400., 290.));
        let strip = metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET;
        assert!(eof_tail(None, inner, vec2(100., 40.), clip).is_none());
        assert!(eof_tail(Some(300.), inner, vec2(100., 400.), clip).is_none());
        let ordinary = eof_tail(Some(76.), inner, vec2(100., 45.), clip).unwrap();
        assert_eq!(ordinary, clip.with_min_y(76.));
        let wrapped_bottom = 156.;
        let scrolling = eof_tail(Some(wrapped_bottom), inner, vec2(700., 500.), inner).unwrap();
        assert_eq!(scrolling.min, pos2(80., wrapped_bottom));
        assert_eq!(
            scrolling.max,
            pos2(inner.right() - strip, inner.bottom() - strip)
        );
        assert!(!scrolling.contains(pos2(60., 250.)));
        assert!(!scrolling.contains(pos2(300., 299.)));
        assert!(!scrolling.contains(pos2(419., 200.)));
    }

    #[test]
    fn scrolling_to_real_bottom_keeps_last_row_and_blank_hit_above_horizontal_bar() {
        let doc = PreviewText::for_path("long line\n".repeat(90), Path::new("x.yml"));
        for scale in [1., 1.25, 2.] {
            for viewport_height in [260., 35.] {
                frame(scale, |ui| {
                    let rect = Rect::from_min_size(pos2(20., 25.), vec2(440., viewport_height));
                    let viewport = Viewport::new(ui, rect, doc.line_count(), &ISLAND_DARK.editor);
                    let height = viewport.gutter.content().height();
                    let rows_height = doc.line_count() as f32 * metrics::EDITOR_LINE_HEIGHT;
                    let maximum =
                        max_scroll_y(rows_height, height, Typography::from_context(ui.ctx()));
                    let (mut child, area) =
                        viewport.scroller(ui, "test-bottom-inset", Id::unique("bottom-test"), None);
                    let mut last = None;
                    let output = viewport.show(
                        ui,
                        &mut child,
                        area.scroll_offset(vec2(0., maximum)),
                        &doc,
                        900.,
                        |content, rows| {
                            for index in rows {
                                let (row, _) = document_row(
                                    content,
                                    900.,
                                    metrics::EDITOR_LINE_HEIGHT,
                                    Sense::click_and_drag(),
                                );
                                if index + 1 == doc.line_count() {
                                    last = Some(row.bottom());
                                }
                            }
                        },
                    );
                    let end = last.expect("last actual row is rendered at the new scroll end");
                    assert!(
                        (output.content_size.y
                            - content_height(
                                rows_height,
                                height,
                                Typography::from_context(ui.ctx())
                            ))
                        .abs()
                            <= 1.1
                    );
                    assert!((output.state.clamped_offset().y - maximum).abs() <= 1.1);
                    assert!(
                        (output.inner_rect.bottom()
                            - end
                            - f32::from(scroll::editor_bottom_inset(height)))
                        .abs()
                            <= 1.5,
                        "scale {scale}, viewport {height}"
                    );
                    assert!((output.inner_rect.height() - height).abs() <= 1.1);
                    assert!(output.content_size.x > output.inner_rect.width());
                    let tail = eof_tail(
                        Some(end),
                        output.inner_rect,
                        output.content_size,
                        viewport.gutter.content(),
                    )
                    .unwrap();
                    assert!((tail.top() - end).abs() <= 0.01);
                    assert!(tail.bottom() < output.inner_rect.bottom());
                });
            }
        }
    }

    fn frame(scale: f32, draw: impl FnMut(&mut Ui)) {
        let context = Context::default();
        let _studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(580., 340.))),
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(scale);
        context
            .run_headless_ui(input, draw)
            .drop_without_applying_deltas();
    }

    #[test]
    fn editor_text_scale_changes_glyphs_rows_and_hit_geometry_without_ui_zoom() {
        use msstudio::appearance::AppearanceScale;
        let doc = PreviewText::for_path("key: -1\nsecond: true".into(), Path::new("x.yml"));
        frame(1., |ui| {
            let rect = Rect::from_min_size(pos2(20., 25.), vec2(440., 260.));
            let original = Viewport::new(ui, rect, doc.line_count(), &ISLAND_DARK.editor);
            let line = VisualLine::layout(ui.painter(), &doc, 0, None, &ISLAND_DARK.editor, false);
            let zoom = ui.ctx().zoom_factor();
            Typography::apply(ui.ctx(), AppearanceScale::Percent150);
            let scaled = Viewport::new(ui, rect, doc.line_count(), &ISLAND_DARK.editor);
            let big = VisualLine::layout(ui.painter(), &doc, 0, None, &ISLAND_DARK.editor, false);
            assert_eq!(ui.ctx().zoom_factor(), zoom);
            assert_eq!(line.height(), 22.);
            assert_eq!(big.height(), 33.);
            assert!(scaled.cell_width > original.cell_width * 1.4);
            assert!(big.galley.size().x > line.galley.size().x * 1.4);
            assert_eq!(big.galley.job.sections[0].format.font_id.size, 19.5);
            let row = Rect::from_min_size(scaled.gutter.content().min, vec2(400., big.height()));
            let origin = big.origin(row, scaled.cell_width);
            let at = big.local_rect(5).unwrap();
            assert_eq!(big.hit(origin + at.left_center().to_vec2(), origin).0, 5);
            assert!(
                scaled.reveal_offset(50, 0., 100, 0.4).y
                    > original.reveal_offset(50, 0., 100, 0.4).y
            );
        });
    }

    #[test]
    fn shaped_coordinates_are_absolute_bytes_even_with_tabs_and_fallback() {
        let document = PreviewText::for_path(
            "# Заголовок\r\nemoji: Ж\t🚀!\r\n".into(),
            Path::new("test.yml"),
        );
        let palette = &ISLAND_DARK.editor;
        for scale in [1., 1.25, 1.75] {
            frame(scale, |ui| {
                let row = Rect::from_min_size(pos2(19.2, 73.6), vec2(220., 22.));
                let visual = VisualLine::layout(ui.painter(), &document, 1, None, palette, false);
                let origin = visual.origin(row, 8.);
                assert_eq!(&document.text[visual.range()], "emoji: Ж\t🚀!");
                for (column, expected) in document
                    .line(1)
                    .char_indices()
                    .map(|(byte, _)| byte)
                    .chain(std::iter::once(document.line(1).len()))
                    .enumerate()
                {
                    let byte = visual.range().start + expected;
                    let x = visual.local_x(byte).unwrap();
                    assert_eq!(
                        visual.hit(pos2(origin.x + x, row.center().y), origin),
                        (byte, column + 1)
                    );
                    assert_eq!(visual.caret_x(column + 1, 8.), Some(x + text_inset()));
                }
                let russian = document.text.find("Ж").unwrap();
                assert!(visual.local_x(russian + 1).is_none());
                let tab = document.text.find('\t').unwrap();
                assert!(
                    visual.local_x(tab + 1).unwrap() - visual.local_x(tab).unwrap()
                        > visual.local_x(tab).unwrap() - visual.local_x(russian).unwrap()
                );
                let last = VisualLine::layout(ui.painter(), &document, 2, None, palette, false);
                let eof = document.text.len();
                assert_eq!(last.range(), eof..eof);
                assert_eq!(last.hit(pos2(123., 80.), origin), (eof, 1));
                assert_eq!(last.local_x(eof), Some(0.));
                assert_eq!(last.local_x(eof - 1), None);
            });
        }
    }

    #[test]
    fn search_jump_keeps_a_match_far_into_a_long_unicode_line_visible() {
        let line = format!("{}needle{}", "Ж".repeat(20_000), "я".repeat(20_000));
        let document = PreviewText::for_path(format!("# test\n{line}\n"), Path::new("test.txt"));
        let target_column = 20_001;
        let window_column = window_start(target_column);
        frame(1.25, |ui| {
            let visual = VisualLine::layout(
                ui.painter(),
                &document,
                1,
                Some(target_column),
                &ISLAND_DARK.editor,
                false,
            );
            let range = visual.range();
            let origin = pos2(-819.2, 60.8);
            let y = origin.y + visual.galley.size().y * 0.5;
            assert_eq!(
                range.start,
                document.line_range(1).start + window_column * "Ж".len()
            );
            assert!(!visual.first_fragment() && visual.clipped_right);
            assert_eq!(
                visual.galley.text().chars().count(),
                MAX_PREVIEW_LINE_COLUMNS
            );
            let target = document.text.find("needle").unwrap();
            let x = visual.local_x(target).unwrap();
            assert_eq!(
                visual.hit(pos2(origin.x + x, y), origin),
                (target, target_column)
            );
            assert_eq!(visual.hit(pos2(origin.x - 100., y), origin).0, range.start);
            assert_eq!(
                visual
                    .hit(pos2(origin.x + visual.galley.size().x + 100., y), origin)
                    .0,
                range.end
            );
            assert!(range.end < document.line_range(1).end);
            assert!(visual.local_x(document.line_range(1).end).is_none());
            assert!(visual.caret_x(target_column, 8.).is_some());
        });
        assert_eq!(window_start(31), 0);
    }

    #[test]
    fn bounded_candidate_long_line_keeps_a_single_coordinate_system() {
        use msstudio::editor_engine::{EditorBuffer, TextLimit};

        let source = format!("{}🐈\tneedle\nlast\n", "Ж".repeat(65_500));
        let buffer = EditorBuffer::new(source, TextLimit::default()).unwrap();
        let document =
            PreviewText::for_engine_snapshot(buffer.view().clone(), Path::new("long.txt"));
        let needle = document.text.find("needle").unwrap();
        let (_, column) = document.line_column(needle);
        assert!(column > MAX_PREVIEW_LINE_COLUMNS);
        frame(1.25, |ui| {
            let palette = &ISLAND_DARK.editor;
            let viewport =
                Viewport::new(ui, ui.max_rect().shrink(4.), document.line_count(), palette);
            let line = VisualLine::layout(ui.painter(), &document, 0, Some(column), palette, false);
            let x = line.local_x(needle).unwrap();
            assert!(line.first_fragment() && !line.clipped_right);
            assert_eq!(line.range(), document.line_range(0));
            let (saved_x, saved_range) = (x, line.range());
            assert!(line.caret_x(column, viewport.cell_width).unwrap() > 65_000.);
            let layout_at_start =
                VisualLine::layout(ui.painter(), &document, 0, None, palette, false);
            assert_eq!(layout_at_start.local_x(needle), Some(saved_x));
            assert_eq!(layout_at_start.range(), saved_range);

            // Та же строка после горизонтального скролла: hit-test
            // попадает в UTF-8 исходник, а не в начало условного окна.
            let origin = pos2(110. - x, 60.);
            let point = pos2(110., origin.y + line.galley.size().y * 0.5);
            assert_eq!(line.hit(point, origin), (needle, column));
            assert!(line.local_x(document.line_range(0).end).unwrap() + origin.x > 110.);

            let (mut child, area) =
                viewport.scroller(ui, "test-viewport", Id::unique("editor-long"), None);
            let output = viewport.show(
                ui,
                &mut child,
                area.scroll_offset(vec2(x - 110., 0.)),
                &document,
                width::measure(
                    ui,
                    Id::unique("measure-test"),
                    &document,
                    viewport.cell_width,
                    palette,
                    false,
                    (1, 1),
                ),
                |row_ui, rows| {
                    assert!(rows.len() <= document.line_count());
                    for index in rows {
                        let visual = VisualLine::layout(
                            row_ui.painter(),
                            &document,
                            index,
                            None,
                            palette,
                            false,
                        );
                        row_ui.allocate_exact_size(
                            vec2(
                                visual.width(viewport.cell_width),
                                metrics::EDITOR_LINE_HEIGHT,
                            ),
                            Sense::hover(),
                        );
                    }
                },
            );
            assert!(output.state.clamped_offset().x > 65_000.);
        });
    }

    #[test]
    fn row_interaction_fills_viewport_without_extending_extent() {
        let doc = PreviewText::for_path("key: true\nother: false".into(), Path::new("x.yml"));
        for scale in [1.0, 1.25, 1.35] {
            frame(scale, |ui| {
                let viewport = Viewport::new(
                    ui,
                    Rect::from_min_size(pos2(19.2, 31.7), vec2(613.4, 260.)),
                    doc.line_count(),
                    &ISLAND_DARK.editor,
                );
                let width = width::measure(
                    ui,
                    Id::unique("short-test"),
                    &doc,
                    viewport.cell_width,
                    &ISLAND_DARK.editor,
                    false,
                    (1, 1),
                );
                let (mut child, area) =
                    viewport.scroller(ui, "test-viewport", Id::unique("short-test"), None);
                let out = viewport.show(ui, &mut child, area, &doc, width, |ui, rows| {
                    for _ in rows {
                        let (row, response) = document_row(
                            ui,
                            width,
                            metrics::EDITOR_LINE_HEIGHT,
                            Sense::click_and_drag(),
                        );
                        assert!(row.right() >= ui.clip_rect().right());
                        assert!(response.rect.right() >= ui.clip_rect().right());
                    }
                });
                assert!(
                    out.content_size.x < out.inner_rect.width(),
                    "{scale} {:?}",
                    out.content_size
                );
                assert_eq!(out.state.clamped_offset().x, 0.);
            });
        }
    }

    #[test]
    fn viewport_layout_visits_only_visible_rows_at_a_distant_scroll_offset() {
        let source = format!("# {}\n", "аб".repeat(128)) + &"small: true\n".repeat(30_000);
        let document = PreviewText::for_path(source, Path::new("test.txt"));
        let range_start = 26_000;
        frame(1.25, |ui| {
            let rect = ui.max_rect().shrink(4.);
            let viewport = Viewport::new(ui, rect, document.line_count(), &ISLAND_DARK.editor);
            let gutter = viewport.gutter.hit_rect(rect);
            let offset = vec2(195., range_start as f32 * metrics::EDITOR_LINE_HEIGHT);
            let (mut child, area) =
                viewport.scroller(ui, "test-viewport", Id::unique("large"), None);
            let output = viewport.show(
                ui,
                &mut child,
                area.scroll_offset(offset),
                &document,
                width::measure(
                    ui,
                    Id::unique("measure-test"),
                    &document,
                    viewport.cell_width,
                    &ISLAND_DARK.editor,
                    false,
                    (1, 1),
                ),
                |row_ui, rows| {
                    assert!(rows.start.abs_diff(range_start) <= 1, "{rows:?}");
                    assert!(rows.len() < 30, "{rows:?}");
                    assert!(row_ui.clip_rect().left() >= gutter.right());
                    for _ in rows {
                        row_ui.allocate_exact_size(
                            vec2(800., metrics::EDITOR_LINE_HEIGHT),
                            Sense::hover(),
                        );
                    }
                },
            );
            assert!(output.state.clamped_offset().x > 0.);
            assert!(output.state.clamped_offset().y > 500_000.);
            assert_eq!(viewport.gutter.hit_rect(rect), gutter);
        });
    }
}
