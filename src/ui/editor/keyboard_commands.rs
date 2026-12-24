//! Общие сочетания клавиш редактирования для двух поверхностей.
use eframe::egui::{Key, Modifiers, os::OperatingSystem};

use crate::presentation::EditorOperation as Operation;

pub(super) fn operation(key: Key, m: Modifiers, os: OperatingSystem) -> Option<Operation> {
    match key {
        Key::Tab if !(m.ctrl || m.alt || m.command || m.mac_cmd) => Some(if m.shift {
            Operation::Unindent
        } else {
            Operation::Indent
        }),
        Key::Enter if m.is_none() => Some(Operation::Enter),
        Key::Slash if os != OperatingSystem::Mac && m.ctrl && !(m.alt || m.shift || m.mac_cmd) => {
            Some(Operation::ToggleComment)
        }
        Key::D if os != OperatingSystem::Mac && m.ctrl && !(m.alt || m.shift || m.mac_cmd) => {
            Some(Operation::Duplicate)
        }
        Key::Y if os != OperatingSystem::Mac && m.ctrl && !(m.alt || m.shift || m.mac_cmd) => {
            Some(Operation::DeleteLine)
        }
        Key::ArrowUp | Key::ArrowDown
            if os == OperatingSystem::Nix
                && m.alt
                && m.shift
                && !(m.ctrl || m.command || m.mac_cmd) =>
        {
            Some(Operation::MoveLine {
                down: key == Key::ArrowDown,
            })
        }
        _ => None,
    }
}
