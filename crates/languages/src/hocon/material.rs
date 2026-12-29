//! Контекст подписи материалов на подтверждённом скалярном значении HOCON.

use std::{ops::Range, time::Instant};

use crate::{
    MaterialValueContext,
    material::plain_value,
    syntax::{MAX_SOURCE_BYTES, PHASE_BUDGET},
};

use super::{grammar, lexer};
use lexer::Kind;

const PROBE: &str = "MSSTUDIO_MATERIAL_PROBE";

pub fn material_value_context(source: &str, caret: usize) -> Option<MaterialValueContext> {
    if source.len() > MAX_SOURCE_BYTES || !source.is_char_boundary(caret) || source.contains('\0') {
        return None;
    }
    let deadline = Instant::now() + PHASE_BUDGET;
    let mut lexical = lexer::scan(source, deadline).ok()?;
    // Пустой скаляр доказывается той же грамматикой на снимке с одним
    // добавленным идентификатором. Файл/буфер не изменяются.
    let gap = lexical.tokens.partition_point(|token| token.end <= caret);
    if let Some(separator) = gap.checked_sub(1).map(|pos| lexical.tokens[pos])
        && matches!(separator.kind, Kind::Colon | Kind::Equals)
        && source[separator.end..caret]
            .bytes()
            .all(|b| matches!(b, b' ' | b'\t'))
        && lexical.tokens.get(gap).is_none_or(|next| {
            next.start >= caret
                && matches!(next.kind, Kind::Newline | Kind::Comma | Kind::CloseObject)
        })
    {
        if source.len().checked_add(PROBE.len())? > MAX_SOURCE_BYTES {
            return None;
        }
        let mut probe = String::with_capacity(source.len() + PROBE.len());
        probe.push_str(&source[..caret]);
        probe.push_str(PROBE);
        probe.push_str(&source[caret..]);
        let mut lexical = lexer::scan(&probe, deadline).ok()?;
        let parsed = grammar::check(&probe, &mut lexical.tokens, deadline, Some(caret)).ok()?;
        return (lexical.error.is_none()
            && parsed.error.is_none()
            && parsed.material == Some(caret..caret + PROBE.len()))
        .then_some(MaterialValueContext {
            range: caret..caret,
            prefix: String::new(),
            needs_quotes: false,
        });
    }

    let parsed = grammar::check(source, &mut lexical.tokens, deadline, Some(caret)).ok()?;
    if lexical.error.is_some() || parsed.error.is_some() {
        return None;
    }
    let range = content_range(source, parsed.material?)?;
    plain_value(source, caret, range, false)
}

fn content_range(source: &str, range: Range<usize>) -> Option<Range<usize>> {
    let literal = source.get(range.clone())?;
    if literal.starts_with("\"\"\"") {
        return None;
    }
    if literal.starts_with('"') {
        literal.strip_suffix('"')?;
        return Some(range.start + 1..range.end - 1);
    }
    Some(range)
}
