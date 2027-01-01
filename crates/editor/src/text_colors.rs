//! Display-only color projection of stored text. The source remains untouched.
//! No terminal, component actions, network, or GUI dependency.

use std::{borrow::Cow, ops::Range};

mod ansi;
mod mini_message;
mod projection;
pub use projection::{ByteProjection, decode_log_bytes};

/// ANSI palette indices are resolved by the consumer's theme. Minecraft and
/// explicit RGB colors retain their literal RGB values.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Color {
    /// A named SGR color: foreground may brighten with bold, as in the PTY.
    Ansi(u8),
    /// An explicit 256-color index, independent of bold.
    Indexed(u8),
    Rgb([u8; 3]),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Style {
    pub foreground: Option<Color>,
    pub background: Option<Color>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub inverse: bool,
    /// Semantic only: preview painters may mask glyphs, never the projected string.
    pub obfuscated: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Span {
    /// UTF-8 bytes in StyledText::text, not in the original file.
    pub range: Range<usize>,
    pub style: Style,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FormatPolicy {
    pub ansi: bool,
    pub legacy_section: bool,
    pub legacy_ampersand: bool,
    pub mini_message: bool,
    /// Plain #RRGGBB is ambiguous in logs; opt in for known markup.
    pub bare_hex: bool,
    /// A physical LF/CRLF ends all markup scopes for stored log records.
    /// Generic multiline text may opt out; wrapping is not a line boundary.
    pub line_scoped: bool,
}

impl FormatPolicy {
    pub const LOGS: Self = Self {
        ansi: true,
        legacy_section: true,
        legacy_ampersand: true,
        mini_message: true,
        bare_hex: false,
        line_scoped: true,
    };

    /// Только подтверждённое строковое значение конфигурации, не весь файл.
    /// Маркеры не исполняются и стили не протекают в другие значения.
    pub const CONFIG: Self = Self {
        ansi: false,
        legacy_section: true,
        legacy_ampersand: true,
        mini_message: true,
        bare_hex: true,
        line_scoped: false,
    };

    pub const MINIMESSAGE: Self = Self {
        ansi: false,
        legacy_section: false,
        legacy_ampersand: false,
        mini_message: true,
        bare_hex: false,
        line_scoped: false,
    };
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StyledText<'a> {
    /// Borrowed for ordinary, untouched text. Copy/find use this projection.
    pub text: Cow<'a, str>,
    /// Sorted, nonoverlapping explicit runs in visible text. A default style
    /// here is intentional (e.g. after reset), unlike an unformatted gap.
    pub spans: Vec<Span>,
    /// Распознан хотя бы один настоящий управляющий код стиля, даже если
    /// он не оставил ни одного отображаемого символа.
    pub formatted: bool,
    /// Styling was limited by bounds, but visible content was not truncated.
    pub limited: bool,
}

pub const MAX_SPANS: usize = 4096;
const MAX_TAG_DEPTH: usize = 64;
const MAX_PAINTS: usize = 128;

#[derive(Clone, Copy, Default)]
struct State {
    style: Style,
    paint: Option<usize>,
    explicit: bool,
}
impl State {
    fn color(&mut self, color: Color) {
        self.style.foreground = Some(color);
        self.paint = None;
        self.explicit = true;
    }

    fn reset() -> Self {
        Self {
            explicit: true,
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy)]
enum Decoration {
    Bold,
    Italic,
    Underline,
    Strikethrough,
    Obfuscated,
}
impl Decoration {
    fn apply(self, style: &mut Style, value: bool) {
        match self {
            Self::Bold => style.bold = value,
            Self::Italic => style.italic = value,
            Self::Underline => style.underline = value,
            Self::Strikethrough => style.strikethrough = value,
            Self::Obfuscated => style.obfuscated = value,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TagKey {
    Color,
    Named([u8; 3]),
    Bold,
    Italic,
    Underline,
    Strikethrough,
    Obfuscated,
    Gradient,
    Rainbow,
    Transition,
}

struct Frame {
    key: TagKey,
    prior: State,
    paint: Option<usize>,
}

struct Paint {
    spec: mini_message::PaintSpec,
    start: usize,
    end: Option<usize>,
}

/// Intermediate styled runs are bounded, like the resulting spans. Gradients
/// refer to a bounded scope, never a per-input-character source map.
struct Run {
    range: Range<usize>,
    state: State,
    first_char: usize,
}

#[derive(Default)]
struct Builder {
    output: Option<String>,
    runs: Vec<Run>,
    paints: Vec<Paint>,
    count: usize,
    limited: bool,
    formatted: bool,
}

impl Builder {
    fn begin(&mut self, source: &str, at: usize) {
        if self.output.is_none() {
            let mut output = String::with_capacity(source.len());
            output.push_str(&source[..at]);
            self.count = source[..at].chars().count();
            self.output = Some(output);
        }
    }

    fn emit(&mut self, text: &str, state: State) {
        if text.is_empty() {
            return;
        }
        let output = self.output.as_mut().expect("projection started");
        let start = output.len();
        output.push_str(text);
        let end = output.len();
        if state.explicit {
            if let Some(last) = self.runs.last_mut()
                && last.range.end == start
                && last.state.style == state.style
                && last.state.paint == state.paint
            {
                last.range.end = end;
            } else if self.runs.len() < MAX_SPANS {
                self.runs.push(Run {
                    range: start..end,
                    state,
                    first_char: self.count,
                });
            } else {
                self.limited = true;
            }
        }
        self.count += text.chars().count();
    }

    fn open_paint(&mut self, spec: mini_message::PaintSpec) -> Option<usize> {
        if self.paints.len() == MAX_PAINTS {
            self.limited = true;
            return None;
        }
        let id = self.paints.len();
        self.paints.push(Paint {
            spec,
            start: self.count,
            end: None,
        });
        Some(id)
    }

    fn finish_paint(&mut self, id: Option<usize>) {
        if let Some(id) = id {
            self.paints[id].end = Some(self.count);
        }
    }

    fn push_span(spans: &mut Vec<Span>, range: Range<usize>, style: Style) -> bool {
        if range.is_empty() {
            return true;
        }
        if let Some(last) = spans.last_mut()
            && last.style == style
            && last.range.end == range.start
        {
            last.range.end = range.end;
            return true;
        }
        if spans.len() == MAX_SPANS {
            return false;
        }
        spans.push(Span { range, style });
        true
    }

    fn finish(mut self, source: &str) -> StyledText<'_> {
        let Some(output) = self.output.take() else {
            return StyledText {
                text: Cow::Borrowed(source),
                spans: Vec::new(),
                formatted: self.formatted,
                limited: self.limited,
            };
        };
        let mut spans = Vec::new();
        'runs: for run in self.runs {
            let mut style = run.state.style;
            if let Some(id) = run.state.paint {
                let paint = &self.paints[id];
                let count = paint
                    .end
                    .unwrap_or(self.count)
                    .saturating_sub(paint.start)
                    .max(1);
                let first = run.first_char.saturating_sub(paint.start);
                for (index, (offset, ch)) in output[run.range.clone()].char_indices().enumerate() {
                    let start = run.range.start + offset;
                    style.foreground = Some(Color::Rgb(paint.spec.sample(first + index, count)));
                    if !Self::push_span(&mut spans, start..start + ch.len_utf8(), style) {
                        self.limited = true;
                        break 'runs;
                    }
                }
            } else if !Self::push_span(&mut spans, run.range, style) {
                self.limited = true;
                break;
            }
        }
        StyledText {
            text: Cow::Owned(output),
            spans,
            formatted: self.formatted,
            limited: self.limited,
        }
    }
}

fn hex_rgb(text: &str) -> Option<[u8; 3]> {
    if text.len() != 6 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(text, 16).ok()?;
    Some([(value >> 16) as u8, (value >> 8) as u8, value as u8])
}

const MC_COLORS: [[u8; 3]; 16] = [
    [0, 0, 0],
    [0, 0, 170],
    [0, 170, 0],
    [0, 170, 170],
    [170, 0, 0],
    [170, 0, 170],
    [255, 170, 0],
    [170, 170, 170],
    [85, 85, 85],
    [85, 85, 255],
    [85, 255, 85],
    [85, 255, 255],
    [255, 85, 85],
    [255, 85, 255],
    [255, 255, 85],
    [255, 255, 255],
];

enum Legacy {
    Color([u8; 3]),
    Decoration(Decoration),
    Reset,
    /// A malformed repeated hex sequence remains literal as a unit.
    Literal,
}

fn legacy(source: &str, prefix: char) -> Option<(usize, Legacy)> {
    let n = prefix.len_utf8();
    let code = source.as_bytes().get(n)?.to_ascii_lowercase();
    let consumed = n + 1;
    if code == b'#' {
        return source
            .get(consumed..consumed + 6)
            .and_then(hex_rgb)
            .map(|rgb| (consumed + 6, Legacy::Color(rgb)));
    }
    if code == b'x' {
        let mut pos = consumed;
        let mut digits = [0; 6];
        for digit in &mut digits {
            let Some(rest) = source.get(pos..).and_then(|s| s.strip_prefix(prefix)) else {
                return Some((pos, Legacy::Literal));
            };
            let Some(hex) = rest
                .as_bytes()
                .first()
                .copied()
                .filter(u8::is_ascii_hexdigit)
            else {
                // A malformed attempted pair such as &x&1&2&l belongs to
                // the literal error, not a new independent bold marker.
                let extra = if rest
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                {
                    n + 1
                } else {
                    0
                };
                return Some((pos + extra, Legacy::Literal));
            };
            *digit = hex;
            pos += n + 1;
        }
        let rgb = hex_rgb(std::str::from_utf8(&digits).ok()?)?;
        return Some((pos, Legacy::Color(rgb)));
    }
    let value = match code {
        b'0'..=b'9' => Legacy::Color(MC_COLORS[usize::from(code - b'0')]),
        b'a'..=b'f' => Legacy::Color(MC_COLORS[usize::from(code - b'a' + 10)]),
        b'k' => Legacy::Decoration(Decoration::Obfuscated),
        b'l' => Legacy::Decoration(Decoration::Bold),
        b'm' => Legacy::Decoration(Decoration::Strikethrough),
        b'n' => Legacy::Decoration(Decoration::Underline),
        b'o' => Legacy::Decoration(Decoration::Italic),
        b'r' => Legacy::Reset,
        _ => return None,
    };
    Some((consumed, value))
}

fn cmi_hex(source: &str) -> Option<(usize, [u8; 3])> {
    let tail = source.strip_prefix("{#")?;
    let end = tail.as_bytes().iter().take(7).position(|b| *b == b'}')?;
    let digits = tail.get(..end)?;
    let rgb = if digits.len() == 3 && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        let v = u16::from_str_radix(digits, 16).ok()?;
        [
            ((v >> 8) as u8) * 17,
            (((v >> 4) & 15) as u8) * 17,
            ((v & 15) as u8) * 17,
        ]
    } else {
        hex_rgb(digits)?
    };
    Some((end + 3, rgb))
}

fn bare_hex(source: &str, at: usize) -> Option<[u8; 3]> {
    if at != 0
        && !source[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{'))
    {
        return None;
    }
    if source
        .as_bytes()
        .get(at + 7)
        .is_some_and(u8::is_ascii_hexdigit)
    {
        return None;
    }
    hex_rgb(source.get(at + 1..at + 7)?)
}

fn close_frames(frames: &mut Vec<Frame>, builder: &mut Builder, first: usize) -> State {
    let prior = frames[first].prior;
    for frame in frames.drain(first..) {
        builder.finish_paint(frame.paint);
    }
    prior
}

/// Parse one bounded consumer text snapshot independently. A random page jump
/// has no state from preceding bytes. Legacy/ANSI mutations and scoped static
/// MiniMessage tags coexist left-to-right in this display mode; that is not
/// Adventure's full component or interactive-tag semantics.
pub fn parse(source: &str, policy: FormatPolicy) -> StyledText<'_> {
    parse_impl(source, policy, None)
}

/// Граница синтаксического тега с учётом кавычек, без разбора его действия.
pub fn minimessage_tag_len(source: &str) -> Option<usize> {
    source
        .starts_with('<')
        .then(|| mini_message::tag_end(source))
        .flatten()
}

/// The same parser, optionally recording only the actual removed/replaced
/// spans. Normal parser consumers have no allocation for offset mapping.
pub fn parse_with_map(source: &str, policy: FormatPolicy) -> (StyledText<'_>, ByteProjection) {
    let mut edits = Vec::new();
    let parsed = parse_impl(source, policy, Some(&mut edits));
    let map = ByteProjection::new(source.len(), parsed.text.len(), edits);
    (parsed, map)
}
fn parse_impl<'a>(
    source: &'a str,
    policy: FormatPolicy,
    mut map: Option<&mut Vec<projection::Edit>>,
) -> StyledText<'a> {
    let mut at = 0;
    let mut start = 0;
    let mut state = State::default();
    let mut builder = Builder::default();
    let mut frames: Vec<Frame> = Vec::new();
    let mut mini_limited = false;
    let mut in_url = false;

    while at < source.len() {
        let tail = &source[at..];
        let ch = tail.chars().next().unwrap();
        let n = ch.len_utf8();
        if policy.line_scoped
            && (ch == '\n' || ch == '\r' && tail.as_bytes().get(1) == Some(&b'\n'))
        {
            let delimiter = if ch == '\r' { 2 } else { 1 };
            if state.explicit || !frames.is_empty() {
                // Finish the actual styled run and any unclosed gradient
                // BEFORE the stored line separator. The next log record
                // starts unformatted, so its header can infer its own level.
                builder.begin(source, start);
                builder.emit(&source[start..at], state);
                if !frames.is_empty() {
                    close_frames(&mut frames, &mut builder, 0);
                }
                state = State::default();
                builder.emit(&source[at..at + delimiter], state);
                start = at + delimiter;
            }
            // In the plain path simply scan over the separator, preserving
            // the borrowed text and avoiding allocations per line.
            at += delimiter;
            in_url = false;
            continue;
        }
        if ch == '\n'
            && frames.is_empty()
            && state.explicit
            && state.style == Style::default()
            && state.paint.is_none()
        {
            // A recorded reset is authoritative for the rest of this physical
            // line. The next unmarked line may use its own inferred severity.
            builder.begin(source, start);
            builder.emit(&source[start..at + n], state);
            state.explicit = false;
            at += n;
            start = at;
            in_url = false;
            continue;
        }
        if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'') {
            in_url = false;
        } else if matches!(ch, 'h' | 'H')
            && (tail
                .as_bytes()
                .get(..7)
                .is_some_and(|b| b.eq_ignore_ascii_case(b"http://"))
                || tail
                    .as_bytes()
                    .get(..8)
                    .is_some_and(|b| b.eq_ignore_ascii_case(b"https://")))
        {
            in_url = true;
        }

        // All actual control characters except plain line/column separators are
        // inert, even if ANSI interpretation is disabled.
        let token = if ch.is_control() && !matches!(ch, '\n' | '\r' | '\t') {
            ansi::token(tail, policy.ansi)
        } else if ch == '\\' && policy.mini_message && !in_url {
            let next = tail[n..].chars().next();
            let pure = !policy.ansi && !policy.legacy_section && !policy.legacy_ampersand;
            match next {
                Some('<') => Some((n + 1, Token::Replace("<"))),
                // Preserve ordinary UNC paths in mixed logs, but follow
                // MiniMessage escapes inside a tag or before markup.
                Some('\\')
                    if pure || !frames.is_empty() || tail[n + 1..].starts_with(['<', '\\']) =>
                {
                    Some((n + 1, Token::Replace("\\")))
                }
                Some('&') if policy.legacy_ampersand => Some((n + 1, Token::Replace("&"))),
                Some('§') if policy.legacy_section => {
                    Some((n + '§'.len_utf8(), Token::Replace("§")))
                }
                Some('#') if policy.bare_hex => Some((n + 1, Token::Replace("#"))),
                _ => None,
            }
        } else if ch == '§' && policy.legacy_section
            || ch == '&' && policy.legacy_ampersand && !in_url
        {
            legacy(tail, ch).map(|(len, value)| (len, Token::Legacy(value)))
        } else if ch == '{' && (policy.legacy_section || policy.legacy_ampersand) && !in_url {
            cmi_hex(tail).map(|(len, rgb)| (len, Token::Legacy(Legacy::Color(rgb))))
        } else if ch == '#' && policy.bare_hex && !in_url {
            bare_hex(source, at).map(|rgb| (7, Token::Legacy(Legacy::Color(rgb))))
        } else if ch == '<' && policy.mini_message && !mini_limited {
            mini_message::token(tail, policy.legacy_section || policy.legacy_ampersand)
        } else {
            None
        };
        let Some((mut len, mut token)) = token else {
            at += n;
            continue;
        };
        // Stored physical record separators are never swallowed by an OSC
        // or other terminal string spanning several logged records.
        if policy.line_scoped && tail[..len].contains('\n') {
            if let Some((single, control)) = ansi::token(tail, false) {
                len = single;
                token = control;
            } else {
                at += n;
                continue;
            }
        }
        // Unsupported/malformed complete tags remain literal, including their
        // arguments. An unmatched close must not reset unrelated state.
        if matches!(token, Token::Literal | Token::Legacy(Legacy::Literal))
            || matches!(&token, Token::Close(key) if !frames.iter().any(|frame| frame.key == *key))
        {
            at += len;
            continue;
        }
        if matches!(token, Token::Open { .. }) && frames.len() >= MAX_TAG_DEPTH {
            builder.limited = true;
            mini_limited = true;
            at += len;
            continue;
        }

        builder.formatted |= matches!(
            &token,
            Token::Legacy(_) | Token::Sgr(_) | Token::Reset | Token::Close(_) | Token::Open { .. }
        );
        builder.begin(source, start);
        builder.emit(&source[start..at], state);
        let visible_start = map
            .as_ref()
            .map(|_| builder.output.as_ref().expect("projection started").len());
        match token {
            Token::Literal | Token::Legacy(Legacy::Literal) => unreachable!(),
            Token::Replace(value) => builder.emit(value, state),
            Token::ControlPicture(ch) => {
                let mut buf = [0; 4];
                builder.emit(ch.encode_utf8(&mut buf), state);
            }
            Token::Omit => {}
            Token::Sgr(params) => ansi::apply(params, &mut state),
            Token::Legacy(Legacy::Color(rgb)) => {
                state = State {
                    style: Style {
                        foreground: Some(Color::Rgb(rgb)),
                        ..Style::default()
                    },
                    paint: None,
                    explicit: true,
                };
            }
            Token::Legacy(Legacy::Decoration(decoration)) => {
                state.explicit = true;
                decoration.apply(&mut state.style, true);
            }
            Token::Legacy(Legacy::Reset) => state = State::reset(),
            Token::Reset => {
                if !frames.is_empty() {
                    close_frames(&mut frames, &mut builder, 0);
                }
                state = State::reset();
            }
            Token::Close(key) => {
                let first = frames.iter().rposition(|frame| frame.key == key).unwrap();
                state = close_frames(&mut frames, &mut builder, first);
            }
            Token::Open {
                key,
                effect,
                self_closing,
            } => {
                if !self_closing {
                    let prior = state;
                    state.explicit = true;
                    let mut paint = None;
                    match effect {
                        Effect::Color(rgb) => state.color(Color::Rgb(rgb)),
                        Effect::Decoration(decoration, value) => {
                            decoration.apply(&mut state.style, value)
                        }
                        Effect::Paint(spec) => {
                            paint = builder.open_paint(spec);
                            state.paint = paint;
                            state.style.foreground = Some(Color::Rgb(spec.sample(0, 1)));
                        }
                    }
                    frames.push(Frame { key, prior, paint });
                }
            }
        }
        if let (Some(edits), Some(before)) = (map.as_deref_mut(), visible_start) {
            let after = builder.output.as_ref().expect("projection started").len();
            projection::record(edits, at..at + len, before..after, false);
        }
        at += len;
        start = at;
    }
    if builder.output.is_some() {
        builder.emit(&source[start..], state);
    }
    builder.finish(source)
}

enum Effect {
    Color([u8; 3]),
    Decoration(Decoration, bool),
    Paint(mini_message::PaintSpec),
}

enum Token<'a> {
    Literal,
    Replace(&'static str),
    ControlPicture(char),
    Omit,
    Sgr(&'a str),
    Legacy(Legacy),
    Reset,
    Close(TagKey),
    Open {
        key: TagKey,
        effect: Effect,
        self_closing: bool,
    },
}

#[cfg(test)]
mod tests;
