//! Физические модификаторы и стабильные имена клавиш без зависимости от UI.

use serde::{Deserialize, Serialize};

macro_rules! key_codes {
    ($($key:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
        pub enum KeyCode {
            $(#[serde(rename = $name)] $key),+
        }

        impl KeyCode {
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$key),)+
                    _ => None,
                }
            }

            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$key => $name),+
                }
            }
        }
    };
}

key_codes! {
    ArrowDown => "Down",
    ArrowLeft => "Left",
    ArrowRight => "Right",
    ArrowUp => "Up",
    Escape => "Escape",
    Tab => "Tab",
    Backspace => "Backspace",
    Enter => "Enter",
    Space => "Space",
    Insert => "Insert",
    Delete => "Delete",
    Home => "Home",
    End => "End",
    PageUp => "PageUp",
    PageDown => "PageDown",
    Colon => "Colon",
    Comma => "Comma",
    Backslash => "Backslash",
    Slash => "Slash",
    Pipe => "Pipe",
    Questionmark => "Questionmark",
    Exclamationmark => "Exclamationmark",
    OpenBracket => "OpenBracket",
    CloseBracket => "CloseBracket",
    OpenCurlyBracket => "OpenCurlyBracket",
    CloseCurlyBracket => "CloseCurlyBracket",
    Backtick => "Backtick",
    Minus => "Minus",
    Period => "Period",
    Plus => "Plus",
    Equals => "Equals",
    Semicolon => "Semicolon",
    Quote => "Quote",
    Num0 => "0",
    Num1 => "1",
    Num2 => "2",
    Num3 => "3",
    Num4 => "4",
    Num5 => "5",
    Num6 => "6",
    Num7 => "7",
    Num8 => "8",
    Num9 => "9",
    A => "A",
    B => "B",
    C => "C",
    D => "D",
    E => "E",
    F => "F",
    G => "G",
    H => "H",
    I => "I",
    J => "J",
    K => "K",
    L => "L",
    M => "M",
    N => "N",
    O => "O",
    P => "P",
    Q => "Q",
    R => "R",
    S => "S",
    T => "T",
    U => "U",
    V => "V",
    W => "W",
    X => "X",
    Y => "Y",
    Z => "Z",
    F1 => "F1",
    F2 => "F2",
    F3 => "F3",
    F4 => "F4",
    F5 => "F5",
    F6 => "F6",
    F7 => "F7",
    F8 => "F8",
    F9 => "F9",
    F10 => "F10",
    F11 => "F11",
    F12 => "F12",
    F13 => "F13",
    F14 => "F14",
    F15 => "F15",
    F16 => "F16",
    F17 => "F17",
    F18 => "F18",
    F19 => "F19",
    F20 => "F20",
    F21 => "F21",
    F22 => "F22",
    F23 => "F23",
    F24 => "F24",
    F25 => "F25",
    F26 => "F26",
    F27 => "F27",
    F28 => "F28",
    F29 => "F29",
    F30 => "F30",
    F31 => "F31",
    F32 => "F32",
    F33 => "F33",
    F34 => "F34",
    F35 => "F35",
    BrowserBack => "BrowserBack",
    BrowserForward => "BrowserForward",
    BrowserRefresh => "BrowserRefresh",
    BrowserSearch => "BrowserSearch",
    BrowserHome => "BrowserHome",
    BrowserFavorites => "BrowserFavorites",
    BrowserStop => "BrowserStop",
    MediaPlayPause => "MediaPlayPause",
    MediaTrackNext => "MediaTrackNext",
    MediaTrackPrevious => "MediaTrackPrevious",
    MediaStop => "MediaStop",
    AudioVolumeMute => "AudioVolumeMute",
    AudioVolumeDown => "AudioVolumeDown",
    AudioVolumeUp => "AudioVolumeUp",
    LaunchMail => "LaunchMail",
    LaunchApp1 => "LaunchApp1",
    LaunchApp2 => "LaunchApp2",
    IntlBackslash => "IntlBackslash",
    Pause => "Pause",
    Menu => "Menu",
    Help => "Help",
    Clear => "Clear",
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Modifiers {
    #[serde(skip_serializing_if = "is_false")]
    pub ctrl: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub alt: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub shift: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub mac_cmd: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Modifiers {
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
        mac_cmd: false,
    };
    pub const CTRL: Self = Self {
        ctrl: true,
        ..Self::NONE
    };
    pub const ALT: Self = Self {
        alt: true,
        ..Self::NONE
    };
    pub const SHIFT: Self = Self {
        shift: true,
        ..Self::NONE
    };
    pub const CMD: Self = Self {
        mac_cmd: true,
        ..Self::NONE
    };
    pub const CTRL_ALT: Self = Self {
        alt: true,
        ..Self::CTRL
    };
    pub const CTRL_SHIFT: Self = Self {
        shift: true,
        ..Self::CTRL
    };
    pub const ALT_SHIFT: Self = Self {
        shift: true,
        ..Self::ALT
    };
    pub const CMD_SHIFT: Self = Self {
        shift: true,
        ..Self::CMD
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stroke {
    pub key: KeyCode,
    #[serde(default)]
    pub modifiers: Modifiers,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Binding {
    Stroke(Stroke),
    DoubleShift,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Platform {
    Mac,
    Other,
}
