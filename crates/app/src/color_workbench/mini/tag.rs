//! Лексема MiniMessage с ограниченным числом аргументов и экранированием.
use super::MAX_EVENT_ARGUMENT;
use std::borrow::Cow;

#[derive(Debug)]
pub(super) struct Tag<'a> {
    pub(super) name: Cow<'a, str>,
    pub(super) args: Vec<Cow<'a, str>>,
    pub(super) close: bool,
    pub(super) self_closing: bool,
}

pub(super) fn parse_tag(raw: &str) -> Option<Tag<'_>> {
    let body = raw.strip_prefix('<')?.strip_suffix('>')?;
    let (body, close) = body.strip_prefix('/').map_or((body, false), |b| (b, true));
    let (body, self_closing) = if !close {
        body.strip_suffix('/').map_or((body, false), |b| (b, true))
    } else {
        (body, false)
    };
    let (name, mut rest) = body
        .split_once(':')
        .map_or((body, None), |(n, r)| (n, Some(r)));
    if name.is_empty()
        || name
            .bytes()
            .any(|b| !b.is_ascii_alphanumeric() && !matches!(b, b'_' | b'-' | b'#' | b'!'))
    {
        return None;
    }
    if close && rest.is_some() {
        return None;
    }
    let mut args = Vec::new();
    while let Some(tail) = rest {
        if args.len() == 20 || tail.len() > MAX_EVENT_ARGUMENT {
            return None;
        }
        let (argument, suffix) = read_arg(tail)?;
        args.push(argument);
        rest = suffix;
    }
    let name = if name.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    };
    Some(Tag {
        name,
        args,
        close,
        self_closing,
    })
}

fn read_arg(raw: &str) -> Option<(Cow<'_, str>, Option<&str>)> {
    let Some(quote) = raw.chars().next().filter(|&ch| matches!(ch, '\'' | '"')) else {
        return Some(
            raw.split_once(':')
                .map_or((Cow::Borrowed(raw), None), |(a, b)| {
                    (Cow::Borrowed(a), Some(b))
                }),
        );
    };
    let body = &raw[1..];
    let mut at = 0;
    let mut start = 0;
    let mut result: Option<String> = None;
    while let Some(ch) = body.get(at..)?.chars().next() {
        if ch == quote {
            let suffix = &body[at + 1..];
            let rest = if suffix.is_empty() {
                None
            } else {
                Some(suffix.strip_prefix(':')?)
            };
            let arg = if let Some(mut out) = result {
                out.push_str(&body[start..at]);
                Cow::Owned(out)
            } else {
                Cow::Borrowed(&body[..at])
            };
            return Some((arg, rest));
        }
        if ch == '\\'
            && let Some(next) = body.get(at + 1..)?.chars().next()
            && (next == quote || next == '\\')
        {
            let out = result.get_or_insert_with(String::new);
            out.push_str(&body[start..at]);
            out.push(next);
            at += 2;
            start = at;
            continue;
        }
        at += ch.len_utf8();
    }
    None
}
