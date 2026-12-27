//! Ограниченная, сохраняющая источник Markdown-модель. Никакого HTML/IO,
//! вычисления ссылок или преобразования текста. Неоднозначные конструкции
//! остаются буквальными; диапазоны относятся к UTF-8 одной строки.

use crate::folding::FoldIndex;
use std::{ops::Range, path::Path, sync::Arc};

mod folds;

const MAX_BYTES: usize = 1024 * 1024;
const MAX_LINES: usize = 25_000;
const MAX_INLINE: usize = 8192;
const MAX_SPANS: usize = 32_768;

pub fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("md") || s.eq_ignore_ascii_case("markdown"))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Block {
    #[default]
    Text,
    Blank,
    Heading(u8),
    Quote,
    List,
    Code,
    Fence,
    Rule,
    TableCandidate,
    TableHeader,
    TableRule,
    TableBody,
    Literal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style(u8);

impl Style {
    pub const BOLD: Self = Self(1);
    pub const ITALIC: Self = Self(2);
    pub const STRIKE: Self = Self(4);
    pub const CODE: Self = Self(8);
    pub const LINK: Self = Self(16);
    pub const MARK: Self = Self(32);
    pub const SYNTAX: Self = Self(64);

    pub fn contains(self, kind: Self) -> bool {
        self.0 & kind.0 != 0
    }
    fn with(self, kind: Self) -> Self {
        Self(self.0 | kind.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Display {
    #[default]
    Text,
    Hidden,
    Bullet,
    Unchecked,
    Checked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    start: u32,
    end: u32,
    group_start: u32,
    group_end: u32,
    pub style: Style,
    pub display: Display,
}

impl Span {
    pub fn bytes(&self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
    pub fn reveal_range(&self) -> Range<usize> {
        self.group_start as usize..self.group_end as usize
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub block: Block,
    pub columns: u32,
    pub fence_lines: Option<Range<u32>>,
    pub table: Option<Box<TableRow>>,
    spans: Range<u32>,
}

/// Bounded GFM subset: consistent cell count, simple pipe separators,
/// explicit alignment. Unrecognized or over-budget blocks stay literal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Alignment {
    Left,
    Center,
    Right,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Column {
    pub units: u16,
    pub alignment: Alignment,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableRow {
    pub columns: Arc<[Column]>,
    pub cells: Vec<Range<usize>>,
}

#[derive(Debug)]
pub struct Document {
    base: Arc<Base>,
    // At most eight exact line-local updates while the worker is preparing
    // the complete document. No chain of document snapshots.
    edits: Vec<(usize, Line, Vec<Span>)>,
}
#[derive(Debug)]
struct Base {
    lines: Vec<Line>,
    spans: Vec<Span>,
    table_bytes: usize,
    folds: FoldIndex,
}

impl Document {
    pub fn parse(source: &str) -> Option<Self> {
        if source.len() > MAX_BYTES {
            return None;
        }
        let mut result = Base {
            lines: Vec::new(),
            spans: Vec::new(),
            table_bytes: 0,
            folds: FoldIndex::default(),
        };
        let has_frontmatter = source
            .lines()
            .skip(1)
            .any(|s| matches!(s.trim_end(), "---" | "..."));
        let mut fence = None;
        let mut opening = None;
        let mut frontmatter = false;
        let mut raw_html = false;
        let mut frontmatter_end = None;
        let mut starts = Vec::new();
        let mut offset = 0usize;
        // Markdown block state only flows forward. Do not mix syntax from
        // inside fences/frontmatter into normal prose.
        for (index, source) in source.split('\n').enumerate() {
            if index == MAX_LINES {
                return None;
            }
            starts.push(offset as u32);
            offset += source.len() + 1;
            let source = source.strip_suffix('\r').unwrap_or(source);
            let start = result.spans.len();
            let block = if index == 0 && has_frontmatter && source.trim_end() == "---" {
                frontmatter = true;
                Block::Literal
            } else if frontmatter {
                if matches!(source.trim_end(), "---" | "...") {
                    frontmatter = false;
                    frontmatter_end = Some(index);
                }
                Block::Literal
            } else if fence.is_none() && (raw_html || source.trim_start().starts_with('<')) {
                raw_html = !source.trim().is_empty();
                Block::Literal
            } else if fence.is_none()
                && !source.trim().is_empty()
                && source.trim().chars().all(|c| c == '-')
                && result
                    .lines
                    .last()
                    .is_some_and(|line| matches!(line.block, Block::Text | Block::Heading(_)))
            {
                Block::Literal
            } else {
                parse_line(source, &mut fence, &mut result.spans)
            };
            if result.spans.len() > MAX_SPANS {
                return None;
            }
            result.lines.push(Line {
                block,
                columns: source.chars().count() as u32,
                fence_lines: None,
                table: None,
                spans: start as u32..result.spans.len() as u32,
            });
            if block == Block::Fence {
                if fence.is_some() {
                    opening = Some(index);
                } else if let Some(first) = opening.take() {
                    let group = first as u32..index as u32 + 1;
                    result.lines[first].fence_lines = Some(group.clone());
                    result.lines[index].fence_lines = Some(group);
                }
            }
        }
        if let Some(first) = opening {
            result.lines[first].fence_lines = Some(first as u32..result.lines.len() as u32);
        }
        recognize_tables(source, &mut result);
        result.folds = folds::collect(source, &result, &starts, frontmatter_end);
        result.table_bytes = result
            .lines
            .iter()
            .filter_map(|l| l.table.as_deref())
            .map(|t| {
                size_of::<TableRow>()
                    + t.cells.capacity() * size_of::<Range<usize>>()
                    + std::mem::size_of_val(t.columns.as_ref())
            })
            .sum();
        Some(Self {
            base: Arc::new(result),
            edits: Vec::new(),
        })
    }

    /// Keep a projection only when exactly one logical line changes and
    /// neither old nor new line changes any multiline block state. Per-line
    /// byte spans are freshly parsed (bounded 8KiB) outside rendering.
    pub fn edited_line(&self, before: &str, after: &str) -> Option<Self> {
        if after.len() > MAX_BYTES {
            return None;
        }
        let prefix = before
            .bytes()
            .zip(after.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let start = before.as_bytes()[..prefix]
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i + 1);
        let end = |s: &str| {
            s.as_bytes()[prefix..]
                .iter()
                .position(|b| *b == b'\n')
                .map_or(s.len(), |i| prefix + i)
        };
        let old_end = end(before);
        let new_end = end(after);
        if before.as_bytes()[old_end..] != after.as_bytes()[new_end..] {
            return None;
        }
        let index = before.as_bytes()[..start]
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        let old = self.line(index)?.0.block;
        let source = after.get(start..new_end)?;
        if source.len() > MAX_INLINE
            || matches!(
                old,
                Block::Fence
                    | Block::Code
                    | Block::Literal
                    | Block::TableCandidate
                    | Block::TableHeader
                    | Block::TableRule
                    | Block::TableBody
            )
            || source.trim_end() == "..."
            || source.trim().chars().all(|c| c == '-')
            || self
                .line(index + 1)
                .is_some_and(|(l, _)| matches!(l.block, Block::Literal | Block::Rule))
        {
            return None;
        }
        let mut spans = Vec::new();
        let mut fence = None;
        let block = parse_line(source, &mut fence, &mut spans);
        if fence.is_some() || matches!(block, Block::Fence | Block::Literal | Block::TableCandidate)
        {
            return None;
        }
        let mut edits = self.edits.clone();
        let record = (
            index,
            Line {
                block,
                columns: source.chars().count() as u32,
                fence_lines: None,
                table: None,
                spans: 0..spans.len() as u32,
            },
            spans,
        );
        match edits.binary_search_by_key(&index, |e| e.0) {
            Ok(i) => edits[i] = record,
            Err(i) if edits.len() < 8 => edits.insert(i, record),
            _ => return None,
        }
        Some(Self {
            base: self.base.clone(),
            edits,
        })
    }

    pub fn line(&self, index: usize) -> Option<(&Line, &[Span])> {
        if let Ok(i) = self.edits.binary_search_by_key(&index, |e| e.0) {
            let (_, line, spans) = &self.edits[i];
            return Some((line, spans));
        }
        let line = self.base.lines.get(index)?;
        Some((
            line,
            &self.base.spans[line.spans.start as usize..line.spans.end as usize],
        ))
    }

    #[cfg(test)]
    fn lines(&self) -> &[Line] {
        &self.base.lines
    }

    pub fn task(&self, index: usize, source: &str) -> Option<(usize, char)> {
        let (_, spans) = self.line(index)?;
        let span = spans
            .iter()
            .find(|s| matches!(s.display, Display::Checked | Display::Unchecked))?;
        let r = span.bytes();
        let marker = source.get(r.clone())?;
        let pos = marker.find('[')? + 1;
        let ch = marker.as_bytes().get(pos).copied()? as char;
        (matches!(ch, ' ' | 'x' | 'X') && marker.as_bytes().get(pos + 1) == Some(&b']'))
            .then_some((r.start + pos, ch))
    }

    /// Line-local visual projection is not a new block analysis. Only the
    /// exact, complete worker snapshot can publish semantic folding descriptors.
    pub fn folds(&self) -> Option<&FoldIndex> {
        self.edits.is_empty().then_some(&self.base.folds)
    }

    pub fn bytes(&self) -> usize {
        self.base.lines.capacity() * size_of::<Line>()
            + self.base.table_bytes
            + self.base.folds.bytes()
            + self.base.spans.capacity() * size_of::<Span>()
            + self.edits.capacity() * size_of::<(usize, Line, Vec<Span>)>()
            + self
                .edits
                .iter()
                .map(|(_, _, s)| s.capacity() * size_of::<Span>())
                .sum::<usize>()
    }
}

fn add(spans: &mut Vec<Span>, range: Range<usize>, style: Style, display: Display) {
    if !range.is_empty() && (style != Style::default() || display != Display::Text) {
        spans.push(Span {
            start: range.start as u32,
            end: range.end as u32,
            group_start: range.start as u32,
            group_end: range.end as u32,
            style,
            display,
        });
    }
}
fn marker(spans: &mut Vec<Span>, range: Range<usize>, display: Display) {
    add(spans, range, Style::SYNTAX, display);
}
fn grouped(spans: &mut Vec<Span>, range: Range<usize>, group: Range<usize>) {
    if range.is_empty() {
        return;
    }
    marker(spans, range, Display::Hidden);
    let span = spans.last_mut().unwrap();
    span.group_start = group.start as u32;
    span.group_end = group.end as u32;
}

fn parse_line(source: &str, fence: &mut Option<(u8, usize)>, spans: &mut Vec<Span>) -> Block {
    let indent = source.bytes().take_while(|&b| b == b' ').count();
    let body = &source[indent..];
    let fence_marker = body
        .as_bytes()
        .first()
        .copied()
        .filter(|b| matches!(b, b'`' | b'~'))
        .map(|symbol| (symbol, body.bytes().take_while(|&b| b == symbol).count()));
    if let Some((symbol, count)) = *fence {
        if indent <= 3
            && fence_marker
                .is_some_and(|(b, n)| b == symbol && n >= count && body[n..].trim().is_empty())
        {
            *fence = None;
            marker(spans, indent..source.len(), Display::Hidden);
            return Block::Fence;
        }
        return Block::Code;
    }
    if indent <= 3
        && let Some((symbol, n)) = fence_marker.filter(|&(_, n)| n >= 3)
        && (symbol != b'`' || !body[n..].contains('`'))
    {
        *fence = Some((symbol, n));
        marker(spans, indent..indent + n, Display::Hidden);
        return Block::Fence;
    }
    if body.is_empty() {
        return Block::Blank;
    }
    if indent <= 3 && cells(source).is_some() {
        return Block::TableCandidate;
    }

    if source.len() > MAX_INLINE
        || indent >= 4
        || body.starts_with(['\t', '<', '|'])
        || body.contains('<')
    {
        return Block::Literal;
    }
    // A thematic break is not a bullet list. Setext headings and tables
    // aren't restructured by this line-based model.
    let trim = body.trim();
    if let Some(c) = trim.chars().next().filter(|c| matches!(c, '-' | '*' | '_'))
        && trim.chars().filter(|c| !c.is_whitespace()).count() >= 3
        && trim.chars().all(|ch| ch == c || ch == ' ' || ch == '\t')
    {
        marker(spans, indent..source.len(), Display::Hidden);
        return Block::Rule;
    }
    let mut at = indent;
    let mut block = Block::Text;
    let mut base_style = Style::default();
    let heading = body.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&heading)
        && body
            .as_bytes()
            .get(heading)
            .is_none_or(|b| b.is_ascii_whitespace())
    {
        at += heading;
        while source
            .as_bytes()
            .get(at)
            .is_some_and(|b| matches!(b, b' ' | b'\t'))
        {
            at += 1;
        }
        grouped(spans, indent..at, indent..source.len());
        block = Block::Heading(heading as u8);
    } else if body.starts_with("> ") || body == ">" {
        at += if body.len() == 1 { 1 } else { 2 };
        marker(spans, indent..at, Display::Hidden);
        block = Block::Quote;
    } else {
        let digits = body.bytes().take_while(u8::is_ascii_digit).count();
        let ordered = (1..=9).contains(&digits)
            && matches!(body.as_bytes().get(digits), Some(b'.' | b')'))
            && matches!(body.as_bytes().get(digits + 1), Some(b' ' | b'\t'));
        if matches!(body.as_bytes(), [b'-' | b'+' | b'*', b' ' | b'\t', ..]) || ordered {
            let prefix = if ordered { digits + 2 } else { 2 };
            at += prefix;
            block = Block::List;
            let task = &source[at..];
            if matches!(
                task.as_bytes(),
                [b'[', b' ' | b'x' | b'X', b']', b' ' | b'\t', ..]
            ) {
                let display = if task.as_bytes()[1] == b' ' {
                    Display::Unchecked
                } else {
                    Display::Checked
                };
                at += 4;
                if display == Display::Checked {
                    base_style = Style::STRIKE;
                }
                marker(spans, indent..at, display);
            } else if !ordered {
                marker(spans, indent..at, Display::Bullet);
            }
        }
    }
    let mut end = source.len();
    let mut heading_tail = None;
    if matches!(block, Block::Heading(_)) {
        let trimmed = source[..end].trim_end();
        let n = trimmed.bytes().rev().take_while(|&b| b == b'#').count();
        let before = trimmed.len() - n;
        if n > 0
            && before >= at
            && source
                .as_bytes()
                .get(before.wrapping_sub(1))
                .is_some_and(u8::is_ascii_whitespace)
        {
            end = source[..before].trim_end().len().max(at);
            heading_tail = Some(end..source.len());
        }
    }
    let before = spans.len();
    let mut budget = 128;
    inline(source, at..end, base_style, 0, &mut budget, spans);
    if budget == 0 {
        spans.truncate(before);
    } // no partial uncertain syntax
    if let Some(tail) = heading_tail {
        grouped(spans, tail, indent..source.len());
    }
    block
}

fn cells(source: &str) -> Option<Vec<Range<usize>>> {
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
fn recognize_tables(source: &str, base: &mut Base) {
    let lines: Vec<_> = source
        .split('\n')
        .map(|s| s.strip_suffix('\r').unwrap_or(s))
        .collect();
    let mut i = 0;
    while i + 1 < lines.len() {
        if base.lines[i].block != Block::TableCandidate
            || base.lines[i + 1].block != Block::TableCandidate
        {
            i += 1;
            continue;
        }
        let Some(header) = cells(lines[i]) else {
            i += 1;
            continue;
        };
        let Some(rule) = cells(lines[i + 1]) else {
            i += 1;
            continue;
        };
        let Some(mut spec) = rule
            .iter()
            .map(|r| {
                alignment(&lines[i + 1][r.clone()]).map(|alignment| Column {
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
        while end < lines.len() && base.lines[end].block == Block::TableCandidate {
            let Some(row) = cells(lines[end]).filter(|r| r.len() == spec.len()) else {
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
                let units: usize = lines[i + row][r.clone()]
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
                        lines[i + row],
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
        for (row, (spans, ranges)) in staged.into_iter().enumerate() {
            let line = &mut base.lines[i + row];
            line.block = match row {
                0 => Block::TableHeader,
                1 => Block::TableRule,
                _ => Block::TableBody,
            };
            line.spans = (start + spans.start) as u32..(start + spans.end) as u32;
            line.table = Some(Box::new(TableRow {
                columns: spec.clone(),
                cells: ranges,
            }));
        }
        i = end;
    }
}

fn escaped(source: &str, at: usize) -> bool {
    source.as_bytes()[..at]
        .iter()
        .rev()
        .take_while(|&&b| b == b'\\')
        .count()
        % 2
        == 1
}

/// Bounded conservative inline recognition. Delimiters must have unambiguous
/// flanks and exact runs; nested recognized *different* syntax is allowed.
/// Unsupported entities, HTML, multiline emphasis, references and embeds
/// remain in source form. Never infer or rewrite their content.
fn inline(
    source: &str,
    range: Range<usize>,
    style: Style,
    depth: u8,
    budget: &mut usize,
    spans: &mut Vec<Span>,
) {
    if depth >= 8 {
        add(spans, range, style, Display::Text);
        return;
    }
    let mut at = range.start;
    let mut plain = at;
    let bytes = source.as_bytes();
    while at < range.end {
        let ch = source[at..].chars().next().unwrap();
        let next = ch.len_utf8();
        let candidate = ch.is_ascii() && matches!(ch, '`' | '*' | '_' | '~' | '=' | '[' | '!');
        if !candidate {
            at += next;
            continue;
        }
        if escaped(source, at) {
            at += bytes[at..range.end]
                .iter()
                .take_while(|&&b| b == ch as u8)
                .count()
                .max(1);
            continue;
        }
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        // Do not partially visually interpret image/embed/reference syntax.
        if ch == '[' && bytes.get(at + 1) == Some(&b'[') {
            if let Some(n) = source[at + 2..range.end].find("]]") {
                let close = at + 2 + n;
                let inner = &source[at + 2..close];
                if !inner.is_empty() && !inner.contains(['[', ']', '\\']) {
                    let label = inner.find('|').map_or(at + 2, |n| at + 3 + n);
                    if label < close && !source[label..close].contains('|') {
                        add(spans, plain..at, style, Display::Text);
                        grouped(spans, at..label, at..close + 2);
                        add(spans, label..close, style.with(Style::LINK), Display::Text);
                        grouped(spans, close..close + 2, at..close + 2);
                        at = close + 2;
                        plain = at;
                        continue;
                    }
                }
                at = close + 2;
            } else {
                at = range.end;
            }
            continue;
        }
        if ch == '!' && bytes.get(at + 1) == Some(&b'[') {
            if let Some(n) = source[at..range.end].find(']') {
                at += n + 1;
                if bytes.get(at) == Some(&b']') {
                    at += 1;
                }
                if bytes.get(at) == Some(&b'(')
                    && let Some(n) = source[at..range.end].find(')')
                {
                    at += n + 1;
                }
            } else {
                at = range.end;
            }
            continue;
        }
        if ch == '[' {
            if let Some(n) = source[at + 1..range.end].find("](") {
                let close = at + 1 + n;
                let label = &source[at + 1..close];
                if let Some(n) = source[close + 2..range.end].find(')') {
                    let end = close + 2 + n + 1;
                    let dest = &source[close + 2..end - 1];
                    if !label.is_empty()
                        && !label.contains(['[', ']', '\\'])
                        && !dest.is_empty()
                        && !dest.contains(['(', ')', '\\', '\n'])
                        && !dest.chars().any(char::is_whitespace)
                    {
                        add(spans, plain..at, style, Display::Text);
                        grouped(spans, at..at + 1, at..end);
                        inline(
                            source,
                            at + 1..close,
                            style.with(Style::LINK),
                            depth + 1,
                            budget,
                            spans,
                        );
                        grouped(spans, close..end, at..end);
                        at = end;
                        plain = at;
                        continue;
                    }
                }
            }
            if let Some(n) = source[at + 1..range.end].find(']') {
                at += n + 2;
                if bytes.get(at) == Some(&b'[')
                    && let Some(n) = source[at + 1..range.end].find(']')
                {
                    at += n + 2;
                }
            } else {
                at = range.end;
            }
            continue;
        }
        let n = bytes[at..range.end]
            .iter()
            .take_while(|&&b| b == ch as u8)
            .count();
        let kind = match (ch, n) {
            ('`', 1..=16) => Style::CODE,
            ('*' | '_', 2) => Style::BOLD,
            ('*' | '_', 1) => Style::ITALIC,
            ('*' | '_', 3) => Style::BOLD.with(Style::ITALIC),
            ('~', 2) => Style::STRIKE,
            ('=', 2) => Style::MARK,
            _ => {
                at += n.max(1);
                continue;
            }
        };
        let start = at + n;
        let before = source[..at].chars().next_back();
        let after = source[start..range.end].chars().next();
        let code = kind == Style::CODE;
        let opens = code
            || after.is_some_and(|c| !c.is_whitespace())
                && (ch != '_' || !before.is_some_and(char::is_alphanumeric));
        if !opens || start == range.end {
            at = start;
            continue;
        }
        let mut close = None;
        let mut search = start;
        while let Some(relative) = source[search..range.end].find(ch) {
            let i = search + relative;
            let count = bytes[i..range.end]
                .iter()
                .take_while(|&&b| b == ch as u8)
                .count();
            let before = source[..i].chars().next_back();
            let after = source[i + count..range.end].chars().next();
            if count == n
                && i > start
                && (code
                    || (!escaped(source, i)
                        && before.is_some_and(|c| !c.is_whitespace())
                        && (ch != '_' || !after.is_some_and(char::is_alphanumeric))))
            {
                close = Some(i);
                break;
            }
            // Don't accidentally pair over another delimiter with the same
            // exact width and an invalid flank.
            if count == n && !code {
                break;
            }
            search = i + count;
        }
        let Some(close) = close else {
            at = start;
            continue;
        };
        add(spans, plain..at, style, Display::Text);
        grouped(spans, at..start, at..close + n);
        if code {
            add(spans, start..close, style.with(kind), Display::Text);
        } else {
            inline(
                source,
                start..close,
                style.with(kind),
                depth + 1,
                budget,
                spans,
            );
        }
        grouped(spans, close..close + n, at..close + n);
        at = close + n;
        plain = at;
    }
    add(spans, plain..range.end, style, Display::Text);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_spans_unicode_nested_code_and_inert_links() {
        let source = "# Привет **жирный *курсив***\n- [x] [ссылка](https://example.test)\n```rust\n# **literal**\n```\n![raw](remote)\nfoo_bar_baz";
        let doc = Document::parse(source).unwrap();
        for (i, line) in source.split('\n').enumerate() {
            let (_, spans) = doc.line(i).unwrap();
            let mut end = 0;
            for span in spans {
                let range = span.bytes();
                assert!(range.start >= end && line.get(range.clone()).is_some());
                end = range.end;
            }
        }
        assert_eq!(doc.lines()[0].block, Block::Heading(1));
        assert_eq!(doc.line(1).unwrap().1[0].display, Display::Checked);
        assert_eq!(doc.lines()[3].block, Block::Code);
        assert!(doc.line(3).unwrap().1.is_empty());
        assert!(
            doc.line(5)
                .unwrap()
                .1
                .iter()
                .all(|s| s.display == Display::Text)
        );
        assert!(
            doc.line(6)
                .unwrap()
                .1
                .iter()
                .all(|s| s.display == Display::Text)
        );
    }
    #[test]
    fn tables_preserve_exact_cells_and_reject_unknown_syntax() {
        let source = "| Left | Right |\n| :--- | ---: |\n| **Жирный** | 42 |\n\n";
        let document = Document::parse(source).unwrap();
        assert_eq!(document.line(0).unwrap().0.block, Block::TableHeader);
        let row = document.line(2).unwrap().0.table.as_ref().unwrap();
        assert_eq!(row.columns[1].alignment, Alignment::Right);
        assert_eq!(
            &source.lines().nth(2).unwrap()[row.cells[0].clone()],
            "**Жирный**"
        );
        assert!(
            document
                .edited_line(source, &source.replace("42", "43"))
                .is_none()
        );
        assert!(
            Document::parse("| x | y |\n| --- | no |")
                .unwrap()
                .line(0)
                .unwrap()
                .0
                .table
                .is_none()
        );
    }
    #[test]
    fn inline_projection_is_exact_and_structural_changes_refuse() {
        let before = "# Heading\n**Привет** and *world*\n```\ncode\n```\n";
        let after = "# Heading\n**Привет!** and *world*\n```\ncode\n```\n";
        let original = Document::parse(before).unwrap();
        let projected = original.edited_line(before, after).unwrap();
        let expected = Document::parse(after).unwrap();
        for index in 0..expected.base.lines.len() {
            let (line, spans) = projected.line(index).unwrap();
            let (want, want_spans) = expected.line(index).unwrap();
            assert_eq!(line.block, want.block);
            assert_eq!(line.columns, want.columns);
            assert_eq!(spans, want_spans);
        }
        assert!(
            original
                .edited_line(before, &before.replace("**Привет** and *world*", "~~~"))
                .is_none()
        );
        assert!(
            original
                .edited_line(before, &before.replace("Heading", "Heading\nNew line"))
                .is_none()
        );
    }
    #[test]
    fn limits_and_malformed_input_stay_literal() {
        assert!(Document::parse(&"x".repeat(MAX_BYTES + 1)).is_none());
        let doc = Document::parse("**unclosed\n```\n# raw\n~~literal~~").unwrap();
        assert!(
            doc.line(0)
                .unwrap()
                .1
                .iter()
                .all(|s| s.display == Display::Text)
        );
        assert_eq!(doc.lines()[2].block, Block::Code);
        assert_eq!(doc.lines()[3].block, Block::Code);
    }
}
