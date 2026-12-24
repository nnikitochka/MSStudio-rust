//! Ctrl+/ следует обычному line-comment действию IDEA, не редактируя
//! строки, входящие в многострочные значения.
use super::{Edit, Range, Selection, line_end, line_range, line_start};
use crate::workspace::{SyntaxAnalysis, SyntaxFormat};
use msstudio::{
    hocon::HoconHighlightKind as H, properties::PropertiesHighlightKind as P,
    toml::TomlHighlightKind as T, yaml::YamlHighlightKind as Y,
};

pub(super) fn toggle(
    source: &str,
    selection: Selection,
    format: Option<SyntaxFormat>,
    analysis: Option<&SyntaxAnalysis>,
) -> Option<Edit> {
    let format = match format {
        Some(
            format @ (SyntaxFormat::Yaml
            | SyntaxFormat::Toml
            | SyntaxFormat::Properties
            | SyntaxFormat::Hocon),
        ) => format,
        _ => return None,
    };
    let selected = selection.sorted();
    let lines = line_range(source, selected.clone());
    if multiline_span(analysis, source, &lines) {
        return None;
    }
    let mut guard = LiteralGuard::new(format);
    let mut offset = 0;
    for line in source[..lines.start].split_inclusive('\n') {
        guard.observe(line.trim_end_matches('\n'));
    }
    let block = &source[lines.clone()];
    let single = !block.strip_suffix('\n').unwrap_or(block).contains('\n');
    let mut any_comment = false;
    let mut all_commented = true;
    // split_inclusive не создаёт лишний ряд после LF, но пустой EOF
    // остаётся самостоятельным рядом, когда на нём находится каретка.
    let rows = || {
        let text = &source[lines.clone()];
        text.split_inclusive('\n')
            .chain(text.is_empty().then_some(""))
    };
    for row in rows() {
        let line = row.strip_suffix('\n').unwrap_or(row);
        if guard.observe(line) {
            return None;
        }
        let marker = marker(format, line);
        if let Some((at, len)) = marker {
            if !real_comment(analysis, lines.start + offset + at, len) {
                return None;
            }
            any_comment = true;
        } else if single || !line.trim().is_empty() {
            all_commented = false;
        }
        offset += row.len();
    }
    let uncomment = any_comment && all_commented;
    let mut replacement = String::new();
    let mut mapped = selection;
    let mut at = lines.start;
    let whole = !selected.is_empty() && selected.start == lines.start && selected.end == lines.end;
    for row in rows() {
        let current = lines.start + replacement.len();
        let marker = marker(format, row.strip_suffix('\n').unwrap_or(row));
        let mutation = match (uncomment, marker) {
            (true, Some((start, len))) => (start..start + len, ""),
            (true, None) => (0..0, ""),
            (false, _) => (0..0, "#"),
        };
        let map = |byte: usize| {
            let local = byte - at;
            if whole && byte == lines.start {
                return lines.start;
            }
            let start = mutation.0.start;
            let end = mutation.0.end;
            let added = mutation.1.len();
            current
                + if local < start {
                    local
                } else if local < end {
                    start + (local - start).min(added)
                } else {
                    local - mutation.0.len() + added
                }
        };
        let touches = |byte: usize| {
            (at..at + row.len()).contains(&byte)
                || at + row.len() == byte && byte == lines.end && !row.ends_with('\n')
        };
        if touches(selection.head) {
            mapped.head = map(selection.head);
        }
        if touches(selection.anchor) {
            mapped.anchor = map(selection.anchor);
        }
        replacement.push_str(&row[..mutation.0.start]);
        replacement.push_str(mutation.1);
        replacement.push_str(&row[mutation.0.end..]);
        at += row.len();
    }
    let new_end = lines.start + replacement.len();
    if source[lines.clone()].ends_with('\n') {
        if selection.head == lines.end {
            mapped.head = new_end;
        }
        if selection.anchor == lines.end {
            mapped.anchor = new_end;
        }
    }
    if selected.is_empty() {
        let row = source[lines.clone()].trim_end_matches('\n');
        if row.trim().is_empty() && !uncomment {
            // Начало пустого комментария: каретка после маркера/отступа.
            mapped = Selection::caret(lines.start + replacement.trim_end_matches('\n').len());
        } else if source[lines.clone()].ends_with('\n') {
            // Стандартный IDEA keymap переводит одиночную каретку на следующую строку.
            let column = source[line_start(source, selection.head)..selection.head]
                .chars()
                .count();
            let next = &source[lines.end..line_end(source, lines.end)];
            let advance = next
                .char_indices()
                .nth(column)
                .map_or(next.len(), |(byte, _)| byte);
            mapped = Selection::caret(new_end + advance);
        }
    }
    (replacement != source[lines.clone()]).then_some(Edit {
        range: lines,
        text: replacement,
        selection: mapped,
    })
}

fn marker(format: SyntaxFormat, row: &str) -> Option<(usize, usize)> {
    let start = row
        .bytes()
        .take_while(|&b| {
            matches!(b, b' ' | b'\t') || format == SyntaxFormat::Properties && b == 0x0c
        })
        .count();
    let content = &row[start..];
    if content.starts_with('#') || format == SyntaxFormat::Properties && content.starts_with('!') {
        Some((start, 1))
    } else if format == SyntaxFormat::Hocon && content.starts_with("//") {
        Some((start, 2))
    } else {
        None
    }
}

// Актуальный анализ дополнительно подтверждает, что это синтаксический
// комментарий, а не случайные '#' или '!' внутри значения.
fn real_comment(analysis: Option<&SyntaxAnalysis>, at: usize, len: usize) -> bool {
    macro_rules! contains {
        ($doc:expr, $kind:expr) => {{
            let spans = &$doc.highlights;
            let next = spans.partition_point(|span| span.range.end <= at);
            spans.get(next).is_some_and(|span| {
                span.range.start == at && span.range.end >= at + len && span.kind == $kind
            })
        }};
    }
    match analysis {
        Some(SyntaxAnalysis::Yaml(doc)) => contains!(doc, Y::Comment),
        Some(SyntaxAnalysis::Toml(doc)) => contains!(doc, T::Comment),
        Some(SyntaxAnalysis::Properties(doc)) => contains!(doc, P::Comment),
        Some(SyntaxAnalysis::Hocon(doc)) => contains!(doc, H::Comment),
        _ => true,
    }
}

fn multiline_span(analysis: Option<&SyntaxAnalysis>, source: &str, lines: &Range<usize>) -> bool {
    macro_rules! contains {
        ($doc:expr, $pat:pat) => {{
            let spans = &$doc.highlights;
            let next = spans.partition_point(|span| span.range.end <= lines.start);
            spans[next..]
                .iter()
                .take_while(|span| span.range.start < lines.end)
                .any(|span| matches!(span.kind, $pat) && source[span.range.clone()].contains('\n'))
        }};
    }
    match analysis {
        Some(SyntaxAnalysis::Yaml(doc)) => contains!(doc, Y::Plain | Y::Quoted | Y::Key),
        Some(SyntaxAnalysis::Toml(doc)) => contains!(doc, T::String | T::Key),
        Some(SyntaxAnalysis::Hocon(doc)) => contains!(doc, H::String | H::Key),
        _ => false,
    }
}

/// Консервативная однопроходная проверка физического ряда, в том числе
/// пока worker ещё не обновил синтаксические токены после обычного ввода.
struct LiteralGuard {
    format: SyntaxFormat,
    quote: Option<Quote>,
    yaml_block: Option<usize>,
    continued_property: bool,
}

#[derive(Clone, Copy)]
struct Quote {
    byte: u8,
    triple: bool,
}

impl LiteralGuard {
    fn new(format: SyntaxFormat) -> Self {
        Self {
            format,
            quote: None,
            yaml_block: None,
            continued_property: false,
        }
    }

    fn observe(&mut self, line: &str) -> bool {
        if self.format == SyntaxFormat::Properties {
            let before = self.continued_property;
            let comment = !before && marker(self.format, line).is_some();
            self.continued_property =
                !comment && line.bytes().rev().take_while(|&byte| byte == b'\\').count() % 2 == 1;
            return before || self.continued_property;
        }
        let indent = super::indent_bytes(line);
        if let Some(header_indent) = self.yaml_block {
            if line.trim().is_empty() || indent > header_indent {
                return true;
            }
            self.yaml_block = None;
        }
        let before = self.quote.is_some();
        let bytes = line.as_bytes();
        let yaml = self.format == SyntaxFormat::Yaml;
        let mut i = 0;
        let mut node_start = true;
        while i < bytes.len() {
            let byte = bytes[i];
            if let Some(quote) = self.quote {
                if byte == b'\\'
                    && quote.byte == b'"'
                    && !(quote.triple && self.format == SyntaxFormat::Hocon)
                {
                    i += 2;
                    continue;
                }
                if byte == quote.byte {
                    if quote.triple {
                        let count = bytes[i..].iter().take_while(|&&next| next == byte).count();
                        if count >= 3 {
                            self.quote = None;
                        }
                        i += count;
                        continue;
                    }
                    if yaml && byte == b'\'' && bytes.get(i + 1) == Some(&byte) {
                        i += 2;
                        continue;
                    }
                    self.quote = None;
                    node_start = false;
                }
                i += 1;
                continue;
            }
            let token_start =
                i == 0 || bytes[i - 1].is_ascii_whitespace() || b":,?[-{".contains(&bytes[i - 1]);
            if (byte == b'#' && (!yaml || i == 0 || bytes[i - 1].is_ascii_whitespace()))
                || (self.format == SyntaxFormat::Hocon && bytes[i..].starts_with(b"//"))
            {
                break;
            }
            if (byte == b'"' || byte == b'\'' && self.format != SyntaxFormat::Hocon)
                && (!yaml || node_start)
            {
                let triple = !yaml && bytes[i..].starts_with(&[byte; 3]);
                self.quote = Some(Quote { byte, triple });
                i += if triple { 3 } else { 1 };
                continue;
            }
            // Допускаем anchors/tags перед индикатором. Непонятный случай
            // считаем литеральным, а не превращаем случайно часть строки в код.
            if yaml && token_start && matches!(byte, b'|' | b'>') {
                let suffix = &bytes[i + 1..];
                let end = suffix
                    .iter()
                    .position(|byte| byte.is_ascii_whitespace())
                    .unwrap_or(suffix.len());
                if suffix[..end]
                    .iter()
                    .all(|byte| matches!(byte, b'+' | b'-' | b'1'..=b'9'))
                {
                    let tail = &line[i + 1 + end..];
                    if tail.trim().is_empty() || tail.trim_start().starts_with('#') {
                        self.yaml_block = Some(indent);
                        return true;
                    }
                }
            }
            if yaml && !byte.is_ascii_whitespace() {
                if node_start && matches!(byte, b'&' | b'!') {
                    // Anchor/tag — префикс узла, разрешает затем quoted scalar.
                    i += 1;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    continue;
                }
                let boundary = bytes
                    .get(i + 1)
                    .is_none_or(|byte| byte.is_ascii_whitespace());
                // В flow-коллекциях пробелы между ключом, запятой и
                // quoted scalar необязательны. Не пропускаем такой literal.
                node_start = matches!(byte, b'[' | b'{' | b',' | b':')
                    || node_start && matches!(byte, b'-' | b'?') && boundary;
            }
            i += 1;
        }
        before || self.quote.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_escaped_quote_run_stays_literal_in_one_pass() {
        let mut guard = LiteralGuard::new(SyntaxFormat::Yaml);
        let source = format!("value: '{}.", "'".repeat(200_000));
        assert!(guard.observe(&source));
        assert!(guard.observe("  #literal'"));
        assert!(!guard.observe("# real comment"));
    }
}
