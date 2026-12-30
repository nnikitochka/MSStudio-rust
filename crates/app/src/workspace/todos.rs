//! Метки задач из уже распознанных комментариев, не из произвольного текста.

use std::ops::Range;

const MAX_SOURCE_BYTES: usize = 1024 * 1024;
const MAX_SPANS: usize = 16_384;

#[derive(Clone, Debug)]
pub struct TodoHighlight {
    start: u32,
    end: u32,
    task: u32,
}

impl TodoHighlight {
    pub fn range(&self) -> Range<usize> {
        self.start as usize..self.end as usize
    }

    pub fn starts_task(&self) -> bool {
        self.start == self.task
    }

    pub(super) fn belongs_to(&self, task: usize) -> bool {
        self.task as usize == task
    }

    fn new(start: usize, end: usize, task: usize) -> Self {
        Self {
            start: start as u32,
            end: end as u32,
            task: task as u32,
        }
    }
}

fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Стандартные шаблоны IDEA на JVM 25 используют ASCII-границу `\b`
/// без Unicode-флага. Две регулярки независимо находят TODO и FIXME.
fn markers(line: &str) -> [Option<usize>; 2] {
    let bytes = line.as_bytes();
    let mut result = [None, None];
    for (offset, &byte) in bytes.iter().enumerate() {
        let (index, name): (_, &[u8]) = match byte.to_ascii_lowercase() {
            b't' => (0, b"todo"),
            b'f' => (1, b"fixme"),
            _ => continue,
        };
        let end = offset + name.len();
        if result[index].is_none()
            && bytes
                .get(offset..end)
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name))
            && !(offset > 0 && word(bytes[offset - 1]))
            && !bytes.get(end).copied().is_some_and(word)
        {
            result[index] = Some(offset);
            if result[1 - index].is_some() {
                break;
            }
        }
    }
    result.sort_unstable_by_key(|from| from.unwrap_or(usize::MAX));
    result
}

#[derive(Clone, Copy)]
struct Continuation {
    newline: usize,
    column: usize,
    body_column: usize,
    task: usize,
}

/// TOML исключает `#` из начала диапазона индексирования. Продолжение
/// должно идти на соседней строке, иметь дополнительный отступ и не
/// начинать новую задачу (IndexPatternSearcher / TomlTodoIndexPatternBuilder).
fn toml_continuation(
    source: &str,
    location: Continuation,
    start: usize,
    line: &str,
) -> Option<usize> {
    let left = location.newline + 1;
    let prefix = source.get(left..start)?;
    if !prefix.bytes().all(|b| matches!(b, b' ' | b'\t')) || !line.starts_with('#') {
        return None;
    }
    let body_column = prefix.len() + 1;
    if body_column > location.body_column || body_column > location.column {
        return None;
    }
    let body = line.get(1..)?;
    let relative = location.column - body_column;
    let before = body.get(..relative)?;
    let rest = body.get(relative..)?;
    if !before.bytes().all(|b| matches!(b, b' ' | b'\t')) {
        return None;
    }
    let first = rest.trim_start_matches([' ', '\t']);
    (!first.is_empty() && first.len() < rest.len()).then_some(line.len() - first.len())
}

pub(super) fn detect(
    source: &str,
    comments: impl Iterator<Item = Range<usize>>,
    toml: bool,
) -> Box<[TodoHighlight]> {
    if source.len() > MAX_SOURCE_BYTES {
        return Box::new([]);
    }
    let mut output = Vec::new();
    let mut pending: [Option<Continuation>; 2] = [None, None];
    for range in comments {
        let Some(comment) = source.get(range.clone()) else {
            continue;
        };
        let mut line_start = range.start;
        for piece in comment.split_inclusive(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}']) {
            let line = piece.trim_end_matches(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}']);
            let end = line_start + line.len();
            let next_line = if source.as_bytes().get(end..end + 2) == Some(b"\r\n") {
                Some(end + 1)
            } else {
                (source.as_bytes().get(end) == Some(&b'\n')).then_some(end)
            };
            let [first, second] = markers(line);
            let mut rows = [None, None];
            if first.is_some() {
                pending = [None, None];
                let indent = (toml && line.starts_with('#') && next_line.is_some()).then(|| {
                    source[..line_start]
                        .rsplit('\n')
                        .next()
                        .unwrap_or("")
                        .encode_utf16()
                        .count()
                });
                for (i, from) in [first, second].into_iter().enumerate() {
                    let Some(from) = from else { continue };
                    let start = line_start + from;
                    rows[i] = Some(TodoHighlight::new(start, end, start));
                    if let (Some(indent), Some(newline)) = (indent, next_line) {
                        pending[i] = Some(Continuation {
                            newline,
                            column: indent + line[..from].encode_utf16().count(),
                            body_column: indent + 1,
                            task: start,
                        });
                    }
                }
            } else if !(piece == "\n"
                && line_start
                    .checked_sub(1)
                    .and_then(|at| source.as_bytes().get(at))
                    == Some(&b'\r'))
            {
                for (i, continuation) in pending.iter_mut().enumerate() {
                    let Some(previous) = continuation.take() else {
                        continue;
                    };
                    let Some(from) = toml_continuation(source, previous, line_start, line) else {
                        continue;
                    };
                    rows[i] = Some(TodoHighlight::new(line_start + from, end, previous.task));
                    *continuation = next_line.map(|newline| Continuation {
                        newline,
                        ..previous
                    });
                }
            }
            rows.sort_unstable_by_key(|row| row.as_ref().map_or(u32::MAX, |r| r.start));
            for row in rows.into_iter().flatten() {
                output.push(row);
                if output.len() >= MAX_SPANS {
                    return output.into_boxed_slice();
                }
            }
            line_start += piece.len();
        }
    }
    output.into_boxed_slice()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::PreviewText;
    use std::path::Path;

    fn ranges<'a>(source: &'a str, path: &str) -> Vec<(&'a str, bool)> {
        PreviewText::for_path(source.into(), Path::new(path))
            .todo_highlights()
            .iter()
            .map(|todo| (&source[todo.range()], todo.starts_task()))
            .collect()
    }

    #[test]
    fn editor_todo_only_matches_whole_words_in_supported_comment_tokens() {
        let yaml = "a: '# TODO inside'\n# NOTODO ToDo2 _TODO имяTODO FIXME: Привет\n# ToDo: да\n";
        assert_eq!(
            ranges(yaml, "test.yaml"),
            [
                ("TODO FIXME: Привет", true),
                ("FIXME: Привет", true),
                ("ToDo: да", true)
            ]
        );
        let hocon = "a = \"# TODO inside\"\n// todo: на линии\n";
        assert_eq!(ranges(hocon, "test.conf"), [("todo: на линии", true)]);
        let sh = "# TODO run\necho '# FIXME no'\n";
        assert_eq!(ranges(sh, "test.sh"), [("TODO run", true)]);
        assert!(ranges("REM TODO unsupported\r\n", "test.bat").is_empty());
        assert!(ranges("# TODO plain text\n", "test.txt").is_empty());
    }

    #[test]
    fn editor_todo_toml_continues_only_adjacent_indented_comments() {
        let source = "# TODO: первое\r\n#   продолжение\r\n#   ещё\r\n# обычный\r\n#   нет\r\n# FIXME: второе\r\n#    TODO: новая\r\n";
        assert_eq!(
            ranges(source, "test.toml"),
            [
                ("TODO: первое", true),
                ("продолжение", false),
                ("ещё", false),
                ("FIXME: второе", true),
                ("TODO: новая", true),
            ]
        );
        let plain = "# TODO первое\n#   обычный\n";
        assert_eq!(ranges(plain, "test.yaml"), [("TODO первое", true)]);
        assert_eq!(ranges(plain, "test.properties"), [("TODO первое", true)]);
    }

    #[test]
    fn editor_todo_descriptions_keep_each_independent_pattern() {
        let source = "# TODO: or FIXME: second\n#   first only\n#              both\n";
        let document = PreviewText::for_path(source.into(), Path::new("test.toml"));
        let todo = source.find("TODO").unwrap();
        let fixme = source.find("FIXME").unwrap();
        assert_eq!(
            document.todo_lines(todo).collect::<Vec<_>>(),
            ["TODO: or FIXME: second", "first only", "both"]
        );
        assert_eq!(
            document.todo_lines(fixme).collect::<Vec<_>>(),
            ["FIXME: second"]
        );
        assert!(document.todo_lines(todo + 1).next().is_none());
    }

    #[test]
    fn editor_todo_preserves_strict_json_errors_and_block_boundaries() {
        let source = "{/* TODO 😀\n * details\n * FIXME end */\n \"key\": \"// TODO\"}";
        let document = PreviewText::for_path(source.into(), Path::new("test.json"));
        assert!(document.first_error().is_some());
        assert_eq!(
            ranges(source, "test.json"),
            [("TODO 😀", true), ("FIXME end */", true)]
        );
    }

    #[test]
    fn editor_todo_recomputed_on_projected_revision() {
        let source = "# TODO move\nitem: 42\n";
        let document = PreviewText::for_path(source.into(), Path::new("test.yaml"));
        let changed = document.projected_for_test("x: 0\n# TODO move\nitem: 42\n".into());
        assert_eq!(changed.todo_highlights().len(), 1);
        assert_eq!(
            &changed.text[changed.todo_highlights()[0].range()],
            "TODO move"
        );
        let edited = document.projected_for_test("# plain\nitem: 42\n".into());
        assert!(edited.todo_highlights().is_empty());
    }
}
