//! Семантические пути из уже проверенных токенов грамматики HOCON.

use std::ops::Range;

use super::lexer::{Kind, Token};

pub(super) const MAX_SEGMENTS: usize = 128;

pub(super) struct Segment {
    pub(super) name: String,
    /// Диапазон имени в исходном тексте, без внешних простых кавычек.
    pub(super) range: Range<usize>,
}

pub(super) fn segments(source: &str, tokens: &[Token]) -> Option<Vec<Segment>> {
    let mut result = Vec::new();
    let mut name = String::new();
    let mut range: Option<Range<usize>> = None;
    let mut end = None;
    for &token in tokens {
        if let Some(previous) = end
            && previous < token.start
        {
            name.push_str(source.get(previous..token.start)?);
            extend(&mut range, previous..token.start);
        }
        let raw = source.get(token.range())?;
        if token.kind == Kind::Quoted {
            let (decoded, content) = if let Some(raw) = raw.strip_prefix("\"\"\"") {
                (raw.strip_suffix("\"\"\"")?.to_owned(), 3)
            } else {
                (serde_json::from_str::<String>(raw).ok()?, 1)
            };
            name.push_str(&decoded);
            extend(&mut range, token.start + content..token.end - content);
        } else {
            let mut start = token.start;
            for part in raw.split_inclusive('.') {
                let stop = start + part.len();
                if let Some(text) = part.strip_suffix('.') {
                    if !text.is_empty() {
                        name.push_str(text);
                        extend(&mut range, start..stop - 1);
                    }
                    if result.len() + 1 >= MAX_SEGMENTS {
                        return None;
                    }
                    result.push(Segment {
                        name: std::mem::take(&mut name),
                        range: range.take()?,
                    });
                } else {
                    name.push_str(part);
                    extend(&mut range, start..stop);
                }
                start = stop;
            }
        }
        end = Some(token.end);
    }
    result.push(Segment {
        name,
        range: range?,
    });
    Some(result)
}

fn extend(range: &mut Option<Range<usize>>, next: Range<usize>) {
    if let Some(range) = range {
        range.end = next.end;
    } else {
        *range = Some(next);
    }
}
