//! Контекст lookup подстановки: токены HOCON и отдельный проверочный снимок.
use std::{ops::Range, time::Instant};

use super::{
    HoconDiagnosticReason,
    lexer::{self, Kind, Token},
    path,
};
use crate::syntax::{DiagnosticReason, MAX_SOURCE_BYTES, PHASE_BUDGET};

pub(super) const MAX_PATH_BYTES: usize = 4096;
const PROBE: &str = "MSSTUDIO_COMPLETION_PROBE";

pub(super) struct Context {
    pub(super) range: Range<usize>,
    pub(super) prefix: String,
    close_at: Option<usize>,
}

/// Дешёвый допуск явного запроса lookup, не доказательство грамматики. Полный
/// лексический/семантический разбор выполняется один раз в потоке lookup.
pub fn substitution_trigger(source: &str, caret: usize) -> bool {
    let Some(before) = source.get(..caret) else {
        return false;
    };
    let mut start = caret.saturating_sub(MAX_PATH_BYTES);
    while !source.is_char_boundary(start) {
        start += 1;
    }
    let line = before[start..].rsplit('\n').next().unwrap_or_default();
    if !line.contains("${") {
        return false;
    }
    // Тройная строка может завершаться в этой строке: локальный отрезок
    // сам по себе не знает её начало. Тогда оставляем решение полному лексеру.
    if line.contains("\"\"\"") {
        return true;
    }
    let Ok(lexical) = lexer::scan(line, Instant::now() + PHASE_BUDGET) else {
        return false;
    };
    let Some(opener) = lexical
        .tokens
        .iter()
        .rposition(|token| token.kind == Kind::Substitution)
    else {
        return false;
    };
    lexical.tokens[opener + 1..]
        .iter()
        .all(|token| token.simple())
        && !lexical.spans.iter().any(|span| {
            span.kind == super::HoconHighlightKind::Comment
                && span.range.start >= lexical.tokens[opener].end
        })
}

pub(super) fn context(source: &str, caret: usize, deadline: Instant) -> Option<Context> {
    if source.len() > MAX_SOURCE_BYTES || !substitution_trigger(source, caret) {
        return None;
    }
    let lexical = lexer::scan(source, deadline).ok()?;
    let tokens = &lexical.tokens;
    let before = tokens.partition_point(|token| token.start < caret);
    let opener = tokens[..before]
        .iter()
        .rposition(|token| token.kind == Kind::Substitution)?;
    let start = tokens[opener].end;
    if start > caret || source[start..caret].contains('\n') {
        return None;
    }
    let path_end = opener
        + 1
        + tokens[opener + 1..]
            .iter()
            .take_while(|t| t.simple())
            .count();
    let next = tokens.get(path_end);
    let mut end = next.map_or(source.len(), |token| token.start);
    let mut close_at = match next.map(|token| token.kind) {
        Some(Kind::CloseObject) => None,
        Some(Kind::OpenArray)
            if tokens
                .get(path_end + 1)
                .is_some_and(|t| t.kind == Kind::CloseArray && t.start == next.unwrap().end) =>
        {
            match tokens.get(path_end + 2).map(|token| token.kind) {
                Some(Kind::CloseObject) => None,
                Some(Kind::Newline | Kind::Comma | Kind::CloseArray) | None => {
                    Some(tokens[path_end + 1].end)
                }
                _ => return None,
            }
        }
        None | Some(Kind::Newline | Kind::Comma | Kind::CloseArray) => Some(end),
        _ => return None,
    };
    // Незакрытая кавычка при вводе может захватить уже существующую
    // закрывающую скобку подстановки в конце строки. Оставляем её на месте.
    if close_at == Some(end)
        && let Some(last) = tokens.get(path_end.saturating_sub(1))
        && last.kind == Kind::Quoted
        && !last.valid
        && last.end == end
        && source[last.range()].ends_with('}')
        && caret < end
    {
        end -= 1;
        close_at = None;
    }
    if let Some(comment) = lexical.spans.iter().find(|span| {
        span.kind == super::HoconHighlightKind::Comment
            && span.range.start >= start
            && span.range.start < end
    }) {
        end = comment.range.start;
        close_at = Some(end);
    }
    if caret > end || end.checked_sub(start)? > MAX_PATH_BYTES || source[start..end].contains('\n')
    {
        return None;
    }
    let mut parts = Vec::new();
    let mut part_start = start;
    for token in &tokens[opener + 1..path_end] {
        if token.kind == Kind::Quoted {
            continue;
        }
        for (i, c) in source[token.start..token.end.min(end)].char_indices() {
            if c == '.' {
                let at = token.start + i;
                parts.push(part_start..at);
                part_start = at + 1;
            }
        }
    }
    parts.push(part_start..end);
    if parts.len() > path::MAX_SEGMENTS {
        return None;
    }
    let ordinal = parts
        .iter()
        .position(|part| part.start <= caret && caret <= part.end)?;
    let raw = parts[ordinal].clone();
    let text = &source[raw.clone()];
    // Внешние пробелы пути незначимы, но между точками они являются
    // текстом сегмента (например, `a. b` — ключ ` b`). Не оставляем
    // их в исходнике при замене этой части пути.
    let leading = if ordinal == 0 {
        raw.start + text.len() - text.trim_start_matches(lexer::whitespace).len()
    } else {
        raw.start
    };
    let trailing = if ordinal + 1 == parts.len() {
        raw.start + text.trim_end_matches(lexer::whitespace).len()
    } else {
        raw.end
    };
    let range = leading.min(caret)..trailing.max(caret);
    let prefix = decode_piece(&source[range.start..caret], deadline)?;
    Some(Context {
        range,
        prefix,
        close_at,
    })
}

impl Context {
    pub(super) fn probe(&self, source: &str) -> Option<(String, Range<usize>)> {
        let len = source
            .len()
            .checked_sub(self.range.len())?
            .checked_add(PROBE.len() + usize::from(self.close_at.is_some()))?;
        if len > MAX_SOURCE_BYTES {
            return None;
        }
        let mut text = String::with_capacity(len);
        text.push_str(&source[..self.range.start]);
        text.push_str(PROBE);
        let close_at = self.close_at.unwrap_or(self.range.end);
        text.push_str(source.get(self.range.end..close_at)?);
        if self.close_at.is_some() {
            text.push('}');
        }
        text.push_str(&source[close_at..]);
        Some((text, self.range.start..self.range.start + PROBE.len()))
    }
}

/// Допускаем редактирование ещё не закрытого объекта/массива в EOF.
/// Закрываются только лексически известные незаконченные контейнеры
/// проверочного снимка, ни одного объявления или значения не добавляем.
pub(super) fn close_unfinished_containers(probe: &mut String, deadline: Instant) -> Option<()> {
    let lexical = lexer::scan(probe, deadline).ok()?;
    if lexical.error.is_some() {
        return None;
    }
    let mut closes = Vec::new();
    for token in lexical.tokens {
        match token.kind {
            Kind::OpenObject | Kind::Substitution => closes.push(Kind::CloseObject),
            Kind::OpenArray => closes.push(Kind::CloseArray),
            Kind::CloseObject | Kind::CloseArray if closes.pop() != Some(token.kind) => {
                return None;
            }
            _ => {}
        }
    }
    if closes.is_empty() || probe.len().checked_add(closes.len() + 1)? > MAX_SOURCE_BYTES {
        return None;
    }
    probe.push('\n');
    for kind in closes.into_iter().rev() {
        probe.push(if kind == Kind::CloseObject { '}' } else { ']' });
    }
    Some(())
}

/// При уточнении открытого lookup весь остальной документ уже доказан
/// неизменным. Разбираем только один сегмент, без обхода дерева и диска.
pub fn substitution_segment_prefix(raw: &str, caret: usize) -> Option<String> {
    if raw.len() > MAX_PATH_BYTES || raw.contains('\n') {
        return None;
    }
    let deadline = Instant::now() + PHASE_BUDGET;
    decode_piece(raw, deadline)?;
    decode_piece(raw.get(..caret)?, deadline)
}

fn decode_piece(raw: &str, deadline: Instant) -> Option<String> {
    let raw = raw.trim_start_matches(lexer::whitespace);
    if raw.trim_end_matches(lexer::whitespace).is_empty() {
        return Some(String::new());
    }
    let lexical = lexer::scan(raw, deadline).ok()?;
    let repaired;
    let (source, lexical) = if let Some(error) = &lexical.error {
        let suffix = match error.reason {
            Some(DiagnosticReason::Hocon(HoconDiagnosticReason::UnterminatedString)) => "\"",
            Some(DiagnosticReason::Hocon(HoconDiagnosticReason::UnterminatedMultilineString)) => {
                "\"\"\""
            }
            _ => return None,
        };
        repaired = format!("{raw}{suffix}");
        (repaired.as_str(), lexer::scan(&repaired, deadline).ok()?)
    } else {
        (raw, lexical)
    };
    if lexical.error.is_some()
        || lexical.tokens.iter().any(|token| !Token::simple(*token))
        || lexical
            .spans
            .iter()
            .any(|span| span.kind == super::HoconHighlightKind::Comment)
    {
        return None;
    }
    let [part] = path::segments(source, &lexical.tokens)?.try_into().ok()?;
    Some(part.name)
}

/// Сегмент с точкой или зарезервированными знаками — один строковый ключ,
/// а не несколько частей пути. Экранирование соответствует грамматике JSON.
pub fn substitution_literal(name: &str, quoted: bool) -> String {
    if !quoted
        && !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
    {
        name.to_owned()
    } else {
        serde_json::to_string(name).expect("строка всегда сериализуется")
    }
}
