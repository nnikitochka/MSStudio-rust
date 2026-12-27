use std::time::Instant;

use super::{JsonHighlight, JsonHighlightKind};
use crate::syntax::{HighlightError, MAX_HIGHLIGHTS};

pub(super) const MAX_NESTING: usize = 128;

pub(super) fn scan(source: &str, deadline: Instant) -> Result<Vec<JsonHighlight>, HighlightError> {
    let mut spans = Vec::new();
    let bytes = source.as_bytes();
    let mut at = 0;
    let mut depth = 0_usize;
    while at < bytes.len() {
        if Instant::now() >= deadline {
            return Err(HighlightError::ResourceLimit);
        }
        let start = at;
        let kind = match bytes[at] {
            b'"' | b'\'' => {
                // Одинарные кавычки подсвечиваются как в IDEA, но строгий
                // парсер выдаёт ошибку для них в .json.
                at = string_end(source, start, &mut spans)?;
                JsonHighlightKind::String
            }
            b'/' if bytes.get(at + 1) == Some(&b'/') => {
                at = bytes[start..]
                    .iter()
                    .position(|byte| matches!(byte, b'\r' | b'\n'))
                    .map_or(bytes.len(), |length| start + length);
                JsonHighlightKind::Comment
            }
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                at = source[start + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |length| start + length + 4);
                JsonHighlightKind::Comment
            }
            b'{' | b'[' => {
                depth += 1;
                if depth > MAX_NESTING {
                    return Err(HighlightError::ResourceLimit);
                }
                at += 1;
                JsonHighlightKind::Punctuation
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                at += 1;
                JsonHighlightKind::Punctuation
            }
            b':' | b',' => {
                at += 1;
                JsonHighlightKind::Punctuation
            }
            b'-' if bytes[at..].starts_with(b"-Infinity") => {
                at += b"-Infinity".len();
                JsonHighlightKind::Number
            }
            b'-' | b'0'..=b'9' if let Some(end) = leading_zero_end(bytes, start) => {
                // IDEA распознаёт целое вроде 01 как идентификатор, не число.
                at = end;
                continue;
            }
            b'-' | b'0'..=b'9' if let Some(end) = number_end(bytes, start) => {
                at = end;
                JsonHighlightKind::Number
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                at += 1;
                while bytes.get(at).is_some_and(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'$')
                }) {
                    at += 1;
                }
                match &bytes[start..at] {
                    b"true" | b"false" | b"null" => JsonHighlightKind::Keyword,
                    b"Infinity" | b"NaN" => JsonHighlightKind::Number,
                    _ => continue,
                }
            }
            _ => {
                at += char_size(source, at);
                continue;
            }
        };
        push(&mut spans, start, at, kind)?;
    }
    Ok(spans)
}

fn string_end(
    source: &str,
    start: usize,
    spans: &mut Vec<JsonHighlight>,
) -> Result<usize, HighlightError> {
    let bytes = source.as_bytes();
    let quote = bytes[start];
    let mut at = start + 1;
    while let Some(&byte) = bytes.get(at) {
        if byte == quote {
            return Ok(at + 1);
        }
        match byte {
            b'\r' | b'\n' => break,
            b'\\' => {
                let (end, valid) = escape_end(source, at, quote);
                let kind = if valid {
                    JsonHighlightKind::Escape
                } else {
                    JsonHighlightKind::InvalidEscape
                };
                push(spans, at, end, kind)?;
                at = end;
            }
            _ => at += char_size(source, at),
        }
    }
    Ok(at)
}

fn escape_end(source: &str, start: usize, quote: u8) -> (usize, bool) {
    let bytes = source.as_bytes();
    let next = start + 1;
    match bytes.get(next) {
        None | Some(b'\r' | b'\n') => (next, false),
        Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => (next + 1, true),
        Some(b'u') => {
            let mut end = next + 1;
            let mut digits = 0;
            let mut valid = true;
            // Учёт UTF-16 нужен только для совпадения границ испорченного
            // escape с лексером IDEA; диапазон всегда целый UTF-8 символ.
            while digits < 4
                && let Some(&byte) = bytes.get(end)
                && !matches!(byte, b'\r' | b'\n')
                && byte != quote
            {
                let ch = source[end..].chars().next().expect("непустой UTF-8 срез");
                valid &= ch.is_ascii_hexdigit();
                digits += ch.len_utf16();
                end += ch.len_utf8();
            }
            (end, valid && digits == 4)
        }
        Some(_) => (next + char_size(source, next), false),
    }
}

fn leading_zero_end(bytes: &[u8], start: usize) -> Option<usize> {
    let at = start + usize::from(bytes[start] == b'-');
    (bytes.get(at) == Some(&b'0') && bytes.get(at + 1).is_some_and(u8::is_ascii_digit))
        .then(|| digits_end(bytes, at + 2))
}

fn number_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut at = start + usize::from(bytes[start] == b'-');
    match bytes.get(at)? {
        b'0' => at += 1,
        b'1'..=b'9' => at = digits_end(bytes, at + 1),
        _ => return None,
    }
    if bytes.get(at) == Some(&b'.') && bytes.get(at + 1).is_some_and(u8::is_ascii_digit) {
        at = digits_end(bytes, at + 2);
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        at += 1;
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        at = digits_end(bytes, at);
    }
    Some(at)
}

fn digits_end(bytes: &[u8], mut at: usize) -> usize {
    while bytes.get(at).is_some_and(u8::is_ascii_digit) {
        at += 1;
    }
    at
}

fn char_size(source: &str, at: usize) -> usize {
    source[at..]
        .chars()
        .next()
        .expect("непустой UTF-8 срез")
        .len_utf8()
}

fn push(
    spans: &mut Vec<JsonHighlight>,
    start: usize,
    end: usize,
    kind: JsonHighlightKind,
) -> Result<(), HighlightError> {
    if spans.len() == MAX_HIGHLIGHTS {
        return Err(HighlightError::ResourceLimit);
    }
    spans.push(JsonHighlight {
        range: start..end,
        kind,
    });
    Ok(())
}
