//! Семантические факты текущего скрипта. Вход — снимок, не каталог сервера.
//! Незнакомые выражения сохраняют неизвестный тип, а не угадывают перегрузку.
use std::ops::Range;

use crate::{
    MAX_LEVEL, Profile,
    document::{Block, Document, function_head, identifier},
    lexer::{Line, Token, TokenKind, lex_line},
};
use msstudio_extensions::language as wire;

fn known_policy(profile: &Profile) -> Option<wire::FunctionPolicy> {
    let (major, remainder) = profile.version()?.split_once('.')?;
    let major = major.parse::<u16>().ok()?;
    let minor = remainder
        .split(['.', '-', '+'])
        .next()?
        .parse::<u16>()
        .ok()?;
    Some(wire::FunctionPolicy {
        local: (major, minor) >= (2, 7),
        overloads: (major, minor) >= (2, 12),
    })
}

pub(crate) fn policy(profile: &Profile) -> wire::FunctionPolicy {
    known_policy(profile).unwrap_or_default()
}

pub fn document_symbols(source: &str, profile: &Profile) -> wire::DocumentSymbols {
    let doc = Document::for_profile(source, profile);
    let known = known_policy(profile);
    let mut facts = wire::DocumentSymbols {
        policy: known.unwrap_or_default(),
        declarations_complete: !doc.limited && !doc.uncertain_block_comments,
        complete: !doc.limited && !doc.uncertain_block_comments && doc.diagnostics.is_empty(),
        ..Default::default()
    };
    for (line_number, row) in doc.rows.iter().enumerate() {
        let line = &row.line;
        let root = row.parent.is_none() && line.indent.is_empty();
        let header = root && function_head(source, line, facts.policy.local).is_some();
        let dynamic_root = root && line.first().is_some_and(|t| t.kind == TokenKind::Option);
        // Неподтверждённая версия не означает старую: возможно, декларация
        // local затеняет одноимённую глобальную функцию. Не объявляем её
        // доступной или недоступной до уточнения версии.
        let uncertain_local =
            root && known.is_none() && function_head(source, line, true) == Some(1);
        if dynamic_root || uncertain_local || header && (!row.structural || row.continuation) {
            facts.declarations_complete = false;
            facts.complete = false;
        }
        if !row.structural || row.continuation {
            facts.complete = false;
            continue;
        }
        if header {
            if facts.declarations.len() == wire::MAX_FUNCTION_DECLARATIONS {
                facts.declarations_complete = false;
                facts.complete = false;
            } else if let Some(declaration) = declaration(source, line, facts.policy) {
                facts.declarations.push(declaration);
            } else {
                facts.declarations_complete = false;
                facts.complete = false;
            }
        } else if doc.is_confirmed_code(row.parent)
            && !doc.parent_kind(row).is_some_and(Block::data)
        {
            let start = facts.calls.len();
            calls_in(source, line, profile, 0, &mut facts);
            // Упорядочиваем вложенные подстановки, затем одним проходом по
            // строке переводим байты в колонки без копирования исходного текста.
            let new_calls = &mut facts.calls[start..];
            new_calls.sort_by_key(|call| call.range.start);
            let mut last = line.range.start;
            let mut column = 0;
            for call in new_calls {
                let at = call.range.start as usize;
                column += source[last..at].chars().count() as u32;
                last = at;
                call.line = line_number as u32;
                call.column = column;
            }
        }
    }
    facts
}

fn value<'a>(source: &'a str, token: &Token) -> &'a str {
    &source[token.range.clone()]
}

fn matches_brackets(source: &str, tokens: &[Token]) -> Option<Vec<usize>> {
    let mut ends = vec![0; tokens.len()];
    let mut stack = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        match value(source, token) {
            "(" | "[" => {
                if stack.len() >= MAX_LEVEL {
                    return None;
                }
                stack.push(at);
            }
            close @ (")" | "]") => {
                let start = stack.pop()?;
                if (value(source, &tokens[start]) == "(") != (close == ")") {
                    return None;
                }
                ends[start] = at;
            }
            _ => {}
        }
    }
    stack.is_empty().then_some(ends)
}

fn arguments(
    source: &str,
    tokens: &[Token],
    ends: &[usize],
    open: usize,
) -> Option<Vec<Range<usize>>> {
    let close = *ends.get(open)?;
    let mut out = Vec::new();
    let mut start = open + 1;
    let mut at = start;
    if start == close {
        return Some(out);
    }
    while at <= close {
        if at == close || value(source, &tokens[at]) == "," {
            if at == start || out.len() >= wire::MAX_FUNCTION_PARAMETERS {
                return None;
            }
            out.push(start..at);
            start = at + 1;
        } else if ends[at] > at {
            at = ends[at];
        }
        at += 1;
    }
    Some(out)
}

fn normalized_type(raw: &str) -> (String, bool) {
    let (canonical, multiple) = match raw.to_ascii_lowercase().as_str() {
        "text" | "string" => ("string", false),
        "texts" | "strings" => ("string", true),
        "numbers" => ("number", true),
        "integers" => ("integer", true),
        "booleans" => ("boolean", true),
        "players" => ("player", true),
        "objects" => ("object", true),
        "items" => ("item", true),
        "locations" => ("location", true),
        "worlds" => ("world", true),
        _ => return (raw.to_ascii_lowercase(), false),
    };
    (canonical.into(), multiple)
}

fn declaration(
    source: &str,
    line: &Line,
    policy: wire::FunctionPolicy,
) -> Option<wire::FunctionDeclaration> {
    let tokens = &line.tokens;
    let head = function_head(source, line, policy.local)?;
    let name_token = tokens.get(head + 1)?;
    let name = value(source, name_token);
    let open = head + 2;
    if !line.section()
        || !identifier(name)
        || name.len() > wire::MAX_FUNCTION_NAME
        || value(source, tokens.get(open)?) != "("
    {
        return None;
    }
    // Исходный заголовок Skript (после возможных options) отдельно сверяется с
    // case-sensitive SIGNATURE_PATTERN; не публикуем видимость несуществующей функции.
    let before_name = &source[line.code.start..name_token.range.start];
    if before_name
        != if head == 0 {
            "function "
        } else {
            "local function "
        }
        || tokens[open].range.start != name_token.range.end
    {
        return None;
    }
    let ends = matches_brackets(source, tokens)?;
    let mut parameters = Vec::new();
    let mut signature = String::new();
    signature.push_str(name);
    signature.push('(');
    for range in arguments(source, tokens, &ends, open)? {
        let arg = &tokens[range];
        let parameter = value(source, arg.first()?);
        if !identifier(parameter) || arg.get(1)?.kind != TokenKind::Colon {
            return None;
        }
        let default = arg.iter().position(|t| value(source, t) == "=");
        let type_words = arg.get(2..default.unwrap_or(arg.len()))?;
        if type_words.is_empty() || type_words.iter().any(|t| t.kind != TokenKind::Word) {
            return None;
        }
        let raw = type_words
            .iter()
            .map(|t| value(source, t))
            .collect::<Vec<_>>()
            .join(" ");
        if raw.len() > wire::MAX_FUNCTION_TYPE
            || raw.chars().any(char::is_control)
            || default.is_some_and(|at| at + 1 >= arg.len())
        {
            return None;
        }
        if !parameters.is_empty() {
            signature.push_str(", ");
        }
        signature.push_str(parameter);
        signature.push_str(": ");
        signature.push_str(&raw);
        if default.is_some() {
            signature.push_str(" = …");
        }
        let (kind, multiple) = normalized_type(&raw);
        parameters.push(wire::FunctionParameter {
            kind,
            multiple,
            optional: default.is_some(),
        });
    }
    signature.push(')');
    let tail = &tokens[ends[open] + 1..tokens.len() - 1];
    if !tail.is_empty() {
        let words = if let [first, second, words @ ..] = tail
            && first.kind == TokenKind::Colon
            && second.kind == TokenKind::Colon
            && first.range.end == second.range.start
        {
            words
        } else if value(source, &tail[0]) == "returns" {
            &tail[1..]
        } else {
            return None;
        };
        if words.is_empty() || words.iter().any(|t| t.kind != TokenKind::Word) {
            return None;
        }
        signature.push_str(" :: ");
        signature.push_str(
            &words
                .iter()
                .map(|t| value(source, t))
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    if signature.len() > wire::MAX_FUNCTION_SIGNATURE || signature.chars().any(char::is_control) {
        return None;
    }
    Some(wire::FunctionDeclaration {
        name: name.into(),
        range: wire::Span::from_bytes(name_token.range.clone())?,
        local: head != 0,
        parameters,
        signature,
    })
}

fn calls_in(
    source: &str,
    line: &Line,
    profile: &Profile,
    depth: usize,
    facts: &mut wire::DocumentSymbols,
) {
    if depth >= MAX_LEVEL {
        facts.complete = false;
        return;
    }
    let tokens = &line.tokens;
    let has_call = tokens
        .windows(2)
        .any(|p| p[0].kind == TokenKind::Word && value(source, &p[1]) == "(");
    let mut ends = None;
    if has_call {
        ends = matches_brackets(source, tokens);
        if ends.is_none() {
            facts.complete = false;
        }
    }
    for (index, token) in tokens.iter().enumerate() {
        if facts.calls.len() == wire::MAX_FUNCTION_CALLS {
            facts.complete = false;
            break;
        }
        let name = value(source, token);
        if token.kind == TokenKind::Word
            && identifier(name)
            && name.len() <= wire::MAX_FUNCTION_NAME
            && tokens.get(index + 1).is_some_and(|next| {
                value(source, next) == "(" && token.range.end == next.range.start
            })
        {
            let Some(parts) = ends
                .as_ref()
                .and_then(|e| arguments(source, tokens, e, index + 1))
            else {
                facts.complete = false;
                continue;
            };
            // Опция разворачивается до синтаксического разбора; списки с and/or
            // могут быть перепарсены Skript как несколько аргументов. Здесь нельзя
            // считать число аргументов доказанным и выбирать по нему перегрузку.
            let ends = ends.as_ref().expect("скобки подтверждены");
            if parts.iter().any(|range| {
                let mut at = range.start;
                while at < range.end {
                    let t = &tokens[at];
                    if t.kind == TokenKind::Option
                        || t.kind == TokenKind::Word
                            && ["and", "or", "nor"]
                                .iter()
                                .any(|word| value(source, t).eq_ignore_ascii_case(word))
                    {
                        return true;
                    }
                    at = ends[at].max(at) + 1;
                }
                false
            }) {
                facts.complete = false;
                continue;
            }
            let arguments = parts
                .iter()
                .map(|r| {
                    let arg = &tokens[r.clone()];
                    match arg {
                        [t] if t.kind == TokenKind::Quoted => "string",
                        [t] if t.kind == TokenKind::Number => "number",
                        [t] if matches!(value(source, t), "true" | "false") => "boolean",
                        _ => "",
                    }
                    .to_owned()
                })
                .collect();
            facts.calls.push(wire::FunctionCall {
                name: name.into(),
                range: wire::Span::from_bytes(token.range.clone()).expect("ограничение документа"),
                arguments,
                line: 0,
                column: 0,
            });
        }
        // Лексер уже выделил тело %…%; за его пределами текст строки не код.
        // Среди вложенных интервалов берём только внешние (остальные разберёт рекурсия).
        if token.interpolations.len() >= 24 {
            // Лексер ограничивает число интервалов для одной строки.
            facts.complete = false;
        }
        let mut ranges: Vec<_> = token.interpolations.iter().collect();
        ranges.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
        let mut end = 0;
        for range in ranges {
            if range.start < end {
                continue;
            }
            end = range.end;
            if let Some(inner) = lex_line(source, range.clone(), profile.line_dialect()) {
                calls_in(source, &inner, profile, depth + 1, facts);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use msstudio_extensions::language::{
        Operation, Output, Request, Response, Snapshot, resolve_function,
    };

    fn indexed(source: &str, version: &str) -> wire::DocumentSymbols {
        let profile = Profile::from_installed(version, []);
        let facts = document_symbols(source, &profile);
        let source_request = Request {
            api_version: wire::API_VERSION,
            source: source.into(),
            snapshot: Snapshot {
                request: 1,
                document: 2,
                context: 3,
            },
            operation: Operation::IndexDocument,
            profile: None,
        };
        let response = Response {
            api_version: wire::API_VERSION,
            snapshot: source_request.snapshot,
            output: Output::Symbols(facts.clone()),
        };
        response
            .validate(&source_request)
            .expect("координаты каждого имени и UTF-8 границы");
        facts
    }

    #[test]
    fn signatures_are_bounded_data_not_defaults_or_other_source() {
        let facts = indexed(
            "function launch(target: player, message: text = \"личное\") :: boolean:\n  return true\n",
            "2.12.0",
        );
        assert!(facts.complete);
        let [f] = &facts.declarations[..] else {
            panic!("объявление")
        };
        assert_eq!(
            f.signature,
            "launch(target: player, message: text = …) :: boolean"
        );
        assert_eq!(f.parameters[1].kind, "string");
        assert!(f.parameters[1].optional);
        assert!(facts.calls.is_empty());
    }

    #[test]
    fn quotes_comments_imports_and_reflect_are_not_calls_but_interpolations_are() {
        let src = concat!(
            "import:\r\n  sample.Package\r\n",
            "options:\r\n  example: ignored()\r\n",
            "on join:\r\n  send \"ёж outer() %real(nested(3))%\" # nope()\r\n",
            "  SomeClass.method()\r\n  real(5)\r\n"
        );
        let facts = indexed(src, "2.12.0");
        let result: Vec<_> = facts
            .calls
            .iter()
            .map(|c| (c.name.as_str(), c.line, c.column))
            .collect();
        assert_eq!(result, [("real", 5, 20), ("nested", 5, 25), ("real", 7, 2)]);
        assert_eq!(facts.calls[1].arguments, ["number"]);
    }

    #[test]
    fn local_scope_is_versioned_and_never_leaks_to_neighbor() {
        let local = "local function paint(x: number):\n  stop\non join:\n  paint(1)\n";
        assert!(indexed(local, "2.6.4").declarations.is_empty());
        let a = indexed(local, "2.8.3");
        let b = indexed(
            "function paint(x: number):\n  stop\non join:\n  paint(1)",
            "2.8.3",
        );
        let defs = [("A", &a.declarations[0]), ("B", &b.declarations[0])];
        assert_eq!(resolve_function(&a.calls[0], &defs, "A", a.policy), Some(0));
        assert_eq!(resolve_function(&b.calls[0], &defs, "B", b.policy), Some(1));
        assert_eq!(
            resolve_function(&a.calls[0], &defs[..1], "C", a.policy),
            None
        );
    }

    #[test]
    fn unknown_version_does_not_invent_global_target_when_local_may_exist() {
        let source = "local function pick():\n  stop\non join:\n  pick()";
        let global = "function pick():\n  stop";
        for version in ["", "unknown", "custom-build", "2-6"] {
            let facts = indexed(source, version);
            let other = indexed(global, version);
            assert!(facts.declarations.is_empty());
            assert!(!facts.complete);
            assert!(!facts.declarations_complete);
            assert_eq!(facts.calls.len(), 1);
            assert!(other.declarations_complete);
            // Без неподтверждённой локальной декларации обычная глобальная
            // ссылка остаётся разрешимой и в проекте с неизвестной версией.
            let ordinary = indexed("on join:\n  pick()", version);
            assert!(ordinary.declarations_complete);
            let defs = [("global", &other.declarations[0])];
            assert_eq!(
                resolve_function(&ordinary.calls[0], &defs, "caller", ordinary.policy),
                Some(0)
            );
            let duplicates = [("A", &other.declarations[0]), ("B", &other.declarations[0])];
            assert_eq!(
                resolve_function(&ordinary.calls[0], &duplicates, "caller", ordinary.policy),
                None
            );
        }
        // В установленной версии до 2.7 local действительно не поддержан.
        assert!(indexed(source, "2.6.4").declarations_complete);
        // В подтверждённой современной версии локальная цель доступна только здесь.
        let local = indexed(source, "2.8.3");
        assert!(local.declarations_complete);
        assert!(local.declarations[0].local);
    }

    #[test]
    fn both_return_type_spellings_and_header_boundaries() {
        let facts = indexed(
            "function one() returns number:\n  stop\nlocal function two() :: number:\n  stop",
            "2.12.0",
        );
        assert!(facts.complete);
        assert_eq!(facts.declarations.len(), 2);
        assert_eq!(facts.declarations[0].signature, "one() :: number");
        assert!(facts.declarations[1].local);
        let invalid = indexed("function separate ():\n  stop", "2.12.0");
        assert!(!invalid.complete);
        assert!(invalid.declarations.is_empty());
    }

    #[test]
    fn overloads_require_evidence_and_respect_case() {
        let src = concat!(
            "function act(value: number):\n  stop\nfunction act(value: text):\n  stop\n",
            "on join:\n  act(42)\n  act(\"yes\")\n  act({_x})\n  Act(0)\n"
        );
        let facts = indexed(src, "2.12.0");
        let defs = [("A", &facts.declarations[0]), ("B", &facts.declarations[1])];
        let resolved: Vec<_> = facts
            .calls
            .iter()
            .map(|c| resolve_function(c, &defs, "C", facts.policy))
            .collect();
        assert_eq!(resolved, [Some(0), Some(1), None, None]);
        let old = indexed(src, "2.11.0");
        assert_eq!(
            resolve_function(&old.calls[0], &defs, "C", old.policy),
            None
        );
    }

    #[test]
    fn arity_before_and_after_overloads_and_list_expansion() {
        let src = concat!(
            "local function act(x: number):\n  stop\nfunction act(x: number, y: number):\n  stop\n",
            "function batch(xs: numbers):\n  stop\non join:\n  act(1, 2)\n  batch(1, 2, 3)\n"
        );
        let a = indexed(src, "2.12.0");
        let defs = [
            ("A", &a.declarations[0]),
            ("B", &a.declarations[1]),
            ("B", &a.declarations[2]),
        ];
        assert_eq!(resolve_function(&a.calls[0], &defs, "A", a.policy), Some(1));
        assert_eq!(resolve_function(&a.calls[1], &defs, "A", a.policy), Some(2));
        let old = indexed(src, "2.11.0");
        assert_eq!(
            resolve_function(&old.calls[0], &defs, "A", old.policy),
            None
        );
    }

    #[test]
    fn coercion_is_not_guessed_and_default_does_not_break_overload_ties() {
        let src = concat!(
            "local function choose(x: player):\n  stop\nfunction choose(x: number):\n  stop\n",
            "function size(n: number):\n  stop\nfunction size(n: number, x: number = 0):\n  stop\n",
            "on join:\n  choose(42)\n  choose({_player})\n  size(1)\n"
        );
        let facts = indexed(src, "2.12.0");
        let defs = [
            ("A", &facts.declarations[0]),
            ("B", &facts.declarations[1]),
            ("B", &facts.declarations[2]),
            ("B", &facts.declarations[3]),
        ];
        for call in &facts.calls {
            assert_eq!(resolve_function(call, &defs, "A", facts.policy), None);
        }
    }

    #[test]
    fn unrelated_broken_body_is_not_a_missing_declaration() {
        let facts = indexed(
            "function fine():\n  send \"unterminated\non join:\n  outside()",
            "2.12.0",
        );
        assert!(!facts.complete);
        assert!(facts.declarations_complete);
        assert_eq!(facts.declarations[0].name, "fine");
        assert_eq!(facts.calls[0].name, "outside");
    }

    #[test]
    fn malformed_dynamic_headers_never_become_definitions() {
        let facts = indexed("function {@name}(x: number):\n  stop", "2.12.0");
        assert!(!facts.complete);
        assert!(!facts.declarations_complete);
        assert!(facts.declarations.is_empty());
    }
}
