//! Таблицы Markdown: распознавание, проверка и атомарная публикация геометрии и span.

use super::{Alignment, Base, Block, Column, MAX_INLINE, MAX_SPANS, Style, TableRow, inline};
use std::{ops::Range, sync::Arc};

pub(super) fn cells(source: &str) -> Option<Vec<Range<usize>>> {
    if source.len() > MAX_INLINE
        || (!source.trim_start().starts_with('|') && !source.contains(" | "))
        || source.contains(['\\', '`', '<'])
        || source.contains("[[")
    {
        return None;
    }
    let first = source.len() - source.trim_start().len();
    let last = source.trim_end().len();
    let start = first + usize::from(source.as_bytes().get(first) == Some(&b'|'));
    let end = last.saturating_sub(usize::from(
        last > 0 && source.as_bytes().get(last - 1) == Some(&b'|'),
    ));
    if start > end {
        return None;
    }
    let mut result = Vec::new();
    let mut at = start;
    for bound in source[start..end]
        .match_indices('|')
        .map(|(i, _)| start + i)
        .chain([end])
    {
        let raw = &source[at..bound];
        let left = at + raw.len() - raw.trim_start().len();
        let right = (at + raw.trim_end().len()).max(left);
        result.push(left..right);
        if result.len() > 12 {
            return None;
        }
        at = bound + 1;
    }
    (result.len() >= 2).then_some(result)
}
fn alignment(text: &str) -> Option<Alignment> {
    let left = text.starts_with(':');
    let right = text.ends_with(':');
    let body = text.trim_matches(':');
    if body.len() < 3
        || !body.bytes().all(|b| b == b'-')
        || text.len() != body.len() + usize::from(left) + usize::from(right)
    {
        return None;
    }
    Some(match (left, right) {
        (true, true) => Alignment::Center,
        (_, true) => Alignment::Right,
        _ => Alignment::Left,
    })
}
pub(super) fn recognize_tables(source: &str, starts: &[u32], base: &mut Base) {
    let line = |index| &source[super::line_range(source, starts, index)];
    let mut i = 0;
    while i + 1 < starts.len() {
        if base.lines[i].block != Block::TableCandidate
            || base.lines[i + 1].block != Block::TableCandidate
        {
            i += 1;
            continue;
        }
        let Some(header) = cells(line(i)) else {
            i += 1;
            continue;
        };
        let Some(rule) = cells(line(i + 1)) else {
            i += 1;
            continue;
        };
        let Some(mut spec) = rule
            .iter()
            .map(|r| {
                alignment(&line(i + 1)[r.clone()]).map(|alignment| Column {
                    units: 6,
                    alignment,
                })
            })
            .collect::<Option<Vec<_>>>()
        else {
            i += 1;
            continue;
        };
        if spec.len() != header.len() {
            i += 1;
            continue;
        }
        let mut rows = vec![header, rule];
        let mut end = i + 2;
        while end < starts.len() && base.lines[end].block == Block::TableCandidate {
            let Some(row) = cells(line(end)).filter(|r| r.len() == spec.len()) else {
                break;
            };
            rows.push(row);
            end += 1;
            if rows.len() > 512 {
                break;
            }
        }
        if rows.len() > 512 || rows.len() * spec.len() > 4096 {
            i = end;
            continue;
        }
        let mut valid = true;
        for (row, ranges) in rows.iter().enumerate().filter(|(row, _)| *row != 1) {
            for (column, r) in ranges.iter().enumerate() {
                let units: usize = line(i + row)[r.clone()]
                    .chars()
                    .map(|c| if c.is_ascii() { 1 } else { 2 })
                    .sum();
                if units > 80 {
                    valid = false;
                    break;
                }
                spec[column].units = spec[column].units.max(units as u16);
            }
        }
        if !valid {
            i = end;
            continue;
        }
        // Stage all table spans first, so budget refusal cannot leave a
        // partially transformed block.
        let mut table_spans = Vec::new();
        let spec: Arc<[Column]> = spec.into();
        let mut staged = Vec::new();
        for (row, ranges) in rows.into_iter().enumerate() {
            let start = table_spans.len();
            if row != 1 {
                for r in &ranges {
                    let mut budget = 128;
                    let before = table_spans.len();
                    inline(
                        line(i + row),
                        r.clone(),
                        if row == 0 {
                            Style::BOLD
                        } else {
                            Style::default()
                        },
                        0,
                        &mut budget,
                        &mut table_spans,
                    );
                    if budget == 0 {
                        table_spans.truncate(before);
                    }
                }
            }
            staged.push((start..table_spans.len(), ranges));
        }
        if base.spans.len() + table_spans.len() > MAX_SPANS {
            return;
        }
        let start = base.spans.len();
        base.spans.extend(table_spans);
        // Все строки таблицы разделяют один Arc со спецификацией колонок.
        base.table_bytes += std::mem::size_of_val(spec.as_ref());
        for (row, (spans, ranges)) in staged.into_iter().enumerate() {
            let line = &mut base.lines[i + row];
            line.block = match row {
                0 => Block::TableHeader,
                1 => Block::TableRule,
                _ => Block::TableBody,
            };
            line.spans = (start + spans.start) as u32..(start + spans.end) as u32;
            base.table_bytes +=
                size_of::<TableRow>() + ranges.capacity() * size_of::<Range<usize>>();
            line.table = Some(Box::new(TableRow {
                columns: spec.clone(),
                cells: ranges,
            }));
        }
        i = end;
    }
}
