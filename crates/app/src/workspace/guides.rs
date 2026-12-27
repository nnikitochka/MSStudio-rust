//! Структурные направляющие визуального снимка. Не зависят от egui и не
//! вычисляются при отрисовке; направление хранится одним интервалом на блок.

use std::{cmp::Reverse, mem::size_of, ops::Range, sync::Arc};

use crate::domain::{
    hocon::HoconHighlightKind as H, json::JsonHighlightKind as J, toml::TomlHighlightKind as T,
    yaml::YamlHighlightKind as Y,
};

use super::{
    PreviewText,
    analysis::{SyntaxAnalysis, SyntaxFormat},
};

mod roles;
use roles::{Boundary, Role, profile};

const MAX_LINES: usize = 100_000;
const MAX_GUIDES: usize = 16_384;
const NO_PARENT: u32 = u32::MAX;
const TAB_WIDTH: u32 = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IndentGuide {
    pub header: u32,
    pub end: u32,
    pub column: u32,
    parent: u32,
}

#[derive(Default)]
pub struct IndentGuides {
    guides: Vec<IndentGuide>,
    rows: Vec<Line>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Leading {
    chars: u32,
    visual: u32,
    empty: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Line {
    leading: Leading,
    role: Role,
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
            SyntaxAnalysis::Snbt(a) => Some(if a.has_structure() {
                calculate(
                    text,
                    a.protected_scalar_ranges(),
                    a.highlights.iter().filter_map(|token| {
                        (token.kind == crate::domain::snbt::SnbtTokenKind::Punctuation)
                            .then_some((token.range.clone(), true))
                    }),
                )
            } else {
                Self::default()
            }),
            SyntaxAnalysis::Properties(_) | SyntaxAnalysis::Script(..) => Some(Self::default()),
        }
    }

    /// Переносим роли строк, а не обрезаем все интервалы после правки.
    /// Если геометрия прежняя, возвращаем тот же Arc. Это не результат
    /// проверки конфига и не разрешение на семантические действия.
    pub(super) fn project(
        self: &Arc<Self>,
        before: &PreviewText,
        after: &PreviewText,
    ) -> Arc<Self> {
        let Some(format) = before.syntax_format() else {
            return self.clone();
        };
        let old_count = before.line_count();
        let new_count = after.line_count();
        if self.rows.len() != old_count || new_count > MAX_LINES {
            return Arc::new(Self::default());
        }
        let (first, old_end, new_end) = edited_lines(before, after);

        let mut changed = Vec::with_capacity(new_end - first);
        let mut boundaries = Vec::<(usize, Boundary, u32)>::new();
        // Непосредственно затронутые физические строки. Не проверяем
        // весь документ снова: суффикс и префикс имеют те же роли.
        for row in first..new_end {
            let text = after.line(row);
            let leading = leading(text);
            let current = profile(text, format);
            let previous =
                (old_end == new_end).then(|| (self.rows[row], profile(before.line(row), format)));
            // У содержимого YAML literal/folded/plain есть подтверждённый
            // отступ строки-владельца. Локальная правка количества пробелов
            // внутри неё не превращает кавычки текста в новые разделители.
            let in_indented_scalar = previous.as_ref().is_some_and(|(old, _)| {
                old.role == Role::IndentScalar
                    && (old.leading == leading
                        || leading.empty
                        || self.rows[..row]
                            .iter()
                            .rev()
                            .find(|line| line.role != Role::IndentScalar)
                            .is_some_and(|owner| leading.visual > owner.leading.visual))
            });
            let role = previous
                .as_ref()
                .filter(|(old, _)| old.role.scalar())
                .map_or_else(
                    || {
                        // Новая строка внутри ранее защищённого участка не является
                        // новым структурным заголовком только по количеству пробелов.
                        if old_end != new_end
                            && self.rows.get(first).is_some_and(|line| line.role.scalar())
                        {
                            Role::Opaque
                        } else {
                            current.role
                        }
                    },
                    |(old, _)| {
                        if old.role == Role::IndentScalar && !in_indented_scalar {
                            Role::Opaque
                        } else {
                            old.role
                        }
                    },
                );
            let affected_indent = previous.as_ref().map_or(leading.visual, |(old, _)| {
                old.leading.visual.min(leading.visual)
            });
            let boundary = match previous.as_ref() {
                Some((_, _)) if in_indented_scalar => Boundary::Closed,
                Some((old, _)) if old.role == Role::QuoteScalar => {
                    if quote_boundary_unchanged(before.line(row), text) {
                        Boundary::Closed
                    } else {
                        Boundary::Quoted
                    }
                }
                Some((old, prev))
                    if old.leading == leading
                        && prev == &current
                        && (format != SyntaxFormat::Yaml
                            || quote_boundary_unchanged(before.line(row), text)) =>
                {
                    Boundary::Closed
                }
                Some((old, _)) if old.role == Role::Hidden => Boundary::Closed,
                None if current.role == Role::Inferred => Boundary::Closed,
                Some((_, prev))
                    if prev.boundary == Boundary::Quoted
                        || current.boundary == Boundary::Quoted =>
                {
                    Boundary::Quoted
                }
                None if current.boundary == Boundary::Quoted => Boundary::Quoted,
                _ if format == SyntaxFormat::Yaml
                    && previous.as_ref().is_none_or(|(old, prev)| {
                        old.leading != leading
                            || prev != &current
                            || !quote_boundary_unchanged(before.line(row), text)
                    }) =>
                {
                    Boundary::Indented
                }
                _ => Boundary::Closed,
            };
            if boundary != Boundary::Closed {
                // Для вложенного YAML зависимость ограничена следующим
                // dedent. Незакрытый многострочный quoted-токен такой
                // границы не гарантирует: не строим в нём новые уровни.
                boundaries.push((row, boundary, affected_indent));
            }
            changed.push(Line { leading, role });
        }
        // Удалённая граница скаляра может изменить принадлежность следующих
        // строк. У обычных удалённых листьев роль соседей остаётся прежней.
        if first == new_end && first < old_end {
            for (row, old) in self.rows.iter().enumerate().take(old_end).skip(first) {
                let prev = profile(before.line(row), format);
                let boundary = if old.role == Role::QuoteScalar
                    && !quote_boundary_unchanged(before.line(row), "")
                {
                    Boundary::Quoted
                } else if format == SyntaxFormat::Yaml && !prev.flow.is_empty() {
                    Boundary::Indented
                } else {
                    prev.boundary
                };
                if boundary != Boundary::Closed {
                    boundaries.push((first.saturating_sub(1), boundary, old.leading.visual));
                    break;
                }
            }
        }

        let mut opaque_end = new_end;
        let mut covered_until = first;
        let mut hidden_from = None;
        // Зависимость каждой правки ограничена её же областью; не
        // объединяем раздельные блоки по минимальному отступу документа.
        for (at, boundary, column) in boundaries {
            if hidden_from.is_some() {
                break;
            }
            let start = (at + 1).max(covered_until);
            let stop = match boundary {
                Boundary::Quoted => {
                    hidden_from = Some(at + 1);
                    new_count
                }
                Boundary::Indented => (start..new_count)
                    .find(|&row| {
                        let info = if row < new_end {
                            changed[row - first]
                        } else {
                            self.rows[old_end + row - new_end]
                        };
                        info.role != Role::Inferred && info.leading.visual <= column
                    })
                    .unwrap_or(new_count),
                Boundary::Closed => at + 1,
            };
            let role = if boundary == Boundary::Quoted {
                Role::Hidden
            } else {
                Role::Opaque
            };
            for row in start.max(first)..stop.min(new_end) {
                changed[row - first].role = role;
            }
            covered_until = covered_until.max(stop);
            opaque_end = opaque_end.max(stop);
        }
        // Замена обычного значения, включая весь токен вплоть до пустого,
        // не перекладывает тысячи неизменённых строк и не клонирует индекс.
        if old_end == new_end && opaque_end == new_end && changed == self.rows[first..old_end] {
            return self.clone();
        }
        let mut rows = Vec::with_capacity(new_count);
        rows.extend_from_slice(&self.rows[..first]);
        rows.extend(changed);
        rows.extend_from_slice(&self.rows[old_end..]);
        for row in &mut rows[new_end..opaque_end] {
            row.role = Role::Opaque;
        }
        if let Some(first) = hidden_from {
            rows[first..]
                .iter_mut()
                .for_each(|line| line.role = Role::Hidden);
        }
        Arc::new(Self::from_rows(rows))
    }

    pub fn at(&self, line: usize) -> impl Iterator<Item = &IndentGuide> {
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
        self.guides.capacity() * size_of::<IndentGuide>() + self.rows.capacity() * size_of::<Line>()
    }

    pub fn can_draw(&self, line: usize, column: u32) -> bool {
        self.rows
            .get(line)
            .is_some_and(|line| line.leading.empty || column <= line.leading.visual)
    }

    pub fn caret_column(&self, line: usize, column: usize, source: &str) -> Option<u32> {
        let leading = self.rows.get(line)?.leading;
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

    pub fn is_empty(&self) -> bool {
        self.guides.is_empty()
    }

    pub(super) fn has_rows(&self) -> bool {
        !self.rows.is_empty()
    }
}

// Для строки, которая НАЧИНАЕТСЯ внутри кавычек, самостоятельный
// line-profile не знает начального состояния. Изменение границ или
// экранирования несертифицируемо до полного анализа.
fn quote_boundary_unchanged(before: &str, after: &str) -> bool {
    let prefix = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let before = &before.as_bytes()[prefix..];
    let after = &after.as_bytes()[prefix..];
    let suffix = before
        .iter()
        .rev()
        .zip(after.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    before[..before.len() - suffix]
        .iter()
        .chain(&after[..after.len() - suffix])
        .all(|byte| !matches!(byte, b'\'' | b'"' | b'\\'))
}

/// Общие префикс/суффикс определяют только затронутые строки.
/// Поиск границ в существующем индексе не сравнивает каждую строку
/// и не копирует её содержимое. Частично совпавшая строка остаётся
/// в изменённом диапазоне.
fn edited_lines(before: &PreviewText, after: &PreviewText) -> (usize, usize, usize) {
    let old_count = before.line_count();
    let new_count = after.line_count();
    let prefix = before
        .text
        .bytes()
        .zip(after.text.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let first = before.line_index(prefix).min(after.line_index(prefix));
    let suffix = before.text.as_bytes()[prefix..]
        .iter()
        .rev()
        .zip(after.text.as_bytes()[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let suffix_rows = |doc: &PreviewText| {
        let byte = doc.text.len() - suffix;
        let row = doc.line_index(byte);
        doc.line_count() - row - usize::from(doc.line_range(row).start < byte)
    };
    let common = old_count.min(new_count);
    let mut suffix = suffix_rows(before)
        .min(suffix_rows(after))
        .min(common - first);
    // Байтовый префикс может поглотить одинаковые ведущие пробелы
    // соседнего заголовка при вставке строки. Возвращаем совпавшую
    // физическую строку целиком в неизменный суффикс, без перекрытия.
    while suffix < common - first
        && before.line(old_count - suffix - 1) == after.line(new_count - suffix - 1)
    {
        suffix += 1;
    }
    // Аналогично для EOF и совпавшей строки на левой границе.
    let mut first = first;
    while first < common - suffix && before.line(first) == after.line(first) {
        first += 1;
    }
    (first, old_count - suffix, new_count - suffix)
}

/// Используем реальную геометрию Mono egui: пробел = ячейка, tab = 4
/// ячейки. Для пустого префикса возвращаем 0; если в нём уже есть текст,
/// это не колонка направляющей.
pub fn whitespace_width(text: &str) -> (usize, u32) {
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

fn calculate(
    text: &str,
    scalar_ranges: impl Iterator<Item = Range<usize>>,
    tokens: impl Iterator<Item = (Range<usize>, bool)>,
) -> IndentGuides {
    let mut scalars: Vec<_> = scalar_ranges.collect();
    scalars.sort_unstable_by_key(|range| (range.start, Reverse(range.end)));
    let mut scalars = scalars.into_iter().peekable();
    let mut scalar_end = 0;
    let mut scalar_role = Role::IndentScalar;
    let mut tokens = tokens.peekable();
    let mut lines = Vec::new();
    let mut offset = 0;
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if lines.len() == MAX_LINES {
            return IndentGuides::default();
        }
        let leading = leading(line);
        let spaces = leading.chars as usize;
        let token_start = offset + spaces;
        while scalars.peek().is_some_and(|range| range.start < offset) {
            let range = scalars.next().unwrap();
            if range.end > scalar_end {
                scalar_end = range.end;
                scalar_role = if text
                    .as_bytes()
                    .get(range.start)
                    .is_some_and(|b| matches!(b, b'\'' | b'"'))
                {
                    Role::QuoteScalar
                } else {
                    Role::IndentScalar
                };
            }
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
        let role = if scalar_end > token_start {
            scalar_role
        } else if spaces == line.len() || token.is_some_and(|(_, punctuation)| !punctuation) {
            Role::Inferred
        } else if token.is_some_and(|(_, punctuation)| *punctuation)
            && line
                .as_bytes()
                .get(spaces)
                .is_some_and(|ch| matches!(ch, b']' | b'}'))
        {
            Role::Closing
        } else {
            Role::Content
        };
        lines.push(Line { leading, role });
        offset += raw.len() + 1;
    }
    IndentGuides::from_rows(lines)
}

impl IndentGuides {
    fn from_rows(rows: Vec<Line>) -> Self {
        // Визуальный уровень многострочного скаляра ограничен его началом;
        // произвольные пробелы в содержимом не образуют блоков.
        let mut last_indent = 0;
        let mut indents: Vec<_> = rows
            .iter()
            .map(|line| match line.role {
                Role::IndentScalar | Role::QuoteScalar => last_indent,
                Role::Opaque => {
                    if !line.leading.empty {
                        last_indent = last_indent.min(line.leading.visual);
                    }
                    last_indent
                }
                Role::Hidden => {
                    last_indent = 0;
                    0
                }
                Role::Inferred => 0,
                _ => {
                    last_indent = line.leading.visual;
                    last_indent
                }
            })
            .collect();

        // IDEA определяет отступы пустых/комментированных строк по соседним
        // строкам; перед настоящей закрывающей скобкой оставляет верхний уровень.
        let mut top = 0;
        let mut index = 0;
        while index < rows.len() {
            if rows[index].role != Role::Inferred {
                top = indents[index];
                index += 1;
                continue;
            }
            let first = index;
            while index < rows.len() && rows[index].role == Role::Inferred {
                index += 1;
            }
            let indent = rows.get(index).map_or(top, |next| {
                if next.role == Role::Closing {
                    top
                } else {
                    top.min(indents[index])
                }
            });
            indents[first..index].fill(indent);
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
            while header > 0 && rows[header].role == Role::Inferred {
                header -= 1;
            }
            if header + 1 < end && !matches!(rows[header].role, Role::Opaque | Role::Hidden) {
                guides.push(IndentGuide {
                    header: header as u32,
                    end: end as u32,
                    column: level,
                    parent: NO_PARENT,
                });
            }
        };
        for index in 1..rows.len() {
            let indent = indents[index];
            while stack.last().is_some_and(|&(_, level)| indent <= level) {
                let (header, level) = stack.pop().unwrap();
                close(header, level, index);
            }
            let previous = indents[index - 1];
            if indent.saturating_sub(previous) > 1 {
                stack.push((index - 1, previous));
            }
        }
        for (header, level) in stack {
            close(header, level, rows.len());
        }
        index_parents(&mut guides);
        Self { guides, rows }
    }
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
        assert_eq!(columns(pending.indent_guides().unwrap(), 4), vec![2]);
        let pending = document.projected_for_test(source.replace("    value:", "  value:").into());
        assert_eq!(columns(pending.indent_guides().unwrap(), 5), vec![2]);
        assert!(guides("{\n  \"a\": {\n    \"b\": ", "test.json").is_empty());
    }

    #[test]
    fn complete_value_removal_and_retyping_reuses_geometry_across_formats() {
        for (path, source, value) in [
            (
                "test.yml",
                "root:\n  child:\n    value: 123\n    left: 1\n  other:\n    nested: 4",
                "123",
            ),
            (
                "test.yml",
                "root:\n  child:\n    value: \"blue\"\n    left: 1\n  other:\n    nested: 4",
                "\"blue\"",
            ),
            (
                "test.json",
                "{\n  \"child\": {\n    \"value\": 123,\n    \"left\": 1\n  }\n}",
                "123",
            ),
            (
                "test.toml",
                "value = [\n  [\n    123,\n    2\n  ]\n]",
                "123",
            ),
            (
                "test.conf",
                "root {\n  child {\n    value=123\n    left=1\n  }\n}",
                "123",
            ),
        ] {
            let mut doc = PreviewText::for_path(source.into(), Path::new(path));
            let base = doc.metadata.indent_guides.as_ref().unwrap().clone();
            assert!(!base.is_empty(), "{path}");
            let mut value = value.to_owned();
            let mut text = source.to_owned();
            for next in [
                String::new(),
                "7".to_owned(),
                "new value".to_owned(),
                String::new(),
                value.clone(),
            ] {
                // Заменяем только значение: в остальных строках могут
                // быть те же цифры. Пустая замена имеет определённый offset.
                // Начальная позиция не меняется в течение серии.
                let start = source
                    .find(if path.ends_with("yml") && source.contains("blue") {
                        "\"blue\""
                    } else {
                        "123"
                    })
                    .unwrap();
                text.replace_range(start..start + value.len(), &next);
                doc = doc.projected_for_test(text.clone().into());
                assert!(
                    Arc::ptr_eq(&base, doc.metadata.indent_guides.as_ref().unwrap()),
                    "{path} {next:?}"
                );
                assert!(doc.analysis().is_none());
                value = next;
            }
            assert_eq!(text, source);
        }
    }

    #[test]
    fn large_value_edit_reuses_the_same_row_and_interval_storage() {
        let source = format!(
            "root:\n  child:\n    value: 1\n    stable: 2\n{}",
            "  sibling: 3\n".repeat(900)
        );
        let doc = PreviewText::for_path(source.clone(), Path::new("test.yml"));
        let empty = doc.projected_for_test(source.replace("value: 1", "value: ").into());
        let base = doc.metadata.indent_guides.as_ref().unwrap();
        assert!(Arc::ptr_eq(
            base,
            empty.metadata.indent_guides.as_ref().unwrap()
        ));
        assert_eq!(
            base.bytes(),
            empty.metadata.indent_guides.as_ref().unwrap().bytes()
        );
    }

    #[test]
    fn block_and_plain_scalar_content_cannot_invent_guides_in_pending_edits() {
        for (marker, source) in [
            (
                "|",
                "root:\n  message: |\n    first\n        fake\n    second\n  map:\n    value: 1",
            ),
            (
                ">",
                "root:\n  message: >\n    first\n        fake\n    second\n  map:\n    value: 1",
            ),
            (
                "first",
                "root:\n  message: first\n        fake\n     second\n  map:\n    value: 1",
            ),
        ] {
            let doc = PreviewText::for_path(source.into(), Path::new("test.yml"));
            let changed = source.replace("        fake", "          fake");
            let pending = doc.projected_for_test(changed.clone().into());
            let index = pending.indent_guides().unwrap();
            assert!(columns(index, 2).is_empty(), "{marker}");
            assert_eq!(
                columns(index, pending.line_count() - 1),
                vec![2],
                "{marker}"
            );
            let again = pending.projected_for_test(changed.replace("fake", "'").into());
            assert!(columns(again.indent_guides().unwrap(), 2).is_empty());
            assert_eq!(
                columns(again.indent_guides().unwrap(), again.line_count() - 1),
                vec![2]
            );
        }
        let source = "root:\n  child: [\n    1,\n    2\n  ]\n  sibling:\n    x: 1";
        let doc = PreviewText::for_path(source.into(), Path::new("test.yml"));
        let pending = doc.projected_for_test(source.replace("child: [", "child: word").into());
        let index = pending.indent_guides().unwrap();
        assert!(columns(index, 2).is_empty());
        assert_eq!(columns(index, 6), vec![2]);
    }

    #[test]
    fn edited_line_splices_preserve_exact_equal_prefix_and_suffix() {
        for a in [
            "",
            "a",
            "a\n",
            "\n",
            "a\nb",
            "a\nb\n",
            "a\n\nb",
            "а\n東京\n",
            "a\r\nb\r\n",
        ] {
            for b in [
                "",
                "a",
                "a\n",
                "\n",
                "a\nb",
                "a\nb\n",
                "a\n\nb",
                "а\n東京\n",
                "a\r\nb\r\n",
            ] {
                let a = PreviewText::new(a.into());
                let b = PreviewText::new(b.into());
                let (first, old_end, new_end) = edited_lines(&a, &b);
                assert!(first <= old_end && first <= new_end);
                assert!((0..first).all(|row| a.line(row) == b.line(row)));
                assert_eq!(a.line_count() - old_end, b.line_count() - new_end);
                assert!(
                    (0..a.line_count() - old_end)
                        .all(|row| a.line(old_end + row) == b.line(new_end + row))
                );
            }
        }
    }

    #[test]
    fn plain_scalar_quote_and_partial_value_are_not_multiline_boundaries() {
        let source =
            "root:\n  child:\n    value: hello world\n    left: 1\n  other:\n    nested: 4";
        let doc = PreviewText::for_path(source.into(), Path::new("test.yml"));
        let base = doc.metadata.indent_guides.as_ref().unwrap();
        let next = doc.projected_for_test(source.replace("hello world", "hello \"world").into());
        assert!(Arc::ptr_eq(
            base,
            next.metadata.indent_guides.as_ref().unwrap()
        ));
        let next = next.projected_for_test(source.replace("hello world", "").into());
        assert!(Arc::ptr_eq(
            base,
            next.metadata.indent_guides.as_ref().unwrap()
        ));
    }

    #[test]
    fn removed_multiline_quote_boundary_does_not_authorize_later_structural_rows() {
        for (path, source, closing, broken) in [
            (
                "test.yml",
                "root:\n  message: \"first\n    second\"\n  sibling:\n    x: 1",
                "second\"",
                "second",
            ),
            (
                "test.toml",
                "value = [\n  \"\"\"\n    first\n  \"\"\",\n  [\n    42\n  ],\n]",
                "  \"\"\",",
                "  \"\",",
            ),
            (
                "test.conf",
                "root {\n  message: \"\"\"first\n    second\"\"\"\n  sibling {\n    x: 1\n  }\n}",
                "second\"\"\"",
                "second\"\"",
            ),
        ] {
            let doc = PreviewText::for_path(source.into(), Path::new(path));
            assert!(doc.indent_guides().is_some(), "{path}");
            let pending = doc.projected_for_test(source.replace(closing, broken).into());
            assert!(pending.indent_guides().is_none(), "{path}");
            assert!(pending.analysis().is_none());
        }
    }

    #[test]
    fn inserted_indented_blank_preserves_the_whole_unchanged_sibling_header() {
        let source = "root:\n  child:\n    value: 1\n  sibling:\n    deep:\n      anchor: 42";
        let text = source.replace("  sibling:", "      \n  sibling:");
        let doc = PreviewText::for_path(source.into(), Path::new("test.yml"));
        let pending = doc.projected_for_test(text.clone().into());
        assert_eq!(edited_lines(&doc, &pending), (3, 3, 4));
        assert_eq!(edited_lines(&pending, &doc), (3, 4, 3));
        let exact = PreviewText::for_path(text, Path::new("test.yml"));
        assert_eq!(
            pending.indent_guides().unwrap().guides,
            exact.indent_guides().unwrap().guides
        );
        assert_eq!(columns(pending.indent_guides().unwrap(), 6), vec![4, 2]);

        for (old, new) in [
            ("a\n  repeat\n  repeat\nz", "a\n    \n  repeat\n  repeat\nz"),
            ("a\n  повтор\n  повтор\nz", "a\n    \n  повтор\n  повтор\nz"),
            ("a\n  repeat\n  repeat", "a\n  repeat\n  repeat\n"),
            ("a\n  repeat\n  repeat\n", "a\n  repeat\n  repeat"),
        ] {
            let old = PreviewText::new(old.into());
            let new = PreviewText::new(new.into());
            let (first, old_end, new_end) = edited_lines(&old, &new);
            assert_eq!(old_end - first + new_end - first, 1);
        }
    }
}
