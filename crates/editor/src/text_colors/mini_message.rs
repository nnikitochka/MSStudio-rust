//! Static MiniMessage subset. Syntax and interpolation checked against
//! Adventure's documented format and the locally cached 4.26.1 sources.

use super::{Decoration, Effect, MC_COLORS, TagKey, Token, hex_rgb};

const MAX_TAG_BYTES: usize = 512;
const MAX_STOPS: usize = 16;

#[derive(Clone, Copy)]
pub(super) enum PaintSpec {
    Gradient {
        colors: [[u8; 3]; MAX_STOPS],
        len: usize,
        phase: f64,
    },
    Rainbow {
        reverse: bool,
        phase: i32,
    },
}

impl PaintSpec {
    pub(super) fn sample(self, index: usize, count: usize) -> [u8; 3] {
        match self {
            Self::Gradient { colors, len, phase } => {
                let position = if count > 1 {
                    index as f64 * (len - 1) as f64 / (count - 1) as f64
                } else {
                    0.
                };
                gradient_sample(&colors[..len], position, phase)
            }
            Self::Rainbow { reverse, phase } => {
                let index = if reverse {
                    count.saturating_sub(1).saturating_sub(index)
                } else {
                    index
                };
                let hue = (f64::from(index as f32 / count.max(1) as f32) + f64::from(phase) / 10.)
                    .rem_euclid(1.);
                hsv(hue as f32)
            }
        }
    }
}

fn mix(a: [u8; 3], b: [u8; 3], fraction: f64) -> [u8; 3] {
    std::array::from_fn(|i| {
        (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * fraction as f32).round() as u8
    })
}

fn gradient_sample(colors: &[[u8; 3]], position: f64, phase: f64) -> [u8; 3] {
    let len = colors.len();
    let reversed = phase < 0.;
    let phase = if reversed { 1. + phase } else { phase };
    let position = position + phase * (len - 1) as f64;
    let low = position.floor() as usize % len;
    let high = position.ceil() as usize % len;
    let slot = |i| if reversed { len - 1 - i } else { i };
    mix(colors[slot(low)], colors[slot(high)], position.fract())
}

fn hsv(hue: f32) -> [u8; 3] {
    let h = hue * 6.;
    let fract = h.fract();
    let rising = ((1. - (1. - fract)) * 255.) as u8;
    let falling = ((1. - fract) * 255.) as u8;
    match h.floor() as u8 % 6 {
        0 => [255, rising, 0],
        1 => [falling, 255, 0],
        2 => [0, 255, rising],
        3 => [0, falling, 255],
        4 => [rising, 0, 255],
        _ => [255, 0, falling],
    }
}

fn eq(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn unquote(arg: &str) -> &str {
    if let Some(first) = arg.as_bytes().first()
        && matches!(first, b'\'' | b'"')
        && arg.len() >= 2
        && arg.as_bytes().last() == Some(first)
    {
        return &arg[1..arg.len() - 1];
    }
    arg
}

fn color(arg: &str) -> Option<[u8; 3]> {
    let arg = unquote(arg);
    if let Some(hex) = arg.strip_prefix('#') {
        return hex_rgb(hex);
    }
    // Standard Minecraft NamedTextColor, not a CSS/HTML palette.
    let names = [
        "black",
        "dark_blue",
        "dark_green",
        "dark_aqua",
        "dark_red",
        "dark_purple",
        "gold",
        "gray",
        "dark_gray",
        "blue",
        "green",
        "aqua",
        "red",
        "light_purple",
        "yellow",
        "white",
    ];
    let arg = if eq(arg, "grey") {
        "gray"
    } else if eq(arg, "dark_grey") {
        "dark_gray"
    } else {
        arg
    };
    names
        .iter()
        .position(|name| eq(arg, name))
        .map(|i| MC_COLORS[i])
}

fn decoration(name: &str) -> Option<(TagKey, Decoration)> {
    let pairs = [
        (&["bold", "b"][..], TagKey::Bold, Decoration::Bold),
        (
            &["italic", "i", "em"][..],
            TagKey::Italic,
            Decoration::Italic,
        ),
        (
            &["underlined", "u"][..],
            TagKey::Underline,
            Decoration::Underline,
        ),
        (
            &["strikethrough", "st"][..],
            TagKey::Strikethrough,
            Decoration::Strikethrough,
        ),
        (
            &["obfuscated", "obf"][..],
            TagKey::Obfuscated,
            Decoration::Obfuscated,
        ),
    ];
    pairs
        .into_iter()
        .find(|(aliases, _, _)| aliases.iter().any(|a| eq(name, a)))
        .map(|(_, key, decoration)| (key, decoration))
}

fn phase(value: &str) -> Option<f64> {
    let phase = unquote(value).parse::<f64>().ok()?;
    (phase.is_finite() && (-1. ..=1.).contains(&phase)).then_some(phase)
}

/// A fixed-size set of color stops followed by an optional numeric phase.
fn gradient<'a>(
    args: impl Iterator<Item = &'a str>,
    transition: bool,
) -> Option<([[u8; 3]; MAX_STOPS], usize, f64)> {
    let mut colors = [[0; 3]; MAX_STOPS];
    let mut len = 0;
    let mut phase_value = 0.;
    let mut args = args.peekable();
    let has_args = args.peek().is_some();
    while let Some(arg) = args.next() {
        if let Some(rgb) = color(arg) {
            if len == MAX_STOPS {
                return None;
            }
            colors[len] = rgb;
            len += 1;
        } else if args.peek().is_none() {
            phase_value = phase(arg)?;
        } else {
            return None;
        }
    }
    if len == 0 {
        if transition && has_args {
            return None;
        }
        colors[0] = [255; 3];
        len = 2;
    }
    (len >= 2).then_some((colors, len, phase_value))
}

/// Scan one tag outside quotes. Unknown tags including their quoted arguments
/// are returned as literal units; never interpret markup inside click/hover.
pub(super) fn tag_end(source: &str) -> Option<usize> {
    let mut quote = None;
    let mut escaped = false;
    for (offset, ch) in source[1..].char_indices() {
        if offset >= MAX_TAG_BYTES || ch.is_control() {
            return None;
        }
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && quote.is_some() {
            escaped = true;
            continue;
        }
        if let Some(open) = quote {
            if ch == open {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '<' => return None,
            '>' => return Some(offset + 2),
            _ => {}
        }
    }
    None
}

pub(super) fn token(source: &str, plugin_hex: bool) -> Option<(usize, Token<'_>)> {
    let len = tag_end(source)?;
    let mut body = &source[1..len - 1];
    let close = body.starts_with('/');
    if close {
        body = &body[1..];
    }
    let self_closing = !close && body.ends_with('/');
    if self_closing {
        body = &body[..body.len() - 1];
    }
    let (negated, body) = if let Some(inner) = body.strip_prefix('!') {
        (true, inner)
    } else {
        (false, body)
    };
    let mut parts = body.split(':');
    let name = parts.next()?;
    let token = if close {
        if parts.next().is_some() {
            Token::Literal
        } else if let Some((key, _)) = decoration(name) {
            Token::Close(key)
        } else if eq(name, "color") || eq(name, "colour") || eq(name, "c") {
            Token::Close(TagKey::Color)
        } else if eq(name, "gradient") {
            Token::Close(TagKey::Gradient)
        } else if eq(name, "rainbow") {
            Token::Close(TagKey::Rainbow)
        } else if eq(name, "transition") {
            Token::Close(TagKey::Transition)
        } else if let Some(rgb) = color(name) {
            Token::Close(TagKey::Named(rgb))
        } else {
            Token::Literal
        }
    } else if let Some((key, deco)) = decoration(name) {
        let value = match parts.next().map(unquote) {
            None => !negated,
            Some(v) if eq(v, "true") && !negated => true,
            Some(v) if eq(v, "false") && !negated => false,
            _ => return Some((len, Token::Literal)),
        };
        if parts.next().is_some() {
            Token::Literal
        } else {
            Token::Open {
                key,
                effect: Effect::Decoration(deco, value),
                self_closing,
            }
        }
    } else if negated {
        Token::Literal
    } else if eq(name, "reset") && parts.next().is_none() {
        Token::Reset
    } else if (eq(name, "newline") || eq(name, "br")) && parts.next().is_none() {
        Token::Replace("\n")
    } else if eq(name, "color") || eq(name, "colour") || eq(name, "c") {
        let rgb = parts.next().and_then(color);
        match (rgb, parts.next()) {
            (Some(rgb), None) => Token::Open {
                key: TagKey::Color,
                effect: Effect::Color(rgb),
                self_closing,
            },
            _ => Token::Literal,
        }
    } else if eq(name, "gradient") || eq(name, "transition") {
        if let Some((colors, n, phase)) = gradient(parts, eq(name, "transition")) {
            let effect = if eq(name, "gradient") {
                Effect::Paint(PaintSpec::Gradient {
                    colors,
                    len: n,
                    phase,
                })
            } else {
                Effect::Color(gradient_sample(&colors[..n], 0., phase))
            };
            Token::Open {
                key: if eq(name, "gradient") {
                    TagKey::Gradient
                } else {
                    TagKey::Transition
                },
                effect,
                self_closing,
            }
        } else {
            Token::Literal
        }
    } else if eq(name, "rainbow") {
        let arg = parts.next().map(unquote).unwrap_or("");
        let (reverse, value) = arg.strip_prefix('!').map_or((false, arg), |v| (true, v));
        let phase = if value.is_empty() {
            Some(0)
        } else {
            value.parse::<i32>().ok()
        };
        match (phase, parts.next()) {
            (Some(phase), None) => Token::Open {
                key: TagKey::Rainbow,
                effect: Effect::Paint(PaintSpec::Rainbow { reverse, phase }),
                self_closing,
            },
            _ => Token::Literal,
        }
    } else if plugin_hex && eq(name, "solid") {
        // IridiumColorAPI uses unprefixed 6-digit hex in a SOLID marker.
        let rgb = parts.next().and_then(hex_rgb);
        match (rgb, parts.next()) {
            (Some(rgb), None) => Token::Legacy(super::Legacy::Color(rgb)),
            _ => Token::Literal,
        }
    } else if let Some(rgb) = color(name) {
        if parts.next().is_none() {
            Token::Open {
                key: TagKey::Named(rgb),
                effect: Effect::Color(rgb),
                self_closing,
            }
        } else {
            Token::Literal
        }
    } else {
        Token::Literal
    };
    Some((len, token))
}
