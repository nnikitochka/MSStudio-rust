//! Структурные направляющие визуального снимка. Не зависят от egui и не
//! вычисляются при отрисовке; направление хранится одним интервалом на блок.

use std::{cmp::Reverse, mem::size_of, ops::Range, sync::Arc};

use msstudio::{
    hocon::HoconHighlightKind as H, json::JsonHighlightKind as J, toml::TomlHighlightKind as T,
    yaml::YamlHighlightKind as Y,
};

use super::{PreviewText, analysis::SyntaxAnalysis, word_char};

const MAX_LINES: usize = 100_000;
const MAX_GUIDES: usize = 16_384;
const NO_PARENT: u32 = u32::MAX;
const TAB_WIDTH: u32 = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct IndentGuide {
    pub header: u32,
    pub end: u32,
    pub column: u32,
    parent: u32,
}

#[derive(Default)]
pub(crate) struct IndentGuides {
    guides: Vec<IndentGuide>,
    leading: Vec<Leading>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Leading {
    chars: u32,
    visual: u32,
    empty: bool,
}

#[derive(Clone, Copy)]
struct Line {
    leading: Leading,
    indent: u32,
    inferred: bool,
    closing: bool,
}

impl IndentGuides {
    pub(super) fn build(analysis: &SyntaxAnalysis, text: &str) -> Option<Self> {
        use super::analysis::SyntaxDiagnosticKind as D;
        if analysis
            .diagnostics()
            .any(|d| matches!(d.kind, D::Syntax | D::ResourceLimit | D::Unavailable))
        {
            return None;
        }
        macro_rules! guides {
            ($a:expr, $comment:expr, $punctuation:expr) => {{
                let a = $a;
                Some(if a.has_structure() {
                    calculate(
                        text,
                        a.protected_scalar_ranges(),
                        a.highlights.iter().filter_map(|token| {
                            let punctuation = token.kind == $punctuation;
                            (token.kind == $comment || punctuation)
                                .then_some((token.range.clone(), punctuation))
                        }),
                    )
                } else {
                    Self::default()
                })
            }};
        }
        match analysis {
            SyntaxAnalysis::Yaml(a) => guides!(a, Y::Comment, Y::Punctuation),
            SyntaxAnalysis::Json(a) => guides!(a, J::Comment, J::Punctuation),
            SyntaxAnalysis::Toml(a) => guides!(a, T::Comment, T::Punctuation),
            SyntaxAnalysis::Hocon(a) => guides!(a, H::Comment, H::Punctuation),
            SyntaxAnalysis::Properties(_) => Some(Self::default()),
        }
    }

    /// Проецируем подтверждённые интервалы на текущие строки, не выполняя
    /// парсер и не строя новых уровней. Это только визуальная геометрия.
    pub(super) fn project(
        self: &Arc<Self>,
        before: &PreviewText,
        after: &PreviewText,
    ) -> Arc<Self> {
        if self.is_empty() {
            return self.clone();
        }
        let old_count = before.line_count();
        let new_count = after.line_count();
        if self.leading.len() != old_count || new_count > MAX_LINES {
            return Arc::new(Self::default());
        }
        let common = old_count.min(new_count);
        let first = (0..common)
            .take_while(|&row| before.line(row) == after.line(row))
            .count();
        let suffix = (0..common - first)
            .take_while(|&n| before.line(old_count - 1 - n) == after.line(new_count - 1 - n))
            .count();
        let old_end = old_count - suffix;
        let new_end = new_count - suffix;
        // Обычное изменение слов/значений не меняет ни отступ, ни
        // грамматические разделители. Переиспользуем тот же индекс.
        if old_end == new_end
            && (first..new_end).all(|row| {
                self.leading[row] == leading(after.line(row))
                    && word_edit(before.line(row), after.line(row))
            })
        {
            return self.clone();
        }

        let blank_edit = (first..old_end).all(|row| self.leading[row].empty)
            && (first..new_end).all(|row| leading(after.line(row)).empty);
        let mut current = Vec::with_capacity(new_count);
        current.extend_from_slice(&self.leading[..first]);
        current.extend((first..new_end).map(|row| leading(after.line(row))));
        current.extend_from_slice(&self.leading[old_end..]);

        let mut guides = Vec::with_capacity(self.guides.len());
        for guide in &self.guides {
            let old_header = guide.header as usize;
            let old_stop = guide.end as usize;
            let (header, end) = if blank_edit {
                // Вставка/удаление пустых строк не создаёт заголовки.
                // Интервалы переносятся через точную границу совпадения.
                let header = if old_header < first {
                    old_header
                } else if old_header >= old_end {
                    new_end + old_header - old_end
                } else {
                    continue;
                };
                let end = if old_stop <= first {
                    old_stop
                } else if old_stop >= old_end {
                    new_end + old_stop - old_end
                } else {
                    first
                };
                (header, end)
            } else {
                // Неизвестный грамматический разделитель (или изменение
                // отступа) может открыть многострочный скаляр. Сохраняем
                // только подтверждённый префикс, включая прежний ведущий
                // отступ первого затронутого ряда при его наличии.
                if old_header >= first {
                    continue;
                }
                let boundary = first
                    + usize::from(
                        current
                            .get(first)
                            .is_some_and(|info| info.empty || info.visual > guide.column),
                    );
                (old_header, old_stop.min(boundary))
            };
            if header + 1 < end {
                guides.push(IndentGuide {
                    header: header as u32,
                    end: end as u32,
                    column: guide.column,
                    parent: NO_PARENT,
                });
            }
        }
        if guides.is_empty() {
            return Arc::new(Self::default());
        }
        index_parents(&mut guides);
        Arc::new(Self {
            guides,
            leading: current,
        })
    }

    pub(crate) fn at(&self, line: usize) -> impl Iterator<Item = &IndentGuide> {
        let line = line as u32;
        // От бинарно найденного последнего начала идём только по цепочке
        // родителей, в том числе если родитель начался выше viewport.
        let mut index = self
            .guides
            .partition_point(|g| g.header < line)
            .checked_sub(1);
        std::iter::from_fn(move || {
            let guide = self.guides.get(index?)?;
            index = (guide.parent != NO_PARENT).then_some(guide.parent as usize);
            Some(guide)
        })
        .filter(move |guide| line < guide.end)
    }

    pub(super) fn bytes(&self) -> usize {
        self.guides.capacity() * size_of::<IndentGuide>()
            + self.leading.capacity() * size_of::<Leading>()
    }

    pub(crate) fn can_draw(&self, line: usize, column: u32) -> bool {
        self.leading
            .get(line)
            .is_some_and(|leading| leading.empty || column <= leading.visual)
    }

    pub(crate) fn caret_column(&self, line: usize, column: usize, source: &str) -> Option<u32> {
        let leading = self.leading.get(line)?;
        if column > leading.chars as usize {
            return None;
        }
        // Для обычных пробелов ничего не сканируем повторно. В prefix,
        // состоящем из ASCII пробелов и tab, byte index совпадает с char.
        Some(if leading.chars == leading.visual {
            column as u32
        } else {
            whitespace_width(&source[..column]).1
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.guides.is_empty()
    }
}

/// Используем реальную геометрию Mono egui: пробел = ячейка, tab = 4
/// ячейки. Для пустого префикса возвращаем 0; если в нём уже есть текст,
/// это не колонка направляющей.
pub(crate) fn whitespace_width(text: &str) -> (usize, u32) {
    let mut chars = 0;
    let mut width = 0;
    for byte in text.bytes() {
        match byte {
            b' ' => width += 1,
            b'\t' => width += TAB_WIDTH,
            _ => break,
        }
        chars += 1;
    }
    (chars, width)
}

fn leading(line: &str) -> Leading {
    let (chars, visual) = whitespace_width(line);
    Leading {
        chars: chars as u32,
        visual,
        empty: chars == line.len(),
    }
}

/// Только изменение внутри существующего слова; не выдаём новый
/// пустой токен, кавычку или разделитель за прежнюю структуру.
fn word_edit(before: &str, after: &str) -> bool {
    if before == after {
        return true;
    }
    let prefix = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let start = before.floor_char_boundary(prefix);
    let suffix = before[start..]
        .bytes()
        .rev()
        .zip(after[start..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old_end = before.ceil_char_boundary(before.len() - suffix);
    let new_end = after.len() - (before.len() - old_end);
    let left = before[..start].chars().next_back();
    let right = before[old_end..].chars().next();
    // YAML |2 / >-2 меняют границу скаляра даже при замене одной цифры.
    if left.is_some_and(|ch| !ch.is_whitespace())
        && before[..start]
            .split_whitespace()
            .next_back()
            .is_some_and(|token| token.starts_with(['|', '>']))
    {
        return false;
    }
    let horizontal = |ch: char| matches!(ch, ' ' | '\t');
    let removed = &before[start..old_end];
    let inserted = &after[start..new_end];
    let adjacent_space = left.is_some_and(horizontal) || right.is_some_and(horizontal);
    if removed.chars().all(horizontal)
        && inserted.chars().all(horizontal)
        && (!removed.is_empty() || adjacent_space)
        && (!inserted.is_empty() || adjacent_space)
    {
        // Меняется ширина существующего разделителя, но ни ведущий
        // отступ (проверен вызывающим), ни границы токенов не меняются.
        return true;
    }

    let word = |ch: char| word_char(ch) && ch != '$';
    let adjacent_word = left.is_some_and(word) || right.is_some_and(word);
    let quoted = matches!(left, Some('\'' | '"'))
        && left == right
        && before[..start].chars().rev().nth(1) != left
        && before[old_end..].chars().nth(1) != right;
    // Локальные пробелы в словесном значении безопасны, пока не меняют
    // примыкание к синтаксическому разделителю и не меняют leading.
    let spaces = removed.chars().chain(inserted.chars()).any(horizontal);
    let part = |ch: char| word(ch) || horizontal(ch) || matches!(ch, '-' | '.');
    if spaces && !quoted && (!left.is_some_and(word) || right.is_some_and(|ch| !word(ch))) {
        return false;
    }
    removed.chars().all(part)
        && inserted.chars().all(part)
        && (removed.chars().any(word) || adjacent_word || quoted)
        && (inserted.chars().any(word) || adjacent_word || quoted)
}

fn calculate(
    text: &str,
    scalar_ranges: impl Iterator<Item = Range<usize>>,
    tokens: impl Iterator<Item = (Range<usize>, bool)>,
) -> IndentGuides {
    let mut scalars: Vec<_> = scalar_ranges.collect();
    scalars.sort_unstable_by_key(|range| (range.start, Reverse(range.end)));
    let mut scalars = scalars.into_iter().peekable();
    let mut scalar_end = 0;
    let mut tokens = tokens.peekable();
    let mut lines = Vec::new();
    let mut offset = 0;
    let mut last_indent = 0;
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if lines.len() == MAX_LINES {
            return IndentGuides::default();
        }
        let leading = leading(line);
        let spaces = leading.chars as usize;
        let token_start = offset + spaces;
        while scalars.peek().is_some_and(|range| range.start < offset) {
            scalar_end = scalar_end.max(scalars.next().unwrap().end);
        }
        while tokens
            .peek()
            .is_some_and(|(range, _)| range.end <= token_start)
        {
            tokens.next();
        }
        let token = tokens
            .peek()
            .filter(|(range, _)| range.contains(&token_start));
        let continued = scalar_end > token_start;
        let inferred = !continued
            && (spaces == line.len() || token.is_some_and(|(_, punctuation)| !punctuation));
        let indent = if continued {
            last_indent
        } else {
            leading.visual
        };
        let closing = !continued
            && token.is_some_and(|(_, punctuation)| *punctuation)
            && line
                .as_bytes()
                .get(spaces)
                .is_some_and(|ch| matches!(ch, b']' | b'}'));
        lines.push(Line {
            indent,
            inferred,
            closing,
            leading,
        });
        if !inferred {
            last_indent = indent;
        }
        offset += raw.len() + 1;
    }

    // IDEA определяет отступы пустых/комментированных строк по соседним
    // строкам; перед настоящей закрывающей скобкой оставляет верхний уровень.
    let mut top = 0;
    let mut index = 0;
    while index < lines.len() {
        if !lines[index].inferred {
            top = lines[index].indent;
            index += 1;
            continue;
        }
        let first = index;
        while index < lines.len() && lines[index].inferred {
            index += 1;
        }
        let indent = lines.get(index).map_or(top, |next| {
            if next.closing {
                top
            } else {
                top.min(next.indent)
            }
        });
        for line in &mut lines[first..index] {
            line.indent = indent;
        }
    }

    // Уровень соответствует *предыдущей* строке перед увеличением отступа.
    // Это не вертикальные линии через каждые N пробелов, и col=0 не рисуется.
    let mut stack: Vec<(usize, u32)> = Vec::new();
    let mut guides = Vec::new();
    let mut close = |header: usize, level, end: usize| {
        if level == 0 || guides.len() >= MAX_GUIDES {
            return;
        }
        let mut header = header;
        while header > 0 && lines[header].inferred {
            header -= 1;
        }
        if header + 1 < end {
            guides.push(IndentGuide {
                header: header as u32,
                end: end as u32,
                column: level,
                parent: NO_PARENT,
            });
        }
    };
    for index in 1..lines.len() {
        let indent = lines[index].indent;
        while stack.last().is_some_and(|&(_, level)| indent <= level) {
            let (header, level) = stack.pop().unwrap();
            close(header, level, index);
        }
        let previous = lines[index - 1].indent;
        if indent.saturating_sub(previous) > 1 {
            stack.push((index - 1, previous));
        }
    }
    for (header, level) in stack {
        close(header, level, lines.len());
    }
    index_parents(&mut guides);
    let leading = if guides.is_empty() {
        Vec::new()
    } else {
        lines.into_iter().map(|line| line.leading).collect()
    };
    IndentGuides { guides, leading }
}

fn index_parents(guides: &mut Vec<IndentGuide>) {
    guides.sort_unstable_by_key(|g| (g.header, Reverse(g.end), g.column));
    guides.dedup();

    let mut chain: Vec<usize> = Vec::new();
    for index in 0..guides.len() {
        while chain
            .last()
            .is_some_and(|&parent| guides[parent].end < guides[index].end)
        {
            chain.pop();
        }
        if let Some(&parent) = chain.last() {
            guides[index].parent = parent as u32;
        }
        chain.push(index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::PreviewText;
    use std::path::Path;

    fn guides(source: &str, file: &str) -> IndentGuides {
        let analysis = SyntaxAnalysis::for_path(source, Path::new(file)).unwrap();
        IndentGuides::build(&analysis, source).unwrap_or_default()
    }

    fn columns(guides: &IndentGuides, line: usize) -> Vec<u32> {
        guides.at(line).map(|g| g.column).collect()
    }

    #[test]
    fn yaml_guides_follow_real_levels_and_parent_chain_across_siblings() {
        let source = "root:\n  a:\n    deep:\n      x: 1\n    other:\n      y: 2\n  b:\n    deep:\n      z: 3\n  tail: 0";
        let guides = guides(source, "test.yml");
        for (line, expected) in [
            (0, vec![]),
            (1, vec![]),
            (2, vec![2]),
            (3, vec![4, 2]),
            (4, vec![2]),
            (5, vec![4, 2]),
            (6, vec![]),
            (7, vec![2]),
            (8, vec![4, 2]),
            (9, vec![]),
        ] {
            assert_eq!(columns(&guides, line), expected, "line={line}");
        }
    }

    #[test]
    fn yaml_literal_folded_and_plain_multiline_values_cannot_create_indent_guides() {
        for source in [
            "root:\n  message: |\n    first\n        fake\n    second\n  map:\n    value: 1",
            "root:\n  message: >\n    first\n        fake\n    second\n  map:\n    value: 1",
            "root:\n  message: first\n       second\n     third\n  map:\n    value: 1",
            "root:\n  message: \"first\n        second\n    third\"\n  map:\n    value: 1",
        ] {
            let guides = guides(source, "test.yml");
            let last = source.lines().count() - 1;
            for line in 0..last {
                assert!(
                    columns(&guides, line).is_empty(),
                    "invented guide: {source}, line {line}"
                );
            }
            assert_eq!(columns(&guides, last), vec![2], "{source}");
        }
    }

    #[test]
    fn toml_json_hocon_use_structure_and_properties_stays_flat() {
        let toml = guides("value = [\n  [\n    1,\n    2,\n  ],\n]", "test.toml");
        assert_eq!(columns(&toml, 2), vec![2]);
        assert_eq!(columns(&toml, 3), vec![2]);
        assert!(columns(&toml, 4).is_empty());
        let multiline = guides(
            "value = [\n  \"\"\"\n    one\n       two\n  \"\"\",\n]",
            "test.toml",
        );
        assert!(multiline.is_empty());
        let json = guides(
            "{\n  \"outer\": {\n    \"a\": 1,\n\n    \"b\": 2\n\n  }\n}",
            "test.json",
        );
        for line in 2..6 {
            assert_eq!(columns(&json, line), vec![2]);
        }
        assert!(columns(&json, 6).is_empty());
        let hocon = guides("root {\n  child {\n    x=1\n  }\n}", "test.conf");
        assert_eq!(columns(&hocon, 2), vec![2]);
        assert!(guides("a=value\\\n  continued\n     another", "test.properties").is_empty());
    }

    #[test]
    fn word_edits_reuse_verified_geometry_without_authorizing_old_syntax() {
        for (path, source) in [
            ("test.yml", "root:\n  child:\n    value: 123\n    other: 1"),
            ("test.json", "{\n  \"child\": {\n    \"value\": 123\n  }\n}"),
            ("test.toml", "value = [\n  [\n    123,\n  ],\n]"),
            ("test.conf", "root {\n  child {\n    value=123\n  }\n}"),
        ] {
            let document = PreviewText::for_path(source.into(), Path::new(path));
            let original = document.metadata.indent_guides.as_ref().unwrap();
            assert!(!original.is_empty(), "{path}");
            let pending = document.projected_for_test(source.replace("123", "1234").into());
            assert!(pending.analysis().is_none());
            assert!(
                Arc::ptr_eq(original, pending.metadata.indent_guides.as_ref().unwrap()),
                "{path}"
            );
            let exact = PreviewText::for_path(pending.text.to_string(), Path::new(path));
            assert_eq!(
                original.guides,
                exact.indent_guides().unwrap().guides,
                "{path}"
            );
        }
        let doc = PreviewText::for_path(
            "root:\n  child:\n    value: word".into(),
            Path::new("x.yml"),
        );
        let pending = doc.projected_for_test("root:\n  child:\n    value: word with-spaces".into());
        assert!(pending.indent_guides().is_some());
        for changed in [
            "root:\n  child:\n    value:  word",
            "root:\n  child:\n    value:\tword",
        ] {
            let spaced = doc.projected_for_test(changed.into());
            assert!(Arc::ptr_eq(
                doc.metadata.indent_guides.as_ref().unwrap(),
                spaced.metadata.indent_guides.as_ref().unwrap()
            ));
            let restored = spaced.projected_for_test(doc.text.to_string().into());
            assert!(Arc::ptr_eq(
                doc.metadata.indent_guides.as_ref().unwrap(),
                restored.metadata.indent_guides.as_ref().unwrap()
            ));
        }
        assert!(!word_edit("    value: -1", "    value: - 1"));
        assert!(!word_edit(
            "    value: word #comment",
            "    value: word#comment"
        ));
    }

    #[test]
    fn projected_blank_splice_maps_existing_intervals_and_does_not_extend_at_dedent() {
        let source = "root:\n  child:\n    value: 1\n    other: 2\n  sibling:\n    last: 3";
        let document = PreviewText::for_path(source.into(), Path::new("test.yml"));
        let pending =
            document.projected_for_test(source.replace("    other:", "    \n    other:").into());
        let index = pending.indent_guides().unwrap();
        assert_eq!(columns(index, 2), vec![2]);
        assert_eq!(columns(index, 3), vec![2]);
        assert_eq!(columns(index, 4), vec![2]);
        assert!(columns(index, 5).is_empty());
        assert_eq!(columns(index, 6), vec![2]);
        let restored = pending.projected_for_test(source.into());
        assert_eq!(
            restored.indent_guides().unwrap().guides,
            document.indent_guides().unwrap().guides
        );

        let pending =
            document.projected_for_test(source.replace("  sibling:", "\n  sibling:").into());
        let index = pending.indent_guides().unwrap();
        assert!(columns(index, 4).is_empty());
        assert!(columns(index, 5).is_empty());
        assert_eq!(columns(index, 6), vec![2]);
    }

    #[test]
    fn uncertain_structure_never_paints_obsolete_suffix_or_deleted_header() {
        let source = "root:\n  child:\n    value: 1\n    other: 2\n  sibling:\n    last: 3";
        let document = PreviewText::for_path(source.into(), Path::new("test.yml"));
        let pending = document.projected_for_test(source.replace("other: 2", "other: \"").into());
        let index = pending.indent_guides().unwrap();
        assert_eq!(columns(index, 2), vec![2]);
        assert_eq!(columns(index, 3), vec![2]);
        assert!(columns(index, 5).is_empty());
        let pending = document.projected_for_test(source.replace("  child:\n", "").into());
        assert!(pending.indent_guides().is_none());
        let pending = document.projected_for_test(source.replace("    value:", "  value:").into());
        assert!(pending.indent_guides().is_none());
        assert!(!word_edit("    block: |>2", "    block: |>4"));
        assert!(!word_edit("    block: |-2", "    block: |-4"));
        assert!(!word_edit("    x: a", "    x: \""));
        assert!(guides("{\n  \"a\": {\n    \"b\": ", "test.json").is_empty());
    }
}
