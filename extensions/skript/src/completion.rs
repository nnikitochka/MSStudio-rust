use std::{collections::HashSet, ops::Range};

use crate::{
    DefinitionKind as K, Profile, SymbolKind,
    document::{Block, Document, Row},
    lexer::{TokenKind, lex_line},
    semantic::symbol_detail,
};

const MAX_SUGGESTIONS: usize = 96;
const MAX_PREFIX_BYTES: usize = 240;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Candidate {
    pub label: String,
    pub insert: String,
    pub detail: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Completion {
    pub function_insertion: Option<(Range<usize>, String, bool)>,
    pub range: Range<usize>,
    pub prefix: String,
    pub candidates: Vec<Candidate>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Context {
    Root,
    Command,
    Statement,
    Condition,
    Expression,
    Type,
    Option,
    Variable,
}

pub fn complete(source: &str, caret: usize, profile: &Profile) -> Option<Completion> {
    if !source.is_char_boundary(caret) {
        return None;
    }
    let doc = Document::for_profile(source, profile);
    if doc.limited {
        return None;
    }
    let row = doc.row_at(caret)?;
    let line = &row.line;
    if caret < line.indent.end
        || line
            .comment
            .as_ref()
            .is_some_and(|span| span.start <= caret)
    {
        return None;
    }
    let parent = doc.parent_kind(row);
    if row.continuation || parent.is_some_and(Block::data) {
        return None;
    }

    let current = line
        .tokens
        .iter()
        .find(|token| token.range.start < caret && caret <= token.range.end);
    let target = if let Some(token) = current.filter(|token| {
        matches!(
            token.kind,
            TokenKind::Variable | TokenKind::Option | TokenKind::Quoted
        )
    }) {
        let value = &source[token.range.clone()];
        let in_token =
            token.range.start < caret && (caret < token.range.end || token.issue.is_some());
        if !in_token {
            return None;
        }
        let interpolation = token
            .interpolations
            .iter()
            .filter(|arg| arg.start <= caret && caret <= arg.end)
            .min_by_key(|arg| arg.len());
        if let Some(interpolation) = interpolation {
            let inner = lex_line(source, interpolation.clone(), profile.line_dialect())?;
            if let Some(part) = inner
                .tokens
                .iter()
                .find(|t| t.range.start < caret && caret <= t.range.end)
                && matches!(part.kind, TokenKind::Variable | TokenKind::Option)
            {
                let mode = if part.kind == TokenKind::Option {
                    Context::Option
                } else {
                    Context::Variable
                };
                (mode, part.range.clone())
            } else {
                let end = inner
                    .tokens
                    .iter()
                    .find(|t| {
                        t.kind == TokenKind::Word && t.range.start < caret && caret <= t.range.end
                    })
                    .map_or(caret, |t| t.range.end);
                (Context::Expression, inner.code.start.min(caret)..end)
            }
        } else {
            let context = match token.kind {
                TokenKind::Variable if value.starts_with("{_") && !value.contains('%') => {
                    Context::Variable
                }
                TokenKind::Option => Context::Option,
                // Литерал, а не место подстановки: вставлять код нельзя.
                _ => return None,
            };
            (context, token.range.clone())
        }
    } else {
        let (context, start) = parameter_type_context(source, row, caret)
            .map(|start| (Context::Type, start))
            .or_else(|| expression_context(source, row, &doc, caret, profile))
            .unwrap_or_else(|| {
                let context = if row.parent.is_none() {
                    Context::Root
                } else if parent == Some(Block::Command) {
                    Context::Command
                } else {
                    Context::Statement
                };
                (context, line.code.start)
            });
        let start = start.min(caret);
        let end = current
            .filter(|token| token.kind == TokenKind::Word)
            .map_or(caret, |token| token.range.end);
        (context, start..end)
    };

    let (context, range) = target;
    let prefix = source.get(range.start..caret)?;
    if prefix.len() > MAX_PREFIX_BYTES || prefix.chars().any(char::is_control) {
        return None;
    }
    let mut list = CandidateList::new(prefix);
    for symbol in &doc.symbols {
        let mut name = symbol.name.clone();
        let scoped = doc
            .scope_start(row)
            .is_some_and(|start| start == symbol.scope.start);
        let wanted = match symbol.kind {
            SymbolKind::Option if context == Context::Option => {
                name = format!("{{@{name}}}");
                true
            }
            SymbolKind::LocalVariable
                if scoped
                    && symbol.declaration.start < caret
                    && matches!(
                        context,
                        Context::Variable | Context::Expression | Context::Condition
                    ) =>
            {
                true
            }
            SymbolKind::Function
                if matches!(
                    context,
                    Context::Statement | Context::Expression | Context::Condition
                ) =>
            {
                if !source[range.end..line.range.end]
                    .trim_start()
                    .starts_with('(')
                {
                    name.push('(');
                }
                true
            }
            _ => false,
        };
        if wanted {
            let prefix_accepted = if context == Context::Option {
                name.starts_with(prefix)
            } else {
                starts_with(&name, prefix)
            };
            if prefix_accepted {
                if symbol.kind == SymbolKind::Function {
                    list.push_function(name, symbol_detail(symbol.kind));
                } else {
                    list.push(name, symbol_detail(symbol.kind));
                }
            }
        }
    }

    if matches!(context, Context::Expression | Context::Condition) {
        context_values(&doc, row, source, &mut list);
    }

    if context == Context::Command {
        for &(name, detail) in COMMAND_FIELDS {
            let suffix = &source[range.end..line.range.end];
            let insertion = if suffix.trim_start().starts_with(':') {
                name.to_string()
            } else {
                format!("{name}: ")
            };
            list.push(insertion, detail);
        }
    }
    let follows_if = doc
        .rows
        .iter()
        .rev()
        .find(|other| {
            other.line.code.start < row.line.code.start
                && other.parent == row.parent
                && !other.line.code.is_empty()
        })
        .is_some_and(|other| matches!(other.block, Some(Block::If | Block::ElseIf | Block::Then)));
    for signature in profile.patterns().matching_prefix(prefix) {
        let kind = signature.kind;
        if !accepts(context, kind) {
            continue;
        }
        let templates = signature.templates();
        let trigger = templates.iter().any(|entry| entry.text == "trigger");
        if (context == Context::Command) != trigger {
            continue;
        }
        for template in &templates {
            if !follows_if
                && (template.text.trim_end().eq_ignore_ascii_case("else")
                    || template.text.starts_with("else if "))
            {
                continue;
            }
            if list.full() {
                break;
            }
            let mut insertion = template.text.clone();
            let suffix = &source[range.end..line.range.end];
            if !template.unfinished
                && matches!(kind, K::Event | K::Structure | K::Section)
                && !suffix.trim_start().starts_with(':')
            {
                insertion.push(':');
            }
            if suffix.starts_with([' ', '\t']) {
                insertion.truncate(insertion.trim_end().len());
            }
            list.push(insertion, &signature.origin);
        }
        if list.full() {
            break;
        }
    }

    let function_insertion = if matches!(
        context,
        Context::Expression | Context::Condition | Context::Statement
    ) && doc.is_confirmed_code(row.parent)
    {
        let start = prefix
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
            .last()
            .map_or(caret, |(at, _)| range.start + at);
        let token_prefix = &source[start..caret];
        if (start == range.start
            || start == caret
            || source[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_whitespace() || c == '(' || c == ','))
            && (token_prefix.is_empty() || crate::document::identifier(token_prefix))
        {
            Some((
                start..range.end,
                token_prefix.to_owned(),
                !source[range.end..line.range.end]
                    .trim_start()
                    .starts_with('('),
            ))
        } else {
            None
        }
    } else {
        None
    };
    Some(Completion {
        function_insertion,
        range,
        prefix: prefix.into(),
        candidates: list.values,
    })
}

fn parameter_type_context(source: &str, row: &Row, caret: usize) -> Option<usize> {
    let line = &row.line;
    if row.parent.is_some() || !line.head(source).eq_ignore_ascii_case("function") {
        return None;
    }
    let mut level = 0usize;
    let mut typ = None;
    let mut previous_colon = false;
    for token in &line.tokens {
        if token.range.end > caret {
            break;
        }
        let text = &source[token.range.clone()];
        match text {
            "(" => {
                level += 1;
                typ = None;
            }
            ")" => {
                level = level.saturating_sub(1);
                typ = None;
            }
            "," | "=" if level == 1 => typ = None,
            ":" if level == 1 || previous_colon && level == 0 => typ = Some(token.range.end),
            _ => {}
        }
        previous_colon = text == ":";
    }
    let start = typ?;
    let prefix = source.get(start..caret)?;
    if prefix.contains(['(', ')', '[', ']', '=', '"', '{', ':']) {
        return None;
    }
    Some(caret - prefix.trim_start_matches([' ', '\t']).len())
}

fn expression_context(
    source: &str,
    row: &Row,
    doc: &Document,
    caret: usize,
    profile: &Profile,
) -> Option<(Context, usize)> {
    if row.parent.is_none() || doc.parent_kind(row) == Some(Block::Command) {
        return None;
    }
    let line = &row.line;
    let head = line.head(source);
    let first = line.first()?;
    let token_text = |at: usize| &source[line.tokens[at].range.clone()];
    let argument = if head.eq_ignore_ascii_case("if") || head.eq_ignore_ascii_case("while") {
        Some((Context::Condition, first.range.end))
    } else if head.eq_ignore_ascii_case("else")
        && line
            .tokens
            .get(1)
            .is_some_and(|token| source[token.range.clone()].eq_ignore_ascii_case("if"))
    {
        Some((Context::Condition, line.tokens[1].range.end))
    } else if head.eq_ignore_ascii_case("set")
        && line.tokens.get(2).is_some_and(|token| {
            token_text(2).eq_ignore_ascii_case("to") && token.range.end < caret
        })
    {
        Some((Context::Expression, line.tokens[2].range.end))
    } else {
        let before = source.get(line.code.start..caret)?;
        // Для неизвестных расширений предлагаем выражение только после
        // литерального префикса зарегистрированного эффекта/секции.
        profile
            .patterns()
            .matching_head(before)
            .into_iter()
            .filter(|sig| matches!(sig.kind, K::Effect | K::Section))
            .flat_map(|sig| sig.templates())
            .filter(|t| t.unfinished && t.text.ends_with(' ') && starts_with(before, &t.text))
            .map(|t| {
                (
                    Context::Expression,
                    line.code.start + t.text.trim_end().len(),
                )
            })
            .max_by_key(|(_, end)| *end)
    }?;
    let start = argument.1;
    if caret <= start || !source.as_bytes()[start].is_ascii_whitespace() {
        return None;
    }
    let input = &source[start..caret];
    let whitespace = input.len() - input.trim_start_matches([' ', '\t']).len();
    Some((argument.0, start + whitespace))
}

const COMMAND_FIELDS: &[(&str, &str)] = &[
    ("description", "Описание команды"),
    ("usage", "Формат вызова команды"),
    ("permission", "Право доступа"),
    ("permission message", "Сообщение при отсутствии права"),
    ("aliases", "Дополнительные имена команды"),
    ("executable by", "Кто может выполнить команду"),
    ("cooldown", "Пауза между запусками команды"),
    ("cooldown message", "Сообщение при действующей паузе"),
    ("cooldown bypass", "Право обхода паузы"),
];

fn accepts(context: Context, kind: K) -> bool {
    match context {
        Context::Root => matches!(kind, K::Event | K::Structure),
        Context::Command => kind == K::Section,
        Context::Statement => matches!(kind, K::Effect | K::Section),
        Context::Condition => matches!(kind, K::Condition | K::Expression | K::Function),
        Context::Expression => matches!(kind, K::Expression | K::Function),
        Context::Type => kind == K::Type,
        Context::Option | Context::Variable => false,
    }
}

fn context_values(doc: &Document, row: &Row, source: &str, list: &mut CandidateList<'_>) {
    let mut at = row.parent;
    let mut nearest_loop = true;
    while let Some(index) = at {
        let ancestor = &doc.rows[index];
        let value = &source[ancestor.line.code.clone()];
        if ancestor.block == Some(Block::Loop) && nearest_loop {
            // while не создаёт значение итерации. Не угадываем тип
            // произвольного выражения или коллекции аддона.
            let words = words_without_section(value);
            if words.first().is_some_and(|word| word == "loop") {
                nearest_loop = false;
                if matches!(words.as_slice(), [_, n, times] if n.parse::<u64>().is_ok() && times == "times")
                {
                    list.push("loop-number".into(), "Номер итерации");
                } else if matches!(words.as_slice(), [_, all, players] if all == "all" && players == "players")
                {
                    list.push("loop-player".into(), "Текущий игрок цикла");
                } else if words.get(1).is_some_and(|word| word.ends_with("::*}")) {
                    list.push("loop-index".into(), "Текущий индекс списка");
                    list.push("loop-value".into(), "Текущее значение списка");
                }
            }
        }
        match words_without_section(value).as_slice() {
            [on, event] if on == "on" && matches!(event.as_str(), "join" | "quit") => {
                list.push("player".into(), "Игрок события");
                list.push("event-player".into(), "Игрок события");
            }
            [on, player, event]
                if on == "on"
                    && player == "player"
                    && matches!(event.as_str(), "join" | "quit") =>
            {
                list.push("player".into(), "Игрок события");
                list.push("event-player".into(), "Игрок события");
            }
            _ => {}
        }
        at = ancestor.parent;
    }
}

fn words_without_section(text: &str) -> Vec<String> {
    text.trim_end_matches(':')
        .split_ascii_whitespace()
        .take(5)
        .map(str::to_ascii_lowercase)
        .collect()
}

struct CandidateList<'a> {
    prefix: &'a str,
    seen: HashSet<String>,
    values: Vec<Candidate>,
}

impl<'a> CandidateList<'a> {
    fn new(prefix: &'a str) -> Self {
        Self {
            prefix,
            seen: HashSet::new(),
            values: Vec::new(),
        }
    }

    fn full(&self) -> bool {
        self.values.len() >= MAX_SUGGESTIONS
    }

    fn push(&mut self, value: String, detail: &str) {
        let identity = value.to_ascii_lowercase();
        self.push_with_identity(value, detail, identity);
    }

    fn push_function(&mut self, value: String, detail: &str) {
        let identity = value.clone();
        self.push_with_identity(value, detail, identity);
    }

    fn push_with_identity(&mut self, value: String, detail: &str, identity: String) {
        if self.full()
            || value.trim().is_empty()
            || value.chars().any(char::is_control)
            || !starts_with(&value, self.prefix)
            || !self.seen.insert(identity)
        {
            return;
        }
        self.values.push(Candidate {
            label: value.clone(),
            insert: value,
            detail: detail.into(),
        });
    }
}

fn starts_with(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

#[cfg(test)]
mod tests {
    use crate::{CatalogBuilder, CatalogSource, DefinitionKind, Profile};

    use super::complete;

    #[test]
    fn exact_replacement_completes_mid_word_and_preserves_colon_comments() {
        let src = "on join: # note";
        let result = complete(src, 5, &Profile::default()).unwrap();
        assert_eq!(result.prefix, "on jo");
        assert_eq!(&src[result.range.clone()], "on join");
        assert!(
            result
                .candidates
                .iter()
                .any(|entry| entry.insert == "on join")
        );
        assert!(complete(src, src.len(), &Profile::default()).is_none());
    }

    #[test]
    fn real_catalog_only_for_selected_profile() {
        let mut catalog = CatalogBuilder::default();
        let origin = CatalogSource::new("Example", "3.2").unwrap();
        assert!(catalog.add_declaration(
            &origin,
            DefinitionKind::Effect,
            "paint (stone|dirt)",
            "Paint",
            "Synthetic"
        ));
        let profile = Profile::from_installed("2.12", [("Example".into(), "3.2".into())])
            .with_catalog(catalog.finish());
        let src = "on join:\n  paint d";
        let selected = complete(src, src.len(), &profile).unwrap();
        assert_eq!(selected.candidates[0].insert, "paint dirt");
        assert_eq!(selected.candidates[0].detail, "Example 3.2");
        assert!(
            complete(src, src.len(), &Profile::default())
                .unwrap()
                .candidates
                .is_empty()
        );
    }

    #[test]
    fn prefills_local_names_without_changing_unicode_suffix_or_other_scope() {
        let src =
            "options:\n  лес: да\non join:\n  set {_счёт} to 1\n  send {_с}\non quit:\n  send {_с}";
        let caret = src.find("{_с}").unwrap() + "{_с".len();
        let result = complete(src, caret, &Profile::default()).unwrap();
        assert_eq!(result.prefix, "{_с");
        assert_eq!(&src[result.range.clone()], "{_с}");
        assert!(
            result
                .candidates
                .iter()
                .any(|entry| entry.insert == "{_счёт}")
        );
        let caret = src.rfind("{_с}").unwrap() + "{_с".len();
        assert!(
            complete(src, caret, &Profile::default())
                .unwrap()
                .candidates
                .is_empty()
        );
    }

    #[test]
    fn event_loop_values_are_contextual() {
        let profile = Profile::default();
        let src = "on join:\n  loop all players:\n    send loop-p\n  send loop-p\non quit:\n  while true:\n    send loop-p";
        let first = src.find("loop-p").unwrap() + "loop-p".len();
        let outside = src[first..].find("loop-p").unwrap() + first + "loop-p".len();
        let while_loop = src.len();
        assert!(
            complete(src, first, &profile)
                .unwrap()
                .candidates
                .iter()
                .any(|entry| entry.insert == "loop-player")
        );
        assert!(
            complete(src, outside, &profile)
                .unwrap()
                .candidates
                .is_empty()
        );
        assert!(
            complete(src, while_loop, &profile)
                .unwrap()
                .candidates
                .is_empty()
        );
    }

    #[test]
    fn completion_inside_interpolation_does_not_replace_literal() {
        let source = "on join:\n  send \"до %pla% после\"";
        let caret = source.find("%pla").unwrap() + "%pla".len();
        let data = complete(source, caret, &Profile::default()).unwrap();
        assert_eq!(&source[data.range], "pla");
        assert!(data.candidates.iter().any(|entry| entry.insert == "player"));
    }

    #[test]
    fn types_are_suggested_in_signatures_instead_of_event_keywords() {
        let source = "function hello(name: pl):";
        let caret = source.find("pl").unwrap() + 2;
        let result = complete(source, caret, &Profile::default()).unwrap();
        assert_eq!(&source[result.range], "pl");
        assert!(
            result
                .candidates
                .iter()
                .any(|entry| entry.insert == "player")
        );
        assert!(
            !result
                .candidates
                .iter()
                .any(|entry| entry.insert.starts_with("on "))
        );
    }

    #[test]
    fn no_suggestions_inside_literal_or_no_code_zone() {
        let src = "on join:\n  send \"player\" # note";
        let at = src.find("player").unwrap() + 2;
        assert!(complete(src, at, &Profile::default()).is_none());
        assert!(complete(src, src.len(), &Profile::default()).is_none());
    }
}
