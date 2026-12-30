//! Общий composer видимых фрагментов: исходные символы, цветовой inlay и
//! цифровые разделители используют один RowMap и точную галлею.
use super::super::typography::Typography;
use super::*;
use crate::workspace::PreviewText;

pub(super) struct Composer<'a> {
    pub doc: &'a PreviewText,
    pub job: &'a mut LayoutJob,
    pub map: &'a mut RowMap,
    pub glyphs: &'a mut usize,
}

impl Composer<'_> {
    fn push(
        &mut self,
        start_display: usize,
        source: Range<usize>,
        kind: PartKind,
        columns: (usize, usize),
    ) {
        let count = self.job.text[start_display..].chars().count();
        self.map.parts.push(Part {
            source,
            start_col: columns.0,
            end_col: columns.1,
            glyphs: *self.glyphs..*self.glyphs + count,
            rendered: start_display..self.job.text.len(),
            kind,
        });
        *self.glyphs += count;
    }

    fn gap(&mut self, painter: &Painter, typography: Typography, byte: usize, width: f32) {
        if width * painter.ctx().pixels_per_point() < 0.5 {
            return;
        }
        let mut font = FontId::monospace(typography.font_size());
        let cell = painter
            .ctx()
            .fonts_mut(|fonts| fonts.glyph_width(&font, ' '))
            .max(0.001);
        font.size *= (width / cell).min(1.0);
        let advance = painter
            .ctx()
            .fonts_mut(|fonts| fonts.glyph_width(&font, ' '));
        let start = self.job.text.len();
        self.job.append(
            " ",
            width - advance,
            eframe::egui::TextFormat {
                font_id: font,
                color: egui::Color32::TRANSPARENT,
                line_height: Some(typography.line_height()),
                ..Default::default()
            },
        );
        let column = self.doc.line_column(byte).1;
        self.push(start, byte..byte, PartKind::Gap, (column, column));
    }

    fn raw(&mut self, original: &LayoutJob, base: usize, range: Range<usize>, column: &mut usize) {
        if range.is_empty() {
            return;
        }
        let start = self.job.text.len();
        let local = range.start - base..range.end - base;
        append_fragment(self.job, original, local.clone());
        let end = *column + original.text[local].chars().count();
        self.push(
            start,
            range,
            PartKind::Source { markdown: None },
            (*column, end),
        );
        *column = end;
    }

    pub(super) fn source(
        &mut self,
        original: &LayoutJob,
        base: usize,
        range: Range<usize>,
        reveal: numeric_preview::Reveal,
        grouped: bool,
    ) {
        let mut cursor = range.start;
        // Подсчитываем колонки один раз для фрагмента, затем по добавленному
        // исходному тексту. Нет повторных сканирований префикса длинной строки.
        let mut column = self.doc.line_column(cursor).1;
        if grouped {
            let doc = self.doc;
            numeric_preview::visit(doc, range.clone(), reveal, |number, grouping| {
                let local = number.start - base..number.end - base;
                let first = original
                    .sections
                    .partition_point(|section| section.byte_range.end.0 <= local.start);
                let Some(section) = original.sections.get(first).filter(|section| {
                    section.byte_range.start.0 <= local.start
                        && local.end <= section.byte_range.end.0
                }) else {
                    // Не меняем стиль, если полный числовой токен не принадлежит
                    // единой секции готовой подсветки.
                    return;
                };
                self.raw(original, base, cursor..number.start, &mut column);
                let start = self.job.text.len();
                self.job.append(
                    &grouping.text(&original.text[local.clone()]),
                    if local.start == section.byte_range.start.0 {
                        section.leading_space
                    } else {
                        0.
                    },
                    section.format.clone(),
                );
                if let Some(last) = self.job.sections.last_mut() {
                    last.wrap_indent = section.wrap_indent;
                }
                let end = column + number.len();
                cursor = number.end;
                self.push(
                    start,
                    number,
                    PartKind::GroupedNumber(grouping),
                    (column, end),
                );
                column = end;
            });
        }
        self.raw(original, base, cursor..range.end, &mut column);
    }
}

fn row_map(physical: usize, range: Range<usize>, typography: Typography) -> RowMap {
    RowMap {
        list_glyphs: None,
        native_mask: Default::default(),
        last: physical,
        live: false,
        height: typography.line_height(),
        inset: 0.,
        source: range,
        parts: Vec::new(),
    }
}

/// Без цветового кэша: ширина, read-only строки и неизменённые строки IME
/// используют ту же геометрию, а не рисуют запятые отдельным слоем.
pub(in crate::ui::editor) fn grouped_line(
    painter: &Painter,
    doc: &PreviewText,
    physical: usize,
    original: &LayoutJob,
) -> Option<VisualLine> {
    let range = doc.line_range(physical);
    let reveal = numeric_preview::Reveal::default();
    if numeric_preview::separator_count(doc, range.clone(), reveal) == 0 {
        return None;
    }
    let typography = Typography::from_context(painter.ctx());
    let mut map = row_map(physical, range.clone(), typography);
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let mut glyphs = 0;
    Composer {
        doc,
        job: &mut job,
        map: &mut map,
        glyphs: &mut glyphs,
    }
    .source(original, range.start, range, reveal, true);
    Some(VisualLine::folded(painter.layout_job(job), map))
}

/// Смешанная строка: цветовые и числовые вставки дискретны, остальные
/// фрагменты проходят ровно один общий путь отображения.
fn list_stamp(
    painter: &Painter,
    active: &EditorDocument,
) -> Option<super::super::color_preview::list_backdrop::Stamp> {
    use super::super::color_preview::{self, list_backdrop::Stamp};
    if !color_preview::group_list_rows(painter.ctx()) {
        return None;
    }
    let revision = active.editor_buffer.as_ref()?.revision;
    let typography = Typography::from_context(painter.ctx());
    Some(Stamp {
        owner: color_preview::owner(active),
        revision,
        preview_epoch: color_preview::list_epoch(painter.ctx()),
        dpi: painter.ctx().pixels_per_point().to_bits(),
        font: typography.factor().to_bits(),
        folds: super::projection(active).map_or(0, |p| std::sync::Arc::as_ptr(p) as usize),
    })
}

pub(super) fn measure_list(
    painter: &Painter,
    active: &EditorDocument,
    key: super::super::color_preview::ListKey,
    palette: &EditorPalette,
) -> Option<super::super::color_preview::list_backdrop::Measure> {
    use super::super::color_preview::{
        self,
        list_backdrop::{Measure, measure_all, measured},
    };
    let typography = Typography::from_context(painter.ctx());
    let mut stamp = list_stamp(painter, active)?;
    let visual_pending = stamp.revision != key.revision;
    stamp.revision = key.revision;
    // Горизонтальные габариты измеряются по физическим проекциям;
    // свёртка влияет на видимые индексы, но не на ширину значения.
    stamp.folds = 0;
    let reveal = numeric_preview::Reveal::default();
    measured(
        painter.ctx(),
        stamp,
        key.member.list_start,
        visual_pending,
        || {
            let fallback = || {
                // Габарит большой группы переносится компактной сводкой
                // исходных интерьеров, без растров скрытых строк.
                let summary = color_preview::list_summary(painter.ctx(), key)?;
                let raw_edges = |(physical, [start, end]): (usize, [u16; 2])| {
                    let line = VisualLine::layout_source(
                        painter,
                        &active.document,
                        physical,
                        None,
                        palette,
                        false,
                        false,
                    );
                    let base = active.document.line_range(physical).start;
                    line.source_edges(
                        &active.document,
                        &(base + usize::from(start)..base + usize::from(end)),
                        0.,
                    )
                };
                let left = raw_edges(summary.left)?.0;
                let (a, b) = raw_edges(summary.widest)?;
                let width = b - a + color_preview::preview_padding(typography) * 2.;
                Some(Measure {
                    first: summary.first,
                    last: summary.last,
                    left,
                    right: left + width,
                    has_preview: summary.has_preview,
                })
            };
            let exact = measure_all(
                key,
                &active.document,
                |physical| {
                    let (key, has_preview) =
                        color_preview::list_row(painter.ctx(), active, physical)?;
                    Some((key, has_preview, physical))
                },
                |physical, _| {
                    compose_row(
                        painter,
                        active,
                        physical,
                        palette,
                        reveal,
                        ComposeMode::ProjectedMeasure,
                        None,
                    )?
                    .list_edges()
                },
            );
            if let Some(exact) = exact {
                return Some((exact, true));
            }
            // Даже консервативный габарит исходника может оказаться меньше
            // фактического нестандартного шрифта. Все уже готовые строки
            // измеряем ДО выравнивания, чтобы ни одна кавычка не попала в фон.
            let mut common = fallback()?;
            for physical in color_preview::list_lines(painter.ctx(), active) {
                let Some((member, has_preview)) =
                    color_preview::list_row(painter.ctx(), active, physical)
                else {
                    continue;
                };
                if member.member.list_start == key.member.list_start
                    && member.revision == key.revision
                    && let Some(edges) = compose_row(
                        painter,
                        active,
                        physical,
                        palette,
                        reveal,
                        ComposeMode::ProjectedMeasure,
                        None,
                    )
                    .and_then(|line| line.list_edges())
                {
                    common = common.aligned(Measure::new(physical, edges, has_preview));
                }
            }
            Some((common, false))
        },
    )
}

// Горизонтальная ширина учитывает реальные отступы общей подложки и
// расположенный после кавычек исходный суффикс. Один скаляр на снимок.
pub(super) fn aligned_extent(
    painter: &Painter,
    active: &EditorDocument,
    palette: &EditorPalette,
    cell_width: f32,
) -> f32 {
    use super::super::color_preview::{self, list_backdrop::Stamp};
    #[derive(Clone, Copy)]
    struct Cached {
        stamp: Stamp,
        width: f32,
    }
    let Some(stamp) = list_stamp(painter, active) else {
        return 0.;
    };
    let id = egui::Id::unique("list-backdrop-horizontal-extent");
    if let Some(known) = painter.ctx().data(|data| data.get_temp::<Cached>(id))
        && known.stamp == stamp
    {
        return known.width;
    }
    let reveal = numeric_preview::Reveal::default();
    let mut width = painter
        .ctx()
        .data(|data| data.get_temp::<Cached>(id))
        .filter(|known| stamp.same_layout(known.stamp))
        .map_or(0., |known| known.width);
    for physical in color_preview::list_lines(painter.ctx(), active) {
        if super::physical(active, super::visual(active, physical)) != physical {
            continue;
        }
        if let Some(visual) = row_in_mode(
            painter,
            active,
            physical,
            palette,
            reveal,
            ComposeMode::ProjectedMeasure,
        ) {
            width = width.max(visual.width(cell_width));
        }
    }
    painter
        .ctx()
        .data_mut(|data| data.insert_temp(id, Cached { stamp, width }));
    width
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ComposeMode {
    Displayed,
    ProjectedMeasure,
}

pub(super) fn row(
    painter: &Painter,
    active: &EditorDocument,
    physical: usize,
    palette: &EditorPalette,
    reveal: numeric_preview::Reveal,
) -> Option<VisualLine> {
    row_in_mode(
        painter,
        active,
        physical,
        palette,
        reveal,
        ComposeMode::Displayed,
    )
}

fn row_in_mode(
    painter: &Painter,
    active: &EditorDocument,
    physical: usize,
    palette: &EditorPalette,
    reveal: numeric_preview::Reveal,
    mode: ComposeMode,
) -> Option<VisualLine> {
    let intrinsic = compose_row(painter, active, physical, palette, reveal, mode, None)?;
    let Some((key, _)) = super::super::color_preview::list_row(painter.ctx(), active, physical)
    else {
        return Some(intrinsic);
    };
    let Some((left, right)) = intrinsic.list_edges() else {
        return Some(intrinsic);
    };
    let Some(measure) = measure_list(painter, active, key, palette) else {
        return Some(intrinsic);
    };
    let before = (measure.left - left).max(0.);
    let after = (measure.right - (right + before)).max(0.);
    if before * painter.ctx().pixels_per_point() < 0.5
        && after * painter.ctx().pixels_per_point() < 0.5
    {
        return Some(intrinsic);
    }
    compose_row(
        painter,
        active,
        physical,
        palette,
        reveal,
        mode,
        Some((before, after)),
    )
}

fn compose_row(
    painter: &Painter,
    active: &EditorDocument,
    physical: usize,
    palette: &EditorPalette,
    reveal: numeric_preview::Reveal,
    mode: ComposeMode,
    gaps: Option<(f32, f32)>,
) -> Option<VisualLine> {
    active.editor_buffer.as_ref()?;
    let cached = super::super::color_preview::row(painter.ctx(), active, physical);
    let doc = &active.document;
    let range = doc.line_range(physical);
    let line_start = range.start;
    let is_revealed = |value: &super::super::color_preview::Value, focused| {
        mode == ComposeMode::Displayed && value.revealed(active, line_start, focused)
    };
    let list_member = cached.as_ref().and_then(|(row, focused)| {
        let key = row.list?;
        if !super::super::color_preview::group_list_rows(painter.ctx()) {
            return None;
        }
        let [value] = row.values() else {
            return None;
        };
        let outer = key.range(doc, physical);
        let interior = key.interior(doc, physical);
        if interior != (line_start + value.interior.start..line_start + value.interior.end) {
            return None;
        }
        // Раскрытый элемент выходит из проекции полностью. Его исходные
        // кавычки и текст больше не получают виртуальных промежутков.
        (!is_revealed(value, *focused)).then_some((outer, interior, value))
    });
    let mut values = cached
        .as_ref()
        .into_iter()
        .flat_map(|(cached, focused)| {
            cached
                .values()
                .iter()
                .filter(move |value| !is_revealed(value, *focused))
        })
        .peekable();
    let grouped = numeric_preview::enabled(painter.ctx());
    if list_member.is_none()
        && values.peek().is_none()
        && (!grouped || numeric_preview::separator_count(doc, range.clone(), reveal) == 0)
    {
        return None;
    }
    let typography = Typography::from_context(painter.ctx());
    let original = typography.scale_job(document_layout(
        doc,
        &doc.text[range.clone()],
        range.start,
        palette,
        false,
    ));
    let mut map = row_map(physical, range.clone(), typography);
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let mut glyphs = 0;
    let mut composer = Composer {
        doc,
        job: &mut job,
        map: &mut map,
        glyphs: &mut glyphs,
    };
    let mut colour_projected = false;
    if let Some((outer, interior, value)) = list_member {
        let (before, after) = gaps.unwrap_or_default();
        composer.source(
            &original,
            range.start,
            range.start..outer.start,
            reveal,
            grouped,
        );
        composer.gap(painter, typography, outer.start, before);
        composer.source(
            &original,
            range.start,
            outer.start..interior.start,
            reveal,
            grouped,
        );
        let first = *composer.glyphs;
        let start = composer.job.text.len();
        let bitmap = value.append(
            painter,
            composer.job,
            typography,
            &mut composer.map.native_mask,
        );
        composer.push(
            start,
            interior.clone(),
            PartKind::Preview {
                bitmap,
                boundaries: value.boundaries.clone(),
            },
            (
                doc.line_column(interior.start).1,
                doc.line_column(interior.end).1,
            ),
        );
        colour_projected = true;
        composer.gap(painter, typography, interior.end, after);
        composer.map.list_glyphs = Some(first..*composer.glyphs);
        composer.source(
            &original,
            range.start,
            interior.end..range.end,
            reveal,
            grouped,
        );
    } else {
        let mut cursor = range.start;
        for value in values {
            let interior = range.start + value.interior.start..range.start + value.interior.end;
            composer.source(
                &original,
                range.start,
                cursor..interior.start,
                reveal,
                grouped,
            );
            let start = composer.job.text.len();
            let bitmap = value.append(
                painter,
                composer.job,
                typography,
                &mut composer.map.native_mask,
            );
            cursor = interior.end;
            composer.push(
                start,
                interior.clone(),
                PartKind::Preview {
                    bitmap,
                    boundaries: value.boundaries.clone(),
                },
                (
                    doc.line_column(interior.start).1,
                    doc.line_column(interior.end).1,
                ),
            );
            colour_projected = true;
        }
        composer.source(&original, range.start, cursor..range.end, reveal, grouped);
    }
    if colour_projected {
        for section in &mut job.sections {
            section.format.valign = eframe::egui::Align::Center;
        }
    }
    Some(VisualLine::folded(painter.layout_job(job), map))
}
