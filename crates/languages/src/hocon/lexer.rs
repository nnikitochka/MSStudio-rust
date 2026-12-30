//! Лексер сохраняет точные байтовые границы, включая повреждённые строки.

use std::{ops::Range, time::Instant};

use crate::syntax::{DiagnosticReason, MAX_HIGHLIGHTS};

use super::{
    HoconDiagnostic, HoconDiagnosticKind as D, HoconDiagnosticReason as R, HoconHighlight,
    HoconHighlightKind as H,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Kind {
    Word,
    Quoted,
    Newline,
    OpenObject,
    CloseObject,
    OpenArray,
    CloseArray,
    Colon,
    Equals,
    Append,
    Comma,
    OpenParen,
    CloseParen,
    Substitution,
    Invalid,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Token {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
    pub style: Option<H>,
    // Локальная лексическая корректность, независимо от первой диагностики.
    pub valid: bool,
}

impl Token {
    pub(super) fn range(self) -> Range<usize> {
        self.start..self.end
    }

    pub(super) fn simple(self) -> bool {
        matches!(
            self.kind,
            Kind::Word | Kind::Quoted | Kind::OpenParen | Kind::CloseParen
        )
    }
}

pub(super) struct Lexical {
    pub tokens: Vec<Token>,
    pub spans: Vec<HoconHighlight>,
    pub error: Option<HoconDiagnostic>,
}

pub(super) fn scan(source: &str, deadline: Instant) -> Result<Lexical, ()> {
    let mut lexer = Lexer {
        source,
        position: 0,
        token_error: false,
        output: Lexical {
            tokens: Vec::new(),
            spans: Vec::new(),
            error: None,
        },
    };
    while lexer.position < source.len() {
        // Один большой фрагмент ограничен общим лимитом размера снимка.
        if Instant::now() >= deadline
            || lexer.output.tokens.len() >= 4 * MAX_HIGHLIGHTS
            || lexer.output.spans.len() >= MAX_HIGHLIGHTS
        {
            return Err(());
        }
        let start = lexer.position;
        lexer.token_error = false;
        let c = lexer.take().expect("position before EOF");
        // Скобка внутри некавыченной строки не начинает новый числовой токен.
        let after_paren = lexer.output.tokens.last().is_some_and(|token| {
            token.end == start && matches!(token.kind, Kind::OpenParen | Kind::CloseParen)
        });
        let (kind, style) = match c {
            '\n' => (Kind::Newline, None),
            c if whitespace(c) => continue,
            '#' | '/' if c == '#' || lexer.tail().starts_with('/') => {
                let end = lexer
                    .tail()
                    .find('\n')
                    .map_or(source.len(), |offset| lexer.position + offset);
                lexer.position = end;
                lexer.span(start..end, H::Comment)?;
                continue;
            }
            '"' => {
                lexer.quoted(start)?;
                (Kind::Quoted, Some(H::String))
            }
            '{' => punctuation(Kind::OpenObject),
            '}' => punctuation(Kind::CloseObject),
            '[' => punctuation(Kind::OpenArray),
            ']' => punctuation(Kind::CloseArray),
            ':' => punctuation(Kind::Colon),
            '=' => punctuation(Kind::Equals),
            ',' => punctuation(Kind::Comma),
            // В обычном некавыченном тексте скобки являются частью строки.
            // Грамматика include заменяет их роль только в вызовах.
            '(' => (Kind::OpenParen, Some(H::String)),
            ')' => (Kind::CloseParen, Some(H::String)),
            '+' if lexer.tail().starts_with('=') => {
                lexer.position += 1;
                punctuation(Kind::Append)
            }
            '$' if lexer.tail().starts_with('{') => {
                lexer.position += 1;
                if lexer.tail().starts_with('?') {
                    lexer.position += 1;
                }
                (Kind::Substitution, Some(H::Substitution))
            }
            c if reserved(c) => {
                lexer.fail(
                    start..lexer.position,
                    D::Syntax,
                    R::ForbiddenUnquotedCharacter,
                );
                (Kind::Invalid, None)
            }
            c if !after_paren && (c == '-' || c.is_ascii_digit()) => {
                let role = lexer.number(start);
                (Kind::Word, Some(role))
            }
            _ => {
                let role = lexer.word(start);
                (Kind::Word, Some(role))
            }
        };
        lexer.output.tokens.push(Token {
            kind,
            start,
            end: lexer.position,
            style,
            valid: !lexer.token_error,
        });
    }
    Ok(lexer.output)
}

fn punctuation(kind: Kind) -> (Kind, Option<H>) {
    (kind, Some(H::Punctuation))
}

struct Lexer<'a> {
    source: &'a str,
    position: usize,
    token_error: bool,
    output: Lexical,
}

impl Lexer<'_> {
    fn tail(&self) -> &str {
        &self.source[self.position..]
    }

    fn take(&mut self) -> Option<char> {
        let c = self.tail().chars().next()?;
        self.position += c.len_utf8();
        Some(c)
    }

    fn word(&mut self, start: usize) -> H {
        // true/false/null в начале токена могут продолжаться строковой
        // конкатенацией: trueish состоит из boolean + "ish".
        for keyword in ["true", "false", "null"] {
            if self.source[start..].starts_with(keyword) {
                self.position = start + keyword.len();
                return H::Keyword;
            }
        }
        while let Some(c) = self.tail().chars().next() {
            if whitespace(c)
                || reserved(c)
                || matches!(c, '(' | ')')
                || self.tail().starts_with("//")
            {
                break;
            }
            self.position += c.len_utf8();
        }
        H::String
    }

    fn number(&mut self, start: usize) -> H {
        while let Some(byte) = self.tail().bytes().next() {
            if !matches!(byte, b'0'..=b'9' | b'e' | b'E' | b'+' | b'-' | b'.') {
                break;
            }
            self.position += 1;
        }
        let value = &self.source[start..self.position];
        // Как в Lightbend, числоподобная последовательность, которая не
        // является числом, остаётся строкой; вне числа '+' запрещён.
        let numeric = if value.contains(['e', 'E', '.']) {
            value.parse::<f64>().is_ok()
        } else {
            // Сохраняем числовую подсветку даже за пределами i64.
            let digits = value.strip_prefix('-').unwrap_or(value);
            !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
        };
        if numeric {
            H::Number
        } else {
            if let Some(plus) = value.find('+') {
                self.fail(
                    (start + plus)..(start + plus + 1),
                    D::Syntax,
                    R::PlusOutsideNumber,
                );
            }
            H::String
        }
    }

    fn quoted(&mut self, start: usize) -> Result<(), ()> {
        if self.tail().starts_with("\"\"") {
            self.position += 2;
            if let Some(index) = self.tail().find("\"\"\"") {
                self.position += index + 3;
                // При четырёх и более кавычках закрывающими являются последние три.
                while self.tail().starts_with('"') {
                    self.position += 1;
                }
            } else {
                self.position = self.source.len();
                self.fail(
                    start..self.position,
                    D::Syntax,
                    R::UnterminatedMultilineString,
                );
            }
            return Ok(());
        }

        while let Some(c) = self.tail().chars().next() {
            let at = self.position;
            match c {
                '"' => {
                    self.position += 1;
                    return Ok(());
                }
                '\\' => {
                    self.position += 1;
                    self.escape(at)?;
                }
                '\u{0}'..='\u{1f}' => {
                    self.fail(at..(at + c.len_utf8()), D::Syntax, R::ControlInString);
                    // Сохраняем следующую строку доступной для подсветки.
                    if matches!(c, '\r' | '\n') {
                        return Ok(());
                    }
                    self.position += c.len_utf8();
                }
                _ => {
                    self.position += c.len_utf8();
                }
            }
        }
        self.fail(start..self.position, D::Syntax, R::UnterminatedString);
        Ok(())
    }

    fn escape(&mut self, start: usize) -> Result<(), ()> {
        let valid = match self.tail().chars().next() {
            Some('u') => {
                self.position += 1;
                let digits = self
                    .tail()
                    .bytes()
                    .take(4)
                    .take_while(u8::is_ascii_hexdigit)
                    .count();
                self.position += digits;
                // Неполный \uXXXX не захватывает закрывающую кавычку или newline.
                digits == 4
            }
            Some(c) if matches!(c, '"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') => {
                self.position += c.len_utf8();
                true
            }
            Some(c) if !matches!(c, '\n' | '\r') => {
                self.position += c.len_utf8();
                false
            }
            _ => false,
        };
        if !valid {
            self.fail(start..self.position, D::InvalidEscape, R::InvalidEscape);
        }
        self.span(
            start..self.position,
            if valid { H::Escape } else { H::InvalidEscape },
        )
    }

    fn span(&mut self, range: Range<usize>, kind: H) -> Result<(), ()> {
        if self.output.spans.len() == MAX_HIGHLIGHTS {
            return Err(());
        }
        self.output.spans.push(HoconHighlight { range, kind });
        Ok(())
    }

    fn fail(&mut self, range: Range<usize>, kind: D, reason: R) {
        self.token_error = true;
        if self.output.error.is_none() {
            self.output.error = Some(HoconDiagnostic {
                range,
                kind,
                reason: Some(DiagnosticReason::Hocon(reason)),
            });
        }
    }
}

fn reserved(c: char) -> bool {
    matches!(
        c,
        '$' | '"'
            | '{'
            | '}'
            | '['
            | ']'
            | ':'
            | '='
            | ','
            | '+'
            | '#'
            | '`'
            | '^'
            | '?'
            | '!'
            | '@'
            | '*'
            | '&'
            | '\\'
    )
}

// HOCON считает разделителем полей только LF; CR, BOM и остальные
// символы здесь являются пробелами, как в спецификации Lightbend.
pub(super) fn whitespace(c: char) -> bool {
    matches!(c, '\t'..='\r' | '\u{1c}'..='\u{20}' | '\u{a0}' | '\u{1680}' |
        '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' |
        '\u{205f}' | '\u{3000}' | '\u{feff}')
}
