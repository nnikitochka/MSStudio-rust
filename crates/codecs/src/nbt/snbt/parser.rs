//! Один разбор для подсветки, диагностики и записи. Ни значений полного
//! дерева в куче, ни параллельной JSON-проекции при подготовке NBT.
use std::borrow::Cow;

use super::super::{MAX_DECODED_BYTES, MAX_DEPTH, MAX_NODES, TagKind};
use super::{MAX_SNBT_BYTES, NbtSnbtError, SnbtAnalysis, SnbtToken, SnbtTokenKind, number};

pub(super) fn analyze(text: &str) -> SnbtAnalysis {
    let mut tokens = Vec::new();
    let mut parser = Parser::new(text, Some(&mut tokens), None);
    let fatal = parser.document(&[TagKind::Compound as u8, 0, 0]).err();
    let structurally_complete = fatal.is_none();
    let resource_limited =
        fatal == Some(NbtSnbtError::Limit) || parser.issue == Some(NbtSnbtError::Limit);
    let error = parser.issue.or(fatal);
    let node_count = parser.values;
    SnbtAnalysis {
        tokens,
        error,
        structurally_complete,
        resource_limited,
        node_count,
    }
}

pub(super) fn encode(text: &str, header: &[u8]) -> Result<Vec<u8>, NbtSnbtError> {
    let mut output = Vec::new();
    Parser::new(text, None, Some(&mut output)).document(header)?;
    Ok(output)
}

pub(super) fn bare(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'+')
}

struct Parser<'a, 'out> {
    text: &'a str,
    at: usize,
    values: usize,
    bytes: usize,
    issue: Option<NbtSnbtError>,
    tokens: Option<&'out mut Vec<SnbtToken>>,
    binary: Option<&'out mut Vec<u8>>,
}

impl<'a, 'out> Parser<'a, 'out> {
    fn new(
        text: &'a str,
        tokens: Option<&'out mut Vec<SnbtToken>>,
        binary: Option<&'out mut Vec<u8>>,
    ) -> Self {
        Self {
            text,
            at: 0,
            values: 0,
            bytes: 0,
            issue: None,
            tokens,
            binary,
        }
    }

    fn document(&mut self, header: &[u8]) -> Result<(), NbtSnbtError> {
        if self.text.len() > MAX_SNBT_BYTES {
            return Err(NbtSnbtError::Limit);
        }
        self.whitespace();
        if self.peek() != Some(b'{') {
            return Err(NbtSnbtError::Syntax(self.at));
        }
        self.push(header)?;
        self.value(1)?;
        self.whitespace();
        if self.at != self.text.len() {
            return Err(NbtSnbtError::Syntax(self.at));
        }
        Ok(())
    }

    fn value(&mut self, depth: usize) -> Result<Option<TagKind>, NbtSnbtError> {
        if depth > MAX_DEPTH {
            return Err(NbtSnbtError::Limit);
        }
        self.count_value()?;
        self.whitespace();
        let start = self.at;
        let kind = match self.peek() {
            Some(b'{') => {
                self.compound(depth)?;
                TagKind::Compound
            }
            Some(b'[') => self.list(depth)?,
            Some(b'"' | b'\'') => {
                let value = self.quoted()?;
                self.token(start, SnbtTokenKind::String);
                self.string(&value, start)?;
                TagKind::String
            }
            _ => {
                let value = self.unquoted()?;
                if number::starts_number(value.as_bytes()[0]) {
                    let result = number::parse(value, start, None);
                    self.token(start, SnbtTokenKind::Number);
                    return self.number_result(result);
                } else if value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false")
                {
                    self.token(start, SnbtTokenKind::Keyword);
                    self.number(number::Number::Byte(i8::from(
                        value.eq_ignore_ascii_case("true"),
                    )))?
                } else {
                    self.token(start, SnbtTokenKind::String);
                    self.whitespace();
                    if self.peek() == Some(b'(') {
                        // Вычисляемые SNBT-операции не входят в текстовый редактор.
                        return Err(NbtSnbtError::Unrepresentable(start));
                    }
                    self.string(value, start)?;
                    TagKind::String
                }
            }
        };
        Ok(Some(kind))
    }

    fn compound(&mut self, depth: usize) -> Result<(), NbtSnbtError> {
        self.punctuation(b'{')?;
        self.whitespace();
        while self.peek() != Some(b'}') {
            let at = self.at;
            let name = match self.peek() {
                Some(b'"' | b'\'') => self.quoted()?,
                _ => Cow::Borrowed(self.unquoted()?),
            };
            self.token(at, SnbtTokenKind::Key);
            if name.is_empty() {
                self.report(NbtSnbtError::Unrepresentable(at))?;
            }
            self.whitespace();
            self.expect(b':')?;
            let type_at = self.bytes;
            self.push(&[0])?;
            self.string(&name, at)?;
            if let Some(kind) = self.value(depth + 1)? {
                self.patch(type_at, &[kind as u8]);
            }
            self.whitespace();
            if !self.next_entry(b'}')? {
                break;
            }
        }
        self.punctuation(b'}')?;
        self.push(&[TagKind::End as u8])
    }

    fn list(&mut self, depth: usize) -> Result<TagKind, NbtSnbtError> {
        self.punctuation(b'[')?;
        self.whitespace();
        let kind_at = self.at;
        let array = match self.peek() {
            Some(b'B') => Some((TagKind::ByteArray, TagKind::Byte)),
            Some(b'I') => Some((TagKind::IntArray, TagKind::Int)),
            Some(b'L') => Some((TagKind::LongArray, TagKind::Long)),
            _ => None,
        };
        if let Some((kind, element)) = array {
            self.at += 1;
            let marker_end = self.at;
            self.whitespace();
            if self.peek() == Some(b';') {
                self.at = marker_end;
                self.token(kind_at, SnbtTokenKind::Keyword);
                self.whitespace();
                self.expect(b';')?;
                return self.array(kind, element);
            }
            // Обычный список может начинаться со строкового значения B/I/L.
            self.at = kind_at;
        }
        let header_at = self.bytes;
        self.push(&[0; 5])?;
        self.whitespace();
        let mut count = 0i32;
        let mut element = None;
        while self.peek() != Some(b']') {
            let at = self.at;
            if let Some(found) = self.value(depth + 1)? {
                match element {
                    None => element = Some(found),
                    Some(previous) if previous != found => {
                        self.report(NbtSnbtError::MixedList(at))?;
                    }
                    Some(_) => {}
                }
            }
            count += 1;
            self.whitespace();
            if !self.next_entry(b']')? {
                break;
            }
        }
        self.punctuation(b']')?;
        self.patch(header_at, &[element.unwrap_or(TagKind::End) as u8]);
        self.patch(header_at + 1, &count.to_be_bytes());
        Ok(TagKind::List)
    }

    fn array(&mut self, kind: TagKind, element: TagKind) -> Result<TagKind, NbtSnbtError> {
        let header_at = self.bytes;
        self.push(&[0; 4])?;
        let mut count = 0i32;
        self.whitespace();
        while self.peek() != Some(b']') {
            self.count_value()?;
            let at = self.at;
            let value = self.unquoted()?;
            let result = number::parse(value, at, Some(element));
            self.token(at, SnbtTokenKind::Number);
            self.number_result(result)?;
            count += 1;
            self.whitespace();
            if !self.next_entry(b']')? {
                break;
            }
        }
        self.punctuation(b']')?;
        self.patch(header_at, &count.to_be_bytes());
        Ok(kind)
    }

    fn count_value(&mut self) -> Result<(), NbtSnbtError> {
        if self.values == MAX_NODES {
            return Err(NbtSnbtError::Limit);
        }
        self.values += 1;
        Ok(())
    }

    fn quoted(&mut self) -> Result<Cow<'a, str>, NbtSnbtError> {
        let quote = self.peek().expect("известная кавычка");
        self.at += 1;
        let mut start = self.at;
        let mut buffer: Option<String> = None;
        while let Some(&byte) = self.text.as_bytes().get(self.at) {
            if byte == quote || byte == b'\\' {
                let part = &self.text[start..self.at];
                self.at += 1;
                if byte == quote {
                    return match buffer {
                        Some(mut buffer) => {
                            buffer.push_str(part);
                            Ok(Cow::Owned(buffer))
                        }
                        None => Ok(Cow::Borrowed(part)),
                    };
                }
                let buffer = buffer.get_or_insert_with(String::new);
                buffer.push_str(part);
                let escaped = self.escape()?;
                buffer.push(escaped);
                start = self.at;
            } else {
                self.at += 1;
            }
            // Каждый байт обычного префикса требует не меньше байта MUTF-8.
            // Проверяем до выделения даже у незакрытой строки.
            if self.at - start + buffer.as_ref().map_or(0, String::len) > u16::MAX as usize {
                return Err(NbtSnbtError::Encoding(start));
            }
        }
        Err(NbtSnbtError::Syntax(self.at))
    }

    fn escape(&mut self) -> Result<char, NbtSnbtError> {
        let at = self.at;
        let byte = self.peek().ok_or(NbtSnbtError::Syntax(at))?;
        self.at += 1;
        match byte {
            b'"' | b'\'' | b'\\' => Ok(char::from(byte)),
            b'b' => Ok('\u{0008}'),
            b'f' => Ok('\u{000c}'),
            b'n' => Ok('\n'),
            b'r' => Ok('\r'),
            b't' => Ok('\t'),
            b's' => Ok(' '),
            b'x' => self.hex(2),
            b'u' => self.hex(4),
            b'U' => self.hex(8),
            b'N' => Err(NbtSnbtError::Unrepresentable(at - 1)),
            _ => Err(NbtSnbtError::Syntax(at - 1)),
        }
    }

    fn hex(&mut self, len: usize) -> Result<char, NbtSnbtError> {
        let at = self.at;
        let mut value = self.hex_digits(len)?;
        if (0xd800..=0xdbff).contains(&value) {
            let tail = match self.text.as_bytes().get(self.at..self.at + 2) {
                Some(b"\\u") => 4,
                Some(b"\\U") => 8,
                _ => return Err(NbtSnbtError::Encoding(at)),
            };
            self.at += 2;
            let low = self.hex_digits(tail)?;
            if !(0xdc00..=0xdfff).contains(&low) {
                return Err(NbtSnbtError::Encoding(at));
            }
            value = 0x10000 + ((value - 0xd800) << 10) + (low - 0xdc00);
        }
        char::from_u32(value).ok_or(NbtSnbtError::Encoding(at))
    }

    fn hex_digits(&mut self, len: usize) -> Result<u32, NbtSnbtError> {
        let at = self.at;
        let bytes = self
            .text
            .as_bytes()
            .get(at..at + len)
            .ok_or(NbtSnbtError::Syntax(at))?;
        let value = bytes
            .iter()
            .try_fold(0u32, |acc, &b| {
                char::from(b).to_digit(16).map(|digit| (acc << 4) | digit)
            })
            .ok_or(NbtSnbtError::Syntax(at))?;
        self.at += len;
        Ok(value)
    }

    fn unquoted(&mut self) -> Result<&'a str, NbtSnbtError> {
        let at = self.at;
        while self.peek().is_some_and(bare) {
            self.at += 1;
        }
        if self.at == at {
            return Err(NbtSnbtError::Syntax(at));
        }
        Ok(&self.text[at..self.at])
    }

    fn string(&mut self, value: &str, at: usize) -> Result<(), NbtSnbtError> {
        if value.len() > u16::MAX as usize {
            return Err(NbtSnbtError::Encoding(at));
        }
        let len = if value.is_ascii() && !value.as_bytes().contains(&0) {
            value.len()
        } else {
            value
                .chars()
                .try_fold(0usize, |len, ch| {
                    let bytes = match ch {
                        '\0' => 2,
                        ch if ch.len_utf8() == 4 => 6,
                        ch => ch.len_utf8(),
                    };
                    let len = len + bytes;
                    (len <= u16::MAX as usize).then_some(len)
                })
                .ok_or(NbtSnbtError::Encoding(at))?
        };
        self.push(&(len as u16).to_be_bytes())?;
        if self.binary.is_some() {
            self.push(&simd_cesu8::mutf8::encode(value))
        } else {
            self.account(len)
        }
    }

    fn report(&mut self, issue: NbtSnbtError) -> Result<(), NbtSnbtError> {
        if self.tokens.is_none() {
            return Err(issue);
        }
        self.issue.get_or_insert(issue);
        Ok(())
    }

    fn number_result(
        &mut self,
        result: Result<number::Number, NbtSnbtError>,
    ) -> Result<Option<TagKind>, NbtSnbtError> {
        match result {
            Ok(number) => self.number(number).map(Some),
            Err(issue) => {
                self.report(issue)?;
                Ok(None)
            }
        }
    }

    fn number(&mut self, number: number::Number) -> Result<TagKind, NbtSnbtError> {
        let (bytes, len) = number.bytes();
        self.push(&bytes[..len])?;
        Ok(number.kind())
    }

    fn next_entry(&mut self, close: u8) -> Result<bool, NbtSnbtError> {
        if self.peek() == Some(close) {
            return Ok(false);
        }
        self.expect(b',')?;
        self.whitespace();
        Ok(self.peek() != Some(close))
    }

    fn patch(&mut self, start: usize, bytes: &[u8]) {
        if let Some(output) = self.binary.as_mut() {
            output[start..start + bytes.len()].copy_from_slice(bytes);
        }
    }

    fn account(&mut self, len: usize) -> Result<(), NbtSnbtError> {
        self.bytes = self
            .bytes
            .checked_add(len)
            .filter(|&n| n <= MAX_DECODED_BYTES)
            .ok_or(NbtSnbtError::Limit)?;
        Ok(())
    }

    fn push(&mut self, bytes: &[u8]) -> Result<(), NbtSnbtError> {
        self.account(bytes.len())?;
        if let Some(output) = self.binary.as_mut() {
            output.extend_from_slice(bytes);
        }
        Ok(())
    }

    fn token(&mut self, start: usize, kind: SnbtTokenKind) {
        if let Some(tokens) = self.tokens.as_mut() {
            tokens.push(SnbtToken {
                start: start as u32,
                end: self.at as u32,
                kind,
            });
        }
    }

    fn punctuation(&mut self, byte: u8) -> Result<(), NbtSnbtError> {
        let start = self.at;
        self.expect(byte)?;
        self.token(start, SnbtTokenKind::Punctuation);
        Ok(())
    }

    fn expect(&mut self, byte: u8) -> Result<(), NbtSnbtError> {
        if self.peek() != Some(byte) {
            return Err(NbtSnbtError::Syntax(self.at));
        }
        self.at += 1;
        Ok(())
    }

    fn whitespace(&mut self) {
        while let Some(byte) = self.peek() {
            if byte.is_ascii_whitespace() {
                self.at += 1;
            } else if !byte.is_ascii() {
                let ch = self.text[self.at..]
                    .chars()
                    .next()
                    .expect("символ на курсоре");
                if !ch.is_whitespace() {
                    break;
                }
                self.at += ch.len_utf8();
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }
}
