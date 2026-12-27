//! Операции над логическими строками, независимые от UI и синтаксического дерева.
use std::ops::Range;

use crate::workspace::{SyntaxAnalysis, SyntaxFormat};

mod comment;
pub mod diagnostic;
pub mod drag;
mod enter;
pub(crate) mod lexical;
pub(crate) mod pairs;

pub(crate) use crate::domain::editor_engine::Selection;

fn map_selection(selection: Selection, mut map: impl FnMut(usize) -> usize) -> Selection {
    Selection {
        head: map(selection.head),
        anchor: map(selection.anchor),
    }
}

#[derive(Debug)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
    pub selection: Selection,
}

impl Edit {
    pub fn replace(range: Range<usize>, text: String) -> Self {
        let selection = Selection::caret(range.start + text.len());
        Self {
            range,
            text,
            selection,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Indent,
    Unindent,
    Enter,
    Duplicate,
    DeleteLine,
    ToggleComment,
    MoveLine { down: bool },
    Cut,
}

impl Operation {
    /// Один и тот же план для обоих редакторов. Результат описывает замену
    /// в исходных байтах UTF-8 и направленное выделение после неё.
    pub fn plan(
        self,
        text: &str,
        selection: Selection,
        format: Option<SyntaxFormat>,
        analyzed: Option<(&str, &SyntaxAnalysis)>,
    ) -> Option<Edit> {
        if !text.is_char_boundary(selection.anchor) || !text.is_char_boundary(selection.head) {
            return None;
        }
        let yaml_marker = self == Self::Enter
            && format == Some(SyntaxFormat::Yaml)
            && yaml_sequence_marker(text, selection.range().start, analyzed);
        let analysis = if self == Self::ToggleComment {
            analyzed
                .filter(|(source, _)| std::ptr::eq(*source, text) || *source == text)
                .map(|(_, analysis)| analysis)
        } else {
            None
        };
        self.edit(text, selection, format, yaml_marker, analysis)
    }

    fn edit(
        self,
        text: &str,
        selection: Selection,
        format: Option<SyntaxFormat>,
        yaml_marker: bool,
        analysis: Option<&SyntaxAnalysis>,
    ) -> Option<Edit> {
        let width = match format {
            Some(
                SyntaxFormat::Yaml | SyntaxFormat::Json | SyntaxFormat::Hocon | SyntaxFormat::Snbt,
            ) => 2,
            _ => 4,
        };
        let range = selection.range();
        match self {
            Self::Indent
                if range.is_empty() || {
                    let selected = &text[range.clone()];
                    !selected.contains('\n') && selected.trim().is_empty()
                } =>
            {
                let left = &text[line_start(text, range.start)..range.start];
                let spaces = width - visual_column(left, width) % width;
                Some(Edit::replace(range, " ".repeat(spaces)))
            }
            Self::Indent | Self::Unindent => {
                indent_lines(text, selection, width, self == Self::Indent)
            }
            Self::ToggleComment => comment::toggle(text, selection, format, analysis),
            Self::Enter => Some(enter::edit(text, range, format, width, yaml_marker)),
            Self::Duplicate => Some(duplicate(text, selection)),
            Self::DeleteLine | Self::Cut => {
                let lines = if self == Self::Cut && !range.is_empty() {
                    range
                } else {
                    let mut lines = line_range(text, range);
                    if self == Self::DeleteLine
                        && lines.end == text.len()
                        && !text[lines.clone()].ends_with('\n')
                    {
                        lines.start = lines.start.saturating_sub(1);
                    }
                    lines
                };
                if lines.is_empty() {
                    return None;
                }
                let mut edit = Edit::replace(lines.clone(), String::new());
                if self == Self::DeleteLine {
                    let column = text[line_start(text, selection.head)..selection.head]
                        .chars()
                        .count();
                    let (at, row) = if lines.end == text.len() {
                        let at = line_start(text, lines.start);
                        (at, &text[at..lines.start])
                    } else {
                        (lines.start, &text[lines.end..line_end(text, lines.end)])
                    };
                    let byte = row
                        .char_indices()
                        .nth(column)
                        .map_or(row.len(), |(byte, _)| byte);
                    edit.selection = Selection::caret(at + byte);
                }
                Some(edit)
            }
            Self::MoveLine { down } => move_lines(text, selection, down),
        }
    }
}

/// Как в IDEA, при пустом выделении копируем физическую строку,
/// добавляя LF даже в последней строке файла без перевода строки.
pub fn copy_text(text: &str, selection: Selection) -> Option<String> {
    let range = copy_range(text, selection);
    if range.is_empty() {
        return None;
    }
    let mut copied = text[range].to_owned();
    if selection.anchor == selection.head && !copied.ends_with('\n') {
        copied.push('\n');
    }
    Some(copied)
}

fn yaml_sequence_marker(
    source: &str,
    at: usize,
    analyzed: Option<(&str, &SyntaxAnalysis)>,
) -> bool {
    use crate::domain::yaml::YamlHighlightKind;
    let Some((analyzed_source, SyntaxAnalysis::Yaml(analysis))) = analyzed else {
        return false;
    };
    let row = source[..at].rfind('\n').map_or(0, |lf| lf + 1);
    let Some(relative) = source[row..at]
        .bytes()
        .position(|byte| !matches!(byte, b' ' | b'\t'))
    else {
        return false;
    };
    let marker = row + relative;
    if source.as_bytes()[marker] != b'-'
        || analyzed_source.as_bytes().get(..=marker) != source.as_bytes().get(..=marker)
    {
        return false;
    }
    let index = analysis
        .highlights
        .partition_point(|token| token.range.end <= marker);
    analysis.highlights.get(index).is_some_and(|token| {
        token.range == (marker..marker + 1) && token.kind == YamlHighlightKind::Punctuation
    })
}

fn copy_range(text: &str, selection: Selection) -> Range<usize> {
    let range = selection.range();
    if range.is_empty() {
        line_range(text, range)
    } else {
        range
    }
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |lf| lf + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..]
        .find('\n')
        .map_or(text.len(), |offset| at + offset)
}

fn line_range(text: &str, selection: Range<usize>) -> Range<usize> {
    let start = line_start(text, selection.start);
    // Не захватываем следующий ряд, если выделение остановилось ровно в его начале.
    let end = if !selection.is_empty() && text.as_bytes()[selection.end - 1] == b'\n' {
        selection.end
    } else {
        let end = line_end(text, selection.end);
        (end + 1).min(text.len())
    };
    start..end
}

fn indent_bytes(line: &str) -> usize {
    line.bytes()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .count()
}

fn visual_column(text: &str, tab_size: usize) -> usize {
    text.chars().fold(0, |column, ch| {
        if ch == '\t' {
            column + tab_size - column % tab_size
        } else {
            column + 1
        }
    })
}

fn indent_lines(text: &str, selection: Selection, width: usize, add: bool) -> Option<Edit> {
    let lines = line_range(text, selection.range());
    if lines.is_empty() {
        return None;
    }
    let mut result = String::new();
    let mut mapped = selection;
    let mut offset = lines.start;
    for line in text[lines.clone()].split_inclusive('\n') {
        let prefix = indent_bytes(line);
        let column = visual_column(&line[..prefix], width);
        let indent = if add {
            // Существующие символы отступа не нужно нормализовать при добавлении.
            format!("{}{}", &line[..prefix], " ".repeat(width))
        } else if column == 0 {
            String::new()
        } else {
            " ".repeat(column.saturating_sub(width))
        };
        let map = |byte: usize| {
            if byte == offset && !selection.range().is_empty() {
                lines.start + result.len()
            } else if byte < offset + prefix {
                lines.start + result.len() + (byte - offset).min(indent.len())
            } else {
                lines.start + result.len() + indent.len() + byte - offset - prefix
            }
        };
        let touches = |byte: usize| {
            (offset..offset + line.len()).contains(&byte)
                || byte == text.len() && offset + line.len() == byte && !line.ends_with('\n')
        };
        if touches(selection.head) {
            mapped.head = map(selection.head);
        }
        if touches(selection.anchor) {
            mapped.anchor = map(selection.anchor);
        }
        result.push_str(&indent);
        result.push_str(&line[prefix..]);
        offset += line.len();
    }
    if text[..lines.end].ends_with('\n') {
        if selection.head == lines.end {
            mapped.head = lines.start + result.len();
        }
        if selection.anchor == lines.end {
            mapped.anchor = lines.start + result.len();
        }
    }
    (result != text[lines.clone()]).then_some(Edit {
        range: lines,
        text: result,
        selection: mapped,
    })
}

fn duplicate(text: &str, selection: Selection) -> Edit {
    let range = selection.range();
    if !range.is_empty() {
        return Edit {
            range: range.end..range.end,
            text: text[range.clone()].to_owned(),
            selection: map_selection(selection, |pos| pos + range.len()),
        };
    }
    let lines = line_range(text, range);
    let line = &text[lines.clone()];
    let contains_lf = line.ends_with('\n');
    let result = if contains_lf {
        line.to_owned()
    } else {
        format!("\n{line}")
    };
    Edit {
        range: lines.end..lines.end,
        text: result,
        selection: Selection::caret(selection.head + line.len() + usize::from(!contains_lf)),
    }
}

fn move_lines(text: &str, selection: Selection, down: bool) -> Option<Edit> {
    let current = line_range(text, selection.range());
    let adjacent = if down {
        (current.end < text.len()).then(|| line_range(text, current.end..current.end))?
    } else {
        let before = current.start.checked_sub(1)?;
        line_range(text, before..before)
    };
    let (left, right) = if down {
        (&current, &adjacent)
    } else {
        (&adjacent, &current)
    };
    let left_text = text[left.clone()].strip_suffix('\n')?;
    let right_raw = &text[right.clone()];
    let right_text = right_raw.strip_suffix('\n').unwrap_or(right_raw);
    let last_lf = if right_raw.ends_with('\n') { "\n" } else { "" };
    let replacement = format!("{right_text}\n{left_text}{last_lf}");
    let destination = if down {
        left.start + right_text.len() + 1
    } else {
        left.start
    };
    let map = |byte: usize| {
        destination
            + (byte - current.start).min(text[current.clone()].strip_suffix('\n').map_or(
                current.len(),
                |chunk| {
                    // Перевод строки у выделенного блока остаётся только при наличии LF.
                    chunk.len() + usize::from(!down || !last_lf.is_empty())
                },
            ))
    };
    Some(Edit {
        range: left.start..right.end,
        text: replacement,
        selection: map_selection(selection, map),
    })
}
