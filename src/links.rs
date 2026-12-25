//! Обнаружение обычных HTTP(S)-ссылок только в синтаксических комментариях.
//! Это только локальная лексическая обработка: никаких сетевых запросов,
//! разрешения DNS, предпросмотров, декодирования конфигов или запуска браузера.

use std::ops::Range;

const MAX_SOURCE_BYTES: usize = 1024 * 1024;
const MAX_LINK_BYTES: usize = 8192;
const MAX_LINKS: usize = 16_384;

/// Диапазоны отсортированы, не пересекаются и не разрезают символы UTF-8.
/// Храним только координаты; строка адреса принадлежит снимку документа.
pub fn detect_comments(
    source: &str,
    comments: impl IntoIterator<Item = Range<usize>>,
) -> Vec<Range<usize>> {
    if source.len() > MAX_SOURCE_BYTES {
        return Vec::new();
    }
    let mut links = Vec::new();
    for range in comments {
        if let Some(comment) = source.get(range.clone()) {
            // Отделяем настоящие маркеры комментария, в том числе
            // примыкающие вплотную к адресу: //https://host и /*...*/.
            let prefix = if comment.starts_with("//") || comment.starts_with("/*") {
                2
            } else if comment.starts_with(['#', '!']) {
                1
            } else {
                0
            };
            let end = if comment.starts_with("/*") && comment.ends_with("*/") && comment.len() >= 4
            {
                comment.len() - 2
            } else {
                comment.len()
            };
            detect_in_text(&comment[prefix..end], range.start + prefix, &mut links);
            if links.len() == MAX_LINKS {
                break;
            }
        }
    }
    links
}

/// Тот же лексический детектор для открытого текста (например, VT-вывода),
/// без удаления маркеров комментария.
pub(crate) fn detect_text(source: &str) -> Vec<Range<usize>> {
    let mut links = Vec::new();
    if source.len() <= MAX_SOURCE_BYTES {
        detect_in_text(source, 0, &mut links);
    }
    links
}

fn detect_in_text(source: &str, base: usize, links: &mut Vec<Range<usize>>) {
    let bytes = source.as_bytes();
    let mut offset = 0;
    while offset < bytes.len() && links.len() < MAX_LINKS {
        let Some(scheme_len) = scheme_length(&bytes[offset..]) else {
            offset += 1;
            continue;
        };
        // ASCII h лежит на границе UTF-8 даже при побайтовом поиске.
        if source[..offset].chars().next_back().is_some_and(|ch| {
            ch.is_alphanumeric() || matches!(ch, '_' | '+' | '-' | '.' | '@' | '/' | '\\' | '%')
        }) {
            offset += scheme_len;
            continue;
        }
        let (end, unsafe_candidate) = candidate_end(source, offset + scheme_len);
        let trimmed = source[offset..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '…']);
        if !unsafe_candidate && is_http_link(trimmed) {
            links.push(base + offset..base + offset + trimmed.len());
        }
        offset = end.max(offset + scheme_len);
    }
}

fn scheme_length(bytes: &[u8]) -> Option<usize> {
    if bytes
        .get(..8)
        .is_some_and(|part| part.eq_ignore_ascii_case(b"https://"))
    {
        Some(8)
    } else if bytes
        .get(..7)
        .is_some_and(|part| part.eq_ignore_ascii_case(b"http://"))
    {
        Some(7)
    } else {
        None
    }
}

fn quote_or_markup(ch: char) -> bool {
    matches!(
        ch,
        '"' | '\'' | '`' | '<' | '>' | '«' | '»' | '“' | '”' | '‘' | '’'
    )
}

fn invisible_control(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}'
        )
}

/// Кавычки и внешние скобки в конфиге/прозе не принадлежат URL.
/// Вложенные сбалансированные скобки в пути и IPv6 сохраняются.
fn candidate_end(source: &str, from: usize) -> (usize, bool) {
    let mut parens = 0usize;
    let mut brackets = 0usize;
    let mut unsafe_candidate = false;
    for (relative, ch) in source[from..].char_indices() {
        let offset = from + relative;
        if ch.is_whitespace() || quote_or_markup(ch) {
            return (offset, unsafe_candidate);
        }
        if ch == '\\' {
            // Escaped closing quote in a config is a boundary, not a byte
            // of the raw URL. Never follow a backslash inside the address
            // (WHATWG URL could otherwise normalize it to a slash).
            if source[offset + 1..]
                .chars()
                .next()
                .is_some_and(quote_or_markup)
            {
                return (offset, unsafe_candidate);
            }
            unsafe_candidate = true;
        }
        if invisible_control(ch) || matches!(ch, '{' | '|' | '^') {
            unsafe_candidate = true;
        }
        match ch {
            '(' => parens += 1,
            ')' if parens == 0 => return (offset, unsafe_candidate),
            ')' => parens -= 1,
            '[' => brackets += 1,
            ']' if brackets == 0 => return (offset, unsafe_candidate),
            ']' => brackets -= 1,
            '}' => return (offset, unsafe_candidate),
            _ => {}
        }
    }
    (source.len(), unsafe_candidate)
}

/// Проверяем и при выделении, и непосредственно перед явным открытием.
/// URL-парсер не выполняет запросы; не разрешаем схемы с исполнением кода,
/// относительные адреса, скрытые символы и userinfo в authority.
pub fn is_http_link(raw: &str) -> bool {
    if raw.len() > MAX_LINK_BYTES {
        return false;
    }
    let Some(scheme_len) = scheme_length(raw.as_bytes()) else {
        return false;
    };
    let rest = &raw[scheme_len..];
    if rest.is_empty()
        || rest.starts_with(['/', '?', '#'])
        || rest
            .split(['/', '?', '#'])
            .next()
            .is_some_and(|authority| authority.contains('@'))
        || raw.chars().any(|ch| {
            ch.is_whitespace()
                || invisible_control(ch)
                || quote_or_markup(ch)
                || matches!(ch, '\\' | '{' | '}' | '|' | '^')
        })
    {
        return false;
    }
    // Некорректный escape не должен превращаться в другой URL у браузера.
    let bytes = raw.as_bytes();
    if bytes.iter().enumerate().any(|(i, &byte)| {
        byte == b'%'
            && !bytes
                .get(i + 1..i + 3)
                .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit))
    }) {
        return false;
    }
    url::Url::parse(raw).is_ok_and(|parsed| {
        matches!(parsed.scheme(), "http" | "https")
            && parsed.host().is_some()
            && !parsed.cannot_be_a_base()
            && parsed.username().is_empty()
            && parsed.password().is_none()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect(source: &str) -> Vec<Range<usize>> {
        detect_comments(source, std::iter::once(0..source.len()))
    }

    fn texts(source: &str) -> Vec<&str> {
        let ranges = detect(source);
        assert!(ranges.windows(2).all(|pair| pair[0].end <= pair[1].start));
        ranges.into_iter().map(|range| &source[range]).collect()
    }

    #[test]
    fn finds_unicode_urls_in_comment_slices() {
        let source = concat!(
            "motd: 'https://пример.рф/путь?q=да&x=1#раздел'\n",
            "url:https://example.com/a_(b), next: \"HTTP://localhost:3000/api\"\n",
            "([https://[::1]:8443/foo?q=a,b#part]). 🚀 ",
            "https://example.org/👩🏽‍💻?q=%20#fragment\n",
            "json = \\\"https://example.net/path\\\"\n",
            "text=https://example.com?enabled=true&v=1.2.3",
        );
        assert_eq!(
            texts(source),
            [
                "https://пример.рф/путь?q=да&x=1#раздел",
                "https://example.com/a_(b)",
                "HTTP://localhost:3000/api",
                "https://[::1]:8443/foo?q=a,b#part",
                "https://example.org/👩🏽‍💻?q=%20#fragment",
                "https://example.net/path",
                "https://example.com?enabled=true&v=1.2.3",
            ]
        );
    }

    #[test]
    fn excludes_unsafe_schemes_authorities_and_malformed_raw_urls() {
        let source = concat!(
            "file:///tmp/test ftp://example.com javascript:alert(1) data:text/plain,abc ",
            "https:///bad http:// http://[bad] https://host:99999 ",
            "https://user:pass@example.com/ https://@host/path https://trusted.example@evil.example/ ",
            "http://exa\\mple.com/x https://example.com/path%GG ",
            "https://bad.example/\u{0007}evil https://\u{202e}example.com ",
            "nothttps://example.com my-http://example.com https://example.com/{id}",
        );
        assert!(detect(source).is_empty(), "{:?}", texts(source));
        for unsafe_url in [
            "file:///tmp/a",
            "javascript:alert(1)",
            "//example.com",
            "https:///example.com",
            "https://example.com\nnext",
            "https://host:bad/",
            "https://host\\@evil",
            "http://host/%GG",
        ] {
            assert!(!is_http_link(unsafe_url), "{unsafe_url}");
        }
    }

    #[test]
    fn does_not_include_prose_delimiters_or_split_percent_encoded_urls() {
        let source = "См. (https://example.com/abc(def)?x=1%20y#section), [http://host/path]. «https://пример.рф/»";
        assert_eq!(
            texts(source),
            [
                "https://example.com/abc(def)?x=1%20y#section",
                "http://host/path",
                "https://пример.рф/",
            ]
        );
        assert_eq!(
            texts("https://a.example/, https://b.example! https://c.example…"),
            [
                "https://a.example/",
                "https://b.example",
                "https://c.example",
            ]
        );
    }

    #[test]
    fn bounds_long_addresses_and_number_of_spans_without_partial_links() {
        let overlong = format!(
            "https://example.com/{} https://safe.example/a",
            "a".repeat(MAX_LINK_BYTES)
        );
        assert_eq!(texts(&overlong), ["https://safe.example/a"]);
        let links = "http://a/ ".repeat(MAX_LINKS + 3);
        assert_eq!(detect(&links).len(), MAX_LINKS);
        assert!(detect(&"a".repeat(MAX_SOURCE_BYTES + 1)).is_empty());
    }

    #[test]
    fn only_comment_ranges_produce_absolute_url_offsets() {
        let source = "url: https://example.com/value # https://пример.рф/путь\nplain: '# https://example.net/string'\n# https://example.org/@path";
        let inline = source.find("# https://пример").unwrap();
        let inline_end = inline + source[inline..].find('\n').unwrap();
        let last = source.rfind("# https://example.org").unwrap();
        let spans = detect_comments(source, [inline..inline_end, last..source.len()]);
        assert_eq!(
            spans
                .iter()
                .map(|range| &source[range.clone()])
                .collect::<Vec<_>>(),
            ["https://пример.рф/путь", "https://example.org/@path"]
        );
        assert!(detect_comments(source, std::iter::empty()).is_empty());
    }

    #[test]
    fn comment_markers_are_not_part_of_the_address() {
        let source = "//https://example.com/a\n#https://example.org/b\n/*https://example.net/c*/";
        let a = source.find('\n').unwrap();
        let b = source.rfind('\n').unwrap();
        let ranges = detect_comments(source, [0..a, a + 1..b, b + 1..source.len()]);
        assert_eq!(
            ranges
                .iter()
                .map(|range| &source[range.clone()])
                .collect::<Vec<_>>(),
            [
                "https://example.com/a",
                "https://example.org/b",
                "https://example.net/c"
            ]
        );
    }
}
