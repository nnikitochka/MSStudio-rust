//! Логические границы навигации по строкам и словам, без координат UI.
use super::word_char;
use std::ops::Range;
use unicode_segmentation::GraphemeCursor;

pub(crate) fn smart_line_edge(text: &str, line: Range<usize>, at: usize, home: bool) -> usize {
    let is_indent = |ch| matches!(ch, ' ' | '\t');
    if home {
        let first = line.start
            + text[line.clone()]
                .chars()
                .take_while(|&ch| is_indent(ch))
                .map(char::len_utf8)
                .sum::<usize>();
        if at == line.start || first < at {
            first
        } else {
            line.start
        }
    } else {
        let last = line.end
            - text[line.clone()]
                .chars()
                .rev()
                .take_while(|&ch| is_indent(ch))
                .map(char::len_utf8)
                .sum::<usize>();
        if last == at { line.end } else { last }
    }
}

#[derive(PartialEq, Eq)]
enum Class {
    Word,
    Punctuation,
    Space,
}
fn class(ch: char) -> Class {
    if ch.is_whitespace() {
        Class::Space
    } else if word_char(ch) {
        Class::Word
    } else {
        Class::Punctuation
    }
}
fn count_bytes(chars: impl Iterator<Item = char>, skip_spaces: bool) -> usize {
    let mut chars = chars.peekable();
    let mut bytes = 0;
    if skip_spaces {
        while let Some(ch) = chars.next_if(|&ch| class(ch) == Class::Space) {
            bytes += ch.len_utf8();
        }
    }
    if let Some(first) = chars.next() {
        bytes += first.len_utf8()
            + chars
                .take_while(|&ch| class(ch) == class(first))
                .map(char::len_utf8)
                .sum::<usize>();
    }
    bytes
}

/// DEFAULT IDEA: пересекаем пробелы, затем одно слово или группу знаков;
/// движение не перескакивает дальше ближайшей границы логической строки.
pub(crate) fn word_edge(text: &str, at: usize, backward: bool) -> usize {
    let target = if backward {
        let previous_end = text[..at].rfind('\n').unwrap_or(0);
        at - count_bytes(text[previous_end..at].chars().rev(), true)
    } else {
        let next_start = text[at..].find('\n').map_or(text.len(), |i| at + i + 1);
        at + count_bytes(text[at..next_start].chars(), true)
    };
    // В неизменяемом смешанном файле CRLF остаётся одной графемой.
    snap_grapheme(text, target, !backward)
}

/// При удалении вперёд IDEA останавливается и на начале, и на конце
/// слова: пробелы не захватывают следующее слово. Назад выбирается начало.
/// Перевод строки пересекаем только при старте на её физической границе.
pub(crate) fn word_deletion(
    text: &str,
    line: Range<usize>,
    byte: usize,
    backward: bool,
) -> Range<usize> {
    let at = snap_grapheme(text, byte, backward);
    if backward {
        let start = if at == line.start {
            at.saturating_sub(1)
        } else {
            at - count_bytes(text[line.start..at].chars().rev(), true)
        };
        snap_grapheme(text, start, false)..at
    } else {
        let end = if at == line.end {
            (at + 1).min(text.len())
        } else {
            at + count_bytes(text[at..line.end].chars(), false)
        };
        at..snap_grapheme(text, end, true)
    }
}

fn snap_grapheme(text: &str, byte: usize, after: bool) -> usize {
    let cursor = || GraphemeCursor::new(byte, text.len(), true);
    if cursor().is_boundary(text, 0).expect("полный UTF-8 текст") {
        return byte;
    }
    let edge = if after {
        cursor().next_boundary(text, 0)
    } else {
        cursor().prev_boundary(text, 0)
    };
    edge.expect("полный UTF-8 текст")
        .expect("внутренний байт графемы")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_words_and_newlines_keep_byte_boundaries() {
        let text = "  Жук, кот\nx";
        assert_eq!(word_edge(text, 0, false), "  Жук".len());
        assert_eq!(word_edge(text, "  Жук".len(), false), "  Жук,".len());
        assert_eq!(
            word_edge(text, "  Жук, кот".len(), false),
            "  Жук, кот\n".len()
        );
        assert_eq!(
            word_edge(text, "  Жук, кот\n".len(), true),
            "  Жук, кот".len()
        );
        assert_eq!(smart_line_edge(text, 0.."  Жук, кот".len(), 0, true), 2);
        assert_eq!(smart_line_edge(text, 0.."  Жук, кот".len(), 2, true), 0);
    }
}
