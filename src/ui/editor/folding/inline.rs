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
        list: None,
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
pub(super) fn row(
    painter: &Painter,
    active: &EditorDocument,
    physical: usize,
    palette: &EditorPalette,
    reveal: numeric_preview::Reveal,
) -> Option<VisualLine> {
    let primary = active.editor_buffer.as_ref()?.primary;
    let cached = super::super::color_preview::row(painter.ctx(), active, physical);
    let doc = &active.document;
    let range = doc.line_range(physical);
    let contains = |r: &Range<usize>, byte: usize| r.start <= byte && byte <= r.end;
    let line_start = range.start;
    let mut values = cached
        .as_ref()
        .into_iter()
        .flat_map(|(cached, focused)| {
            cached.values().iter().filter(move |value| {
                let r = line_start + value.range.start..line_start + value.range.end;
                !*focused || (!contains(&r, primary.head) && !contains(&r, primary.anchor))
            })
        })
        .peekable();
    let grouped = numeric_preview::enabled(painter.ctx());
    if values.peek().is_none()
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
    let mut cursor = range.start;
    let mut colour_projected = false;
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
        let bitmap = value.append(painter, composer.job, typography);
        cursor = interior.end;
        let columns = (
            doc.line_column(interior.start).1,
            doc.line_column(interior.end).1,
        );
        composer.push(
            start,
            interior,
            PartKind::Preview {
                bitmap,
                boundaries: value.boundaries.clone(),
            },
            columns,
        );
        colour_projected = true;
    }
    composer.source(&original, range.start, cursor..range.end, reveal, grouped);
    // Только существующий цветовой inlay может иметь нестандартную высоту.
    if colour_projected {
        map.list = cached.and_then(|(row, _)| row.list);
        for section in &mut job.sections {
            section.format.valign = eframe::egui::Align::Center;
        }
    }
    Some(VisualLine::folded(painter.layout_job(job), map))
}
