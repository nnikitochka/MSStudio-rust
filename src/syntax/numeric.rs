//! Общая визуальная проверка целого десятичного токена без преобразования
//! значения. Принимает знак, дробную часть и экспоненту, но не выводит
//! числовой тип из версии, даты, длительности или части строки.

pub(crate) fn is_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let start = i;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    let mut digits = i - start;
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        digits += i - start;
    }
    if digits == 0 {
        return false;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        i += usize::from(matches!(bytes.get(i), Some(b'+' | b'-')));
        let start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    i == bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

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
