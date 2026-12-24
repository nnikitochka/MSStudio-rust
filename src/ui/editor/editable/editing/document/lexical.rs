//! Консервативный лексический контекст для составных команд редактора.
//! Сканируется только при действии пользователя, без повторного запуска парсера.
use super::line_start;
use crate::workspace::SyntaxFormat;

pub(in crate::ui::editor::editable::editing) struct Context {
    pub quote: Option<Quote>,
    pub block: bool,
    pub comment: bool,
    pub node_start: bool,
}

impl Context {
    pub fn code(&self) -> bool {
        self.quote.is_none() && !self.block && !self.comment
    }
}

pub(in crate::ui::editor::editable::editing) fn caret(
    source: &str,
    at: usize,
    format: SyntaxFormat,
) -> Context {
    let line = line_start(source, at);
    let mut guard = LiteralGuard::new(format);
    for previous in source[..line].split_inclusive('\n') {
        guard.observe(previous.strip_suffix('\n').unwrap_or(previous));
    }
    guard.observe(&source[line..at]);
    Context {
        quote: guard.quote,
        block: guard.yaml_block.is_some()
            || guard.continued_property
            || format == SyntaxFormat::Yaml
                && guard.yaml_flow == 0
                && yaml_plain_continuation(source, line, at),
        comment: guard.comment,
        node_start: guard.node_start,
    }
}

// При ещё не готовых спанах не считаем отступ после plain value
// началом нового узла. После ':' или '-' в самом ряду правила обычны.
fn yaml_plain_continuation(source: &str, line: usize, at: usize) -> bool {
    let prefix = &source[line..at];
    if prefix.is_empty() || !prefix.trim().is_empty() {
        return false;
    }
    let indent = super::indent_bytes(prefix);
    for previous in source[..line].lines().rev() {
        let padding = super::indent_bytes(previous);
        let body = &previous[padding..];
        if body.is_empty() || body.starts_with('#') || padding >= indent {
            continue;
        }
        let value = body
            .split_once(':')
            .map(|(_, value)| value.trim())
            .or_else(|| body.strip_prefix("- ").map(str::trim))
            .unwrap_or(body);
        return !value.is_empty() && !value.starts_with(['#', '[', '{']);
    }
    false
}

/// Проверяется, что именно отслеживаемое закрытие соответствует открывающему,
/// несмотря на вставленный пользователем текст внутри пары.
pub(in crate::ui::editor::editable::editing) fn matching_braces(
    source: &str,
    open: usize,
    close: usize,
    format: SyntaxFormat,
) -> bool {
    let mut guard = LiteralGuard::new(format);
    let mut stack = Vec::new();
    let mut valid = true;
    let mut offset = open;
    for row in source[open..=close].split_inclusive('\n') {
        guard.observe_braces(row.strip_suffix('\n').unwrap_or(row), |i, byte| {
            if !valid {
                return;
            }
            match byte {
                b'[' | b'{' if stack.len() < 1024 => {
                    stack.push(if byte == b'[' { b']' } else { b'}' })
                }
                b']' | b'}' => {
                    valid = stack.pop() == Some(byte) && (!stack.is_empty() || offset + i == close);
                }
                _ => valid = false,
            }
        });
        offset += row.len();
    }
    valid
        && stack.is_empty()
        && guard.quote.is_none()
        && !guard.comment
        && guard.yaml_block.is_none()
}

pub(super) fn marker(format: SyntaxFormat, row: &str) -> Option<(usize, usize)> {
    let start = row
        .bytes()
        .take_while(|&b| {
            matches!(b, b' ' | b'\t') || format == SyntaxFormat::Properties && b == 0x0c
        })
        .count();
    let content = &row[start..];
    if content.starts_with('#') || format == SyntaxFormat::Properties && content.starts_with('!') {
        Some((start, 1))
    } else if format == SyntaxFormat::Hocon && content.starts_with("//") {
        Some((start, 2))
    } else {
        None
    }
}

/// Консервативная однопроходная проверка физического ряда, в том числе
/// пока worker ещё не обновил синтаксические токены после обычного ввода.
pub(super) struct LiteralGuard {
    format: SyntaxFormat,
    quote: Option<Quote>,
    yaml_block: Option<usize>,
    continued_property: bool,
    yaml_flow: usize,
    comment: bool,
    node_start: bool,
}

#[derive(Clone, Copy)]
pub(in crate::ui::editor::editable::editing) struct Quote {
    pub byte: u8,
    pub triple: bool,
}

impl LiteralGuard {
    pub(super) fn new(format: SyntaxFormat) -> Self {
        Self {
            format,
            quote: None,
            yaml_block: None,
            continued_property: false,
            yaml_flow: 0,
            comment: false,
            node_start: true,
        }
    }

    pub(super) fn observe(&mut self, line: &str) -> bool {
        self.observe_braces(line, |_, _| {})
    }

    fn observe_braces(&mut self, line: &str, mut brace: impl FnMut(usize, u8)) -> bool {
        self.comment = false;
        self.node_start = true;
        if self.format == SyntaxFormat::Properties {
            let before = self.continued_property;
            let comment = !before && marker(self.format, line).is_some();
            self.continued_property =
                !comment && line.bytes().rev().take_while(|&byte| byte == b'\\').count() % 2 == 1;
            return before || self.continued_property;
        }
        let indent = super::indent_bytes(line);
        if let Some(header_indent) = self.yaml_block {
            if line.trim().is_empty() || indent > header_indent {
                return true;
            }
            self.yaml_block = None;
        }
        let before = self.quote.is_some();
        let bytes = line.as_bytes();
        let yaml = self.format == SyntaxFormat::Yaml;
        let mut i = 0;
        let mut node_start = true;
        let mut block_value = false;
        while i < bytes.len() {
            let byte = bytes[i];
            if let Some(quote) = self.quote {
                if byte == b'\\'
                    && quote.byte == b'"'
                    && !(quote.triple && self.format == SyntaxFormat::Hocon)
                {
                    i += 2;
                    continue;
                }
                if byte == quote.byte {
                    if quote.triple {
                        let count = bytes[i..].iter().take_while(|&&next| next == byte).count();
                        if count >= 3 {
                            self.quote = None;
                        }
                        i += count;
                        continue;
                    }
                    if yaml && byte == b'\'' && bytes.get(i + 1) == Some(&byte) {
                        i += 2;
                        continue;
                    }
                    self.quote = None;
                    node_start = false;
                }
                i += 1;
                continue;
            }
            let token_start =
                i == 0 || bytes[i - 1].is_ascii_whitespace() || b":,?[-{".contains(&bytes[i - 1]);
            if (byte == b'#' && (!yaml || i == 0 || bytes[i - 1].is_ascii_whitespace()))
                || (self.format == SyntaxFormat::Hocon && bytes[i..].starts_with(b"//"))
            {
                self.comment = true;
                break;
            }
            if (byte == b'"'
                || byte == b'\'' && matches!(self.format, SyntaxFormat::Yaml | SyntaxFormat::Toml))
                && (!yaml || node_start)
            {
                let triple = matches!(self.format, SyntaxFormat::Toml | SyntaxFormat::Hocon)
                    && bytes[i..].starts_with(&[byte; 3]);
                self.quote = Some(Quote { byte, triple });
                i += if triple { 3 } else { 1 };
                continue;
            }
            if matches!(byte, b'[' | b']' | b'{' | b'}') {
                brace(i, byte);
            }
            // Допускаем anchors/tags перед индикатором. Непонятный случай
            // считаем литеральным, а не превращаем случайно часть строки в код.
            if yaml && token_start && matches!(byte, b'|' | b'>') {
                let suffix = &bytes[i + 1..];
                let end = suffix
                    .iter()
                    .position(|byte| byte.is_ascii_whitespace())
                    .unwrap_or(suffix.len());
                if suffix[..end]
                    .iter()
                    .all(|byte| matches!(byte, b'+' | b'-' | b'1'..=b'9'))
                {
                    let tail = &line[i + 1 + end..];
                    if tail.trim().is_empty() || tail.trim_start().starts_with('#') {
                        self.yaml_block = Some(indent);
                        return true;
                    }
                }
            }
            if yaml && !byte.is_ascii_whitespace() {
                if node_start && matches!(byte, b'&' | b'!') {
                    // Anchor/tag — префикс узла, разрешает затем quoted scalar.
                    i += 1;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    continue;
                }
                let boundary = bytes
                    .get(i + 1)
                    .is_none_or(|byte| byte.is_ascii_whitespace());
                // В flow-коллекциях пробелы между ключом, запятой и
                // quoted scalar необязательны. Не пропускаем такой literal.
                if matches!(byte, b'[' | b'{') && (node_start || self.yaml_flow != 0) {
                    self.yaml_flow += 1;
                    node_start = true;
                } else if matches!(byte, b']' | b'}') && self.yaml_flow != 0 {
                    self.yaml_flow -= 1;
                    node_start = false;
                } else if byte == b',' && self.yaml_flow != 0 {
                    node_start = true;
                } else if byte == b':' && (self.yaml_flow != 0 || !block_value && boundary) {
                    block_value = self.yaml_flow == 0;
                    node_start = true;
                } else {
                    node_start = node_start && matches!(byte, b'-' | b'?') && boundary;
                }
            }
            i += 1;
        }
        self.node_start = node_start;
        before || self.quote.is_some()
    }
}
