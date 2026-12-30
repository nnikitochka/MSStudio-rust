//! Проверка структуры HOCON и сбор доказательств, без вычисления значений.

use std::{ops::Range, time::Instant};

use crate::folding::{FoldBuilder, FoldKind, FoldLabel};
use crate::syntax::{DiagnosticReason, LiteralEvidence, Structure};

use super::{
    HoconDiagnostic, HoconDiagnosticKind, HoconDiagnosticReason as R, HoconHighlightKind as H,
    lexer::{Kind, Token},
    path,
    references::{Builder, Field, Resource, Shape},
};

const MAX_DEPTH: usize = 128;

#[derive(Debug)]
pub(super) enum Failure {
    Syntax(HoconDiagnostic),
    Limit,
}

type Result<T = ()> = std::result::Result<T, Failure>;

pub(super) struct Parsed {
    pub(super) ranges: Vec<(Range<usize>, bool)>,
    pub(super) folds: FoldBuilder,
    pub(super) literals: Vec<LiteralEvidence>,
    pub(super) lists: Vec<Range<usize>>,
    pub(super) numbers: Vec<Range<usize>>,
    pub(super) error: Option<HoconDiagnostic>,
    pub(super) recovered: Vec<Range<usize>>,
    pub(super) references: Option<Builder>,
    pub(super) local_includes: Vec<Resource>,
    pub(super) has_declarations: bool,
    pub(super) material: Option<Range<usize>>,
}

pub(super) fn check(
    source: &str,
    tokens: &mut [Token],
    deadline: Instant,
    material_at: Option<usize>,
) -> Result<Parsed> {
    check_mode(source, tokens, deadline, material_at, false)
}

pub(super) fn check_mode(
    source: &str,
    tokens: &mut [Token],
    deadline: Instant,
    material_at: Option<usize>,
    imported: bool,
) -> Result<Parsed> {
    let references = (imported
        || material_at.is_none()
            && tokens.iter().any(|token| {
                token.kind == Kind::Substitution
                    || token.kind == Kind::Word && &source[token.range()] == "include"
            }))
    .then(Builder::default);
    let mut parser = Parser {
        source,
        tokens,
        position: 0,
        deadline,
        arrays: 0,
        ranges: Vec::new(),
        literals: Vec::new(),
        lists: Vec::new(),
        numbers: Vec::new(),
        recovered: Vec::new(),
        folds: FoldBuilder::default(),
        has_declarations: false,
        references,
        local_includes: Vec::new(),
        collect_include_links: !imported && material_at.is_none(),
        scope: Some(0),
        owner: None,
        material_at,
        material: None,
    };
    let completed = (|| {
        parser.newlines();
        let start = parser.range().start;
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
        if parser.recovered.is_empty() {
            parser.record(start);
        }
        parser.newlines();
        if parser.kind().is_some() {
            return Err(parser.error(R::TrailingContent));
        }
        Ok(())
    })();
    let fatal = match completed {
        Ok(()) => None,
        Err(Failure::Syntax(error)) => Some(error),
        Err(Failure::Limit) => return Err(Failure::Limit),
    };
    // При остановке не придумываем структуру остатка. Закрытые коллекции
    // и ранее отделённые значения уже были подтверждены этим же разбором.
    let recovered = parser
        .recovered
        .iter()
        .map(|error| error.range.clone())
        .collect();
    let error = parser.recovered.into_iter().next().or(fatal);
    Ok(Parsed {
        ranges: parser.ranges,
        folds: parser.folds,
        literals: parser.literals,
        lists: parser.lists,
        numbers: parser.numbers,
        error,
        recovered,
        references: parser.references,
        local_includes: parser.local_includes,
        has_declarations: parser.has_declarations,
        material: parser.material,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ValueKind {
    Object,
    Array,
    Simple,
    Unknown,
}

#[derive(Default)]
struct ValueEvidence {
    literal: Option<Range<usize>>,
    number: Option<Range<usize>>,
    sticky: Option<Range<usize>>,
    recovered: bool,
    shape: Shape,
}

struct Parser<'a> {
    source: &'a str,
    tokens: &'a mut [Token],
    position: usize,
    deadline: Instant,
    arrays: usize,
    ranges: Vec<(Range<usize>, bool)>,
    literals: Vec<LiteralEvidence>,
    lists: Vec<Range<usize>>,
    numbers: Vec<Range<usize>>,
    recovered: Vec<HoconDiagnostic>,
    folds: FoldBuilder,
    references: Option<Builder>,
    local_includes: Vec<Resource>,
    collect_include_links: bool,
    has_declarations: bool,
    scope: Option<usize>,
    owner: Option<Field>,
    material_at: Option<usize>,
    material: Option<Range<usize>>,
}

impl Parser<'_> {
    fn record(&mut self, start: usize) {
        let end = self
            .position
            .checked_sub(1)
            .and_then(|index| self.tokens.get(index))
            .map_or(start, |token| token.end);
        Structure::record(&mut self.ranges, start..end, false);
    }

    fn sticky_range(&self, start: usize) -> Option<Range<usize>> {
        self.position
            .checked_sub(1)
            .and_then(|i| self.tokens.get(i))
            .map(|token| start..token.end)
            .filter(|range| {
                self.source
                    .get(range.clone())
                    .is_some_and(|text| text.contains('\n'))
            })
    }

    fn fold_container(&mut self, start: usize, kind: FoldKind, label: &'static str) {
        if let Some(end) = self
            .position
            .checked_sub(1)
            .and_then(|i| self.tokens.get(i))
            .map(|token| token.end)
            && self
                .source
                .get(start..end)
                .is_some_and(|text| text.contains('\n'))
        {
            self.folds.push(start..end, kind, FoldLabel::Fixed(label));
        }
    }

    fn object(&mut self, braced: bool, depth: usize) -> Result {
        self.check_depth(depth)?;
        let open = braced.then(|| self.tokens[self.position - 1].start);
        let end = braced.then_some(Kind::CloseObject);
        self.newlines();
        loop {
            if self.kind() == end {
                if let Some(open) = open {
                    self.advance()?;
                    self.fold_container(open, FoldKind::Object, "{...}");
                }
                return Ok(());
            }
            if braced && self.kind().is_none() {
                return Err(self.error(R::UnclosedObject));
            }
            let start = self.range().start;
            let mut evidence = ValueEvidence::default();
            if self.include_keyword() {
                let (required, resource) = self.include()?;
                // Физический путь не зависит от того, доступны ли ключи области подстановкам.
                if self.collect_include_links && !matches!(resource, Resource::External) {
                    self.local_includes.push(resource.clone());
                }
                if let Some((references, scope)) = self.references.as_mut().zip(self.scope) {
                    references.include(
                        scope,
                        start..self.tokens[self.position - 1].end,
                        required,
                        resource,
                    );
                }
            } else {
                let key = self.path(H::Key)?;
                let valid_key = self.tokens[key.clone()].iter().all(|token| token.valid);
                self.has_declarations |= valid_key && self.arrays == 0;
                let scope = self.scope;
                let owner = self.owner;
                let field = if let Some((index, scope)) = self.references.as_mut().zip(scope) {
                    let field = index.declare(scope, self.source, &self.tokens[key.clone()]);
                    if field.is_none() {
                        // Неполный индекс не доказывает отсутствия ключа.
                        self.references = None;
                    }
                    field
                } else {
                    None
                };
                self.scope = field.map(|field| field.node);
                self.owner = field.or(owner);
                self.newlines();
                match self.kind() {
                    Some(Kind::OpenObject) => {
                        // Без "=" допустим только один объект, не конкатенация.
                        let object = self.range().start;
                        self.advance()?;
                        self.object(true, depth + 1)?;
                        self.record(object);
                        evidence.sticky = self.sticky_range(start);
                        evidence.shape = Shape::Object;
                    }
                    Some(Kind::Colon | Kind::Equals | Kind::Append) => {
                        if self.kind() == Some(Kind::Append) && self.arrays > 0 {
                            // += требует путь к предыдущему значению; элементы
                            // списка не имеют такого HOCON-пути в Lightbend.
                            return Err(self.error(R::AppendInsideArray));
                        }
                        let material = self.material_at.filter(|&caret| {
                            valid_key
                                && self.kind() != Some(Kind::Append)
                                && self.tokens[key.end - 1].end <= caret
                                && self.range().end <= caret
                                && !self.source[self.tokens[key.end - 1].end..caret]
                                    .contains(['\r', '\n'])
                        });
                        let append = self.kind() == Some(Kind::Append);
                        self.advance()?;
                        self.newlines();
                        evidence = self.object_value(depth, start, end)?;
                        if let Some(caret) = material
                            && let Some(literal) = evidence.literal.as_ref()
                            && literal.start <= caret
                            && caret <= literal.end
                            && path::segments(self.source, &self.tokens[key])
                                .and_then(|mut segments| segments.pop())
                                .is_some_and(|segment| {
                                    segment.name.eq_ignore_ascii_case("material")
                                })
                        {
                            self.material = Some(literal.clone());
                        }
                        if append {
                            evidence.shape = Shape::Leaf;
                        }
                    }
                    _ => {
                        return Err(self.error(if self.kind().is_none() && braced {
                            R::UnclosedObject
                        } else {
                            R::ExpectedAssignment
                        }));
                    }
                }
                self.scope = scope;
                self.owner = owner;
                if let Some((index, field)) = self.references.as_mut().zip(field) {
                    index.shape(field, evidence.shape);
                }
                if !valid_key {
                    evidence.literal = None;
                    evidence.number = None;
                    evidence.sticky = None;
                }
            }
            if !evidence.recovered {
                self.record(start);
            }
            self.separate(end)?;
            self.publish_value(evidence, None);
        }
    }

    /// Локальное восстановление возможно только в известной позиции начала
    /// значения. Не ищем следующую «похожую» строку в неизвестном тексте.
    fn object_value(
        &mut self,
        depth: usize,
        start: usize,
        end: Option<Kind>,
    ) -> Result<ValueEvidence> {
        let position = self.position;
        let error = match self.value(depth, start) {
            Ok(value) => return Ok(value),
            Err(Failure::Syntax(error))
                if self.position == position
                    && error.reason == Some(DiagnosticReason::Hocon(R::ExpectedValue)) =>
            {
                error
            }
            Err(failure) => return Err(failure),
        };
        let kind = self.kind();
        let boundary =
            |kind| kind == end || kind == Some(Kind::Comma) || kind == Some(Kind::Newline);
        if !boundary(kind) {
            // У отдельного ошибочного токена должен быть настоящий следующий
            // разделитель. Не поглощаем закрытие активного родителя.
            let stray = kind == Some(Kind::Invalid)
                || kind == Some(Kind::CloseArray) && self.arrays == 0
                || kind == Some(Kind::CloseObject) && depth == 0 && end.is_none();
            let next = self.tokens.get(position + 1).map(|token| token.kind);
            if !stray || !boundary(next) {
                return Err(Failure::Syntax(error));
            }
            self.advance()?;
        }
        if self.recovered.len() >= crate::syntax::MAX_HIGHLIGHTS {
            return Err(Failure::Limit);
        }
        self.recovered.push(error);
        Ok(ValueEvidence {
            recovered: true,
            ..ValueEvidence::default()
        })
    }

    fn array(&mut self, depth: usize) -> Result {
        self.check_depth(depth)?;
        let open = self.tokens[self.position - 1].start;
        self.arrays += 1;
        let scope = self.scope.take();
        self.newlines();
        while self.kind() != Some(Kind::CloseArray) {
            if self.kind().is_none() {
                return Err(self.error(R::UnclosedArray));
            }
            let evidence = self.value(depth, self.range().start)?;
            self.separate(Some(Kind::CloseArray))?;
            self.publish_value(evidence, Some(open));
        }
        let end = self.range().end;
        self.advance()?;
        if self.lists.len() < crate::syntax::MAX_HIGHLIGHTS {
            self.lists.push(open..end);
        }
        self.arrays -= 1;
        self.scope = scope;
        self.fold_container(open, FoldKind::Array, "[...]");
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
            return Err(self.error(if self.kind().is_none() {
                match end {
                    Some(Kind::CloseObject) => R::UnclosedObject,
                    Some(Kind::CloseArray) => R::UnclosedArray,
                    _ => R::ExpectedSeparator,
                }
            } else {
                R::ExpectedSeparator
            }));
        }
        Ok(())
    }

    fn publish_value(&mut self, evidence: ValueEvidence, list_start: Option<usize>) {
        if let Some(sticky) = evidence.sticky {
            self.folds.push_sticky(sticky);
        }
        if let Some(literal) = evidence.literal
            && self.literals.len() < crate::syntax::MAX_HIGHLIGHTS
        {
            self.literals
                .push(LiteralEvidence::new(literal, list_start));
        }
        if let Some(number) = evidence.number
            && self.numbers.len() < crate::syntax::MAX_HIGHLIGHTS
        {
            self.numbers.push(number);
        }
    }

    fn value(&mut self, depth: usize, anchor: usize) -> Result<ValueEvidence> {
        let start = self.range().start;
        let mut previous = None;
        let mut compound = false;
        let mut only_compounds = true;
        let mut literal = None;
        let mut number = None;
        let mut shape = None;
        loop {
            let at = self.range();
            let quoted = self.kind() == Some(Kind::Quoted);
            let token = self.current();
            let optional =
                self.kind() == Some(Kind::Substitution) && self.source[at.clone()].ends_with('?');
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
                return Err(syntax(at, R::IncompatibleConcatenation));
            }
            number = (previous.is_none()
                && kind == ValueKind::Simple
                && token.is_some_and(|token| token.valid && token.style == Some(H::Number)))
            .then(|| at.clone());
            // Конкатенация не является одним самостоятельным литералом.
            // Подтверждение публикуется только после разделителя поля/элемента.
            literal = if previous.is_none()
                && kind == ValueKind::Simple
                && token.is_some_and(|token| token.valid && token.style == Some(H::String))
                && at.len() <= crate::color_preview::MAX_VALUE_BYTES
                && self
                    .source
                    .get(at.clone())
                    .is_some_and(|text| !text.contains(['\n', '\r']))
            {
                Some(at.clone())
            } else {
                None
            };
            if quoted {
                Structure::record(&mut self.ranges, at, true);
            } else {
                self.record(at.start);
            }
            let next_shape = match kind {
                ValueKind::Object => Shape::Object,
                ValueKind::Array | ValueKind::Simple => Shape::Leaf,
                ValueKind::Unknown if optional => Shape::Optional,
                ValueKind::Unknown => Shape::Opaque,
            };
            shape = Some(match shape {
                Some(previous) if previous != next_shape => Shape::Opaque,
                _ => next_shape,
            });
            compound |= matches!(kind, ValueKind::Object | ValueKind::Array);
            only_compounds &= matches!(kind, ValueKind::Object | ValueKind::Array);
            previous = Some(kind);
        }
        if previous.is_none() {
            Err(self.error(R::ExpectedValue))
        } else {
            self.record(start);
            Ok(ValueEvidence {
                literal,
                number,
                sticky: (compound && only_compounds)
                    .then(|| self.sticky_range(anchor))
                    .flatten(),
                recovered: false,
                shape: shape.unwrap_or_default(),
            })
        }
    }

    fn path(&mut self, style: H) -> Result<Range<usize>> {
        let first = self.position;
        let start = self.range().start;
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
                Structure::record(&mut self.ranges, token.range(), true);
                segment = true; // "" — допустимый пустой элемент.
            } else {
                for (offset, c) in self.source[token.range()].char_indices() {
                    if c == '.' {
                        let at = token.start + offset;
                        if !segment {
                            return Err(syntax(at..(at + 1), R::EmptyPathSegment));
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
            return Err(last_dot.map_or_else(
                || self.error(R::ExpectedPath),
                |range| syntax(range, R::EmptyPathSegment),
            ));
        }
        self.record(start);
        Ok(first..self.position)
    }

    fn substitution(&mut self) -> Result {
        let optional = self.source[self.range()].ends_with('?');
        self.advance()?;
        let path = self.path(H::Substitution)?;
        // Lightbend Config 1.4.9: список можно подставить с суффиксом [].
        if self.kind() == Some(Kind::OpenArray) {
            let end = self.current().expect("kind checked").end;
            self.mark(H::Substitution);
            self.advance()?;
            if self.kind() != Some(Kind::CloseArray)
                || self.current().is_some_and(|token| token.start != end)
            {
                return Err(self.error(R::InvalidSubstitutionSuffix));
            }
            self.mark(H::Substitution);
            self.advance()?;
        }
        if self.kind() != Some(Kind::CloseObject) {
            return Err(self.error(R::UnclosedSubstitution));
        }
        self.mark(H::Substitution);
        if let Some(index) = &mut self.references {
            index.reference(path, self.owner, optional);
        }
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

    fn include(&mut self) -> Result<(bool, Resource)> {
        self.mark(H::Include);
        self.advance()?;
        self.newlines();
        if self.word_is("required") {
            self.open_include_call()?;
            let resource = self.include_resource()?;
            self.close_include_call()?;
            Ok((true, resource))
        } else {
            Ok((false, self.include_resource()?))
        }
    }

    fn include_resource(&mut self) -> Result<Resource> {
        if self.kind() == Some(Kind::Quoted) {
            let resource = Resource::Sibling(self.range());
            self.advance()?;
            return Ok(resource);
        }
        let url = self.word_is("url");
        let file = self.word_is("file");
        if !url && !file && !self.word_is("classpath") {
            return Err(self.error(R::ExpectedIncludeResource));
        }
        self.open_include_call()?;
        let Some(argument) = self.current().filter(|token| token.kind == Kind::Quoted) else {
            return Err(self.error(R::ExpectedQuotedIncludeArgument));
        };
        // Не разбираем URL и не обращаемся к нему. Отмечаем лишь очевидное
        // отсутствие обязательной схемы у литерала без escape.
        if url && impossible_url(&self.source[argument.range()]) {
            return Err(syntax(argument.range(), R::InvalidIncludeUrl));
        }
        let resource = if file {
            Resource::File(argument.range())
        } else {
            Resource::External
        };
        self.advance()?;
        self.close_include_call()?;
        Ok(resource)
    }

    fn open_include_call(&mut self) -> Result {
        let end = self.current().expect("include word checked").end;
        self.mark(H::Include);
        self.advance()?;
        // required( / file( / classpath( / url( без пробела перед '('.
        if self.kind() != Some(Kind::OpenParen)
            || self.current().is_some_and(|token| token.start != end)
        {
            return Err(self.error(R::ExpectedIncludeOpenParen));
        }
        self.mark(H::Punctuation);
        self.advance()?;
        self.newlines();
        Ok(())
    }

    fn close_include_call(&mut self) -> Result {
        self.newlines();
        if self.kind() != Some(Kind::CloseParen) {
            return Err(self.error(R::ExpectedIncludeCloseParen));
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

    fn error(&self, reason: R) -> Failure {
        syntax(self.range(), reason)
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

fn syntax(range: Range<usize>, reason: R) -> Failure {
    Failure::Syntax(HoconDiagnostic {
        range,
        kind: HoconDiagnosticKind::Syntax,
        reason: Some(DiagnosticReason::Hocon(reason)),
    })
}
