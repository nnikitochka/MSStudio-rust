//! Причина именно опубликованной ошибки serde_json. Сохраняем только enum,
//! не сообщения парсера и не фрагменты пользовательского документа.
use super::{JsonHighlight, JsonHighlightKind};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JsonDiagnosticReason {
    ExpectedColon,
    ExpectedArraySeparator,
    ExpectedObjectSeparator,
    ExpectedValue,
    ExpectedLiteral,
    KeyMustBeString,
    IncompleteArray,
    IncompleteObject,
    IncompleteString,
    IncompleteValue,
    TrailingComma,
    TrailingCharacters,
    InvalidNumber,
    InvalidEscape,
    InvalidUnicodeEscape,
    UnescapedControl,
    CommentNotAllowed,
    SingleQuotedString,
}

pub(super) fn escape_reason(escape: &str) -> JsonDiagnosticReason {
    // Этот диапазон уже признан ошибочным лексером и привязан к ошибке
    // строгого парсера. Самостоятельно подсвеченный токен здесь недостаточен.
    if escape.starts_with("\\u") {
        JsonDiagnosticReason::InvalidUnicodeEscape
    } else {
        JsonDiagnosticReason::InvalidEscape
    }
}

pub(super) fn reason(
    source: &str,
    at: usize,
    error: &serde_json::Error,
    lexical: &[JsonHighlight],
) -> Option<JsonDiagnosticReason> {
    // serde_json::ErrorCode закрыт. В категории Syntax/EOF Display 1.0.157
    // содержит статическое сообщение с суффиксом позиции. Не сохраняем его,
    // неизвестные сообщения и произвольные Data/Io не интерпретируем.
    if !error.is_syntax() && !error.is_eof() {
        return None;
    }
    let rendered = error.to_string();
    let message = rendered
        .rsplit_once(" at line ")
        .map_or(rendered.as_str(), |(message, _)| message);
    let reason = message_reason(message)?;
    use JsonDiagnosticReason::*;

    // IgnoredAny сообщает ExpectedValue/KeyMustBeString вместо TrailingComma
    // для закрывающей скобки сразу после уже прочитанной запятой. Проверяем
    // непосредственно этот символ и предыдущий непробельный байт; не ищем
    // запятые в других частях файла. У ошибки после комментария иной offset.
    let next = source.as_bytes().get(at).copied();
    if matches!(
        (reason, next),
        (ExpectedValue, Some(b']')) | (KeyMustBeString, Some(b'}'))
    ) && source[..at]
        .trim_end_matches([' ', '\t', '\n', '\r'])
        .ends_with(',')
    {
        return Some(TrailingComma);
    }
    // Уточняем только токен, на котором действительно остановился парсер.
    // Лексер различает комментарий/одинарную строку и эти же символы внутри
    // обычной строки; неподтверждённое окрашивание не становится диагнозом.
    match next {
        Some(b'/')
            if lexical
                .iter()
                .any(|span| span.range.start == at && span.kind == JsonHighlightKind::Comment) =>
        {
            Some(CommentNotAllowed)
        }
        Some(b'\'')
            if matches!(reason, ExpectedValue | KeyMustBeString)
                && lexical.iter().any(|span| {
                    span.range.start == at && span.kind == JsonHighlightKind::String
                }) =>
        {
            Some(SingleQuotedString)
        }
        _ => Some(reason),
    }
}

fn message_reason(message: &str) -> Option<JsonDiagnosticReason> {
    use JsonDiagnosticReason::*;
    Some(match message {
        "expected `:`" => ExpectedColon,
        "expected `,` or `]`" => ExpectedArraySeparator,
        "expected `,` or `}`" => ExpectedObjectSeparator,
        "expected value" => ExpectedValue,
        "expected ident" => ExpectedLiteral,
        "key must be a string" => KeyMustBeString,
        "EOF while parsing a list" => IncompleteArray,
        "EOF while parsing an object" => IncompleteObject,
        "EOF while parsing a string" => IncompleteString,
        "EOF while parsing a value" => IncompleteValue,
        "trailing comma" => TrailingComma,
        "trailing characters" => TrailingCharacters,
        "invalid number" => InvalidNumber,
        "invalid escape" => InvalidEscape,
        "unexpected end of hex escape" => InvalidUnicodeEscape,
        "control character (\\u0000-\\u001F) found while parsing a string" => UnescapedControl,
        _ => return None,
    })
}

#[cfg(test)]
#[test]
fn unrecognized_json_parser_message_is_not_guessed() {
    assert_eq!(message_reason("invalid number containing secret"), None);
    assert_eq!(message_reason("unexpected new parser diagnostic"), None);
}
