//! Один диапазон градиента поверх канонического MiniMessage, без второго черновика.
use std::ops::Range;

use msstudio_editor::{
    color_workbench::{ColorRun, MAX_OUTPUT_BYTES, escape_minimessage, gradient_step},
    text_colors::{self, Color, Style},
};
use unicode_segmentation::UnicodeSegmentation;

use super::{
    Analysis, Decoration, Decorations, ExportOptions, GradientSettings, GradientText, Rgb, export,
    mini::{self, Origin, Run},
};

const MAX_EXCLUSIONS: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct EffectRange {
    pub range: Range<usize>,
    pub whole: bool,
    pub overwrite: bool,
    excluded: Vec<Range<usize>>,
}

impl EffectRange {
    pub fn all(len: usize) -> Self {
        Self {
            range: 0..len,
            whole: true,
            overwrite: false,
            excluded: Vec::new(),
        }
    }

    pub fn selection(range: Range<usize>, len: usize) -> Self {
        if range.is_empty() || range == (0..len) {
            Self {
                overwrite: true,
                ..Self::all(len)
            }
        } else {
            Self {
                range,
                whole: false,
                overwrite: true,
                excluded: Vec::new(),
            }
        }
    }

    pub fn ranges(&self) -> Vec<Range<usize>> {
        // Исключения разделяют исходник на участки, но тоже занимают места
        // в градиенте: цвет ручного выделения не сдвигает цвет соседних букв.
        let mut start = self.range.start;
        let mut result = Vec::new();
        for exception in &self.excluded {
            let from = exception.start.clamp(self.range.start, self.range.end);
            let to = exception.end.clamp(self.range.start, self.range.end);
            if start < from {
                result.push(start..from);
            }
            if start.max(from) < to {
                result.push(start.max(from)..to);
            }
            start = start.max(to);
        }
        if start < self.range.end {
            result.push(start..self.range.end);
        }
        result
    }

    fn excludes(&self, range: &Range<usize>) -> bool {
        self.excluded
            .iter()
            .any(|entry| entry.start <= range.start && range.end <= entry.end)
    }

    /// Посетить границы в порядке исходника: проекция читает каждый фрагмент один раз.
    pub fn map_ordered(&self, mut offset: impl FnMut(usize) -> usize) -> Self {
        let mut next = self.clone();
        let mut points = Vec::with_capacity(2 + 2 * next.excluded.len());
        for range in std::iter::once(&mut next.range).chain(&mut next.excluded) {
            points.push(&mut range.start);
            points.push(&mut range.end);
        }
        points.sort_unstable_by_key(|point| **point);
        for point in points {
            *point = offset(*point);
        }
        next.excluded.retain(|range| !range.is_empty());
        next
    }

    pub fn exclude(&mut self, range: Range<usize>) -> bool {
        let range = range.start.max(self.range.start)..range.end.min(self.range.end);
        if range.is_empty() {
            return true;
        }
        let mut merged = Vec::<Range<usize>>::with_capacity(self.excluded.len() + 1);
        let mut entries = self.excluded.clone();
        entries.push(range);
        entries.sort_by_key(|r| r.start);
        for entry in entries {
            if let Some(last) = merged.last_mut()
                && entry.start <= last.end
            {
                last.end = last.end.max(entry.end);
            } else {
                merged.push(entry);
            }
        }
        if merged.len() > MAX_EXCLUSIONS {
            return false;
        }
        self.excluded = merged;
        true
    }

    pub fn include(&mut self, range: Range<usize>) -> bool {
        let mut kept = Vec::new();
        for entry in &self.excluded {
            if entry.start < range.start {
                kept.push(entry.start..entry.end.min(range.start));
            }
            if entry.end > range.end {
                kept.push(entry.start.max(range.end)..entry.end);
            }
        }
        kept.retain(|entry| !entry.is_empty());
        if kept.len() > MAX_EXCLUSIONS {
            return false;
        }
        self.excluded = kept;
        true
    }

    pub fn valid_in(&self, source: &str) -> bool {
        valid_ranges(source, std::iter::once(&self.range).chain(&self.excluded))
    }

    pub fn remap(&mut self, previous: &str, next: &str) {
        let index = common_prefix(previous, next);
        let suffix = previous[index..]
            .chars()
            .rev()
            .zip(next[index..].chars().rev())
            .take_while(|(a, b)| a == b)
            .map(|(c, _)| c.len_utf8())
            .sum::<usize>();
        let old_end = previous.len() - suffix;
        let new_end = next.len() - suffix;
        let mapper = |point: usize, right: bool| {
            if point < index {
                point
            } else if point > old_end || point == old_end && old_end != index {
                new_end + (point - old_end)
            } else if right {
                new_end
            } else {
                index
            }
        };
        let map_range = |range: &Range<usize>| mapper(range.start, false)..mapper(range.end, true);
        self.range = if self.whole {
            0..next.len()
        } else {
            map_range(&self.range)
        };
        self.excluded = self
            .excluded
            .iter()
            .map(map_range)
            .filter(|r| !r.is_empty())
            .collect();
    }
}

fn common_prefix(a: &str, b: &str) -> usize {
    a.chars()
        .zip(b.chars())
        .take_while(|(l, r)| l == r)
        .map(|(c, _)| c.len_utf8())
        .sum()
}

pub(super) fn valid_range(source: &str, range: &Range<usize>) -> bool {
    valid_ranges(source, std::iter::once(range))
}

fn valid_ranges<'a>(source: &str, ranges: impl Iterator<Item = &'a Range<usize>>) -> bool {
    let mut endpoints = Vec::new();
    for range in ranges {
        if source.get(range.clone()).is_none() {
            return false;
        }
        endpoints.extend([range.start, range.end]);
    }
    endpoints.sort_unstable();
    endpoints.dedup();
    let mut boundary = source
        .grapheme_indices(true)
        .map(|(i, _)| i)
        .chain(std::iter::once(source.len()))
        .peekable();
    for &point in &endpoints {
        while boundary.peek().is_some_and(|&n| n < point) {
            boundary.next();
        }
        if boundary.peek().copied() != Some(point) {
            return false;
        }
    }
    let mut points = endpoints.into_iter().peekable();
    let mut at = 0;
    while at < source.len() {
        let rest = &source[at..];
        let first = rest.chars().next().expect("непустая строка");
        let len = if first == '\\' && rest[1..].starts_with(['\\', '<', 'n']) {
            2
        } else {
            text_colors::minimessage_tag_len(rest).unwrap_or(first.len_utf8())
        };
        let end = at + len;
        while points.peek().is_some_and(|&point| point <= at) {
            points.next();
        }
        if points.peek().is_some_and(|&point| point < end) {
            return false;
        }
        at = end;
    }
    true
}

pub(super) fn clear_formatting(source: &str) -> String {
    let mut output = String::with_capacity(source.len());
    let mut at = 0;
    while at < source.len() {
        let rest = &source[at..];
        let first = rest.chars().next().expect("непустая строка");
        if first == '\\' && rest[1..].starts_with(['\\', '<']) {
            output.push_str(&rest[..2]);
            at += 2;
        } else if let Some(len) = text_colors::minimessage_tag_len(rest) {
            let tag = &rest[..len];
            if !mini::is_visual_formatting_tag(tag) {
                output.push_str(tag);
            }
            at += len;
        } else {
            output.push(first);
            at += first.len_utf8();
        }
    }
    output
}

pub(super) struct Projected {
    pub analysis: Analysis,
    pub minimessage: String,
}

struct RunWriter<'a> {
    text: String,
    runs: Vec<Run>,
    input: &'a Analysis,
    cursor: usize,
    run_index: usize,
}

impl<'a> RunWriter<'a> {
    fn new(input: &'a Analysis) -> Self {
        Self {
            text: String::with_capacity(input.text.len()),
            runs: Vec::new(),
            input,
            cursor: 0,
            run_index: 0,
        }
    }

    fn advance(&mut self, position: usize) {
        self.cursor = position;
        while self
            .input
            .runs
            .get(self.run_index)
            .is_some_and(|run| run.range.end <= position)
        {
            self.run_index += 1;
        }
    }

    fn push(&mut self, text: &str, mut run: Run) -> Option<()> {
        self.text
            .len()
            .checked_add(text.len())
            .filter(|&n| n <= MAX_OUTPUT_BYTES)?;
        let start = self.text.len();
        self.text.push_str(text);
        run.range = start..self.text.len();
        if let Some(last) = self.runs.last_mut()
            && last.mergeable_with(&run)
        {
            last.range.end = run.range.end;
        } else {
            if self.runs.len() == mini::MAX_RUNS {
                return None;
            }
            self.runs.push(run);
        }
        Some(())
    }

    fn copy_until(&mut self, end: usize) -> Option<()> {
        while self.cursor < end {
            let previous = self.input.runs.get(self.run_index);
            let (until, run) =
                if let Some(run) = previous.filter(|run| run.range.start <= self.cursor) {
                    (end.min(run.range.end), run.clone())
                } else {
                    let until = previous.map_or(end, |run| end.min(run.range.start));
                    (until, Run::literal(self.cursor..until, Style::default()))
                };
            self.push(self.input.text.get(self.cursor..until)?, run)?;
            self.advance(until);
        }
        Some(())
    }

    fn style(&self) -> Run {
        self.input
            .runs
            .get(self.run_index)
            .filter(|run| run.range.start <= self.cursor)
            .cloned()
            .unwrap_or_else(|| Run::literal(self.cursor..self.cursor, Style::default()))
    }
}

fn push_bounded(output: &mut String, text: &str) -> Option<()> {
    output
        .len()
        .checked_add(text.len())
        .filter(|&n| n <= MAX_OUTPUT_BYTES)?;
    output.push_str(text);
    Some(())
}

fn append_color(
    output: &mut String,
    open: &mut Option<Rgb>,
    rgb: Option<Rgb>,
    text: &str,
    escape: &mut String,
) -> Option<()> {
    if *open != rgb {
        if let Some(previous) = open.take() {
            push_bounded(output, &format!("</{}>", export::hex_color(previous, true)))?;
        }
        if let Some(color) = rgb {
            push_bounded(output, &format!("<{}>", export::hex_color(color, true)))?;
            *open = Some(color);
        }
    }
    escape.clear();
    escape_minimessage(text, escape);
    push_bounded(output, escape)
}

struct GlyphPart {
    range: Range<usize>,
    escaped_break: bool,
}

fn literal_breaks(raw: &str, visible: &str) -> Option<Vec<Range<usize>>> {
    let mut breaks = Vec::new();
    if raw.contains("\\n") {
        let mut rest = raw;
        let mut position = 0;
        while !rest.is_empty() {
            let ch = rest.chars().next().expect("непустая строка");
            if ch == '\\' && rest[1..].starts_with(['\\', '<']) {
                position += 1;
                rest = &rest[2..];
            } else if rest.starts_with("\\n") {
                let range = position..position + 2;
                if visible.get(range.clone()) != Some("\\n") {
                    return None;
                }
                breaks.push(range);
                position += 2;
                rest = &rest[2..];
            } else {
                position += ch.len_utf8();
                rest = &rest[ch.len_utf8()..];
            }
        }
    }
    Some(breaks)
}

fn glyph_parts<'a>(
    visible: &'a str,
    breaks: &'a [Range<usize>],
) -> impl Iterator<Item = GlyphPart> + 'a {
    let mut lines = breaks.iter().peekable();
    let mut offset = 0;
    let mut glyphs =
        visible[..lines.peek().map_or(visible.len(), |range| range.start)].grapheme_indices(true);
    std::iter::from_fn(move || {
        if let Some((start, glyph)) = glyphs.next() {
            return Some(GlyphPart {
                range: offset + start..offset + start + glyph.len(),
                escaped_break: false,
            });
        }
        let line = lines.next()?;
        offset = line.end;
        glyphs = visible[offset..lines.peek().map_or(visible.len(), |range| range.start)]
            .grapheme_indices(true);
        Some(GlyphPart {
            range: line.clone(),
            escaped_break: true,
        })
    })
}

/// Цвет применяется только к статическим текстовым фрагментам. Исходные теги,
/// включая аргументы событий/подстановок, копируются без преобразования.
pub(super) fn project(
    raw: &str,
    input: &Analysis,
    origins: &[Origin],
    effect: &EffectRange,
    settings: &GradientSettings,
    build_markup: bool,
) -> Option<Projected> {
    let breaks = origins
        .iter()
        .map(|origin| {
            literal_breaks(
                raw.get(origin.raw.clone())?,
                input.text.get(origin.visible.clone())?,
            )
        })
        .collect::<Option<Vec<_>>>()?;
    let count = origins
        .iter()
        .zip(&breaks)
        .map(|(origin, lines)| {
            let fragment = &input.text[origin.visible.clone()];
            glyph_parts(fragment, lines)
                .filter(|part| !part.escaped_break && gradient_step(&fragment[part.range.clone()]))
                .count()
        })
        .sum();
    let mut colors = settings
        .gradient
        .sampling(count, settings.group, settings.trim_spaces);
    let mut writer = RunWriter::new(input);
    let mut output = String::with_capacity(if build_markup { raw.len() } else { 0 });
    let mut raw_cursor = 0;
    let mut literal = String::new();
    let mut escaped = String::new();
    let mut compact_allowed = origins.len() == 1;
    for (origin, lines) in origins.iter().zip(&breaks) {
        if raw_cursor > origin.raw.start || writer.cursor > origin.visible.start {
            return None;
        }
        writer.copy_until(origin.visible.start)?;
        if build_markup {
            push_bounded(&mut output, raw.get(raw_cursor..origin.raw.start)?)?;
            // Последний литеральный обратный слеш не должен поглотить вставленный тег.
            if output.bytes().rev().take_while(|&b| b == b'\\').count() % 2 != 0 {
                push_bounded(&mut output, "\\")?;
            }
        }
        let initial_offset = output.len();
        let fragment = input.text.get(origin.visible.clone())?;
        let mut active_color = None;
        let excluded = effect.excludes(&origin.raw);
        if excluded {
            compact_allowed = false;
        }
        for part in glyph_parts(fragment, lines) {
            let start = origin.visible.start + part.range.start;
            let end = origin.visible.start + part.range.end;
            writer.copy_until(start)?;
            if part.escaped_break {
                compact_allowed = false;
                writer.copy_until(end)?;
                if build_markup {
                    append_color(&mut output, &mut active_color, None, "", &mut escaped)?;
                    push_bounded(&mut output, "\\n")?;
                }
                continue;
            }
            let glyph = &fragment[part.range.clone()];
            let mut style = writer.style();
            let sampled = colors.next_color(glyph);
            let rgb = if excluded || !effect.overwrite && style.style.foreground.is_some() {
                compact_allowed = false;
                None
            } else {
                sampled
            };
            literal.clear();
            settings.unicode.append(&mut literal, glyph);
            if rgb.is_none() && glyph == literal {
                writer.copy_until(end)?;
            } else {
                if let Some(rgb) = rgb {
                    style.style.foreground = Some(Color::Rgb(rgb));
                }
                writer.push(&literal, style)?;
                writer.advance(end);
            }
            if build_markup {
                append_color(&mut output, &mut active_color, rgb, &literal, &mut escaped)?;
            }
        }
        if build_markup {
            append_color(&mut output, &mut active_color, None, "", &mut escaped)?;
        }
        if build_markup && compact_allowed && !fragment.is_empty() {
            let compact_input = settings.gradient.styled(
                fragment,
                &[],
                settings.unicode,
                settings.group,
                settings.trim_spaces,
            )?;
            let options = ExportOptions {
                format: super::OutputFormat::MiniMessage,
                ..ExportOptions::default()
            };
            if let Some(compact) =
                export::compact_minimessage(&compact_input, &settings.gradient, &options)
            {
                output.truncate(initial_offset);
                push_bounded(&mut output, &compact)?;
            }
        }
        raw_cursor = origin.raw.end;
    }
    writer.copy_until(input.text.len())?;
    if build_markup {
        push_bounded(&mut output, raw.get(raw_cursor..)?)?;
    }
    let analysis = Analysis {
        text: writer.text,
        runs: writer.runs,
        tree: input.tree.clone(),
        issues: input.issues.clone(),
    };
    Some(Projected {
        analysis,
        minimessage: output,
    })
}

pub(super) fn text_only(analysis: &Analysis) -> Option<GradientText> {
    if !analysis.issues.is_empty() || analysis.runs.iter().any(Run::contains_component_metadata) {
        return None;
    }
    let runs = analysis
        .runs
        .iter()
        .map(|run| {
            let style = run.style;
            let mut decorations = Decorations::default();
            for (flag, enabled) in Decoration::ALL.into_iter().zip([
                style.bold,
                style.italic,
                style.underline,
                style.strikethrough,
                style.obfuscated,
            ]) {
                decorations.set(flag, enabled);
            }
            ColorRun {
                range: run.range.clone(),
                rgb: match style.foreground {
                    Some(Color::Rgb(rgb)) => Some(rgb),
                    _ => None,
                },
                decorations,
            }
        })
        .collect();
    Some(GradientText {
        text: analysis.text.clone(),
        runs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color_workbench::{ColorSpace, Gradient, JsonTarget, Stop};

    #[test]
    fn selection_survives_escape_and_keeps_raw_events_with_explicit_colors() {
        let encoded = "<hover:show_text:'Ключ'><bold>А😀</bold> Б</hover>";
        let effect = EffectRange::selection(0..encoded.len(), encoded.len());
        let settings = GradientSettings {
            gradient: Gradient::new(
                vec![Stop::new(0, [255, 0, 0]), Stop::new(10000, [0, 0, 255])],
                ColorSpace::Oklab,
            )
            .unwrap(),
            ..GradientSettings::default()
        };
        let (analysis, origins) =
            mini::analyse_ranges(encoded, &[], JsonTarget::Current, &effect.ranges());
        let result = project(encoded, &analysis, &origins, &effect, &settings, true).unwrap();
        assert_eq!(result.analysis.text, "А😀 Б");
        assert!(
            result
                .minimessage
                .contains("<hover:show_text:'Ключ'><bold>")
        );
        assert!(result.analysis.runs[0].events.hover.is_some());
        assert_eq!(
            result.analysis.runs[0].style.foreground,
            Some(Color::Rgb([255, 0, 0]))
        );
        assert_eq!(
            result.analysis.runs.last().unwrap().style.foreground,
            Some(Color::Rgb([0, 0, 255]))
        );
        assert!(text_only(&result.analysis).is_none());
        assert!(!valid_range(encoded, &(1..10)));
        assert!(!valid_range("a\\<b", &(2..3)));
    }

    #[test]
    fn range_maps_replaced_suffix_and_uses_existing_sampler_for_long_text() {
        let mut scope = EffectRange::all(3);
        scope.remap("abc", "Яabc😀");
        assert_eq!(scope.ranges(), vec![0..9]);
        let raw = "a".repeat(3000);
        let effect = EffectRange::selection(0..raw.len(), raw.len());
        let mut settings = GradientSettings::default();
        settings.gradient.set_space(ColorSpace::Oklab);
        let (analysis, origins) =
            mini::analyse_ranges(&raw, &[], JsonTarget::Current, &effect.ranges());
        let result = project(&raw, &analysis, &origins, &effect, &settings, true).unwrap();
        assert_eq!(result.analysis.text.len(), 3000);
        assert!(result.minimessage.len() <= MAX_OUTPUT_BYTES);
        assert_eq!(
            result.analysis.runs.last().unwrap().style.foreground,
            Some(Color::Rgb([84, 94, 182]))
        );
    }
}
