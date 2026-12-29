//! Ограниченный разбор одного строкового литерала конфигурации для preview.

mod offsets;
pub use offsets::{
    DecodedLiteral, SourceBoundary, decode_literal_with_offsets, decode_with_offsets,
};

pub const MAX_VALUE_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ValueKind {
    Json,
    Yaml,
    /// Физическая строка тела `|`/`>`: внутри нет синтаксиса кавычек или escapes YAML.
    YamlBlockRow,
    Toml,
    Properties,
    Hocon,
}

pub fn is_simple_quoted(raw: &str) -> bool {
    raw.len() >= 2
        && matches!(raw.as_bytes()[0], b'\'' | b'"')
        && raw.as_bytes().last() == raw.as_bytes().first()
        && !raw.starts_with("\"\"\"")
        && !raw.starts_with("'''")
}

/// Недорогой предварительный фильтр исходного литерала для UI; окончательный
/// смысл и стили определяет общий Minecraft-парсер после декодирования.
pub fn may_contain_markup(raw: &str) -> bool {
    raw.len() <= MAX_VALUE_BYTES && potential_markup(raw, true)
}

// Быстрый фильтр кандидатов; смысл тегов, скопы и цвета определяет только
// общий Minecraft-парсер на worker. Список — только начала его цветовых тегов,
// обычный <player> и URL не считаются цветовой разметкой.
fn potential_markup(text: &str, raw: bool) -> bool {
    let mut chars = text.char_indices().peekable();
    let mut url = false;
    while let Some((at, ch)) = chars.next() {
        let tail = &text[at..];
        if ch.is_whitespace() || matches!(ch, '<' | '>' | '\'' | '"') {
            url = false;
        } else if tail
            .as_bytes()
            .get(..7)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"http://"))
            || tail
                .as_bytes()
                .get(..8)
                .is_some_and(|b| b.eq_ignore_ascii_case(b"https://"))
        {
            url = true;
        }
        if url {
            continue;
        }
        if ch == '\\' {
            if raw && escaped_marker(tail) {
                return true;
            }
            if let Some((_, next)) = chars.peek().copied()
                && (next == '\\' || !raw && matches!(next, '<' | '&' | '§' | '#'))
            {
                chars.next();
            }
            continue;
        }
        if matches!(ch, '&' | '§') && tail.as_bytes().get(ch.len_utf8()).is_some_and(|byte| matches!(byte.to_ascii_lowercase(), b'0'..=b'9' | b'a'..=b'f' | b'k'..=b'o' | b'r' | b'x' | b'#')) {
            return true;
        }
        if ch == '#'
            && tail
                .as_bytes()
                .get(1..7)
                .is_some_and(|b| b.iter().all(u8::is_ascii_hexdigit))
        {
            return true;
        }
        if tail.starts_with("{#")
            && tail.get(2..).is_some_and(|s| {
                s.get(..3)
                    .is_some_and(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))
                    && s.as_bytes().get(3) == Some(&b'}')
            })
        {
            return true;
        }
        if ch == '<' {
            let body = tail[1..].trim_start_matches(['/', '!']);
            let end = body
                .as_bytes()
                .iter()
                .take(32)
                .position(|b| matches!(b, b':' | b'>' | b'/'));
            if let Some(name) = end.and_then(|end| body.get(..end))
                && (name.starts_with('#')
                    && name.len() == 7
                    && name[1..].bytes().all(|b| b.is_ascii_hexdigit())
                    || [
                        "black",
                        "dark_blue",
                        "dark_green",
                        "dark_aqua",
                        "dark_red",
                        "dark_purple",
                        "gold",
                        "gray",
                        "grey",
                        "dark_gray",
                        "dark_grey",
                        "blue",
                        "green",
                        "aqua",
                        "red",
                        "light_purple",
                        "yellow",
                        "white",
                        "bold",
                        "b",
                        "italic",
                        "i",
                        "em",
                        "underlined",
                        "u",
                        "strikethrough",
                        "st",
                        "obfuscated",
                        "obf",
                        "reset",
                        "color",
                        "colour",
                        "c",
                        "gradient",
                        "rainbow",
                        "transition",
                        "solid",
                    ]
                    .iter()
                    .any(|tag| name.eq_ignore_ascii_case(tag)))
            {
                return true;
            }
        }
    }
    false
}

fn escaped_marker(tail: &str) -> bool {
    let (width, digits) = match tail.as_bytes().get(1) {
        Some(b'u') => (4, tail.get(2..6)),
        Some(b'U') => (8, tail.get(2..10)),
        Some(b'x') => (2, tail.get(2..4)),
        _ => return false,
    };
    digits.is_some_and(|digits| {
        digits.len() == width
            && u32::from_str_radix(digits, 16)
                .ok()
                .and_then(char::from_u32)
                .is_some_and(|c| matches!(c, '&' | '§' | '#' | '<'))
    })
}

/// Worker: только декодирование самостоятельного литерала. Никаких include,
/// разрешения ссылок, шаблонов или чтения конфигов; не изменяет raw.
pub fn decode(kind: ValueKind, raw: &str) -> Option<String> {
    let value = decode_literal(kind, raw)?;
    potential_markup(&value, false).then_some(value)
}

/// Для выбранного отдельного шрифта допустим и обычный строковый литерал,
/// но все ограничения форматного декодирования остаются прежними.
fn decode_literal(kind: ValueKind, raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_VALUE_BYTES || raw.contains(['\r', '\n']) {
        return None;
    }
    let value = match kind {
        ValueKind::Json => serde_json::from_str::<String>(raw).ok()?,
        ValueKind::Toml if is_simple_quoted(raw) => {
            raw.parse::<toml_edit::Value>().ok()?.as_str()?.to_owned()
        }
        ValueKind::Yaml => decode_yaml(raw)?,
        ValueKind::YamlBlockRow => raw.to_owned(),
        ValueKind::Properties => decode_properties(raw)?,
        ValueKind::Hocon if raw.starts_with('"') && is_simple_quoted(raw) => {
            serde_json::from_str::<String>(raw).ok()?
        }
        ValueKind::Hocon
            if !raw.contains([
                '$', '"', '\'', '{', '}', '[', ']', '=', ':', ',', '+', '#', '\\',
            ]) && !raw.chars().any(char::is_whitespace) =>
        {
            raw.to_owned()
        }
        _ => return None,
    };
    (value.len() <= MAX_VALUE_BYTES).then_some(value)
}

fn decode_yaml(raw: &str) -> Option<String> {
    use saphyr_parser::{Event, Parser, ScalarStyle};
    let mut events = Parser::new_from_str(raw).map(|event| event.map(|(event, _)| event));
    if !matches!(events.next()?, Ok(Event::StreamStart))
        || !matches!(events.next()?, Ok(Event::DocumentStart(false)))
    {
        return None;
    }
    // Только один scalar, нулевой anchor и отсутствие тега; не строим дерево.
    let Ok(Event::Scalar(
        text,
        ScalarStyle::Plain | ScalarStyle::SingleQuoted | ScalarStyle::DoubleQuoted,
        0,
        None,
    )) = events.next()?
    else {
        return None;
    };
    if !matches!(events.next()?, Ok(Event::DocumentEnd))
        || !matches!(events.next()?, Ok(Event::StreamEnd))
    {
        return None;
    }
    Some(text.into_owned())
}

fn decode_properties(raw: &str) -> Option<String> {
    let mut chars = raw.chars();
    // Properties Java декодирует \uNNNN в UTF-16, включая пары суррогатов.
    let mut units = Vec::with_capacity(raw.len());
    while let Some(mut ch) = chars.next() {
        if ch == '\\' {
            ch = match chars.next()? {
                't' => '\t',
                'n' => '\n',
                'r' => '\r',
                'f' => '\x0c',
                'u' => {
                    let mut unit = 0u16;
                    for _ in 0..4 {
                        unit = (unit << 4) | u16::try_from(chars.next()?.to_digit(16)?).ok()?;
                    }
                    units.push(unit);
                    continue;
                }
                // По контракту Properties обратный слеш перед любым другим
                // символом исчезает, сам символ буквальный.
                value => value,
            };
        }
        units.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
    }
    String::from_utf16(&units).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_only_literal_and_check_bound() {
        assert!(decode(ValueKind::Yaml, "[ '&a' ]").is_none());
        assert!(decode(ValueKind::Yaml, "&x '&a' ").is_none());
        assert!(
            decode(
                ValueKind::Json,
                &format!("\"&a{}\"", "x".repeat(MAX_VALUE_BYTES))
            )
            .is_none()
        );
        assert!(decode(ValueKind::Properties, "&a\\uD800").is_none());
        assert_eq!(
            decode(ValueKind::Properties, "\\u0026a\\uD83D\\uDE00").as_deref(),
            Some("&a😀")
        );
    }
}
