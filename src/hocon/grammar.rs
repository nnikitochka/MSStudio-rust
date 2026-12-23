//! Проверка структуры HOCON. Объекты не материализуются, ссылки не разрешаются.

use std::{ops::Range, time::Instant};

use super::{
    HoconDiagnostic, HoconDiagnosticKind, HoconHighlightKind as H,
    lexer::{Kind, Token},
};

const MAX_DEPTH: usize = 128;

#[derive(Debug)]
pub(super) enum Failure {
    Syntax(HoconDiagnostic),
    Limit,
}

type Result<T = ()> = std::result::Result<T, Failure>;

pub(super) fn check(source: &str, tokens: &mut [Token], deadline: Instant) -> Result {
    let mut parser = Parser {
        source,
        tokens,
        position: 0,
        deadline,
        arrays: 0,
    };
    parser.newlines();
    match parser.kind() {
        Some(Kind::OpenObject) => {
            parser.advance()?;
            parser.object(true, 1)?;
        }
        Some(Kind::OpenArray) => {
            parser.advance()?;
            parser.array(1)?;
        }
        _ => parser.object(false, 0)?,
    }
    parser.newlines();
    if parser.kind().is_some() {
        return Err(parser.error());
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ValueKind {
    Object,
    Array,
    Simple,
    Unknown,
}

struct Parser<'a> {
    source: &'a str,
    tokens: &'a mut [Token],
    position: usize,
    deadline: Instant,
    arrays: usize,
}

impl Parser<'_> {
    fn object(&mut self, braced: bool, depth: usize) -> Result {
        self.check_depth(depth)?;
        let end = braced.then_some(Kind::CloseObject);
        self.newlines();
        loop {
            if self.kind() == end {
                if braced {
                    self.advance()?;
                }
                return Ok(());
            }
            if self.include_keyword() {
                self.include()?;
            } else {
                self.path(H::Key)?;
                self.newlines();
                match self.kind() {
                    Some(Kind::OpenObject) => {
                        // Без "=" допустим только один объект, не конкатенация.
                        self.advance()?;
                        self.object(true, depth + 1)?;
                    }
                    Some(Kind::Colon | Kind::Equals | Kind::Append) => {
                        if self.kind() == Some(Kind::Append) && self.arrays > 0 {
                            // += требует путь к предыдущему значению; элементы
                            // списка не имеют такого HOCON-пути в Lightbend.
                            return Err(self.error());
                        }
                        self.advance()?;
                        self.newlines();
                        self.value(depth)?;
                    }
                    _ => return Err(self.error()),
                }
            }
            self.separate(end)?;
        }
    }

    fn array(&mut self, depth: usize) -> Result {
        self.check_depth(depth)?;
        self.arrays += 1;
        self.newlines();
        while self.kind() != Some(Kind::CloseArray) {
            self.value(depth)?;
            self.separate(Some(Kind::CloseArray))?;
        }
        self.advance()?;
        self.arrays -= 1;
        Ok(())
    }

    fn separate(&mut self, end: Option<Kind>) -> Result {
        // Один trailing comma допустим, в том числе после LF. Два подряд
        // оставят второй на месте, где нужен очередной элемент.
        let newline = self.newlines();
        if self.kind() == Some(Kind::Comma) {
            self.advance()?;
            self.newlines();
        } else if !newline && self.kind() != end {
            return Err(self.error());
        }
        Ok(())
    }

    fn value(&mut self, depth: usize) -> Result {
        let mut previous = None;
        loop {
            let at = self.range();
            let kind = match self.kind() {
                Some(Kind::OpenObject) => {
                    self.advance()?;
                    self.object(true, depth + 1)?;
                    ValueKind::Object
                }
                Some(Kind::OpenArray) => {
                    self.advance()?;
                    self.array(depth + 1)?;
                    ValueKind::Array
                }
                Some(Kind::Substitution) => {
                    self.substitution()?;
                    ValueKind::Unknown
                }
                _ if self.current().is_some_and(Token::simple) => {
                    self.advance()?;
                    ValueKind::Simple
                }
                _ => break,
            };
            // Без подстановки несовместимые соседние типы конкатенации —
            // гарантированная ошибка; через неизвестную ссылку вывод не делаем.
            if let Some(old) = previous
                && old != kind
                && old != ValueKind::Unknown
                && kind != ValueKind::Unknown
            {
                return Err(syntax(at));
            }
            previous = Some(kind);
        }
        if previous.is_none() {
            Err(self.error())
        } else {
            Ok(())
        }
    }

    fn path(&mut self, style: H) -> Result {
        let mut segment = false;
        let mut previous_end = None;
        let mut last_dot = None;
        while let Some(token) = self.current().filter(|token| token.simple()) {
            if previous_end.is_some_and(|end| end < token.start) {
                // Пробельные промежутки между частями пути являются его текстом.
                segment = true;
            }
            self.tokens[self.position].style = Some(style);
            if token.kind == Kind::Quoted {
                segment = true; // "" — допустимый пустой элемент.
            } else {
                for (offset, c) in self.source[token.range()].char_indices() {
                    if c == '.' {
                        let at = token.start + offset;
                        if !segment {
                            return Err(syntax(at..(at + 1)));
                        }
                        segment = false;
                        last_dot = Some(at..(at + 1));
                    } else {
                        segment = true;
                    }
                }
            }
            previous_end = Some(token.end);
            self.advance()?;
        }
        if !segment {
            return Err(last_dot.map_or_else(|| self.error(), syntax));
        }
        Ok(())
    }

    fn substitution(&mut self) -> Result {
        self.advance()?;
        self.path(H::Substitution)?;
        // Lightbend Config 1.4.9: список можно подставить с суффиксом [].
        if self.kind() == Some(Kind::OpenArray) {
            let end = self.current().expect("kind checked").end;
            self.mark(H::Substitution);
            self.advance()?;
            if self.kind() != Some(Kind::CloseArray)
                || self.current().is_some_and(|token| token.start != end)
            {
                return Err(self.error());
            }
            self.mark(H::Substitution);
            self.advance()?;
        }
        if self.kind() != Some(Kind::CloseObject) {
            return Err(self.error());
        }
        self.mark(H::Substitution);
        self.advance()
    }

    fn include_keyword(&self) -> bool {
        let Some(token) = self.current() else {
            return false;
        };
        token.kind == Kind::Word && &self.source[token.range()] == "include"
            // include(foo) — часть обычного некавыченного ключа.
            && !self.tokens.get(self.position + 1).is_some_and(|next| {
                next.start == token.end && matches!(next.kind, Kind::OpenParen | Kind::CloseParen)
            })
    }

    fn include(&mut self) -> Result {
        self.mark(H::Include);
        self.advance()?;
        self.newlines();
        if self.word_is("required") {
            self.open_include_call()?;
            self.include_resource()?;
            self.close_include_call()
        } else {
            self.include_resource()
        }
    }

    fn include_resource(&mut self) -> Result {
        if self.kind() == Some(Kind::Quoted) {
            return self.advance();
        }
        let url = self.word_is("url");
        if !url && !self.word_is("file") && !self.word_is("classpath") {
            return Err(self.error());
        }
        self.open_include_call()?;
        let Some(argument) = self.current().filter(|token| token.kind == Kind::Quoted) else {
            return Err(self.error());
        };
        // Не разбираем URL и не обращаемся к нему. Отмечаем лишь очевидное
        // отсутствие обязательной схемы у литерала без escape.
        if url && impossible_url(&self.source[argument.range()]) {
            return Err(syntax(argument.range()));
        }
        self.advance()?;
        self.close_include_call()
    }

    fn open_include_call(&mut self) -> Result {
        let end = self.current().expect("include word checked").end;
        self.mark(H::Include);
        self.advance()?;
        // required( / file( / classpath( / url( без пробела перед '('.
        if self.kind() != Some(Kind::OpenParen)
            || self.current().is_some_and(|token| token.start != end)
        {
            return Err(self.error());
        }
        self.mark(H::Punctuation);
        self.advance()?;
        self.newlines();
        Ok(())
    }

    fn close_include_call(&mut self) -> Result {
        self.newlines();
        if self.kind() != Some(Kind::CloseParen) {
            return Err(self.error());
        }
        self.mark(H::Punctuation);
        self.advance()
    }

    fn word_is(&self, word: &str) -> bool {
        self.current()
            .is_some_and(|token| token.kind == Kind::Word && &self.source[token.range()] == word)
    }

    fn newlines(&mut self) -> bool {
        let start = self.position;
        while self.kind() == Some(Kind::Newline) {
            self.position += 1;
        }
        self.position != start
    }

    fn current(&self) -> Option<Token> {
        self.tokens.get(self.position).copied()
    }

    fn kind(&self) -> Option<Kind> {
        self.current().map(|token| token.kind)
    }

    fn mark(&mut self, style: H) {
        self.tokens[self.position].style = Some(style);
    }

    fn range(&self) -> Range<usize> {
        self.current()
            .map_or_else(|| self.source.len()..self.source.len(), Token::range)
    }

    fn error(&self) -> Failure {
        syntax(self.range())
    }

    fn advance(&mut self) -> Result {
        if Instant::now() >= self.deadline {
            return Err(Failure::Limit);
        }
        self.position += 1;
        Ok(())
    }

    fn check_depth(&self, depth: usize) -> Result {
        if depth > MAX_DEPTH || Instant::now() >= self.deadline {
            Err(Failure::Limit)
        } else {
            Ok(())
        }
    }
}

fn impossible_url(quoted: &str) -> bool {
    if quoted.starts_with("\"\"\"") || quoted.contains('\\') {
        return false;
    }
    let raw = quoted.trim_matches('"').trim();
    // Java URL также принимает начальный "url:" перед настоящей схемой.
    let raw = raw
        .get(..4)
        .filter(|prefix| prefix.eq_ignore_ascii_case("url:"))
        .map_or(raw, |_| &raw[4..]);
    let Some((scheme, _)) = raw.split_once(':') else {
        return true;
    };
    let mut bytes = scheme.bytes();
    !bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic())
        || bytes.any(|byte| !byte.is_ascii_alphanumeric() && !matches!(byte, b'+' | b'-' | b'.'))
}

fn syntax(range: Range<usize>) -> Failure {
    Failure::Syntax(HoconDiagnostic {
        range,
        kind: HoconDiagnosticKind::Syntax,
    })
}
