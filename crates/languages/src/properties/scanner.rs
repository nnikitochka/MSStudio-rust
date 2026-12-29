//! Однопроходный лексер по правилам java.util.Properties.load(Reader).
//!
//! Разделение на ключ и значение выполняется до обработки escape-последовательностей.
//! Переносы логической строки только пропускаются, поэтому проверка \\u может
//! продолжаться на следующей физической строке без копирования текста.

use std::ops::Range;
use std::time::Instant;

use super::PropertiesHighlightKind::{self as Kind, *};
use super::{
    PropertiesAnalysis, PropertiesDiagnostic, PropertiesDiagnosticKind, PropertiesDiagnosticReason,
    PropertiesHighlight,
};
use crate::folding::{
    FoldBuilder,
    regions::{CommentSyntax, CustomRegions},
};
use crate::syntax::{DiagnosticReason, MAX_HIGHLIGHTS};

pub(super) fn scan(source: &str, deadline: Instant) -> Result<PropertiesAnalysis, ResourceLimit> {
    let mut scanner = Scanner::default();
    scan_source(source, deadline, &mut scanner)?;
    super::mark_numeric_values(source, &mut scanner.result.highlights);
    if scanner.result.diagnostics.is_empty() {
        let spans = &scanner.result.highlights;
        let numbers: Vec<_> = scanner
            .literals
            .iter()
            .filter(|range| {
                spans
                    .get(spans.partition_point(|span| span.range.end <= range.start))
                    .is_some_and(|span| span.kind == Number && span.range == **range)
            })
            .cloned()
            .collect();
        scanner.result.set_numeric_values(numbers);
    }

    let mut structure = crate::syntax::Structure::from_inspected_ranges(
        scanner.ranges,
        scanner.result.diagnostics.is_empty(),
    );
    structure.mark_literals(scanner.literals);
    structure.set_escapes(
        scanner
            .result
            .highlights
            .iter()
            .filter(|span| matches!(span.kind, Escape | InvalidEscape))
            .map(|span| span.range.clone()),
    );
    structure.set_folds(scanner.folds.finish(source));
    scanner.result.structure = structure;
    Ok(scanner.result)
}

fn scan_source(
    source: &str,
    deadline: Instant,
    scanner: &mut Scanner<'_>,
) -> Result<(), ResourceLimit> {
    let mut offset = 0;
    let bytes = source.as_bytes();
    while offset < bytes.len() {
        if Instant::now() >= deadline {
            return Err(ResourceLimit);
        }
        let end = bytes[offset..]
            .iter()
            .position(|byte| matches!(byte, b'\r' | b'\n'))
            .map_or(bytes.len(), |position| offset + position);
        let next = match bytes.get(end..) {
            Some([b'\r', b'\n', ..]) => end + 2,
            Some([b'\r' | b'\n', ..]) => end + 1,
            _ => end,
        };
        scanner.line(source, offset..end, next)?;
        offset = next;
    }
    scanner.finish_escape()?;
    scanner.finish_entry(source.len());
    if Instant::now() >= deadline {
        return Err(ResourceLimit);
    }
    Ok(())
}

/// Собираем только запрошенные реальные ключи, тем же лексером логических
/// строк. Без построения подсветки/свёрток во втором проходе.
pub(super) fn scalar_ranges<'a>(
    source: &'a str,
    keys: &'a [&'a str],
    deadline: Instant,
) -> Result<Vec<Option<Range<usize>>>, ResourceLimit> {
    scalar_ranges_matching(source, keys, false, deadline)
}

/// Та же грамматика логических строк и защита от перекрытия ключа,
/// только специальный контракт material сопоставляет ASCII-регистр.
pub(super) fn material_range(
    source: &str,
    deadline: Instant,
) -> Result<Option<Range<usize>>, ResourceLimit> {
    Ok(
        scalar_ranges_matching(source, &["material"], true, deadline)?
            .into_iter()
            .next()
            .flatten(),
    )
}

fn scalar_ranges_matching<'a>(
    source: &'a str,
    keys: &'a [&'a str],
    ignore_ascii_case: bool,
    deadline: Instant,
) -> Result<Vec<Option<Range<usize>>>, ResourceLimit> {
    let mut scanner = Scanner {
        requested: Some(Requested {
            source,
            keys,
            seen: vec![false; keys.len()],
            values: vec![None; keys.len()],
            unknown_key: false,
            ignore_ascii_case,
        }),
        ..Scanner::default()
    };
    scan_source(source, deadline, &mut scanner)?;
    let requested = scanner.requested.take().ok_or(ResourceLimit)?;
    if requested.unknown_key || !scanner.result.diagnostics.is_empty() {
        return Ok(vec![None; keys.len()]);
    }
    Ok(requested.values)
}

struct Requested<'a> {
    source: &'a str,
    keys: &'a [&'a str],
    seen: Vec<bool>,
    values: Vec<Option<Range<usize>>>,
    unknown_key: bool,
    ignore_ascii_case: bool,
}

impl Requested<'_> {
    fn entry(&mut self, entry: &Entry, end: usize) {
        let key_end = entry.key_end.unwrap_or(end);
        let Some(key) = self.source.get(entry.start..key_end) else {
            self.unknown_key = true;
            return;
        };
        // Продолженный ключ может перекрыть любую обычную запись.
        // Старый API scalar_ranges также сохраняет узкую семантику
        // простых ключей. Для material декодируем только однострочные.
        if key.contains(['\r', '\n']) || !self.ignore_ascii_case && key.contains('\\') {
            self.unknown_key = true;
            return;
        }
        let mut matched = None;
        for (index, expected) in self.keys.iter().enumerate() {
            if self.ignore_ascii_case {
                match folded_key_is(key, expected) {
                    Some(true) => matched = Some(index),
                    Some(false) => continue,
                    None => {
                        self.unknown_key = true;
                        return;
                    }
                }
            } else if key == *expected {
                matched = Some(index);
            } else {
                continue;
            }
            break;
        }
        let Some(index) = matched else {
            return;
        };
        if std::mem::replace(&mut self.seen[index], true) {
            self.values[index] = None;
            return;
        }
        if entry.continued {
            return;
        }
        // Пустая замена безопасна только после явного разделителя.
        // У строки из одного ключа простая вставка меняла бы сам ключ.
        self.values[index] = entry
            .value_start
            .or_else(|| entry.explicit_separator.then_some(end))
            .map(|start| start..end)
            .filter(|range| {
                self.source
                    .get(range.clone())
                    .is_some_and(|text| !text.contains(['\\', '\r', '\n']))
            });
    }
}

/// java.util.Properties.load трактует неизвестный escape как сам символ,
/// а \uXXXX как один UTF-16 code unit. Не выделяем строку: сравниваем
/// только известное ASCII-имя, scanner независимо проверяет escape.
fn folded_key_is(raw: &str, expected: &str) -> Option<bool> {
    let mut chars = raw.chars();
    for letter in expected.chars() {
        let ch = match chars.next() {
            Some('\\') => match chars.next()? {
                'u' => {
                    let mut code = 0;
                    for _ in 0..4 {
                        code = code * 16 + chars.next()?.to_digit(16)?;
                    }
                    char::from_u32(code)?
                }
                't' | 'n' | 'r' | 'f' => return Some(false),
                escaped => escaped,
            },
            Some(ch) => ch,
            None => return Some(false),
        };
        if !ch.eq_ignore_ascii_case(&letter) {
            return Some(false);
        }
    }
    Some(chars.next().is_none())
}

pub(super) struct ResourceLimit;

/// Состояние относится к логической, а не физической строке.
#[derive(Default)]
enum Field {
    #[default]
    Start,
    Key,
    BeforeSeparator,
    AfterSeparator,
    Value,
}

#[derive(Default)]
enum PendingEscape {
    #[default]
    None,
    Slash(Range<usize>),
    Unicode {
        range: Range<usize>,
        remaining: u8,
        valid: bool,
    },
}

#[derive(Default)]
struct Scanner<'a> {
    requested: Option<Requested<'a>>,
    field: Field,
    // В ключе экранирован именно следующий символ, а не вся Unicode-последовательность.
    key_slash: bool,
    escape: PendingEscape,
    result: PropertiesAnalysis,
    entry: Option<Entry>,
    ranges: Vec<(Range<usize>, bool)>,
    literals: Vec<Range<usize>>,
    folds: FoldBuilder,
    custom: CustomRegions,
}

struct Entry {
    start: usize,
    key_end: Option<usize>,
    value_start: Option<usize>,
    explicit_separator: bool,
    continued: bool,
    invalid: bool,
}

impl Scanner<'_> {
    fn finish_entry(&mut self, end: usize) {
        use crate::syntax::Structure;
        if let Some(entry) = self.entry.take() {
            if let Some(requested) = &mut self.requested {
                requested.entry(&entry, end);
                return;
            }
            Structure::record(&mut self.ranges, entry.start..end, false);
            Structure::record(
                &mut self.ranges,
                entry.start..entry.key_end.unwrap_or(end),
                false,
            );
            if let Some(start) = entry.value_start {
                Structure::record(&mut self.ranges, start..end, false);
                // Ошибка escape принадлежит логической записи даже тогда,
                // когда UI уже показывает более раннюю диагностику.
                if !entry.invalid
                    && !entry.continued
                    && start < end
                    && end - start <= crate::color_preview::MAX_VALUE_BYTES
                    && self.literals.len() < MAX_HIGHLIGHTS
                {
                    self.literals.push(start..end);
                }
            }
        }
    }

    fn line(&mut self, source: &str, line: Range<usize>, next: usize) -> Result<(), ResourceLimit> {
        let content_start = source.as_bytes()[line.clone()]
            .iter()
            .position(|&byte| !space(byte))
            .map_or(line.end, |position| line.start + position);

        // Комментарий не продолжается на следующей строке, даже если оканчивается \\.
        if matches!(self.field, Field::Start)
            && content_start < line.end
            && matches!(source.as_bytes()[content_start], b'#' | b'!')
        {
            if self.requested.is_none() {
                self.custom.comment(
                    source,
                    content_start..line.end,
                    CommentSyntax::Property,
                    &mut self.folds,
                );
            }
            return self.span(content_start..line.end, Comment);
        }

        if self.entry.is_none() && content_start < line.end {
            self.entry = Some(Entry {
                start: content_start,
                key_end: None,
                value_start: None,
                explicit_separator: false,
                continued: false,
                invalid: false,
            });
        }
        let continued = source.as_bytes()[content_start..line.end]
            .iter()
            .rev()
            .take_while(|&&byte| byte == b'\\')
            .count()
            % 2
            == 1;
        if continued && let Some(entry) = &mut self.entry {
            entry.continued = true;
        }
        let content_end = line.end - usize::from(continued);

        // IDEA включает отступ продолженного значения в его цвет. Для Java
        // этот отступ не является частью значения или Unicode-последовательности.
        if matches!(self.field, Field::Value | Field::AfterSeparator)
            && matches!(self.escape, PendingEscape::None)
        {
            self.span(line.start..content_start, Value)?;
        }

        for (relative, ch) in source[content_start..content_end].char_indices() {
            let start = content_start + relative;
            self.character(ch, start..start + ch.len_utf8())?;
        }
        if continued {
            // Нечётный последний слеш и CR/LF/CRLF удаляются до разбора логической строки.
            // В конце файла Java также принимает и удаляет последний нечётный слеш.
            match &mut self.escape {
                PendingEscape::None => self.span(content_end..next, Escape)?,
                PendingEscape::Slash(range) | PendingEscape::Unicode { range, .. } => {
                    range.end = next;
                }
            }
        } else {
            self.finish_escape()?;
            self.finish_entry(line.end);
            self.field = Field::Start;
            self.key_slash = false;
        }
        Ok(())
    }

    fn character(&mut self, ch: char, range: Range<usize>) -> Result<(), ResourceLimit> {
        let field_space = matches!(ch, ' ' | '\t' | '\x0c');
        let separator = matches!(ch, '=' | ':');
        match self.field {
            Field::Start | Field::Key if !self.key_slash && (separator || field_space) => {
                if let Some(entry) = &mut self.entry {
                    entry.key_end = Some(range.start);
                    entry.explicit_separator = separator;
                }
                self.finish_escape()?;
                self.field = if separator {
                    self.span(range, Separator)?;
                    Field::AfterSeparator
                } else {
                    Field::BeforeSeparator
                };
                Ok(())
            }
            Field::BeforeSeparator | Field::AfterSeparator if field_space => Ok(()),
            Field::BeforeSeparator if separator => {
                if let Some(entry) = &mut self.entry {
                    entry.explicit_separator = true;
                }
                self.field = Field::AfterSeparator;
                self.span(range, Separator)
            }
            Field::BeforeSeparator | Field::AfterSeparator => {
                if let Some(entry) = &mut self.entry {
                    entry.value_start = Some(range.start);
                }
                self.field = Field::Value;
                self.field_character(ch, range, Value)
            }
            Field::Start | Field::Key => {
                self.field = Field::Key;
                self.key_slash = ch == '\\' && !self.key_slash;
                self.field_character(ch, range, Key)
            }
            Field::Value => self.field_character(ch, range, Value),
        }
    }

    fn field_character(
        &mut self,
        ch: char,
        range: Range<usize>,
        kind: Kind,
    ) -> Result<(), ResourceLimit> {
        match std::mem::take(&mut self.escape) {
            PendingEscape::None if ch == '\\' => self.escape = PendingEscape::Slash(range),
            PendingEscape::None => self.span(range, kind)?,
            PendingEscape::Slash(start) if ch == 'u' => {
                self.escape = PendingEscape::Unicode {
                    range: start.start..range.end,
                    remaining: 4,
                    valid: true,
                };
            }
            // Java не считает неизвестный escape ошибкой: слеш просто отбрасывается.
            PendingEscape::Slash(start) => self.span(start.start..range.end, Escape)?,
            PendingEscape::Unicode {
                range: start,
                remaining,
                valid,
            } => {
                let valid = valid && ch.is_ascii_hexdigit();
                let range = start.start..range.end;
                // Java читает UTF-16 code units; диапазон UTF-8 не должен
                // разрезать supplementary символ даже в ошибочном токене.
                let remaining = remaining.saturating_sub(ch.len_utf16() as u8);
                if remaining == 0 {
                    self.unicode_escape(
                        range,
                        (!valid).then_some(PropertiesDiagnosticReason::NonHexDigit),
                    )?;
                } else {
                    self.escape = PendingEscape::Unicode {
                        range,
                        remaining,
                        valid,
                    };
                }
            }
        }
        Ok(())
    }

    fn finish_escape(&mut self) -> Result<(), ResourceLimit> {
        match std::mem::take(&mut self.escape) {
            PendingEscape::None => Ok(()),
            PendingEscape::Slash(range) => self.span(range, Escape),
            // Токен закончился раньше обязательных четырёх цифр, включая пустой \\u.
            PendingEscape::Unicode { range, valid, .. } => self.unicode_escape(
                range,
                Some(if valid {
                    PropertiesDiagnosticReason::IncompleteUnicodeEscape
                } else {
                    PropertiesDiagnosticReason::NonHexDigit
                }),
            ),
        }
    }

    fn unicode_escape(
        &mut self,
        range: Range<usize>,
        reason: Option<PropertiesDiagnosticReason>,
    ) -> Result<(), ResourceLimit> {
        let Some(reason) = reason else {
            return self.span(range, Escape);
        };
        if let Some(entry) = &mut self.entry {
            entry.invalid = true;
        }
        // Как и Java Reader, сообщаем первую синтаксическую ошибку. Остальные
        // ошибочные escape-токены видны в подсветке, не перегружая UI диагностикой.
        if self.result.diagnostics.is_empty() {
            self.result.diagnostics.push(PropertiesDiagnostic {
                range: range.clone(),
                kind: PropertiesDiagnosticKind::InvalidUnicodeEscape,
                reason: Some(DiagnosticReason::Properties(reason)),
            });
        }
        self.span(range, InvalidEscape)
    }

    /// Диапазоны сразу формируются по порядку, без сортировки или наложений.
    fn span(&mut self, range: Range<usize>, kind: Kind) -> Result<(), ResourceLimit> {
        if range.is_empty() || self.requested.is_some() {
            return Ok(());
        }
        if let Some(last) = self.result.highlights.last_mut()
            && last.kind == kind
            && last.range.end == range.start
        {
            last.range.end = range.end;
            return Ok(());
        }
        if self.result.highlights.len() == MAX_HIGHLIGHTS {
            return Err(ResourceLimit);
        }
        self.result
            .highlights
            .push(PropertiesHighlight { range, kind });
        Ok(())
    }
}

fn space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\x0c')
}
