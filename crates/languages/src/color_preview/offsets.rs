//! Точные границы исходного литерала для каретки. Значение декодирует
//! существующий форматный парсер; здесь только лексические границы атомов.
use super::{ValueKind, decode, decode_literal, is_simple_quoted};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceBoundary {
    /// Байт и колонка относительно содержимого, без внешних кавычек.
    pub byte: u16,
    pub column: u16,
}
pub struct DecodedLiteral {
    pub text: String,
    pub interior: Range<usize>,
    boundaries: Vec<(usize, SourceBoundary)>,
}
impl DecodedLiteral {
    pub fn source_at(&self, decoded_byte: usize) -> Option<SourceBoundary> {
        self.boundaries
            .binary_search_by_key(&decoded_byte, |(byte, _)| *byte)
            .ok()
            .map(|index| self.boundaries[index].1)
    }
}

/// Карта строится только при доказанном совпадении лексических атомов с
/// результатом форматного парсера. Не назначаем приближённые позиции.
pub fn decode_with_offsets(kind: ValueKind, raw: &str) -> Option<DecodedLiteral> {
    offsets(kind, raw, decode(kind, raw)?)
}

pub fn decode_literal_with_offsets(kind: ValueKind, raw: &str) -> Option<DecodedLiteral> {
    offsets(kind, raw, decode_literal(kind, raw)?)
}

fn offsets(kind: ValueKind, raw: &str, text: String) -> Option<DecodedLiteral> {
    let interior = if !matches!(kind, ValueKind::Properties | ValueKind::YamlBlockRow)
        && is_simple_quoted(raw)
    {
        1..raw.len() - 1
    } else {
        0..raw.len()
    };
    let source = &raw[interior.clone()];
    let quote = (interior.start == 1).then(|| raw.as_bytes()[0]);
    let escapes = kind == ValueKind::Properties || quote == Some(b'"');
    let mut at = 0;
    let mut column = 0;
    let mut boundaries = Vec::new();
    for (decoded_byte, decoded) in text.char_indices() {
        let tail = source.get(at..)?;
        let ch = tail.chars().next()?;
        let width = if escapes && ch == '\\' {
            escape_width(kind, tail)?
        } else if kind == ValueKind::Yaml && quote == Some(b'\'') && tail.starts_with("''") {
            if decoded != '\'' {
                return None;
            }
            2
        } else {
            if ch != decoded {
                return None;
            }
            ch.len_utf8()
        };
        boundaries.push((
            decoded_byte,
            SourceBoundary {
                byte: u16::try_from(at).ok()?,
                column: u16::try_from(column).ok()?,
            },
        ));
        column += tail.get(..width)?.chars().count();
        at += width;
    }
    if at != source.len() {
        return None;
    }
    boundaries.push((
        text.len(),
        SourceBoundary {
            byte: u16::try_from(at).ok()?,
            column: u16::try_from(column).ok()?,
        },
    ));
    Some(DecodedLiteral {
        text,
        interior,
        boundaries,
    })
}
fn escape_width(kind: ValueKind, tail: &str) -> Option<usize> {
    let marker = tail.get(1..)?.chars().next()?;
    let digits = match marker {
        'u' => 4,
        'U' if matches!(kind, ValueKind::Yaml | ValueKind::Toml) => 8,
        'x' if kind == ValueKind::Yaml => 2,
        _ => return Some(1 + marker.len_utf8()),
    };
    let width = 2 + digits;
    let scalar = u32::from_str_radix(tail.get(2..width)?, 16).ok()?;
    if marker == 'u'
        && (0xd800..=0xdbff).contains(&scalar)
        && matches!(
            kind,
            ValueKind::Json | ValueKind::Hocon | ValueKind::Properties
        )
    {
        let rest = tail.get(width..)?;
        if !rest.starts_with("\\u") {
            return None;
        }
        let low = u32::from_str_radix(rest.get(2..6)?, 16).ok()?;
        if !(0xdc00..=0xdfff).contains(&low) {
            return None;
        }
        return Some(width + 6);
    }
    Some(width)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_boundaries_for_quoted_and_escaped_values_of_all_formats() {
        let examples = [
            (ValueKind::Json, r#""&aA\uD83D\uDE00Ж""#, "&aA😀Ж", 15, 15),
            (ValueKind::Hocon, r#""&aA\uD83D\uDE00Ж""#, "&aA😀Ж", 15, 15),
            (ValueKind::Properties, r"&aA\uD83D\uDE00Ж", "&aA😀Ж", 15, 15),
            (ValueKind::Toml, r#""&aA\U0001F600Ж""#, "&aA😀Ж", 13, 13),
            (ValueKind::Yaml, r#""&aA\U0001F600Ж""#, "&aA😀Ж", 13, 13),
            (ValueKind::Yaml, "'&aA''Ж'", "&aA'Ж", 5, 5),
            (ValueKind::Toml, "'&aA😀Ж'", "&aA😀Ж", 7, 4),
            (ValueKind::Yaml, "x &aA😀Ж", "x &aA😀Ж", 9, 6),
        ];
        for (kind, raw, expected, byte, column) in examples {
            let decoded =
                decode_with_offsets(kind, raw).unwrap_or_else(|| panic!("{kind:?} {raw}"));
            assert_eq!(decoded.text, expected);
            let at = decoded.text.find('Ж').unwrap();
            assert_eq!(decoded.source_at(at), Some(SourceBoundary { byte, column }));
            let end = decoded.source_at(decoded.text.len()).unwrap();
            assert_eq!(usize::from(end.byte), decoded.interior.len());
        }
    }
}
