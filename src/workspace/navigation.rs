//! Логические границы навигации по строкам и словам, без координат UI.
use super::word_char;
use std::ops::Range;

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
fn count_bytes(chars: impl Iterator<Item = char>) -> usize {
    let mut chars = chars.peekable();
    let mut bytes = 0;
    while let Some(ch) = chars.next_if(|&ch| class(ch) == Class::Space) {
        bytes += ch.len_utf8();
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
    if backward {
        let previous_end = text[..at].rfind('\n').unwrap_or(0);
        at - count_bytes(text[previous_end..at].chars().rev())
    } else {
        let next_start = text[at..].find('\n').map_or(text.len(), |i| at + i + 1);
        at + count_bytes(text[at..next_start].chars())
    }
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
