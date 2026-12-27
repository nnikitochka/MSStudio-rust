//! Слой строк/escape над настоящими токенами TOML. Не заменяет валидатор.

use std::ops::Range;
use std::time::Instant;

use super::{TomlHighlight, TomlHighlightKind};
use crate::syntax::{HighlightError, MAX_HIGHLIGHTS};
use toml_parser::{
    ParseError, Source,
    decoder::ScalarKind,
    lexer::{Token, TokenKind},
    parser::{self, Event, EventKind, RecursionGuard},
};

const MAX_TOKENS: usize = 65_536;
const MAX_MODEL_DEPTH: usize = 80;

pub(super) fn scan(source: &str, deadline: Instant) -> Result<Vec<TomlHighlight>, HighlightError> {
    let mut highlights = Vec::new();
    let mut tokens = Vec::new();
    let input = Source::new(source);
    for (index, token) in input.lex().enumerate() {
        if index == MAX_TOKENS || Instant::now() >= deadline {
            return Err(HighlightError::ResourceLimit);
        }
        tokens.push(token);
        let range = token.span().start()..token.span().end();
        let kind = match token.kind() {
            TokenKind::Comment => TomlHighlightKind::Comment,
            TokenKind::BasicString
            | TokenKind::MlBasicString
            | TokenKind::LiteralString
            | TokenKind::MlLiteralString => TomlHighlightKind::String,
            _ => continue,
        };
        if let Some(text) = source.get(range.clone()) {
            push(&mut highlights, range.clone(), kind)?;
            if matches!(
                token.kind(),
                TokenKind::BasicString | TokenKind::MlBasicString
            ) {
                escapes(
                    text,
                    range.start,
                    token.kind() == TokenKind::MlBasicString,
                    &mut highlights,
                )?;
            }
        }
    }
    guard_model_depth(input, &tokens, &mut highlights, deadline)?;
    Ok(highlights)
}

/// Ограничиваем суммарный путь до узла. Встроенный RecursionGuard
/// контролирует вложенность коллекций и длину ключа по отдельности, а
/// результат toml_edit может соединить эти глубины (например, a.b.c={x.y=...}).
fn guard_model_depth(
    input: Source<'_>,
    tokens: &[Token],
    highlights: &mut Vec<TomlHighlight>,
    deadline: Instant,
) -> Result<(), HighlightError> {
    let mut depth = ModelDepth::default();
    let mut exceeded = false;
    let mut receiver = |event: Event| {
        if exceeded {
            return;
        }
        if Instant::now() >= deadline || !depth.accept(event.kind()) {
            exceeded = true;
            return;
        }
        // Современный TOML 1.1 допускает временные значения без секунд,
        // которые старая грамматика может разобрать частично. Тип даты берём
        // из действующего лексера/decoder, не из догадки по исходной строке.
        if event.kind() == EventKind::Scalar
            && event.encoding().is_none()
            && let Some(raw) = input.get(event)
            && raw.decode_scalar(&mut (), &mut ()) == ScalarKind::DateTime
        {
            exceeded = push(
                highlights,
                event.span().start()..event.span().end(),
                TomlHighlightKind::Date,
            )
            .is_err();
        }
    };
    let mut depth_error = false;
    let mut error = |error: ParseError| {
        if error.description().starts_with("cannot recurse further") {
            depth_error = true;
        }
    };
    let mut guarded = RecursionGuard::new(&mut receiver, MAX_MODEL_DEPTH as u32);
    parser::parse_document(tokens, &mut guarded, &mut error);
    if exceeded || depth_error {
        return Err(HighlightError::ResourceLimit);
    }
    Ok(())
}

#[derive(Default)]
struct ModelDepth {
    header: bool,
    table_depth: usize,
    key_depth: usize,
    collections: Vec<usize>,
}

impl ModelDepth {
    fn accept(&mut self, kind: EventKind) -> bool {
        use EventKind::*;
        let base = self.collections.last().copied().unwrap_or(self.table_depth);
        let depth = match kind {
            StdTableOpen | ArrayTableOpen => {
                self.header = true;
                self.key_depth = 0;
                self.table_depth = 0;
                0
            }
            SimpleKey => {
                self.key_depth += 1;
                // Путь заголовка может проходить через массивы таблиц,
                // для каждого компонента учитываем до двух узлов.
                if self.header {
                    self.key_depth * 2
                } else {
                    base + self.key_depth
                }
            }
            StdTableClose | ArrayTableClose => {
                self.header = false;
                self.table_depth = self.key_depth * 2;
                self.key_depth = 0;
                self.table_depth
            }
            InlineTableOpen | ArrayOpen => {
                let depth = base + self.key_depth + 1;
                self.collections.push(depth);
                self.key_depth = 0;
                depth
            }
            Scalar => {
                let depth = base + self.key_depth + 1;
                self.key_depth = 0;
                depth
            }
            InlineTableClose | ArrayClose => {
                self.collections.pop();
                self.key_depth = 0;
                0
            }
            ValueSep => {
                self.key_depth = 0;
                0
            }
            _ => 0,
        };
        depth <= MAX_MODEL_DEPTH
    }
}

fn push(
    highlights: &mut Vec<TomlHighlight>,
    range: Range<usize>,
    kind: TomlHighlightKind,
) -> Result<(), HighlightError> {
    if highlights.len() == MAX_HIGHLIGHTS {
        return Err(HighlightError::ResourceLimit);
    }
    if !range.is_empty() {
        highlights.push(TomlHighlight { range, kind });
    }
    Ok(())
}

fn escapes(
    text: &str,
    offset: usize,
    multiline: bool,
    highlights: &mut Vec<TomlHighlight>,
) -> Result<(), HighlightError> {
    let mut cursor = 0;
    while let Some(relative) = text[cursor..].find('\\') {
        let start = cursor + relative;
        let (length, valid) = escape(&text[start + 1..], multiline);
        cursor = start + 1 + length;
        let kind = if valid {
            TomlHighlightKind::Escape
        } else {
            TomlHighlightKind::InvalidEscape
        };
        push(highlights, offset + start..offset + cursor, kind)?;
    }
    Ok(())
}

/// Возвращает число байт после '\\' в реальном токене BASIC_STRING.
/// Неполные \u/\U сохраняют цифры обычной строкой (как IDEA).
fn escape(tail: &str, multiline: bool) -> (usize, bool) {
    match tail.chars().next() {
        None => (0, false),
        Some('b' | 't' | 'n' | 'f' | 'r' | 'e' | '"' | '\\') => (1, true),
        Some(prefix @ ('u' | 'U' | 'x')) => {
            // TOML 1.1 добавляет \xNN; \u/\U должны описывать Unicode scalar.
            let digits = match prefix {
                'x' => 2,
                'u' => 4,
                _ => 8,
            };
            if let Some(hex) = tail.get(1..1 + digits)
                && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                let valid = u32::from_str_radix(hex, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .is_some();
                (1 + digits, valid)
            } else {
                (1, false)
            }
        }
        Some(' ' | '\t' | '\r' | '\n') if multiline => {
            let length = tail
                .bytes()
                .take_while(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                .count();
            if tail[..length].contains('\n') {
                (length, true)
            } else {
                (1, false)
            }
        }
        Some(other) => (other.len_utf8(), false),
    }
}
