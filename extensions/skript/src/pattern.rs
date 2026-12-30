use std::{
    collections::{BTreeMap, HashSet},
    ops::Range,
    sync::Arc,
};

use crate::{
    Availability, Catalog, CatalogDocumentation, DefinitionKind, DocumentationPatternSource,
};

const MAX_PATTERN_DEPTH: usize = 16;
const MAX_PROGRAM_OPS: usize = 256;
const MAX_INDEX_OPS: usize = 64_000;
const MAX_TEMPLATES: usize = 16;
const MAX_TEMPLATE_BYTES: usize = 160;
const MAX_MATCH_STATES: usize = 256;
const MAX_MATCH_STEPS: usize = 250_000;
const MAX_CANDIDATES_FOR_HEAD: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Slot {
    Number,
    Text,
    Dynamic,
}

#[derive(Debug)]
enum Expr {
    Sequence(Vec<Expr>),
    Choice(Vec<Expr>),
    Literal(String),
    Hole { slot: Slot, can_be_empty: bool },
    Opaque,
}

#[derive(Debug)]
enum Op {
    Finish,
    Split { first: usize, second: usize },
    Exact { text: Box<str>, next: usize },
    Space { next: usize },
    Hole { slot: Slot, next: usize },
    Opaque,
}

#[derive(Debug)]
pub(crate) struct Template {
    pub text: String,
    pub unfinished: bool,
}

#[derive(Debug)]
pub(crate) struct Signature {
    pub kind: DefinitionKind,
    pub title: Arc<str>,
    pub pattern: Arc<str>,
    pub documentation: Arc<str>,
    pub origin: Arc<str>,
    pub availability: Availability,
    pub metadata: Option<Arc<CatalogDocumentation>>,
    pub templates: Vec<Template>,
    receiver_words: Vec<String>,
    program: Vec<Op>,
    start: usize,
}

#[derive(Debug, Default)]
pub(crate) struct PatternIndex {
    patterns: Vec<Signature>,
    first_words: BTreeMap<String, Vec<usize>>,
    receiver_words: BTreeMap<String, Vec<usize>>,
    limited: bool,
}

pub(crate) struct Match<'a> {
    pub signature: &'a Signature,
    pub head: Range<usize>,
    pub arguments: Arguments,
}

#[derive(Clone, Copy, Default, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Arguments {
    ranges: [(u16, u16); 6],
    len: usize,
}

impl Arguments {
    fn append(mut self, range: Range<usize>) -> Self {
        if let (Ok(start), Ok(end), Some(slot)) = (
            u16::try_from(range.start),
            u16::try_from(range.end),
            self.ranges.get_mut(self.len),
        ) {
            *slot = (start, end);
            self.len += 1;
        }
        self
    }

    pub fn ranges(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        self.ranges[..self.len]
            .iter()
            .map(|&(start, end)| start as usize..end as usize)
    }
}

pub(crate) struct MatchBudget {
    remaining: usize,
    interruptions: usize,
}

impl MatchBudget {
    pub fn exhausted(&self) -> bool {
        self.remaining == 0 || self.interruptions != 0
    }

    fn interrupt(&mut self) {
        self.interruptions += 1;
    }
}

impl Default for MatchBudget {
    fn default() -> Self {
        Self {
            remaining: MAX_MATCH_STEPS,
            interruptions: 0,
        }
    }
}

impl PatternIndex {
    pub fn new(catalog: &Catalog) -> Self {
        let mut index = Self::default();
        let mut spent = 0usize;
        for definition in catalog.definitions() {
            if spent >= MAX_INDEX_OPS {
                index.limited = true;
                break;
            }
            if let Some(signature) = Signature::new(
                definition.kind,
                Arc::from(definition.pattern.as_ref()),
                definition.title.clone(),
                definition.documentation.clone(),
                definition.origin.clone(),
                definition.availability,
                definition.metadata.clone(),
            ) {
                spent += signature.program.len();
                index.push(signature);
            }
        }
        // Конструкции ядра языка служат резервом при отсутствии локального JAR.
        // Они не представляют собой полный каталог какой-либо версии.
        for &(kind, pattern, title, documentation) in PORTABLE {
            if let Some(signature) = Signature::new(
                kind,
                Arc::from(pattern),
                Arc::from(title),
                Arc::from(documentation),
                Arc::from("Skript"),
                Availability::Conditional,
                None,
            ) {
                index.push(signature);
            }
        }
        index
    }

    fn push(&mut self, signature: Signature) {
        let ordinal = self.patterns.len();
        for hint in signature
            .templates
            .iter()
            .filter_map(|t| first_keys(&t.text))
        {
            let key = hint.1.as_ref().unwrap_or(&hint.0);
            let entries = self.first_words.entry(key.clone()).or_default();
            if entries.last() != Some(&ordinal) {
                entries.push(ordinal);
            }
        }
        for key in &signature.receiver_words {
            self.receiver_words
                .entry(key.clone())
                .or_default()
                .push(ordinal);
        }
        self.patterns.push(signature);
    }

    pub fn limited(&self) -> bool {
        self.limited
    }

    pub fn signatures(&self) -> impl Iterator<Item = &Signature> {
        self.patterns.iter()
    }

    pub fn recognize<'a>(
        &'a self,
        text: &str,
        endpoints: &[usize],
        permitted: impl Fn(DefinitionKind) -> bool,
        budget: &mut MatchBudget,
    ) -> Option<Match<'a>> {
        let keys = first_keys(text);
        let mut initial = Vec::new();
        if let Some((first, pair)) = &keys {
            initial.extend(
                [Some(first), pair.as_ref()]
                    .into_iter()
                    .flatten()
                    .filter_map(|key| self.first_words.get(key))
                    .flatten()
                    .copied(),
            );
        }
        // В Skript конструкции вида "%объект% has permission" и
        // "%объект%'s name" начинаются не с ключевого слова.
        // Индексируем первый буквальный фрагмент после получателя.
        let mut receiver_keys = HashSet::new();
        for word in text
            .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-'))
            .filter(|word| !word.is_empty())
            .take(32)
        {
            if receiver_keys.insert(word.to_ascii_lowercase()) {
                initial.extend(
                    self.receiver_words
                        .get(&word.to_ascii_lowercase())
                        .into_iter()
                        .flatten()
                        .copied(),
                );
            }
        }
        let mut considered = 0;
        let mut seen = HashSet::new();
        let interruption = budget.interruptions;
        let mut best: Option<(usize, (usize, usize), Arguments, &Signature)> = None;
        let mut ambiguous = false;
        for ordinal in initial {
            if budget.remaining == 0 {
                return None;
            }
            let signature = &self.patterns[ordinal];
            if !permitted(signature.kind) || !seen.insert(ordinal) {
                continue;
            }
            considered += 1;
            if considered > MAX_CANDIDATES_FOR_HEAD {
                budget.interrupt();
                return None;
            }
            let Some((score, head, arguments)) = signature.matches(text, endpoints, budget) else {
                continue;
            };
            let confidence = if signature.availability == Availability::LiteralRegistration {
                3
            } else if signature.metadata.is_some() {
                2
            } else {
                0
            };
            let score = score * 4 + confidence;
            match best {
                Some((previous, _, _, current)) if previous == score => {
                    ambiguous |=
                        current.title != signature.title || current.origin != signature.origin;
                }
                Some((previous, _, _, _)) if previous > score => {}
                _ => {
                    best = Some((score, head, arguments, signature));
                    ambiguous = false;
                }
            }
        }
        if ambiguous || budget.interruptions != interruption {
            return None;
        }
        let (_, (start, end), arguments, signature) = best?;
        (start < end).then_some(Match {
            signature,
            head: start..end,
            arguments,
        })
    }
}

impl Signature {
    pub fn source_description(&self) -> &'static str {
        if self
            .metadata
            .as_ref()
            .is_some_and(|value| value.source_revision_only)
        {
            return "Исходная ревизия";
        }
        match self.metadata.as_ref().map(|value| value.pattern_source) {
            Some(DocumentationPatternSource::CleanedExport) => "Документация версии",
            Some(DocumentationPatternSource::ReleaseSnapshot) => "Исходники релиза",
            Some(DocumentationPatternSource::LocalClassSnapshot) => "Снимок регистраций",
            None if self.availability == Availability::LiteralRegistration => {
                "Локальная регистрация"
            }
            None => "Возможная форма синтаксиса",
        }
    }

    fn new(
        kind: DefinitionKind,
        pattern: Arc<str>,
        title: Arc<str>,
        documentation: Arc<str>,
        origin: Arc<str>,
        availability: Availability,
        metadata: Option<Arc<CatalogDocumentation>>,
    ) -> Option<Self> {
        let actual = if kind == DefinitionKind::Event
            && !pattern.starts_with("[on]")
            && !pattern.starts_with("on ")
        {
            format!("[on] {pattern}")
        } else {
            pattern.to_string()
        };
        let mut parser = PatternParser { rest: &actual };
        let expr = parser.choice(None, 0)?;
        let mut program = vec![Op::Finish];
        let start = emit(&expr, 0, &mut program)?;
        let templates = templates(&program, start);
        let receiver_words = receiver_words(&program, start);
        (!templates.is_empty() || !receiver_words.is_empty()).then_some(Self {
            kind,
            title,
            pattern,
            documentation,
            origin,
            availability,
            metadata,
            templates,
            receiver_words,
            program,
            start,
        })
    }

    fn matches(
        &self,
        source: &str,
        endpoints: &[usize],
        budget: &mut MatchBudget,
    ) -> Option<(usize, (usize, usize), Arguments)> {
        #[derive(Clone, Copy)]
        struct State {
            ip: usize,
            at: usize,
            score: usize,
            head: Option<(usize, usize)>,
            sealed: bool,
            arguments: Arguments,
        }

        let mut pending = vec![State {
            ip: self.start,
            at: 0,
            score: 0,
            head: None,
            sealed: false,
            arguments: Arguments::default(),
        }];
        let mut seen: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        let mut best = None;
        let mut steps = 0;
        while let Some(state) = pending.pop() {
            if budget.remaining == 0
                || steps >= MAX_MATCH_STATES
                || pending.len() >= MAX_MATCH_STATES * 2
            {
                budget.interrupt();
                return None;
            }
            budget.remaining -= 1;
            steps += 1;
            let key = (state.ip, state.at);
            if seen.get(&key).is_some_and(|&old| old >= state.score) {
                continue;
            }
            seen.insert(key, state.score);
            let remain = &source[state.at..];
            match &self.program[state.ip] {
                Op::Finish => {
                    if remain.trim_ascii().is_empty() {
                        if let Some(head) = state.head {
                            best = best.max(Some((state.score, head, state.arguments)));
                        }
                    }
                }
                Op::Split { first, second } => {
                    pending.push(State {
                        ip: *second,
                        ..state
                    });
                    pending.push(State {
                        ip: *first,
                        ..state
                    });
                }
                Op::Exact { text, next } => {
                    if remain
                        .get(..text.len())
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(text))
                    {
                        pending.push(State {
                            ip: *next,
                            at: state.at + text.len(),
                            score: state.score + text.len(),
                            head: if state.sealed {
                                state.head
                            } else {
                                Some((
                                    state.head.map_or(state.at, |value| value.0),
                                    state.at + text.len(),
                                ))
                            },
                            ..state
                        });
                    }
                }
                Op::Space { next } => {
                    let trim = remain.trim_start_matches([' ', '\t']);
                    if trim.len() != remain.len()
                        || state.at == 0
                        || remain.is_empty()
                        || source.as_bytes()[state.at - 1].is_ascii_whitespace()
                    {
                        pending.push(State {
                            ip: *next,
                            at: source.len() - trim.len(),
                            ..state
                        });
                    }
                }
                Op::Hole { slot, next } => {
                    let first = endpoints.partition_point(|&end| end <= state.at);
                    for &end in endpoints[first..].iter().take(32) {
                        if end > source.len() || !source.is_char_boundary(end) {
                            break;
                        }
                        if accepts(*slot, &source[state.at..end]) {
                            pending.push(State {
                                ip: *next,
                                at: end,
                                sealed: state.sealed || state.head.is_some(),
                                arguments: state.arguments.append(state.at..end),
                                ..state
                            });
                        }
                    }
                }
                // Непереносимые Java regex не исполняются и не используются
                // как wildcard, который якобы доказал соответствие строки.
                Op::Opaque => {}
            }
        }
        best
    }
}

fn first_word(text: &str) -> Option<&str> {
    let count = text
        .bytes()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        .count();
    (count != 0).then_some(&text[..count])
}

fn first_keys(text: &str) -> Option<(String, Option<String>)> {
    let literal = first_word(text)?;
    let first = literal.to_ascii_lowercase();
    let rest = &text[literal.len()..];
    let trimmed = rest.trim_start_matches([' ', '\t']);
    let second = (rest.len() != trimmed.len())
        .then(|| first_word(trimmed))
        .flatten()
        .map(|word| format!("{first} {}", word.to_ascii_lowercase()));
    Some((first, second))
}

fn receiver_words(program: &[Op], start: usize) -> Vec<String> {
    let mut pending = vec![(start, false)];
    let mut seen = HashSet::new();
    let mut anchors = Vec::new();
    while let Some((at, after_hole)) = pending.pop() {
        if !seen.insert((at, after_hole)) {
            continue;
        }
        match &program[at] {
            Op::Split { first, second } => {
                pending.push((*first, after_hole));
                pending.push((*second, after_hole));
            }
            Op::Space { next } => pending.push((*next, after_hole)),
            Op::Hole { next, .. } => pending.push((*next, true)),
            Op::Exact { text, next } if after_hole => {
                // "'" может быть отдельным литералом перед опциональным
                // s и словом свойства; не использовать знак как индекс.
                let word = text.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
                if let Some(word) = first_word(word).filter(|word| word.len() > 1) {
                    anchors.push(word.to_ascii_lowercase());
                } else {
                    pending.push((*next, true));
                }
            }
            Op::Exact { .. } | Op::Finish | Op::Opaque => {}
        }
    }
    anchors.sort_unstable();
    anchors.dedup();
    anchors
}

fn accepts(slot: Slot, text: &str) -> bool {
    let value = text.trim_ascii();
    if value.is_empty() || value.starts_with([')', ']', ',', ':']) {
        return false;
    }
    // Динамическая переменная/подстановка допускает несколько типов, а
    // конкретный литерал должен соответствовать простому известному типу.
    match slot {
        Slot::Dynamic => true,
        Slot::Number => !value.starts_with('"') || value.contains('%'),
        Slot::Text => true,
    }
}

fn emit(expr: &Expr, next: usize, ops: &mut Vec<Op>) -> Option<usize> {
    if ops.len() >= MAX_PROGRAM_OPS {
        return None;
    }
    match expr {
        Expr::Sequence(children) => children
            .iter()
            .rev()
            .try_fold(next, |tail, expr| emit(expr, tail, ops)),
        Expr::Choice(branches) => {
            let mut first = None;
            for branch in branches.iter().rev() {
                let start = emit(branch, next, ops)?;
                first = Some(if let Some(other) = first {
                    push(
                        ops,
                        Op::Split {
                            first: start,
                            second: other,
                        },
                    )?
                } else {
                    start
                });
            }
            first
        }
        Expr::Literal(text) => {
            let mut tail = next;
            for segment in parts(text).into_iter().rev() {
                tail = if segment.as_bytes()[0].is_ascii_whitespace() {
                    push(ops, Op::Space { next: tail })?
                } else {
                    push(
                        ops,
                        Op::Exact {
                            text: segment.into(),
                            next: tail,
                        },
                    )?
                };
            }
            Some(tail)
        }
        Expr::Hole { slot, can_be_empty } => {
            let present = push(ops, Op::Hole { slot: *slot, next })?;
            if *can_be_empty {
                push(
                    ops,
                    Op::Split {
                        first: present,
                        second: next,
                    },
                )
            } else {
                Some(present)
            }
        }
        Expr::Opaque => push(ops, Op::Opaque),
    }
}

fn push(ops: &mut Vec<Op>, op: Op) -> Option<usize> {
    (ops.len() < MAX_PROGRAM_OPS).then(|| {
        let index = ops.len();
        ops.push(op);
        index
    })
}

fn parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut cursor = 0;
    while cursor < text.len() {
        let whitespace = text.as_bytes()[cursor].is_ascii_whitespace();
        let length = text.as_bytes()[cursor..]
            .iter()
            .take_while(|byte| byte.is_ascii_whitespace() == whitespace)
            .count();
        parts.push(&text[cursor..cursor + length]);
        cursor += length;
    }
    parts
}

fn templates(program: &[Op], start: usize) -> Vec<Template> {
    let mut remaining = vec![(start, String::new())];
    let mut found = Vec::new();
    let mut distinct = HashSet::new();
    let mut visited = 0;
    while let Some((at, mut value)) = remaining.pop() {
        visited += 1;
        if visited > MAX_PROGRAM_OPS * 2 || found.len() == MAX_TEMPLATES {
            break;
        }
        if value.len() > MAX_TEMPLATE_BYTES {
            continue;
        }
        match &program[at] {
            Op::Finish | Op::Hole { .. } | Op::Opaque => {
                let unfinished = !matches!(program[at], Op::Finish);
                if !unfinished {
                    value.truncate(value.trim_end().len());
                }
                if value.is_empty() || first_word(&value).is_none() {
                    continue;
                }
                if distinct.insert((value.clone(), unfinished)) {
                    found.push(Template {
                        text: value,
                        unfinished,
                    });
                }
            }
            Op::Split { first, second } => {
                remaining.push((*first, value.clone()));
                remaining.push((*second, value));
            }
            Op::Exact { text, next } => {
                value.push_str(text);
                remaining.push((*next, value));
            }
            Op::Space { next } => {
                if !value.is_empty() && !value.ends_with(' ') {
                    value.push(' ');
                }
                remaining.push((*next, value));
            }
        }
    }
    found
}

struct PatternParser<'a> {
    rest: &'a str,
}

impl PatternParser<'_> {
    fn take(&mut self) -> Option<char> {
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(c)
    }

    fn choice(&mut self, closing: Option<char>, depth: usize) -> Option<Expr> {
        if depth >= MAX_PATTERN_DEPTH {
            return None;
        }
        let mut branches = Vec::new();
        let mut sequence = Vec::new();
        let mut literal = String::new();
        loop {
            let current = self.take();
            match current {
                Some('|') => {
                    flush(&mut sequence, &mut literal);
                    branches.push(Expr::Sequence(std::mem::take(&mut sequence)));
                }
                Some(c) if Some(c) == closing => break,
                None if closing.is_none() => break,
                None | Some(']' | ')') => return None,
                Some(c @ ('[' | '(')) => {
                    flush(&mut sequence, &mut literal);
                    let end = if c == '[' { ']' } else { ')' };
                    let nested = self.choice(Some(end), depth + 1)?;
                    sequence.push(if c == '[' {
                        Expr::Choice(vec![nested, Expr::Sequence(Vec::new())])
                    } else {
                        nested
                    });
                }
                Some('%') => {
                    flush(&mut sequence, &mut literal);
                    let (whole, rest) = self.rest.split_once('%')?;
                    self.rest = rest;
                    let types = whole.trim_start_matches(['*', '~', '-']);
                    let kind = match types {
                        "number" | "numbers" | "integer" | "integers" => Slot::Number,
                        "string" | "strings" | "text" | "texts" => Slot::Text,
                        _ => Slot::Dynamic,
                    };
                    sequence.push(Expr::Hole {
                        slot: kind,
                        can_be_empty: whole.starts_with('-'),
                    });
                }
                Some('<') => {
                    flush(&mut sequence, &mut literal);
                    let (_, rest) = self.rest.split_once('>')?;
                    self.rest = rest;
                    sequence.push(Expr::Opaque);
                }
                Some('\\') => literal.push(self.take()?),
                Some('¦' | ':') => {
                    // Префикс перед меткой служит аргументом parse result,
                    // а не текстом, который надо вставлять пользователю.
                    literal.clear();
                }
                Some(c) => literal.push(c),
            }
        }
        flush(&mut sequence, &mut literal);
        if branches.is_empty() {
            Some(Expr::Sequence(sequence))
        } else {
            branches.push(Expr::Sequence(sequence));
            Some(Expr::Choice(branches))
        }
    }
}

fn flush(sequence: &mut Vec<Expr>, literal: &mut String) {
    if !literal.is_empty() {
        sequence.push(Expr::Literal(std::mem::take(literal)));
    }
}

use DefinitionKind as K;

const PORTABLE: &[(DefinitionKind, &str, &str, &str)] = &[
    (
        K::Event,
        "join",
        "Вход игрока",
        "Обработчик входа игрока на сервер.",
    ),
    (
        K::Event,
        "quit",
        "Выход игрока",
        "Обработчик выхода игрока.",
    ),
    (
        K::Structure,
        "options",
        "Параметры скрипта",
        "Объявляет подстановки {@имя} в текущем скрипте.",
    ),
    (
        K::Structure,
        "variables",
        "Переменные",
        "Объявляет значения переменных по умолчанию.",
    ),
    (
        K::Structure,
        "command %text%",
        "Команда",
        "Объявляет серверную команду и её обработчик.",
    ),
    (
        K::Structure,
        "function %text%",
        "Функция",
        "Объявляет вызываемый блок с параметрами.",
    ),
    (
        K::Section,
        "trigger",
        "Обработчик команды",
        "Блок действий при вызове команды.",
    ),
    (
        K::Section,
        "if %text%",
        "Условие",
        "Выполняет блок, когда условие истинно.",
    ),
    (
        K::Section,
        "else [if %text%]",
        "Альтернативный блок",
        "Продолжает ближайшую цепочку условий.",
    ),
    (
        K::Section,
        "loop %objects%",
        "Цикл",
        "Выполняет блок для каждого значения.",
    ),
    (
        K::Section,
        "while %text%",
        "Цикл с условием",
        "Выполняет блок, пока условие истинно.",
    ),
    (
        K::Effect,
        "send %objects% [to %commandsenders%]",
        "Сообщение",
        "Отправляет сообщение получателю.",
    ),
    (
        K::Effect,
        "set %objects% to %objects%",
        "Присваивание",
        "Изменяет значение выражения или переменной.",
    ),
    (
        K::Effect,
        "stop",
        "Остановить обработчик",
        "Завершает текущий блок выполнения.",
    ),
    (
        K::Effect,
        "return %objects%",
        "Возвращаемое значение",
        "Завершает вызов функции и возвращает значение.",
    ),
    (K::Type, "text", "Текст", "Строковое значение."),
    (K::Type, "number", "Число", "Числовое значение."),
    (
        K::Type,
        "boolean",
        "Логическое значение",
        "Истина или ложь.",
    ),
    (K::Type, "player", "Игрок", "Игрок на сервере."),
    (K::Type, "entity", "Сущность", "Игровая сущность."),
    (K::Type, "location", "Позиция", "Координаты в игровом мире."),
    (
        K::Type,
        "item type",
        "Тип предмета",
        "Предмет или группа взаимозаменяемых предметов.",
    ),
];

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Availability, DefinitionKind, MatchBudget, Signature};

    fn signature(text: &str) -> Signature {
        Signature::new(
            DefinitionKind::Effect,
            Arc::from(text),
            Arc::from("Test"),
            Arc::from(""),
            Arc::from("Example 3.0"),
            Availability::LiteralRegistration,
            None,
        )
        .unwrap()
    }

    #[test]
    fn optional_words_choices_tags_and_typed_slots() {
        let p = signature("(1¦send|tell) [the] %strings% to %players%");
        assert!(
            p.templates
                .iter()
                .any(|t| t.text == "send the " && t.unfinished)
        );
        assert!(
            p.templates
                .iter()
                .any(|t| t.text == "tell " && t.unfinished)
        );
        assert_eq!(
            p.matches(
                "tell \"a to b\" to {_p}",
                &[4, 13, 16, 21],
                &mut MatchBudget::default()
            )
            .map(|(score, head, args)| (
                score,
                head,
                args.ranges().collect::<Vec<_>>()
            )),
            Some((6, (0, 4), vec![5..13, 17..21])),
        );
        assert!(
            p.matches("tellno \"a\"", &[6, 10], &mut MatchBudget::default())
                .is_none()
        );
    }

    #[test]
    fn regex_never_certifies_source_by_accepting_any_text() {
        let p = signature("send <.*> to %players%");
        assert!(p.templates.iter().any(|t| t.text == "send "));
        assert!(
            p.matches("send x to p", &[4, 6, 9, 11], &mut MatchBudget::default())
                .is_none()
        );
    }
}
