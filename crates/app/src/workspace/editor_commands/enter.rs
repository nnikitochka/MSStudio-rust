//! Малые правила Enter; не меняют соседний текст без ясного маркера.
use super::{Edit, Range, indent_bytes, line_end, line_start};
use crate::workspace::SyntaxFormat;

pub(super) fn edit(
    text: &str,
    range: Range<usize>,
    format: Option<SyntaxFormat>,
    width: usize,
    yaml_marker: bool,
) -> Edit {
    let line = line_start(text, range.start);
    let left = &text[line..range.start];
    let right = &text[range.end..line_end(text, range.end)];
    let indent = &left[..indent_bytes(left)];
    if format == Some(SyntaxFormat::Properties) {
        return Edit::replace(range, properties(left, right, &text[..line]).to_owned());
    }
    let body = &left[indent.len()..];
    if format == Some(SyntaxFormat::Yaml) {
        return yaml(text, range, line, left, right, width, yaml_marker);
    }
    // Структурные отступы нельзя добавлять внутрь содержимого multiline-строк.
    let in_literal = match format {
        Some(SyntaxFormat::Toml) => in_triple_string(&text[..line], true),
        Some(SyntaxFormat::Hocon) => in_triple_string(&text[..line], false),
        _ => false,
    };
    let token = if in_literal {
        None
    } else {
        last_token(body, format)
    };
    let opens_block = match format {
        Some(SyntaxFormat::Json | SyntaxFormat::Hocon | SyntaxFormat::Snbt) => {
            matches!(token, Some('{' | '['))
        }
        // Самостоятельная '[' начинает секцию TOML, а не массив.
        Some(SyntaxFormat::Toml) => matches!(token, Some('[' | '{')) && !body.starts_with('['),
        _ => false,
    };
    let padding = if opens_block {
        " ".repeat(width)
    } else {
        String::new()
    };
    let mut result = Edit::replace(range, format!("\n{indent}{padding}"));
    if matches!(format, Some(SyntaxFormat::Json | SyntaxFormat::Snbt))
        && matches!(
            (token, right.trim_start().chars().next()),
            (Some('{'), Some('}')) | (Some('['), Some(']'))
        )
    {
        result.range.end += right.len() - right.trim_start().len();
        result.text.push('\n');
        result.text.push_str(indent);
    }
    result
}

fn yaml(
    text: &str,
    range: Range<usize>,
    line: usize,
    left: &str,
    right: &str,
    width: usize,
    yaml_marker: bool,
) -> Edit {
    let (indent, body) = left.split_at(indent_bytes(left));
    if yaml_literal_before(text, line, indent.len()) {
        return Edit::replace(range, format!("\n{indent}"));
    }
    let tail = body.trim_end();
    let marker = yaml_marker
        && (body == "-"
            || body
                .strip_prefix('-')
                .is_some_and(|rest| rest.starts_with([' ', '\t'])));
    let mut prefix = indent.to_owned();
    if marker && tail == "-" && right.trim().is_empty() {
        let start = text[..line]
            .lines()
            .rev()
            .find_map(|previous| {
                let padding = indent_bytes(previous);
                (padding < indent.len()
                    && last_token(&previous[padding..], Some(SyntaxFormat::Yaml)) == Some(':'))
                .then_some(padding)
            })
            .unwrap_or(0);
        // Пустой пункт списка завершает список; строка удаляется одним шагом undo.
        return Edit::replace(line..range.end + right.len(), " ".repeat(start));
    }
    let token = last_token(body, Some(SyntaxFormat::Yaml));
    let scalar = yaml_scalar_header(tail);
    let sequence_value =
        marker && !right.trim().is_empty() || marker && has_mapping_separator(body);
    if token == Some(':') || scalar || sequence_value {
        prefix.push_str(
            &" ".repeat(width + usize::from(marker && (token == Some(':') || scalar)) * 2),
        );
    } else if marker && !tail.is_empty() {
        prefix.push_str("- ");
    }
    Edit::replace(range, format!("\n{prefix}"))
}

fn yaml_scalar_header(body: &str) -> bool {
    let Some(indicator) = body
        .split_whitespace()
        .take_while(|word| !word.starts_with('#'))
        .last()
    else {
        return false;
    };
    indicator.starts_with(['|', '>'])
        && indicator[1..]
            .chars()
            .all(|ch| matches!(ch, '+' | '-' | '1'..='9'))
        && (body.starts_with(indicator)
            || body[..body.find(indicator).unwrap_or(0)]
                .trim_end()
                .ends_with([':', '-']))
}

fn yaml_literal_before(text: &str, line: usize, indent: usize) -> bool {
    let mut scalar = None;
    let mut quote = None;
    for previous in text[..line].lines() {
        let padding = indent_bytes(previous);
        let body = &previous[padding..];
        if body.is_empty() || scalar.is_some_and(|header| padding > header) {
            continue;
        }
        scalar = None;
        if let Some(delimiter) = quote {
            quote = open_yaml_quote(body, delimiter);
            continue;
        }
        if body.starts_with('#') {
            continue;
        }
        if yaml_scalar_header(body) {
            scalar = Some(padding);
        } else {
            let value = body
                .split_once(':')
                .map_or(body, |(_, value)| value)
                .trim_start();
            if let Some(delimiter @ ('\'' | '"')) = value.chars().next() {
                quote = open_yaml_quote(&value[1..], delimiter);
            }
        }
    }
    scalar.is_some_and(|header| indent > header) || quote.is_some()
}

fn open_yaml_quote(text: &str, delimiter: char) -> Option<char> {
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if delimiter == '"' && ch == '\\' {
            chars.next();
        } else if ch == delimiter {
            if delimiter == '\'' && chars.next_if_eq(&delimiter).is_some() {
                continue;
            }
            return None;
        }
    }
    Some(delimiter)
}

fn in_triple_string(text: &str, toml: bool) -> bool {
    let mut quote: Option<(u8, bool)> = None;
    let mut bytes = text.as_bytes().iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        match quote {
            Some((delimiter, triple)) => {
                if byte == b'\\' && delimiter == b'"' && (toml || !triple) {
                    bytes.next();
                } else if byte == delimiter
                    && (!triple
                        || bytes.next_if_eq(&delimiter).is_some()
                            && bytes.next_if_eq(&delimiter).is_some())
                {
                    quote = None;
                }
            }
            None if matches!(byte, b'"') || (toml && byte == b'\'') => {
                let triple = bytes.next_if_eq(&byte).is_some();
                if triple && bytes.next_if_eq(&byte).is_some() {
                    quote = Some((byte, true));
                } else if !triple {
                    quote = Some((byte, false));
                }
            }
            None if byte == b'#'
                || (!toml && byte == b'/' && bytes.next_if_eq(&b'/').is_some()) =>
            {
                bytes.by_ref().take_while(|&b| b != b'\n').for_each(drop);
            }
            None => (),
        }
    }
    quote.is_some_and(|(_, triple)| triple)
}

fn has_mapping_separator(body: &str) -> bool {
    tokens(body, Some(SyntaxFormat::Yaml)).any(|(byte, token)| {
        token == ':'
            && body
                .get(byte + 1..)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    })
}

fn last_token(body: &str, format: Option<SyntaxFormat>) -> Option<char> {
    tokens(body, format).map(|(_, token)| token).last()
}

fn tokens(body: &str, format: Option<SyntaxFormat>) -> impl Iterator<Item = (usize, char)> + '_ {
    let mut quote = None;
    let mut escaped = false;
    let mut previous = ' ';
    let mut comment = false;
    body.char_indices().filter_map(move |(byte, ch)| {
        if comment {
            return None;
        }
        if let Some(delimiter) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && (delimiter == '"' || format == Some(SyntaxFormat::Snbt)) {
                escaped = true;
            } else if ch == delimiter {
                quote = None;
            }
            return None;
        }
        let hash_comment = ch == '#'
            && match format {
                Some(SyntaxFormat::Yaml) => previous.is_whitespace(),
                Some(SyntaxFormat::Hocon | SyntaxFormat::Toml) => true,
                _ => false,
            };
        let slash_comment =
            ch == '/' && format == Some(SyntaxFormat::Hocon) && body[byte..].starts_with("//");
        if hash_comment || slash_comment {
            comment = true;
            return None;
        }
        previous = ch;
        if ch == '"' || ch == '\'' && format != Some(SyntaxFormat::Json) {
            quote = Some(ch);
        }
        (!ch.is_whitespace()).then_some((byte, ch))
    })
}

fn properties(left: &str, right: &str, prior_lines: &str) -> &'static str {
    if ends_in_unescaped_backslash(left) {
        return "\n  ";
    }
    if right.is_empty() {
        return "\n";
    }
    let left = left.trim_start_matches([' ', '\t', '\x0c']);
    let continuation = prior_lines
        .strip_suffix('\n')
        .and_then(|before| before.rsplit('\n').next())
        .is_some_and(ends_in_unescaped_backslash);
    if !continuation && left.starts_with(['#', '!']) {
        return if right.starts_with(['#', '!']) {
            "\n"
        } else if left[1..].starts_with(' ') {
            "\n# "
        } else {
            "\n#"
        };
    }
    if !continuation && !property_has_value(left, right) {
        return "\n";
    }
    if right.starts_with([' ', '\t']) {
        "\\\n  \\"
    } else {
        "\\\n  "
    }
}

fn ends_in_unescaped_backslash(text: &str) -> bool {
    text.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

fn property_has_value(left: &str, right: &str) -> bool {
    let mut chars = left.char_indices();
    while let Some((index, ch)) = chars.next() {
        match ch {
            '\\' => {
                chars.next();
            }
            '=' | ':' => {
                return !left[index + 1..].trim_start().is_empty()
                    || !right.starts_with(char::is_whitespace);
            }
            ' ' | '\t' | '\x0c' => {
                let left_value = left[index + 1..]
                    .trim_start()
                    .trim_start_matches(['=', ':'])
                    .trim_start();
                return !left_value.is_empty() || !right.starts_with([' ', '\t', '\x0c', ':', '=']);
            }
            _ => {}
        }
    }
    false
}
