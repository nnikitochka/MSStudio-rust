//! Ctrl+/ следует обычному line-comment действию IDEA, не редактируя
//! строки, входящие в многострочные значения.
use super::lexical::{LiteralGuard, marker};
use super::{Edit, Range, Selection, line_end, line_range, line_start};
use crate::domain::{
    hocon::HoconHighlightKind as H, properties::PropertiesHighlightKind as P,
    toml::TomlHighlightKind as T, yaml::YamlHighlightKind as Y,
};
use crate::workspace::{SyntaxAnalysis, SyntaxFormat};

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
    let selected = selection.range();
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
