//! Уточнение лексем и диагностики грамматики cmd.exe, не эмуляция оболочки.

use std::ops::Range;

use tree_sitter::Node;

use crate::syntax::HighlightError;

use super::{
    ScriptDiagnosticKind, ScriptDiagnosticReason as R,
    ScriptHighlightKind::{Escape, Keyword, Variable},
    inspection::{Spans, first_character, highlight},
};

pub(super) fn diagnostic(
    source: &str,
    range: Range<usize>,
) -> (ScriptDiagnosticKind, Range<usize>, Option<R>) {
    use ScriptDiagnosticKind::{Syntax, Uncertain};
    // Не объявляем любой ERROR ошибкой cmd.exe: подстановка может изменить
    // синтаксис, а грамматика покрывает не все допустимые формы. Красная
    // диагностика только для узкого, доказуемого поднабора у конца файла.
    let Some(prefix) = source.get(..range.start) else {
        return (Uncertain, 0..0, None);
    };
    let start = prefix.rfind('\n').map_or(0, |at| at + 1);
    let tail = source[start..].trim_end();
    let line = tail.lines().next().unwrap_or("").trim();
    let unambiguous = !tail.contains(['%', '!', '^', '"'])
        && (start == 0 || !source[..start].trim_end().ends_with('^'));
    if unambiguous {
        let line = line.strip_prefix('@').unwrap_or(line).trim_start();
        let mut words = line.split_ascii_whitespace();
        let head = words.next().unwrap_or_default();
        let if_prefix = head.eq_ignore_ascii_case("if");
        let mut operand = words.next().unwrap_or_default();
        if operand.eq_ignore_ascii_case("not") {
            operand = words.next().unwrap_or_default();
        }
        let unary_condition = ["exist", "defined", "errorlevel"]
            .iter()
            .any(|keyword| operand.eq_ignore_ascii_case(keyword));
        let argument = words.next();
        let incomplete_if = if_prefix
            && (operand.is_empty() || unary_condition && argument.is_none())
            && !tail.contains('\n');
        // Не принимаем любое '(' после IF за открытие блока: оно может быть
        // аргументом ECHO или другой неподдержанной формой условия cmd.exe.
        let group_open = if_prefix
            && unary_condition
            && argument.is_some_and(|arg| !arg.contains(['(', ')', '|', '&', '<', '>']))
            && words.next() == Some("(")
            && words.next().is_none()
            && !tail.contains(')');
        let unfinished_pipe = !tail.contains('\n')
            && !head.eq_ignore_ascii_case("rem")
            && !head.starts_with(':')
            && tail.ends_with('|');
        if group_open {
            let at = start + tail.lines().next().unwrap_or("").trim_end().len() - 1;
            return (Syntax, at..at + 1, Some(R::BatchUnclosedIfGroup));
        }
        let end = start + tail.len();
        if unfinished_pipe {
            return (Syntax, end - 1..end, Some(R::BatchUnfinishedPipe));
        }
        if incomplete_if {
            return (Syntax, end..end, Some(R::BatchIncompleteIf));
        }
    }
    (Uncertain, first_character(source, range), None)
}

pub(super) fn inspect(node: Node<'_>, text: &str, spans: &mut Spans) -> Result<(), HighlightError> {
    let offset = node.start_byte();
    match node.kind() {
        "echo_off" => leading_keywords(text, offset, &["echo", "off", "on"], spans)?,
        "if_stmt" => {
            let mut prefix = Prefix::new(text, offset);
            if prefix.keyword(&["if"], spans)? {
                prefix.keyword(&["/i"], spans)?;
                prefix.keyword(&["not"], spans)?;
                prefix.keyword(&["exist", "defined", "errorlevel"], spans)?;
            }
        }
        "else_clause" => leading_keywords(text, offset, &["else"], spans)?,
        "setlocal_stmt" => leading_keywords(
            text,
            offset,
            &[
                "setlocal",
                "enabledelayedexpansion",
                "disabledelayedexpansion",
                "enableextensions",
                "disableextensions",
            ],
            spans,
        )?,
        "endlocal_stmt" => leading_keywords(text, offset, &["endlocal"], spans)?,
        "goto_stmt" => leading_keywords(text, offset, &["goto"], spans)?,
        "call_stmt" => leading_keywords(text, offset, &["call"], spans)?,
        "exit_stmt" => leading_keywords(text, offset, &["exit", "/b"], spans)?,
        "for_stmt" => {
            leading_keywords(text, offset, &["for"], spans)?;
            for_keywords(node, text, spans)?;
        }
        "for_options" => {
            leading_keywords(text, offset, &["/d", "/r", "/l", "/f"], spans)?;
        }
        "string" => embedded(text, offset, false, spans)?,
        "argument_value" | "assignment_literal" | "for_set_literal" | "redirect_target" => {
            let quoted = node
                .parent()
                .is_some_and(|parent| parent.kind() == "quoted_assignment_value");
            embedded(text, offset, !quoted, spans)?;
        }
        _ => {}
    }
    Ok(())
}

/// Ключевые слова cmd.exe в этой грамматике — скрытые regexp-токены:
/// берём только доказанную голову распознанного узла, не тело statement.
fn leading_keywords(
    text: &str,
    offset: usize,
    expected: &[&str],
    spans: &mut Spans,
) -> Result<(), HighlightError> {
    let mut prefix = Prefix::new(text, offset);
    for _ in expected {
        if !prefix.keyword(expected, spans)? {
            break;
        }
    }
    Ok(())
}

struct Prefix<'a> {
    remaining: &'a str,
    offset: usize,
}

impl<'a> Prefix<'a> {
    fn new(text: &'a str, offset: usize) -> Self {
        let remaining = text.strip_prefix('@').unwrap_or(text);
        Self {
            remaining,
            offset: offset + text.len() - remaining.len(),
        }
    }

    fn keyword(&mut self, expected: &[&str], spans: &mut Spans) -> Result<bool, HighlightError> {
        let trimmed = self.remaining.trim_ascii_start();
        let Some(word) = trimmed.split_ascii_whitespace().next() else {
            return Ok(false);
        };
        if !expected
            .iter()
            .any(|keyword| word.eq_ignore_ascii_case(keyword))
        {
            return Ok(false);
        }
        let start = self.offset + self.remaining.len() - trimmed.len();
        let end = start + word.len();
        highlight(spans, start..end, Keyword)?;
        self.remaining = &trimmed[word.len()..];
        self.offset = end;
        Ok(true)
    }
}

fn for_keywords(node: Node<'_>, text: &str, spans: &mut Spans) -> Result<(), HighlightError> {
    for child in node.children(&mut node.walk()) {
        let end = child.end_byte();
        let Some(rest) = text.get(end - node.start_byte()..) else {
            continue;
        };
        match child.kind() {
            "for_variable" => leading_keywords(rest, end, &["in"], spans)?,
            ")" => {
                leading_keywords(rest, end, &["do"], spans)?;
                break;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Batch допускает %VAR% в кавычках и в середине аргумента, однако эти
/// лексемы в грамматике непрозрачны. Ищем лишь однозначные краткие формы;
/// значения и условия раскрытия никогда не вычисляем.
fn embedded(
    text: &str,
    offset: usize,
    caret_escapes: bool,
    spans: &mut Spans,
) -> Result<(), HighlightError> {
    let bytes = text.as_bytes();
    let mut at = 0;
    while let Some(&symbol) = bytes.get(at) {
        let tail = &bytes[at..];
        if matches!(symbol, b'%' | b'!')
            && let Some(width) = variable_width(tail)
        {
            highlight(spans, offset + at..offset + at + width, Variable)?;
            at += width;
        } else if caret_escapes
            && symbol == b'^'
            && bytes.get(at + 1).is_some_and(|ch| {
                matches!(ch, b'&' | b'|' | b'<' | b'>' | b'^' | b'(' | b')' | b'"')
            })
        {
            highlight(spans, offset + at..offset + at + 2, Escape)?;
            at += 2;
        } else {
            at += 1;
        }
    }
    Ok(())
}

fn variable_width(tail: &[u8]) -> Option<usize> {
    match tail {
        [b'%', b'%', args @ ..] => positional(args, u8::is_ascii_alphabetic).map(|len| 2 + len),
        [b'%', arg, ..] if arg.is_ascii_digit() || *arg == b'*' => Some(2),
        [b'%', b'~', ..] => positional(&tail[1..], u8::is_ascii_digit).map(|len| 1 + len),
        [delimiter @ (b'%' | b'!'), name @ ..] => {
            if !name
                .first()
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
            {
                return None;
            }
            let len = name
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$'))
                .count();
            (name.get(len) == Some(delimiter)).then_some(2 + len)
        }
        _ => None,
    }
}

fn positional(args: &[u8], argument: impl Fn(&u8) -> bool) -> Option<usize> {
    let (modified, rest) = args
        .strip_prefix(b"~")
        .map_or((false, args), |rest| (true, rest));
    let modifiers = if modified {
        rest.iter()
            .take_while(|b| b"fdpnxsatz".contains(&b.to_ascii_lowercase()))
            .count()
    } else {
        0
    };
    if rest.get(modifiers).is_some_and(&argument) {
        Some(usize::from(modified) + modifiers + 1)
    } else if modified && modifiers != 0 && rest.get(modifiers - 1).is_some_and(argument) {
        Some(modifiers + 1)
    } else {
        None
    }
}
