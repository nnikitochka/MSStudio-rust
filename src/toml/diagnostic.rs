//! Типизированные причины строгой проверки toml_edit 0.25.22.
//! message() содержит описание ошибки и, при наличии, ожидаемые токены.
//! В Diagnostic не попадает ни исходное сообщение, ни пользовательский ключ.

use std::ops::Range;

use super::{TomlHighlight, TomlHighlightKind};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TomlDiagnosticReason {
    MissingAssignment,
    MissingValue,
    MissingKey,
    UnclosedArray,
    UnclosedInlineTable,
    UnclosedTable,
    UnclosedArrayTable,
    MissingArrayComma,
    MissingPairComma,
    ExtraComma,
    UnexpectedAssignment,
    InvalidKey,
    UnquotedString,
    ExpectedQuote,
    InvalidString,
    InvalidEscape,
    UnicodeEscapeDigits,
    InvalidUnicodeCodePoint,
    InvalidNumber,
    InvalidBoolean,
    InvalidDateTime,
    NumberOverflow,
    LeadingZero,
    NumericSeparator,
    SignedNonDecimal,
    DottedKeyExtension,
    InvalidCommentCharacter,
    BareCarriageReturn,
}

pub(super) fn reason(
    message: &str,
    source: &str,
    span: Option<&Range<usize>>,
    lexical: &[TomlHighlight],
) -> Option<TomlDiagnosticReason> {
    let reason = message_reason(message)?;
    if is_missing_assignment_value(message, reason, source, span, lexical) {
        return Some(TomlDiagnosticReason::MissingValue);
    }
    Some(reason)
}

/// toml_parser может породить пустой Scalar и сообщить, что строковое
/// значение якобы не заключено в кавычки. Уточняем только нулевой диапазон
/// строго у границы отсутствующего значения после знака присваивания.
fn is_missing_assignment_value(
    message: &str,
    reason: TomlDiagnosticReason,
    source: &str,
    span: Option<&Range<usize>>,
    lexical: &[TomlHighlight],
) -> bool {
    use TomlDiagnosticReason::*;
    let Some(span) = span.filter(|span| span.is_empty()) else {
        return false;
    };
    let Some(prefix) = source.get(..span.start) else {
        return false;
    };
    let suffix = &source[span.start..];
    if reason == UnquotedString
        && message == "string values must be quoted, expected literal string"
    {
        // В обычной записи после '=' разрешены только горизонтальные
        // пробелы до значения/комментария/конца строки; не перепрыгиваем
        // через соседние записи и не принимаем реальный bareword за пустой.
        return prefix.trim_end_matches([' ', '\t']).ends_with('=')
            && matches!(suffix.as_bytes().first(), None | Some(b'#' | b'\r' | b'\n'));
    }
    let inline_boundary = (reason == ExpectedQuote
        && message == "invalid literal string, expected `'`"
        && suffix.starts_with('}'))
        || (reason == ExtraComma
            && message == "extra comma in inline table, expected value"
            && suffix.starts_with(','));
    if !inline_boundary {
        return false;
    }
    // В TOML 1.1 встроенные таблицы разрешают переносы и комментарии.
    // Используем только уже распознанные вне строк комментарии, идём по
    // лексическим диапазонам один раз, без дополнительного парсинга.
    let mut before = prefix.trim_end_matches([' ', '\t', '\r', '\n']);
    for comment in lexical
        .iter()
        .rev()
        .filter(|span| span.kind == TomlHighlightKind::Comment)
    {
        if comment.range.end > prefix.len() || comment.range.start >= before.len() {
            continue;
        }
        if comment.range.end < before.len() {
            break;
        }
        before = source[..comment.range.start].trim_end_matches([' ', '\t', '\r', '\n']);
    }
    before.ends_with('=')
}

fn message_reason(message: &str) -> Option<TomlDiagnosticReason> {
    use TomlDiagnosticReason::*;
    // toml_edit::TomlError::new строит message() ровно из description и
    // суффикса ", expected …". Display, напротив, включает исходную строку.
    let (description, expected) = message
        .split_once(", expected ")
        .map_or((message, None), |(description, expected)| {
            (description, Some(expected))
        });
    Some(match (description, expected) {
        (
            "key with no value"
            | "missing value for key"
            | "missing assignment between key-value pairs",
            Some("`=`"),
        ) => MissingAssignment,
        ("missing value", _) => MissingValue,
        ("missing key for inline table element" | "unquoted keys cannot be empty", _) => MissingKey,
        ("invalid key" | "invalid table" | "invalid key-value pair", Some("key")) => MissingKey,
        ("unclosed array", _) => UnclosedArray,
        ("unclosed inline table", _) => UnclosedInlineTable,
        ("unclosed table", _) => UnclosedTable,
        ("unclosed array table", _) => UnclosedArrayTable,
        ("missing comma between array elements", _) => MissingArrayComma,
        ("missing comma between key-value pairs", _) => MissingPairComma,
        ("extra comma in array" | "extra comma in inline table", _) => ExtraComma,
        (
            "extra `=`" | "extra assignment between key-value pairs" | "unexpected `=` in array",
            _,
        ) => UnexpectedAssignment,
        (
            "invalid key"
            | "invalid unquoted key"
            | "keys cannot be multi-line basic strings"
            | "keys cannot be multi-line literal strings",
            _,
        ) => InvalidKey,
        ("string values must be quoted", _) => UnquotedString,
        ("missing opening quote", _)
        | (
            "invalid string"
            | "invalid basic string"
            | "invalid literal string"
            | "invalid multi-line basic string"
            | "invalid multi-line literal string",
            Some("`\"`" | "`'`"),
        ) => ExpectedQuote,
        (
            "invalid string"
            | "invalid basic string"
            | "invalid literal string"
            | "invalid multi-line basic string"
            | "invalid multi-line literal string",
            _,
        ) => InvalidString,
        ("missing escaped value", _) => InvalidEscape,
        ("too few unicode value digits", _) => UnicodeEscapeDigits,
        ("invalid value", Some("unicode hexadecimal value")) => InvalidUnicodeCodePoint,
        (
            "invalid integer number"
            | "invalid hexadecimal number"
            | "invalid octal number"
            | "invalid binary number"
            | "invalid float"
            | "invalid mantissa"
            | "invalid fraction"
            | "invalid exponent"
            | "redundant integer number prefix"
            | "redundant numeric sign"
            | "unexpected sign"
            | "radix must be lowercase",
            _,
        ) => InvalidNumber,
        ("invalid boolean", _) => InvalidBoolean,
        (
            "invalid date-time" | "invalid datetime" | "invalid date" | "invalid time"
            | "invalid offset",
            _,
        ) => InvalidDateTime,
        ("integer number overflowed" | "floating-point number overflowed", _) => NumberOverflow,
        ("unexpected leading zero", _) => LeadingZero,
        ("`_` may only go between digits", _) => NumericSeparator,
        ("integers with a radix cannot be signed", _) => SignedNonDecimal,
        ("invalid comment character", _) => InvalidCommentCharacter,
        ("carriage return must be followed by newline", _) => BareCarriageReturn,
        // Эти сообщения порождаются самим TOML parser при попытке расширить
        // скаляр составным ключом, type_name является неизменяемым токеном типа.
        (text, None)
            if text.starts_with("cannot extend value of type ")
                && text.ends_with(" with a dotted key") =>
        {
            DottedKeyExtension
        }
        _ => return None,
    })
}

#[cfg(test)]
#[test]
fn unrecognized_toml_parser_description_is_not_guessed_from_expected_token() {
    assert_eq!(message_reason("unknown diagnostic, expected `=`"), None);
    assert_eq!(message_reason("invalid value"), None);
    assert_eq!(message_reason("invalid value, expected other"), None);
}
