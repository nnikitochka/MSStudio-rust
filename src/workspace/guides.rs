//! Структурные направляющие актуального снимка. Не зависят от egui и не
//! вычисляются при отрисовке; направление хранится одним интервалом на блок.

use std::{cmp::Reverse, mem::size_of, ops::Range};

use msstudio::{
    hocon::HoconHighlightKind as H, json::JsonHighlightKind as J, toml::TomlHighlightKind as T,
    yaml::YamlHighlightKind as Y,
};

use super::analysis::SyntaxAnalysis;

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

#[derive(Clone, Copy)]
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
    pub(super) fn build(analysis: &SyntaxAnalysis, text: &str) -> Self {
        use super::analysis::SyntaxDiagnosticKind as D;
        if analysis
            .diagnostics()
            .any(|d| matches!(d.kind, D::Syntax | D::ResourceLimit | D::Unavailable))
        {
            return Self::default();
        }
        macro_rules! guides {
            ($a:expr, $comment:expr, $punctuation:expr) => {{
                let a = $a;
                calculate(
                    text,
                    a.has_structure(),
                    a.protected_scalar_ranges(),
                    a.highlights.iter().filter_map(|token| {
                        let punctuation = token.kind == $punctuation;
                        (token.kind == $comment || punctuation)
                            .then_some((token.range.clone(), punctuation))
                    }),
                )
            }};
        }
        match analysis {
            SyntaxAnalysis::Yaml(a) => guides!(a, Y::Comment, Y::Punctuation),
            SyntaxAnalysis::Json(a) => guides!(a, J::Comment, J::Punctuation),
            SyntaxAnalysis::Toml(a) => guides!(a, T::Comment, T::Punctuation),
            SyntaxAnalysis::Hocon(a) => guides!(a, H::Comment, H::Punctuation),
            SyntaxAnalysis::Properties(_) => Self::default(),
        }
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

fn calculate(
    text: &str,
    has_structure: bool,
    scalar_ranges: impl Iterator<Item = Range<usize>>,
    tokens: impl Iterator<Item = (Range<usize>, bool)>,
) -> IndentGuides {
    // Без непротиворечивой структуры грамматики не гадаем по пробелам.
    if !has_structure {
        return IndentGuides::default();
    }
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
        let (spaces, visual) = whitespace_width(line);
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
        let indent = if continued { last_indent } else { visual };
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
            leading: Leading {
                chars: spaces as u32,
                visual,
                empty: spaces == line.len(),
            },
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
    let leading = if guides.is_empty() {
        Vec::new()
    } else {
        lines.into_iter().map(|line| line.leading).collect()
    };
    IndentGuides { guides, leading }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::PreviewText;
    use std::path::Path;

    fn guides(source: &str, file: &str) -> IndentGuides {
        let analysis = SyntaxAnalysis::for_path(source, Path::new(file)).unwrap();
        IndentGuides::build(&analysis, source)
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
    fn projected_and_unparseable_snapshots_do_not_expose_stale_guides() {
        let document = PreviewText::for_path(
            "root:\n  child:\n    value: true".into(),
            Path::new("test.yml"),
        );
        assert!(document.indent_guides().is_some());
        assert!(
            document
                .projected_for_test("root:\n  child:\n [".into())
                .indent_guides()
                .is_none()
        );
        assert!(guides("{\n  \"a\": {\n    \"b\": ", "test.json").is_empty());
    }
}
