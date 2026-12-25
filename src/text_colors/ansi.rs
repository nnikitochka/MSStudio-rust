//! A bounded SGR recognizer, not an emulator. Complete non-SGR terminal
//! sequences are discarded as inert controls; malformed controls are visible.

use super::{Color, State, Token};

const MAX_CSI: usize = 128;
const MAX_STRING: usize = 4096;

pub(super) fn token(source: &str, interpret: bool) -> Option<(usize, Token<'_>)> {
    let ch = source.chars().next()?;
    let width = ch.len_utf8();
    if interpret {
        // ESC-prefixed and Unicode C1 forms of CSI/control strings.
        let (kind, prefix) = match ch {
            '\x1b' => match source.as_bytes().get(1) {
                Some(b'[') => ('[', 2),
                Some(b']') => (']', 2),
                Some(b'P' | b'X' | b'^' | b'_') => ('P', 2),
                Some(b'\\') => return Some((2, Token::Omit)),
                _ => ('?', 0),
            },
            '\u{009b}' => ('[', width),
            '\u{009d}' => (']', width),
            '\u{0090}' | '\u{0098}' | '\u{009e}' | '\u{009f}' => ('P', width),
            '\u{009c}' => return Some((width, Token::Omit)),
            _ => ('?', 0),
        };
        if kind == '[' {
            if let Some((len, params, final_byte)) = csi(source, prefix) {
                return Some((
                    len,
                    if final_byte == b'm'
                        && params
                            .bytes()
                            .all(|b| b.is_ascii_digit() || matches!(b, b';' | b':'))
                    {
                        Token::Sgr(params)
                    } else {
                        Token::Omit
                    },
                ));
            }
        } else if matches!(kind, ']' | 'P')
            && let Some(end) = string_end(source, prefix, kind == ']')
        {
            return Some((end, Token::Omit));
        }
    }

    // Preserve malformed/unsupported escape diagnostics without putting an
    // actionable control byte in the selectable/copyable visible string.
    let picture = match ch {
        '\u{0000}'..='\u{001f}' => char::from_u32(0x2400 + u32::from(ch)).unwrap(),
        '\u{007f}' => '\u{2421}',
        _ => '\u{fffd}',
    };
    Some((width, Token::ControlPicture(picture)))
}

fn csi(source: &str, prefix: usize) -> Option<(usize, &str, u8)> {
    let bytes = source.as_bytes();
    let mut intermediate = false;
    for (at, byte) in bytes
        .iter()
        .copied()
        .enumerate()
        .take(prefix + MAX_CSI)
        .skip(prefix)
    {
        match byte {
            0x40..=0x7e => return Some((at + 1, &source[prefix..at], byte)),
            0x20..=0x2f => intermediate = true,
            0x30..=0x3f if !intermediate => {}
            _ => return None,
        }
    }
    None
}

fn string_end(source: &str, prefix: usize, osc: bool) -> Option<usize> {
    for (offset, ch) in source[prefix..].char_indices() {
        let at = prefix + offset;
        if offset > MAX_STRING {
            return None;
        }
        match ch {
            '\x07' if osc => return Some(at + 1),
            '\u{009c}' => return Some(at + ch.len_utf8()),
            '\x1b' => return source[at..].starts_with("\x1b\\").then_some(at + 2),
            // A malformed control string must not consume the next log line or
            // another introducer. The scanner will sanitize those separately.
            '\n' | '\r' | '\u{0090}' | '\u{0098}' | '\u{009b}' | '\u{009d}' | '\u{009e}'
            | '\u{009f}' => return None,
            _ => {}
        }
    }
    None
}

fn number(value: &str) -> Option<u16> {
    if value.is_empty() {
        Some(0)
    } else {
        value.parse().ok()
    }
}
fn byte(value: Option<&str>) -> Option<u8> {
    let value = value?;
    if value.is_empty() {
        None
    } else {
        value.parse().ok()
    }
}
fn set_color(state: &mut State, role: u16, color: Color) {
    if role == 38 {
        state.color(color);
    } else {
        state.style.background = Some(color);
    }
}

fn colon(part: &str, state: &mut State) {
    let mut fields = part.split(':');
    let Some(role @ (38 | 48)) = fields.next().and_then(number) else {
        // Common underline variant SGR 4:0 / 4:1..5.
        if let Some(value) = part.strip_prefix("4:").and_then(number) {
            state.style.underline = value != 0;
        }
        return;
    };
    let kind = fields.next().and_then(number);
    let color = match kind {
        Some(5) => byte(fields.next()).map(Color::Indexed),
        Some(2) => {
            // ITU color space (empty/default/zero) is optional in common
            // xterm forms: 38:2:R:G:B and 38:2::R:G:B.
            let parts = fields.clone().count();
            if parts == 4 && !matches!(fields.next(), Some("" | "0")) {
                return;
            }
            if !(3..=4).contains(&parts) {
                return;
            }
            let (r, g, b) = (
                byte(fields.next()),
                byte(fields.next()),
                byte(fields.next()),
            );
            match (r, g, b) {
                (Some(r), Some(g), Some(b)) => Some(Color::Rgb([r, g, b])),
                _ => None,
            }
        }
        _ => None,
    };
    if let Some(color) = color
        && fields.next().is_none()
    {
        set_color(state, role, color);
    }
}

pub(super) fn apply(params: &str, state: &mut State) {
    state.explicit = true;
    let mut fields = params.split(';');
    while let Some(part) = fields.next() {
        if part.contains(':') {
            colon(part, state);
            continue;
        }
        let Some(code) = number(part) else { continue };
        match code {
            0 => *state = State::reset(),
            1 => state.style.bold = true,
            2 => state.style.dim = true,
            3 => state.style.italic = true,
            4 | 21 => state.style.underline = true,
            7 => state.style.inverse = true,
            9 => state.style.strikethrough = true,
            22 => {
                state.style.bold = false;
                state.style.dim = false;
            }
            23 => state.style.italic = false,
            24 => state.style.underline = false,
            27 => state.style.inverse = false,
            29 => state.style.strikethrough = false,
            30..=37 => state.color(Color::Indexed((code - 30) as u8)),
            90..=97 => state.color(Color::Indexed((code - 90 + 8) as u8)),
            39 => {
                state.style.foreground = None;
                state.paint = None;
            }
            40..=47 => state.style.background = Some(Color::Indexed((code - 40) as u8)),
            100..=107 => state.style.background = Some(Color::Indexed((code - 100 + 8) as u8)),
            49 => state.style.background = None,
            38 | 48 => {
                let mode = fields.next().and_then(number);
                let color = match mode {
                    Some(5) => byte(fields.next()).map(Color::Indexed),
                    Some(2) => {
                        let (r, g, b) = (
                            byte(fields.next()),
                            byte(fields.next()),
                            byte(fields.next()),
                        );
                        match (r, g, b) {
                            (Some(r), Some(g), Some(b)) => Some(Color::Rgb([r, g, b])),
                            _ => None,
                        }
                    }
                    // Unknown extended-color mode has no known arity. Do not
                    // re-interpret its operands as unrelated SGR codes.
                    _ => break,
                };
                if let Some(color) = color {
                    set_color(state, code, color);
                }
            }
            // Blink, conceal, cursor movement, and other styling extensions do
            // not hide or animate log text. No terminal state is mutated.
            _ => {}
        }
    }
}
