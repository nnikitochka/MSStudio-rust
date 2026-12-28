//! Общая визуальная проверка целого десятичного токена без преобразования
//! значения. Принимает знак, дробную часть и экспоненту, но не выводит
//! числовой тип из версии, даты, длительности или части строки.

use std::ops::Range;

pub(crate) fn is_decimal_literal(text: &str) -> bool {
    decimal_integer_range(text).is_some()
}

/// Диапазон цифр целой части полного десятичного написания, без знака.
/// Для `.5` диапазон пуст; дробь и экспонента проверяются, но не входят в него.
pub fn decimal_integer_range(text: &str) -> Option<Range<usize>> {
    let bytes = text.as_bytes();
    let mut i = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let start = i;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    let integer = start..i;
    let mut digits = integer.len();
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        digits += i - start;
    }
    if digits == 0 {
        return None;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        i += usize::from(matches!(bytes.get(i), Some(b'+' | b'-')));
        let start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == start {
            return None;
        }
    }
    (i == bytes.len()).then_some(integer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_range_excludes_sign_fraction_and_exponent() {
        for (text, expected) in [
            ("1234", 0..4),
            ("-1234.56e+7", 1..5),
            ("+1234.", 1..5),
            (".1234", 0..0),
            ("-.1234e2", 1..1),
        ] {
            assert_eq!(decimal_integer_range(text), Some(expected), "{text}");
        }
        assert_eq!(decimal_integer_range("1234ms"), None);
        assert_eq!(decimal_integer_range("1_234"), None);
    }

    #[test]
    fn only_a_complete_signed_decimal_is_numeric() {
        for text in [
            "0", "-1", "+42", "-12.5", ".5", "1.", "1e10", "-1.2e-3", "+2E+8",
        ] {
            assert!(is_decimal_literal(text), "{text}");
        }
        for text in [
            "",
            "+",
            "-",
            ".",
            "-.",
            "1e",
            "1e-",
            "v1.2",
            "1.2.3",
            "1ms",
            "2026-12-24",
            "\"-1\"",
            "'-1'",
            "2#text",
            "1 2",
            "42 ",
            "１２",
            "NaN",
            "0xff",
        ] {
            assert!(!is_decimal_literal(text), "{text}");
        }
    }
}
