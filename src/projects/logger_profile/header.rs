//! Якорные форматы заголовков, не поиск слов WARN/ERROR по всей строке.
use std::ops::Range;

use super::Severity;

pub(super) struct Header {
    pub severity: Severity,
    pub token: Range<usize>,
    pub message: usize,
}

fn clock(value: &str) -> bool {
    let b = value.as_bytes();
    if b.len() < 8
        || b[2] != b':'
        || b[5] != b':'
        || ![0, 1, 3, 4, 6, 7]
            .into_iter()
            .all(|i| b[i].is_ascii_digit())
        || b[..2] > b"23"[..]
        || b[3] > b'5'
        || b[6] > b'5'
    {
        return false;
    }
    b.len() == 8
        || ((10..=18).contains(&b.len())
            && matches!(b[8], b',' | b'.')
            && b[9..].iter().all(u8::is_ascii_digit))
}

fn date(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, v)| matches!(i, 4 | 7) || v.is_ascii_digit())
}

fn header(line: &str, begin: usize, token: &str, after: &str) -> Option<Header> {
    let level = Severity::parse(token)?;
    Some(Header {
        severity: level,
        token: begin..begin + token.len(),
        message: line.len() - after.trim_start_matches([' ', '\t']).len(),
    })
}

fn bracketed(line: &str) -> Option<Header> {
    let (a, rest) = line.strip_prefix('[')?.split_once(']')?;
    // Paper/Velocity console: [HH:mm:ss LEVEL]: message.
    if let Some((time, level)) = a.split_once(' ')
        && clock(time)
    {
        let after = rest.strip_prefix(':').or_else(|| rest.strip_prefix(' '))?;
        return header(line, 2 + time.len(), level, after);
    }
    // Archive/file: [HH:mm:ss] [Server thread/WARN]: message.
    if clock(a) {
        let (b, tail) = rest.strip_prefix(" [")?.split_once(']')?;
        let (thread, level) = b.rsplit_once('/')?;
        if thread.is_empty() || thread.len() > 160 || thread.contains('[') {
            return None;
        }
        let after = tail.strip_prefix(':').or_else(|| tail.strip_prefix(' '))?;
        return header(line, a.len() + 5 + thread.len(), level, after);
    }
    // Legacy proxies/Bukkit: [WARNING] message or [WARNING]: message.
    let after = rest.strip_prefix(':').or_else(|| rest.strip_prefix(' '))?;
    header(line, 1, a, after)
}

fn timestamped(line: &str) -> Option<Header> {
    // ISO local date/time or Logback's HH:mm:ss.SSS, then optional [thread].
    let (first, mut rest) = line.split_once(' ')?;
    let timestamp = if date(first) {
        let (time, tail) = rest.split_once(' ')?;
        rest = tail;
        time
    } else if let Some((day, time)) = first.split_once('T') {
        if !date(day) {
            return None;
        }
        time
    } else {
        first
    };
    if !clock(timestamp) {
        return None;
    }
    rest = rest.trim_start_matches([' ', '\t']);
    if let Some(thread) = rest.strip_prefix('[') {
        let (thread, tail) = thread.split_once(']')?;
        if Severity::parse(thread).is_some() {
            let after = tail.strip_prefix(':').or_else(|| tail.strip_prefix(' '))?;
            return header(line, line.len() - rest.len() + 1, thread, after);
        }
        if thread.is_empty() || thread.len() > 160 || thread.contains('[') {
            return None;
        }
        rest = tail.strip_prefix(' ')?.trim_start_matches([' ', '\t']);
    }
    let end = rest.find([' ', '\t', ':'])?;
    let token = &rest[..end];
    let after = &rest[end + 1..];
    // Logback standard: time [thread] LEVEL logger - message.
    // Split only its first bounded header delimiter (message may contain '-').
    let preview = after.get(..after.floor_char_boundary(after.len().min(256)))?;
    let message = if rest.as_bytes()[end] == b':' {
        after
    } else if let Some((logger, _)) = preview.split_once(" - ")
        && !logger.trim().is_empty()
        && logger
            .trim()
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'$' | b'-'))
    {
        &after[logger.len() + 3..]
    } else {
        after
    };
    header(line, line.len() - rest.len(), token, message)
}

pub(super) fn classify(line: &str, jul: bool) -> Option<Header> {
    // Разбор структуры ограничен префиксом, даже у гигантской строки.
    let prefix = &line[..line.floor_char_boundary(line.len().min(512))];
    let mut found = if prefix.starts_with('[') {
        bracketed(prefix)
    } else {
        timestamped(prefix).or_else(|| {
            let (level, after) = prefix.split_once(": ")?;
            jul.then(|| header(prefix, 0, level, after)).flatten()
        })
    }?;
    // При обрезанном пустом хвосте начало сообщения — не за пределами строки.
    found.message = found.message.min(line.len());
    Some(found)
}

/// Строгий вид строк Java stack trace. Не классифицирует самостоятельные
/// сообщения по словам "Error" или "at", а только структуру продолжения.
pub(super) fn throwable_line(line: &str) -> bool {
    let text = line.trim_start_matches([' ', '\t']);
    let indented = text.len() != line.len();
    let prefix = &text[..text.floor_char_boundary(text.len().min(512))];
    if indented && let Some(frame) = prefix.strip_prefix("at ") {
        // Java 9+ может добавить module/version, в Minecraft после скобок
        // часто идут сведения о JAR. Достаточно доказанной сигнатуры кадра.
        let Some((method, location)) = frame.split_once('(') else {
            return false;
        };
        return frame_method(method)
            && location
                .split_once(')')
                .is_some_and(|(file, _)| frame_location(file));
    }
    if indented && let Some(rest) = text.strip_prefix("... ") {
        let Some((count, suffix)) = rest.split_once(' ') else {
            return false;
        };
        return !count.is_empty()
            && count.bytes().all(|c| c.is_ascii_digit())
            && matches!(suffix, "more" | "common frames omitted");
    }
    let class_line = prefix
        .strip_prefix("Caused by: ")
        .or_else(|| prefix.strip_prefix("Suppressed: "))
        .unwrap_or(prefix);
    let name = class_line
        .split_once(':')
        .map_or(class_line, |(name, _)| name);
    exception_class(name)
}

fn java_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_alphabetic() || matches!(c, '_' | '$'))
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
}

fn frame_method(frame: &str) -> bool {
    let Some((owner, method)) = frame.rsplit_once('.') else {
        return false;
    };
    if !(java_identifier(method) || matches!(method, "<init>" | "<clinit>"))
        || !owner
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '$' | '_' | '/' | '-' | '@'))
    {
        return false;
    }
    // Java 9+ loader/module@version prefixes precede '/'. A hidden class
    // may also have an internal '/0x...' suffix before its method name.
    let owner = owner
        .rsplit_once("/0x")
        .filter(|(_, suffix)| !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_hexdigit()))
        .map_or(owner, |(owner, _)| owner);
    let class = owner.rsplit('/').next().unwrap_or(owner);
    class.split('.').all(java_identifier)
}

fn frame_location(location: &str) -> bool {
    if matches!(location, "Native Method" | "Unknown Source") {
        return true;
    }
    let (file, has_line) = if let Some((file, line)) = location.rsplit_once(':') {
        if line.is_empty()
            || !line.bytes().all(|c| c.is_ascii_digit())
            || !line.bytes().any(|c| c != b'0')
        {
            return false;
        }
        (file, true)
    } else {
        (location, false)
    };
    // Compilers/plugins use SourceFile, or an arbitrary single-token
    // source name with a positive line number. No arbitrary text/spaces.
    (has_line || file == "SourceFile" || file.contains('.'))
        && file.split('.').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '-' | '+'))
        })
}

fn exception_class(name: &str) -> bool {
    let class = name.rsplit('.').next().unwrap_or(name);
    // Bare "ERROR: ..." / user mentions don't look like an exception
    // declaration. Qualified java.lang.Error is valid, as are simple
    // IllegalStateException names commonly emitted by plugins.
    let throwable_suffix = ["Exception", "Error", "Throwable"]
        .into_iter()
        .any(|suffix| {
            class.ends_with(suffix) && (name.contains('.') || class.len() > suffix.len())
        });
    throwable_suffix && name.split('.').all(java_identifier)
}
