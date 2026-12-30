use std::ops::Range;

use crate::{
    DiagnosticReason, Highlight, HighlightKind, MAX_HIGHLIGHTS, MAX_LEVEL, MAX_LINE_BYTES,
    profile::LineDialect,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TokenKind {
    Word,
    Number,
    Quoted,
    Variable,
    Option,
    Colon,
    Punctuation,
    Operator,
}

#[derive(Clone, Debug)]
pub(crate) struct Token {
    pub kind: TokenKind,
    pub range: Range<usize>,
    pub issue: Option<(DiagnosticReason, Range<usize>)>,
    pub escapes: Box<[Range<usize>]>,
    pub interpolations: Box<[Range<usize>]>,
}

impl Token {
    pub fn highlight(&self, spans: &mut Vec<Highlight>) {
        use HighlightKind as H;
        let kind = match self.kind {
            TokenKind::Word => return,
            TokenKind::Number => H::Number,
            TokenKind::Quoted => H::String,
            TokenKind::Variable => H::Variable,
            TokenKind::Option => H::Option,
            TokenKind::Colon | TokenKind::Punctuation => H::Punctuation,
            TokenKind::Operator => H::Operator,
        };
        let mut start = self.range.start;
        for escape in &self.escapes {
            push_highlight(spans, start..escape.start, kind);
            push_highlight(spans, escape.clone(), H::Escape);
            start = escape.end;
        }
        push_highlight(spans, start..self.range.end, kind);
    }
}

pub(crate) fn push_highlight(spans: &mut Vec<Highlight>, range: Range<usize>, kind: HighlightKind) {
    if !range.is_empty() && spans.len() < MAX_HIGHLIGHTS {
        spans.push(Highlight { range, kind });
    }
}

/// Физические строки исходника: сохраняем байтовые позиции при LF, CRLF и CR.
pub(crate) fn physical_lines(source: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let source = source.as_bytes();
    let mut start = 0;
    let mut finished = false;
    std::iter::from_fn(move || {
        if finished {
            return None;
        }
        let end = source[start..]
            .iter()
            .position(|c| matches!(c, b'\n' | b'\r'))
            .map_or(source.len(), |index| start + index);
        let range = start..end;
        finished = end == source.len();
        if !finished {
            start = end + 1;
            if source[end] == b'\r' && source.get(start) == Some(&b'\n') {
                start += 1;
            }
        }
        Some(range)
    })
}

#[derive(Debug)]
pub(crate) struct Line {
    pub range: Range<usize>,
    pub indent: Range<usize>,
    pub code: Range<usize>,
    pub comment: Option<Range<usize>>,
    pub tokens: Vec<Token>,
}

impl Line {
    pub fn section(&self) -> bool {
        self.tokens
            .last()
            .is_some_and(|token| token.kind == TokenKind::Colon)
    }

    pub fn first(&self) -> Option<&Token> {
        self.tokens.first()
    }

    pub fn has_issue(&self) -> bool {
        self.tokens.iter().any(|token| token.issue.is_some())
    }

    pub fn head<'a>(&self, source: &'a str) -> &'a str {
        self.first()
            .map_or("", |token| &source[token.range.clone()])
    }
}

pub(crate) fn lex_line(source: &str, range: Range<usize>, dialect: LineDialect) -> Option<Line> {
    if range.len() > MAX_LINE_BYTES {
        return None;
    }
    let raw = &source[range.clone()];
    let bom = if range.start == 0 && raw.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let mut start = range.start + bom;
    let bytes = source.as_bytes();
    while start < range.end && matches!(bytes[start], b' ' | b'\t') {
        start += 1;
    }
    let indent = range.start + bom..start;
    let comment = comment_start(&bytes[start..range.end], dialect)
        .map(|relative| start + relative..range.end);
    let code_end = comment.as_ref().map_or(range.end, |comment| comment.start);
    let code_end = start + source[start..code_end].trim_end_matches([' ', '\t']).len();
    let code = start..code_end;
    let mut tokens = Vec::new();
    let bounded = &source[..code_end];
    let mut cursor = start;
    while cursor < code_end {
        let c = bytes[cursor];
        if matches!(c, b' ' | b'\t') {
            cursor += 1;
            continue;
        }
        if tokens.len() == MAX_LINE_BYTES / 2 {
            return None;
        }
        let origin = cursor;
        let mut issue = None;
        let mut escapes = Box::default();
        let mut interpolations = Box::default();
        let kind = match c {
            b'"' | b'{' => {
                let mode = if c == b'"' {
                    Mode::String
                } else if bytes.get(cursor + 1) == Some(&b'@') {
                    Mode::Option
                } else {
                    Mode::Variable
                };
                let parsed = compound(bounded, cursor, mode, dialect)?;
                cursor = parsed.end;
                issue = parsed.issue;
                escapes = parsed.escapes;
                interpolations = parsed.interpolations;
                match mode {
                    Mode::String => TokenKind::Quoted,
                    Mode::Option => TokenKind::Option,
                    _ => TokenKind::Variable,
                }
            }
            b':' => {
                cursor += 1;
                TokenKind::Colon
            }
            b'(' | b')' | b'[' | b']' | b',' => {
                cursor += 1;
                TokenKind::Punctuation
            }
            b'=' | b'>' | b'<' | b'!' | b'}' => {
                cursor += 1;
                TokenKind::Operator
            }
            _ => {
                cursor += first_char_len(&bounded[cursor..]);
                while cursor < code_end
                    && !matches!(
                        bytes[cursor],
                        b' ' | b'\t'
                            | b'"'
                            | b'{'
                            | b'}'
                            | b':'
                            | b','
                            | b'('
                            | b')'
                            | b'['
                            | b']'
                            | b'<'
                            | b'>'
                            | b'!'
                    )
                {
                    if bytes[cursor] == b'=' {
                        break;
                    }
                    cursor += first_char_len(&bounded[cursor..]);
                }
                if decimal(&source[origin..cursor]) {
                    TokenKind::Number
                } else {
                    TokenKind::Word
                }
            }
        };
        tokens.push(Token {
            kind,
            range: origin..cursor,
            issue,
            escapes,
            interpolations,
        });
    }
    Some(Line {
        range,
        indent,
        code,
        comment,
        tokens,
    })
}

/// Skript Config/Node разделяет комментарии до разбора строковых выражений.
/// В коде два `#` означают буквальный символ; в начале строки это комментарий.
fn comment_start(bytes: &[u8], dialect: LineDialect) -> Option<usize> {
    if bytes.first() == Some(&b'#') {
        return Some(0);
    }
    if dialect == LineDialect::QuotedHash {
        return modern_comment_start(bytes);
    }
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'#' {
            if bytes.get(at + 1) != Some(&b'#') {
                return Some(at);
            }
            at += 2;
        } else {
            at += 1;
        }
    }
    None
}

fn modern_comment_start(bytes: &[u8]) -> Option<usize> {
    // Node.splitLine в 2.9.1+ последовательно обрабатывает %, " и #;
    // внутри строки # остаётся настоящим символом, а ## не сворачивается.
    let mut quoted = false;
    let mut previous = false;
    let mut at = 0;
    while at < bytes.len() {
        let c = bytes[at];
        if matches!(c, b'%' | b'"' | b'#')
            && !(c == b'#' && quoted)
            && bytes.get(at + 1) == Some(&c)
        {
            at += 2;
            continue;
        }
        match c {
            b'"' => quoted = !quoted,
            b'%' => {
                if quoted {
                    previous = true;
                    quoted = false;
                } else {
                    quoted = previous;
                    if !quoted {
                        previous = false;
                    }
                }
            }
            b'#' if !quoted => return Some(at),
            _ => {}
        }
        at += 1;
    }
    None
}

fn first_char_len(source: &str) -> usize {
    source.chars().next().map_or(0, char::len_utf8)
}

fn decimal(value: &str) -> bool {
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
    if let Some((whole, fraction)) = unsigned.split_once('.') {
        !fraction.is_empty()
            && whole.bytes().all(|c| c.is_ascii_digit())
            && fraction.bytes().all(|c| c.is_ascii_digit())
    } else {
        !unsigned.is_empty() && unsigned.bytes().all(|c| c.is_ascii_digit())
    }
}

#[derive(Clone, Copy)]
enum Mode {
    String,
    Variable,
    Option,
    Interpolation,
}

struct Compound {
    end: usize,
    issue: Option<(DiagnosticReason, Range<usize>)>,
    escapes: Box<[Range<usize>]>,
    interpolations: Box<[Range<usize>]>,
}

fn compound(source: &str, start: usize, first: Mode, dialect: LineDialect) -> Option<Compound> {
    let bytes = source.as_bytes();
    let mut stack = Vec::new();
    stack.push((first, start));
    let mut escapes = Vec::new();
    let mut interpolations = Vec::new();
    let mut at = start + 1;
    while let Some(&(mode, opening)) = stack.last() {
        if at == bytes.len() {
            break;
        }
        let c = bytes[at];
        let next = bytes.get(at + 1).copied();
        let close = match mode {
            Mode::String => c == b'"' && next != Some(b'"'),
            Mode::Variable | Mode::Option => c == b'}',
            Mode::Interpolation => c == b'%',
        };
        if close {
            if matches!(mode, Mode::Interpolation) && interpolations.len() < 24 {
                interpolations.push(opening + 1..at);
            }
            stack.pop();
            at += 1;
            continue;
        }
        let escape = match mode {
            Mode::String => {
                (matches!(c, b'"' | b'%') || c == b'#' && dialect == LineDialect::Legacy)
                    && Some(c) == next
            }
            Mode::Variable => matches!(c, b'%' | b'#') && Some(c) == next,
            Mode::Option | Mode::Interpolation => c == b'#' && Some(c) == next,
        };
        if escape {
            escapes.push(at..at + 2);
            at += 2;
            continue;
        }
        let nested = match (mode, c) {
            (Mode::String | Mode::Variable, b'%') => Some(Mode::Interpolation),
            (Mode::Interpolation, b'{') if next == Some(b'@') => Some(Mode::Option),
            (Mode::Interpolation | Mode::Variable, b'{') => Some(Mode::Variable),
            (Mode::Interpolation, b'"') => Some(Mode::String),
            _ => None,
        };
        if let Some(mode) = nested {
            if stack.len() == MAX_LEVEL {
                return None;
            }
            stack.push((mode, at));
        }
        at += first_char_len(&source[at..]);
    }
    let issue = stack.last().map(|(mode, at)| {
        let reason = match mode {
            Mode::String => DiagnosticReason::UnclosedString,
            Mode::Variable | Mode::Option => DiagnosticReason::UnclosedVariable,
            Mode::Interpolation => DiagnosticReason::UnclosedInterpolation,
        };
        (reason, *at..*at + 1)
    });
    for (mode, opening) in stack {
        if matches!(mode, Mode::Interpolation) && interpolations.len() < 24 {
            interpolations.push(opening + 1..at);
        }
    }
    Some(Compound {
        end: at,
        issue,
        escapes: escapes.into(),
        interpolations: interpolations.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::{TokenKind, lex_line, physical_lines};
    use crate::profile::LineDialect;

    #[test]
    fn skript_escapes_are_not_json_escapes() {
        let s = "send \"%% {сырой текст} ## % {home::%player%} % \"\"цитата\"\"\" # хвост";
        let line = lex_line(s, 0..s.len(), LineDialect::Legacy).unwrap();
        assert_eq!(&s[line.comment.unwrap()], "# хвост");
        let body = &line.tokens[1];
        assert_eq!(body.kind, TokenKind::Quoted);
        assert!(body.issue.is_none());
        assert_eq!(
            body.escapes
                .iter()
                .map(|range| &s[range.clone()])
                .collect::<Vec<_>>(),
            ["%%", "##", "\"\"", "\"\""],
        );
    }

    #[test]
    fn escaped_hash_is_code_and_single_hash_starts_comment_even_in_quote() {
        let s = "send \"## # это комментарий";
        let line = lex_line(s, 0..s.len(), LineDialect::Legacy).unwrap();
        assert_eq!(&s[line.comment.unwrap()], "# это комментарий");
        assert_eq!(line.tokens[1].issue.as_ref().unwrap().1, 5..6);
    }

    #[test]
    fn modern_hash_inside_quoted_text_is_not_escaped_or_comment() {
        let s = "send \"example#method ## hex\" # trailing";
        let line = lex_line(s, 0..s.len(), LineDialect::QuotedHash).unwrap();
        assert_eq!(&s[line.comment.unwrap()], "# trailing");
        assert!(line.tokens[1].issue.is_none());
        assert!(line.tokens[1].escapes.is_empty());
    }

    #[test]
    fn byte_offsets_cover_bom_crlf_and_emoji() {
        let s = "\u{feff}on join:\r\n\tset {_🌲} to 42\r";
        let lines: Vec<_> = physical_lines(s)
            .map(|range| lex_line(s, range, LineDialect::Legacy).unwrap())
            .collect();
        assert_eq!(&s[lines[0].code.clone()], "on join:");
        assert_eq!(&s[lines[1].tokens[1].range.clone()], "{_🌲}");
        assert_eq!(&s[lines[1].indent.clone()], "\t");
        assert!(lines[2].code.is_empty());
    }
}
