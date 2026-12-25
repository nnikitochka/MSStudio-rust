//! Сочетания клавиш редактора и охрана активного жеста.
use eframe::egui::{Event, Key, Modifiers, os::OperatingSystem};

use crate::presentation::{DiagnosticDirection, EditorOperation as Operation};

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

pub(in crate::ui::editor) fn expansion_key(key: Key, mods: Modifiers) -> Option<bool> {
    (key == Key::W && mods.ctrl && !mods.alt && !mods.mac_cmd).then_some(mods.shift)
}

pub(in crate::ui) fn diagnostic_shortcut(event: &Event) -> Option<DiagnosticDirection> {
    let Event::Key {
        key,
        pressed: true,
        modifiers,
        ..
    } = event
    else {
        return None;
    };
    diagnostic_key(*key, *modifiers)
}

pub(in crate::ui::editor) fn diagnostic_key(
    key: Key,
    modifiers: Modifiers,
) -> Option<DiagnosticDirection> {
    (key == Key::F2
        && !modifiers.alt
        && !modifiers.ctrl
        && !modifiers.command
        && !modifiers.mac_cmd)
        .then_some(if modifiers.shift {
            DiagnosticDirection::Previous
        } else {
            DiagnosticDirection::Next
        })
}

pub(in crate::ui::editor) fn conflicting_input(event: &Event) -> bool {
    match event {
        Event::Key {
            key, pressed: true, ..
        } => !matches!(
            key,
            Key::ControlLeft
                | Key::ControlRight
                | Key::ShiftLeft
                | Key::ShiftRight
                | Key::AltLeft
                | Key::AltRight
                | Key::SuperLeft
                | Key::SuperRight
        ),
        Event::Text(_)
        | Event::Copy
        | Event::Cut
        | Event::Paste(_)
        | Event::MiddleClickPaste { .. }
        | Event::AccessKitActionRequest(_) => true,
        Event::Ime(
            eframe::egui::ImeEvent::Preedit { text, .. } | eframe::egui::ImeEvent::Commit(text),
        ) => !text.is_empty(),
        _ => false,
    }
}
