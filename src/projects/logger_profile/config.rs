//! Только буквальные PatternLayout-конвертеры известных Java логгеров.
use std::collections::{HashMap, HashSet};

use roxmltree::{Document, Node, ParsingOptions};

use super::{LoggerColor, LoggerProfileSource, Palette, SeverityStyle, SeverityTarget};

const MAX_XML_NODES: u32 = 4096;
const MAX_APPENDERS: usize = 64;
const MAX_PATTERN: usize = 4096;
const MAX_PATTERN_DEPTH: usize = 24;
const MAX_PROPERTIES: usize = 256;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Logger {
    Log4j,
    Logback,
}

fn xml(text: &str) -> Option<Document<'_>> {
    let doc = Document::parse_with_options(
        text,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: MAX_XML_NODES,
            ..Default::default()
        },
    )
    .ok()?;
    // Не выдаём результат для конфигурации, которую runtime дополняет include.
    (!doc.descendants().any(|node| element(node, "include"))).then_some(doc)
}

fn element(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().name().eq_ignore_ascii_case(name)
}

fn literal(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= MAX_PATTERN && !value.contains("${")).then_some(value)
}

fn kind<'a, 'input: 'a>(node: Node<'a, 'input>) -> &'a str {
    node.attribute("type")
        .filter(|_| element(node, "appender"))
        .unwrap_or_else(|| node.tag_name().name())
}

fn log4j_console(kind: &str) -> bool {
    kind.eq_ignore_ascii_case("Console") || kind.eq_ignore_ascii_case("TerminalConsole")
}

fn non_console_log4j(kind: &str) -> bool {
    matches_ignore_case(
        kind,
        &[
            "File",
            "RollingFile",
            "RandomAccessFile",
            "RollingRandomAccessFile",
            "Queue",
            "Null",
        ],
    )
}

fn non_console_logback(class: &str) -> bool {
    matches!(
        class,
        "ch.qos.logback.core.FileAppender" | "ch.qos.logback.core.rolling.RollingFileAppender"
    )
}

fn ref_names<'a, 'input: 'a>(node: Node<'a, 'input>) -> impl Iterator<Item = &'a str> {
    node.children()
        .filter(|child| element(*child, "appender-ref") || element(*child, "appenderref"))
        .filter_map(|child| child.attribute("ref"))
}

fn reachable<'a, 'input: 'a>(
    appenders: &HashMap<&'a str, Node<'a, 'input>>,
    seeds: impl IntoIterator<Item = &'a str>,
    logger: Logger,
) -> Option<Vec<Node<'a, 'input>>> {
    let mut pending = Vec::new();
    let mut visited = HashSet::new();
    for seed in seeds {
        if visited.insert(seed) {
            pending.push(seed);
        }
        if pending.len() > MAX_APPENDERS {
            return None;
        }
    }
    let mut found = Vec::new();
    while let Some(name) = pending.pop() {
        let node = *appenders.get(literal(name)?)?;
        let (console, asynchronous) = match logger {
            Logger::Log4j => (
                log4j_console(kind(node)),
                kind(node).eq_ignore_ascii_case("Async"),
            ),
            Logger::Logback => {
                let class = node.attribute("class")?;
                (
                    class == "ch.qos.logback.core.ConsoleAppender",
                    class == "ch.qos.logback.classic.AsyncAppender",
                )
            }
        };
        if console {
            found.push(node);
        } else if asynchronous {
            for next in ref_names(node) {
                if visited.insert(next) {
                    if visited.len() > MAX_APPENDERS {
                        return None;
                    }
                    pending.push(next);
                }
            }
        } else if !match logger {
            Logger::Log4j => non_console_log4j(kind(node)),
            Logger::Logback => non_console_logback(node.attribute("class")?),
        } {
            // Custom appender может перенаправить вывод в другую консоль.
            return None;
        }
    }
    Some(found)
}

fn same(mut candidates: impl Iterator<Item = Option<Palette>>) -> Option<Palette> {
    let mut first = candidates.next()??;
    for candidate in candidates {
        let mut candidate = candidate?;
        // Если варианты согласны о цветах и области, но не о throwable,
        // оставляем доказанные заголовки без распространения на стек.
        first.covers_throwable &= candidate.covers_throwable;
        candidate.covers_throwable = first.covers_throwable;
        if candidate != first {
            return None;
        }
    }
    Some(first)
}

pub(super) fn log4j_xml(text: &str) -> Option<Palette> {
    let doc = xml(text)?;
    let root = doc.root_element();
    if !element(root, "configuration") {
        return None;
    }
    let mut appenders = HashMap::new();
    for node in root
        .children()
        .filter(|node| element(*node, "appenders"))
        .flat_map(|node| node.children().filter(Node::is_element))
    {
        if appenders.len() == MAX_APPENDERS
            || appenders
                .insert(literal(node.attribute("name")?)?, node)
                .is_some()
        {
            return None;
        }
    }
    let refs = root
        .children()
        .filter(|node| element(*node, "loggers"))
        .flat_map(|node| node.children().filter(Node::is_element))
        .flat_map(ref_names);
    same(
        reachable(&appenders, refs, Logger::Log4j)?
            .into_iter()
            .map(log4j_appender),
    )
}

fn log4j_appender(node: Node<'_, '_>) -> Option<Palette> {
    let mut layouts = node.children().filter(|child| {
        element(*child, "patternlayout")
            || (element(*child, "layout")
                && child
                    .attribute("type")
                    .is_some_and(|x| x.eq_ignore_ascii_case("PatternLayout")))
    });
    let layout = layouts.next()?;
    if layouts.next().is_some() || !allows_ansi(layout.attribute("disableAnsi")) {
        return None;
    }
    let terminal = kind(node).eq_ignore_ascii_case("TerminalConsole");
    let own = layout.attribute("pattern").into_iter().chain(
        layout
            .children()
            .filter(|child| element(*child, "pattern"))
            .filter_map(|child| child.text()),
    );
    let selector = layout
        .children()
        .filter(|child| {
            child.is_element()
                && (child
                    .tag_name()
                    .name()
                    .eq_ignore_ascii_case("LoggerNamePatternSelector")
                    || child
                        .tag_name()
                        .name()
                        .eq_ignore_ascii_case("LevelPatternSelector")
                    || child
                        .tag_name()
                        .name()
                        .eq_ignore_ascii_case("MarkerPatternSelector"))
        })
        .flat_map(|child| {
            std::iter::once(child.attribute("defaultPattern")).chain(
                child
                    .children()
                    .filter(|n| element(*n, "PatternMatch"))
                    .map(|n| n.attribute("pattern")),
            )
        });
    same(
        own.map(Some)
            .chain(selector)
            .map(|p| log4j_pattern(p?, terminal)),
    )
}

fn allows_ansi(value: Option<&str>) -> bool {
    value.is_none_or(|value| value.eq_ignore_ascii_case("false") || value == "${tca:disableAnsi}")
}

pub(super) fn logback_xml(text: &str) -> Option<Palette> {
    let doc = xml(text)?;
    let root = doc.root_element();
    if !element(root, "configuration")
        || root
            .descendants()
            .any(|child| element(child, "if") || element(child, "conversionRule"))
    {
        return None;
    }
    let mut appenders = HashMap::new();
    for node in root.children().filter(|node| element(*node, "appender")) {
        if appenders.len() == MAX_APPENDERS
            || appenders
                .insert(literal(node.attribute("name")?)?, node)
                .is_some()
        {
            return None;
        }
    }
    let refs = root
        .children()
        .filter(|node| element(*node, "root") || element(*node, "logger"))
        .flat_map(ref_names);
    same(
        reachable(&appenders, refs, Logger::Logback)?
            .into_iter()
            .map(|node| {
                let patterns = node
                    .children()
                    .filter(|child| element(*child, "encoder") || element(*child, "layout"))
                    .filter(|child| {
                        child.attribute("class").is_none_or(|class| {
                            matches!(
                                class,
                                "ch.qos.logback.classic.encoder.PatternLayoutEncoder"
                                    | "ch.qos.logback.classic.PatternLayout"
                            )
                        })
                    })
                    .flat_map(|child| child.children().filter(|child| element(*child, "pattern")));
                same(patterns.map(|child| logback_pattern(child.text()?)))
            }),
    )
}

/// Подмножество Java Properties: буквальные ключи/значения и один физический
/// ряд. Не подставляем системные переменные, не восстанавливаем Java escapes.
fn properties(text: &str) -> Option<HashMap<&str, &str>> {
    let mut fields = HashMap::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with(['#', '!']) {
            continue;
        }
        let (key, value) = line.split_once('=').or_else(|| line.split_once(':'))?;
        if fields.len() == MAX_PROPERTIES || key.contains('\\') || value.contains('\\') {
            return None;
        }
        if fields.insert(key.trim(), value.trim()).is_some() {
            return None;
        }
    }
    Some(fields)
}

pub(super) fn jul_properties(text: &str) -> bool {
    properties(text).is_some_and(|fields| {
        fields
            .values()
            .any(|value| *value == "java.util.logging.SimpleFormatter")
            || fields.contains_key("java.util.logging.SimpleFormatter.format")
            || fields.get("handlers").is_some_and(|handlers| {
                handlers
                    .split(',')
                    .map(str::trim)
                    .any(|handler| handler == "java.util.logging.ConsoleHandler")
            })
    })
}

pub(super) fn log4j_properties(text: &str) -> Option<Palette> {
    let fields = properties(text)?;
    // В типовой Properties-конфигурации корень/именованные loggers могут
    // переадресовывать в Async; никогда не берём File вместо Console.
    let mut names = HashMap::new();
    for (&key, &value) in &fields {
        let Some(path) = key
            .strip_prefix("appender.")
            .and_then(|path| path.strip_suffix(".name"))
        else {
            continue;
        };
        if path.contains('.') {
            continue;
        }
        if names.len() == MAX_APPENDERS || names.insert(literal(value)?, path).is_some() {
            return None;
        }
    }
    let mut pending = Vec::new();
    let mut visited = HashSet::new();
    for (&key, &value) in &fields {
        if (key.starts_with("rootLogger.appenderRef.")
            || (key.starts_with("logger.") && key.contains(".appenderRef.")))
            && key.ends_with(".ref")
            && visited.insert(value)
        {
            if visited.len() > MAX_APPENDERS {
                return None;
            }
            pending.push(value);
        }
    }
    let mut found = Vec::new();
    while let Some(name) = pending.pop() {
        let path = *names.get(literal(name)?)?;
        let prefix = format!("appender.{path}.");
        let appender = *fields.get(format!("{prefix}type").as_str())?;
        if appender.eq_ignore_ascii_case("Async") {
            let ref_prefix = format!("{prefix}appenderRef.");
            for (&key, &value) in &fields {
                if key.starts_with(&ref_prefix) && key.ends_with(".ref") && visited.insert(value) {
                    if visited.len() > MAX_APPENDERS {
                        return None;
                    }
                    pending.push(value);
                }
            }
        } else if log4j_console(appender) {
            let ok = fields
                .get(format!("{prefix}layout.type").as_str())
                .is_some_and(|layout| layout.eq_ignore_ascii_case("PatternLayout"))
                && allows_ansi(
                    fields
                        .get(format!("{prefix}layout.disableAnsi").as_str())
                        .copied(),
                );
            let pattern = fields
                .get(format!("{prefix}layout.pattern").as_str())
                .copied();
            found.push(ok.then_some(pattern).flatten().and_then(|pattern| {
                log4j_pattern(pattern, appender.eq_ignore_ascii_case("TerminalConsole"))
            }));
        } else if !non_console_log4j(appender) {
            return None;
        }
    }
    same(found.into_iter())
}

/// Пропускаем литералы и аргументы конвертера. Строка "%highlight" внутри
/// regex/conditional/option не доказывает, что converter красит вывод.
fn walk(
    pattern: &str,
    mut visit: impl FnMut(&str, usize, usize, &str) -> Option<()>,
) -> Option<()> {
    let bytes = pattern.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i = (i + 2).min(bytes.len()),
            b'\'' | b'"' => i += quoted(&bytes[i..])?,
            b'{' | b'(' => {
                let (_, after) = group(&pattern[i..], (bytes[i], closing(bytes[i])?))?;
                i = bytes.len() - after.len();
            }
            b'}' | b')' => return None,
            b'%' => {
                let start = i;
                i += 1;
                if bytes.get(i) == Some(&b'%') {
                    i += 1;
                    continue;
                }
                while bytes
                    .get(i)
                    .is_some_and(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-'))
                {
                    i += 1;
                }
                let name = i;
                while bytes.get(i).is_some_and(u8::is_ascii_alphabetic) {
                    i += 1;
                }
                if name == i {
                    continue;
                }
                let end = i;
                while let Some(open @ (b'{' | b'(')) = bytes.get(i).copied() {
                    let (_, after) = group(&pattern[i..], (open, closing(open)?))?;
                    i = bytes.len() - after.len();
                }
                visit(&pattern[name..end], start, end, &pattern[end..i])?;
            }
            _ => i += 1,
        }
    }
    Some(())
}

fn converter(pattern: &str, names: &[&str]) -> Option<(usize, usize)> {
    let mut found = None;
    walk(pattern, |name, start, end, _| {
        if names.contains(&name) && found.replace((start, end)).is_some() {
            return None;
        }
        Some(())
    })?;
    found
}

fn closing(open: u8) -> Option<u8> {
    match open {
        b'{' => Some(b'}'),
        b'(' => Some(b')'),
        _ => None,
    }
}

fn quoted(bytes: &[u8]) -> Option<usize> {
    let quote = *bytes.first()?;
    let mut i = 1;
    while let Some(&c) = bytes.get(i) {
        i += 1;
        if c == b'\\' {
            i += 1;
        } else if c == quote {
            return Some(i);
        }
    }
    None
}

fn group(text: &str, delimiter: (u8, u8)) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    if *bytes.first()? != delimiter.0 {
        return None;
    }
    let mut expected = [0; MAX_PATTERN_DEPTH];
    expected[0] = delimiter.1;
    let mut depth = 1;
    let mut i = 1;
    while let Some(&c) = bytes.get(i) {
        match c {
            b'\\' => i += 2,
            b'\'' | b'"' => i += quoted(&bytes[i..])?,
            b'{' | b'(' => {
                *expected.get_mut(depth)? = closing(c)?;
                depth += 1;
                i += 1;
            }
            b'}' | b')' => {
                depth -= 1;
                if expected[depth] != c {
                    return None;
                }
                if depth == 0 {
                    return Some((&text[1..i], &text[i + 1..]));
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn target(before: &str, inside: &str, after: &str) -> Option<(SeverityTarget, bool)> {
    // Только форматы, в которых позиция уровня/сообщения непосредственно
    // определена. Не выдумываем диапазон при условном или nested converter.
    let mut has_level = false;
    let mut has_message = false;
    let mut message_newline = false;
    let mut full_throwable = false;
    walk(inside, |name, _, _, options| {
        match name {
            "p" | "level" | "le" => {
                if has_level || !matches!(options, "" | "{lowerCase=true}" | "{lowerCase=false}") {
                    return None;
                }
                has_level = true;
            }
            "m" | "msg" | "message" => {
                if has_message || !matches!(options, "" | "{nolookups}") {
                    return None;
                }
                has_message = true;
            }
            "n" => {
                message_newline |= has_message && options.is_empty();
            }
            "throwable" | "ex" | "exception" | "xEx" | "xThrowable" | "xException" => {
                if options.contains('%') {
                    return None;
                }
                full_throwable |= message_newline && matches!(options, "" | "{full}");
            }
            "d" | "date" | "t" | "thread" | "threadName" | "c" | "logger" => {
                if options.contains('%') {
                    return None;
                }
            }
            _ => return None,
        }
        Some(())
    })?;
    let target = match (has_level, has_message) {
        (true, true) => {
            if before.trim().is_empty() && matches!(after.trim(), "" | "%n") {
                SeverityTarget::Line
            } else {
                SeverityTarget::LevelAndMessage
            }
        }
        (true, false) => SeverityTarget::Level,
        (false, true) => SeverityTarget::Message,
        _ => return None,
    };
    Some((target, target == SeverityTarget::Line && full_throwable))
}

fn log4j_pattern(pattern: &str, terminal: bool) -> Option<Palette> {
    let pattern = literal(pattern)?;
    let (begin, end) = converter(pattern, &["highlightError", "highlight", "style"])?;
    let name = &pattern[begin + 1..end];
    let (inside, tail) = group(&pattern[end..], (b'{', b'}'))?;
    let (options, after) = if tail.starts_with('{') {
        let (options, remainder) = group(tail, (b'{', b'}'))?;
        (Some(options), remainder)
    } else {
        (None, tail)
    };
    let (target, covers_throwable) = target(&pattern[..begin], inside, after)?;
    let mut palette = match name {
        "highlightError" if terminal && options.is_none() => Some(Palette {
            target,
            ..Palette::terminal()
        }),
        "highlight" => log4j_options(options, target),
        "style" => style(options?).map(|s| Palette {
            source: LoggerProfileSource::Log4j2,
            target,
            covers_throwable: false,
            styles: [s.visible(); 6],
        }),
        _ => None,
    }?;
    palette.covers_throwable = covers_throwable;
    Some(palette)
}

fn log4j_options(options: Option<&str>, target: SeverityTarget) -> Option<Palette> {
    let Some(options) = options else {
        return Some(Palette::log4j_default(target));
    };
    let mut base = Palette::log4j_default(target);
    let mut overrides: [Option<SeverityStyle>; 6] = [None; 6];
    let mut has_base = false;
    let mut seen_disable = false;
    let mut seen_no_console = false;
    for option in options.split(',') {
        let (key, value) = option.trim().split_once('=')?;
        let (key, value) = (key.trim(), value.trim());
        if key.eq_ignore_ascii_case("style") {
            if has_base || !matches_ignore_case(value, &["default", "log4j", "logback"]) {
                return None;
            }
            has_base = true;
            if value.eq_ignore_ascii_case("logback") {
                base = Palette::logback(target, true);
            }
        } else if key.eq_ignore_ascii_case("disableAnsi") {
            if seen_disable || !value.eq_ignore_ascii_case("false") {
                return None;
            }
            seen_disable = true;
        } else if key.eq_ignore_ascii_case("noConsoleNoAnsi") {
            if seen_no_console || !matches_ignore_case(value, &["true", "false"]) {
                return None;
            }
            seen_no_console = true;
        } else {
            let level = ["TRACE", "DEBUG", "INFO", "WARN", "ERROR", "FATAL"]
                .into_iter()
                .position(|level| key.eq_ignore_ascii_case(level))?;
            if overrides[level].replace(style(value)?).is_some() {
                return None;
            }
        }
    }
    // Разные версии Log4j накладывают STYLE и override в порядке обхода
    // Java map; противоречивое смешение не выдаём за доказанную палитру.
    if has_base && overrides.iter().any(Option::is_some) {
        return None;
    }
    for (slot, rule) in base.styles.iter_mut().zip(overrides) {
        if let Some(style) = rule {
            *slot = style.visible();
        }
    }
    Some(base)
}

fn matches_ignore_case(value: &str, choices: &[&str]) -> bool {
    choices
        .iter()
        .any(|choice| value.eq_ignore_ascii_case(choice))
}

fn style(expression: &str) -> Option<SeverityStyle> {
    let mut style = SeverityStyle::default();
    let mut any = false;
    for token in expression.split_ascii_whitespace() {
        any = true;
        let token = token.to_ascii_lowercase();
        match token.as_str() {
            "normal" => style = SeverityStyle::default(),
            "bold" | "bright" => style.bold = true,
            "dim" => style.dim = true,
            "underline" => style.underline = true,
            "reverse" => style.reverse = true,
            // Статический лог не мигает и не скрывает читаемый текст.
            "blink" | "hidden" => {}
            "default" | "fg_default" => style.foreground = None,
            token => {
                if let Some(color) = token.strip_prefix("bg_") {
                    style.background = Some(color_value(color)?);
                } else {
                    style.foreground =
                        Some(color_value(token.strip_prefix("fg_").unwrap_or(token))?);
                }
            }
        }
    }
    any.then_some(style)
}

fn color_value(color: &str) -> Option<LoggerColor> {
    if let Some(hex) = color.strip_prefix('#') {
        if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let rgb = u32::from_str_radix(hex, 16).ok()?;
        return Some(LoggerColor::Rgb([
            (rgb >> 16) as u8,
            (rgb >> 8) as u8,
            rgb as u8,
        ]));
    }
    let (bright, color) = color
        .strip_prefix("bright_")
        .map_or((0, color), |value| (8, value));
    let index = [
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
    ]
    .into_iter()
    .position(|value| value == color)?;
    Some(LoggerColor::Ansi(bright + index as u8))
}

fn logback_pattern(pattern: &str) -> Option<Palette> {
    let pattern = literal(pattern)?;
    let (begin, end) = converter(pattern, &["highlight"])?;
    let (inside, after) = group(&pattern[end..], (b'(', b')'))?;
    // Logback supports custom conversionRule, but those were rejected above.
    let (target, covers_throwable) = target(&pattern[..begin], inside, after)?;
    let mut palette = Palette::logback(target, false);
    palette.covers_throwable = covers_throwable;
    Some(palette)
}
