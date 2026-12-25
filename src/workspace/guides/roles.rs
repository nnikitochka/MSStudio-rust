//! Локальная лексическая граница строки для визуальных отступов.
//! Это не парсер: незакрытые/неоднозначные многострочные конструкции
//! ограничивают область, которую можно перенести до ответа анализатора.

use super::SyntaxFormat;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Role {
    Content,
    Inferred,
    Closing,
    IndentScalar,
    QuoteScalar,
    Opaque,
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Boundary {
    #[default]
    Closed,
    Indented,
    Quoted,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Profile<'a> {
    pub role: Role,
    pub boundary: Boundary,
    // YAML: до конца строки значение отсутствует, поэтому следующие
    // строки могут принадлежать контейнеру, а не plain-скаляру.
    pub value: Value,
    pub flow: Vec<u8>,
    pub quote_tail: Option<(u8, bool)>,
    pub block_indicator: Option<&'a str>,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(super) enum Value {
    Empty,
    Plain,
    Quoted,
    Flow,
    Block,
}

impl Role {
    pub fn scalar(self) -> bool {
        matches!(
            self,
            Self::IndentScalar | Self::QuoteScalar | Self::Opaque | Self::Hidden
        )
    }
}

pub(super) fn profile(line: &str, format: SyntaxFormat) -> Profile<'_> {
    use crate::workspace::editor_commands::lexical::line_fence;
    use SyntaxFormat as F;
    let body = line.trim_start_matches([' ', '\t']);
    let fence = line_fence(body, format);
    let role = if body.is_empty() || format != F::Json && fence.comment_start == Some(0) {
        Role::Inferred
    } else if body.starts_with(['}', ']']) {
        Role::Closing
    } else {
        Role::Content
    };
    let quote_tail = fence.quote.map(|quote| (quote.byte, quote.triple));
    let boundary = if quote_tail.is_some_and(|(_, triple)| format == F::Yaml || triple) {
        Boundary::Quoted
    } else if fence.block_indicator.is_some() {
        Boundary::Indented
    } else {
        Boundary::Closed
    };
    let value = if format == F::Yaml {
        let end = fence.comment_start.unwrap_or(body.len());
        match body[fence.value_start..end].trim_start().as_bytes().first() {
            None => Value::Empty,
            Some(b'\'' | b'"') => Value::Quoted,
            Some(b'[' | b'{' | b']' | b'}') => Value::Flow,
            Some(b'|' | b'>') if fence.block_indicator.is_some() => Value::Block,
            _ => Value::Plain,
        }
    } else {
        Value::Plain
    };
    Profile {
        role,
        boundary,
        value,
        flow: fence.flow,
        quote_tail,
        block_indicator: fence.block_indicator,
    }
}
