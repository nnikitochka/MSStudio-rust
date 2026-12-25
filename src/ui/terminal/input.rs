//! xterm-256color keyboard and mouse encoding. Native text/IME events carry UTF-8;
//! cursor/control keys are encoded once from their semantic event.
use eframe::egui::{Key, Modifiers, PointerButton};
use msstudio::terminal::Mode;

pub(super) fn key(key: Key, m: Modifiers, mode: Mode) -> Option<Vec<u8>> {
    if m.mac_cmd {
        return None;
    }
    let mut out = Vec::new();
    let ctrl = m.ctrl;
    if ctrl {
        let c = match key {
            Key::A => 1,
            Key::B => 2,
            Key::C => 3,
            Key::D => 4,
            Key::E => 5,
            Key::F => 6,
            Key::G => 7,
            Key::H => 8,
            Key::I => 9,
            Key::J => 10,
            Key::K => 11,
            Key::L => 12,
            Key::M => 13,
            Key::N => 14,
            Key::O => 15,
            Key::P => 16,
            Key::Q => 17,
            Key::R => 18,
            Key::S => 19,
            Key::T => 20,
            Key::U => 21,
            Key::V => 22,
            Key::W => 23,
            Key::X => 24,
            Key::Y => 25,
            Key::Z => 26,
            Key::Space | Key::Num2 => 0,
            Key::OpenBracket => 27,
            Key::Backslash => 28,
            Key::CloseBracket => 29,
            Key::Num6 => 30,
            Key::Minus => 31,
            _ => 255,
        };
        if c != 255 {
            if m.alt {
                out.push(27);
            }
            out.push(c);
            return Some(out);
        }
    }
    let modifiers = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(ctrl);
    let cursor = match key {
        Key::ArrowUp => Some('A'),
        Key::ArrowDown => Some('B'),
        Key::ArrowRight => Some('C'),
        Key::ArrowLeft => Some('D'),
        Key::Home => Some('H'),
        Key::End => Some('F'),
        _ => None,
    };
    if let Some(ch) = cursor {
        return Some(if modifiers > 1 {
            format!("\x1b[1;{modifiers}{ch}").into_bytes()
        } else if mode.contains(Mode::APP_CURSOR) {
            format!("\x1bO{ch}").into_bytes()
        } else {
            format!("\x1b[{ch}").into_bytes()
        });
    }
    let f = match key {
        Key::F1 => Some('P'),
        Key::F2 => Some('Q'),
        Key::F3 => Some('R'),
        Key::F4 => Some('S'),
        _ => None,
    };
    if let Some(c) = f {
        return Some(if modifiers > 1 {
            format!("\x1b[1;{modifiers}{c}").into_bytes()
        } else {
            format!("\x1bO{c}").into_bytes()
        });
    }
    let tilde = match key {
        Key::Insert => 2,
        Key::Delete => 3,
        Key::PageUp => 5,
        Key::PageDown => 6,
        Key::F5 => 15,
        Key::F6 => 17,
        Key::F7 => 18,
        Key::F8 => 19,
        Key::F9 => 20,
        Key::F10 => 21,
        Key::F11 => 23,
        Key::F12 => 24,
        _ => 0,
    };
    if tilde != 0 {
        return Some(if modifiers > 1 {
            format!("\x1b[{tilde};{modifiers}~").into_bytes()
        } else {
            format!("\x1b[{tilde}~").into_bytes()
        });
    }
    if key == Key::Tab && m.shift {
        return Some(b"\x1b[Z".to_vec());
    }
    let byte = match key {
        Key::Escape => 27,
        Key::Enter => 13,
        Key::Tab => 9,
        Key::Backspace => {
            if ctrl {
                8
            } else {
                127
            }
        }
        _ => return None,
    };
    if m.alt {
        out.push(27);
    }
    out.push(byte);
    Some(out)
}

pub(super) fn mouse(button: PointerButton) -> Option<u8> {
    match button {
        PointerButton::Primary => Some(0),
        PointerButton::Middle => Some(1),
        PointerButton::Secondary => Some(2),
        _ => None,
    }
}
pub(super) fn report(
    mode: Mode,
    button: u8,
    col: usize,
    row: usize,
    mods: Modifiers,
    release: bool,
    motion: bool,
) -> Option<Vec<u8>> {
    let code = button
        + if motion { 32 } else { 0 }
        + if mods.shift { 4 } else { 0 }
        + if mods.alt { 8 } else { 0 }
        + if mods.ctrl { 16 } else { 0 };
    if mode.contains(Mode::SGR_MOUSE) {
        return Some(
            format!(
                "\x1b[<{code};{};{}{}",
                col + 1,
                row + 1,
                if release { 'm' } else { 'M' }
            )
            .into_bytes(),
        );
    }
    let code = if release { 3 + (code & 28) } else { code };
    let mut out = vec![27, b'[', b'M', code + 32];
    for value in [col + 33, row + 33] {
        if mode.contains(Mode::UTF8_MOUSE) {
            let c = char::from_u32(u32::try_from(value).ok()?)?;
            let mut b = [0; 4];
            out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
        } else {
            out.push(u8::try_from(value).ok()?);
        }
    }
    Some(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn xterm_keys_and_mouse() {
        assert_eq!(key(Key::C, Modifiers::CTRL, Mode::NONE).unwrap(), b"\x03");
        assert_eq!(key(Key::Z, Modifiers::CTRL, Mode::NONE).unwrap(), b"\x1a");
        assert_eq!(
            key(Key::ArrowUp, Modifiers::NONE, Mode::APP_CURSOR).unwrap(),
            b"\x1bOA"
        );
        assert_eq!(
            key(Key::ArrowLeft, Modifiers::ALT, Mode::NONE).unwrap(),
            b"\x1b[1;3D"
        );
        assert_eq!(
            key(Key::F5, Modifiers::NONE, Mode::NONE).unwrap(),
            b"\x1b[15~"
        );
        assert_eq!(
            report(Mode::SGR_MOUSE, 0, 9, 4, Modifiers::NONE, false, false).unwrap(),
            b"\x1b[<0;10;5M"
        );
        assert_eq!(
            report(Mode::SGR_MOUSE, 0, 9, 4, Modifiers::NONE, true, false).unwrap(),
            b"\x1b[<0;10;5m"
        );
    }
}
