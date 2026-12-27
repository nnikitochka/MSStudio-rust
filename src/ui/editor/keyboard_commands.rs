//! Сочетания клавиш редактора и охрана активного жеста.
use eframe::egui::{Event, InputState, Key, Modifiers, os::OperatingSystem};

use crate::presentation::{DiagnosticDirection, EditorInput, EditorMove, EditorOperation};

pub(in crate::ui) fn primary_modifier(os: OperatingSystem, modifiers: Modifiers) -> bool {
    !modifiers.alt
        && if os == OperatingSystem::Mac {
            modifiers.mac_cmd && !modifiers.ctrl
        } else {
            modifiers.ctrl && !modifiers.mac_cmd
        }
}

/// Разрешает Shift для выбора текста и перестановки строк, но не AltGr.
fn option_modifier(modifiers: Modifiers) -> bool {
    modifiers.alt && !(modifiers.ctrl || modifiers.mac_cmd || modifiers.command)
}

fn consume_pressed(
    input: &mut InputState,
    key: Key,
    matches_modifiers: impl Fn(Modifiers) -> bool,
) -> bool {
    let mut consumed = false;
    input.events.retain(|event| {
        let matches = matches!(event, Event::Key {
            key: event_key,
            pressed: true,
            modifiers,
            ..
        } if *event_key == key && matches_modifiers(*modifiers));
        consumed |= matches;
        !matches
    });
    consumed
}

/// На Mac Option+←/→ принадлежит навигации по словам, как в IDEA.
pub(in crate::ui) fn consume_tab_arrow(
    input: &mut InputState,
    key: Key,
    os: OperatingSystem,
) -> bool {
    if os == OperatingSystem::Mac {
        consume_pressed(input, key, |mods| {
            mods == Modifiers::CTRL | Modifiers::SHIFT
        })
    } else {
        input.consume_key(Modifiers::ALT, key)
    }
}

pub(in crate::ui) fn consume_close_content(input: &mut InputState, os: OperatingSystem) -> bool {
    if os == OperatingSystem::Mac {
        consume_pressed(input, Key::W, |mods| {
            primary_modifier(os, mods) && !mods.shift
        })
    } else {
        input.consume_key(Modifiers::CTRL, Key::F4)
    }
}

/// Общие действия редактора, с отличиями только в раскладке macOS.
pub(super) fn key_command(
    key: Key,
    physical_key: Option<Key>,
    mods: Modifiers,
    os: OperatingSystem,
) -> Option<EditorInput> {
    let mac = os == OperatingSystem::Mac;
    let primary = primary_modifier(os, mods);
    let option = option_modifier(mods);
    let word = if mac { option } else { primary };
    let plain = !(mods.ctrl || mods.alt || mods.command || mods.mac_cmd);
    let shift = mods.shift;
    let movement = |direction| {
        Some(EditorInput::Move {
            direction,
            extend: shift,
        })
    };
    let operation = |op| Some(EditorInput::Operation(op));

    // Ctrl+/ — физическая клавиша Slash независимо от раскладки.
    // Логическая Slash также поддерживается, когда символ расположен
    // на другой клавише или платформа не передала физический код.
    if primary && !shift && (physical_key == Some(Key::Slash) || key == Key::Slash) {
        return operation(EditorOperation::ToggleComment);
    }

    if let Some(direction) = diagnostic_key(key, mods) {
        return Some(EditorInput::Diagnostic(direction));
    }
    match key {
        Key::Tab if plain => operation(if shift {
            EditorOperation::Unindent
        } else {
            EditorOperation::Indent
        }),
        Key::Enter if plain && !shift => operation(EditorOperation::Enter),
        Key::D if primary && !shift => operation(EditorOperation::Duplicate),
        Key::Y if !mac && primary && !shift => operation(EditorOperation::DeleteLine),
        Key::Backspace if mac && primary && !shift => operation(EditorOperation::DeleteLine),
        Key::ArrowUp | Key::ArrowDown if option && shift => operation(EditorOperation::MoveLine {
            down: key == Key::ArrowDown,
        }),
        Key::W if !mac && primary => Some(EditorInput::ExpandSelection { shrink: shift }),
        Key::ArrowUp | Key::ArrowDown if mac && option => Some(EditorInput::ExpandSelection {
            shrink: key == Key::ArrowDown,
        }),
        Key::Z if primary => Some(if shift {
            EditorInput::Redo
        } else {
            EditorInput::Undo
        }),
        Key::A if primary && !shift => Some(EditorInput::SelectAll),
        Key::Backspace | Key::Delete if word && !shift => Some(EditorInput::DeleteWord {
            backward: key == Key::Backspace,
        }),
        Key::ArrowLeft if word => movement(EditorMove::WordLeft),
        Key::ArrowRight if word => movement(EditorMove::WordRight),
        Key::ArrowLeft if mac && primary => movement(EditorMove::Home),
        Key::ArrowRight if mac && primary => movement(EditorMove::End),
        // В раскладке IDEA Mac OS X 10.5+ прокрутке строки не назначены клавиши.
        Key::ArrowUp if !mac && primary && !shift => Some(EditorInput::ScrollRows(-1)),
        Key::ArrowDown if !mac && primary && !shift => Some(EditorInput::ScrollRows(1)),
        Key::Home if primary => movement(EditorMove::DocumentStart),
        Key::End if primary => movement(EditorMove::DocumentEnd),
        Key::ArrowLeft if plain => movement(EditorMove::Left),
        Key::ArrowRight if plain => movement(EditorMove::Right),
        Key::Home if plain => movement(EditorMove::Home),
        Key::End if plain => movement(EditorMove::End),
        Key::Backspace if plain => Some(EditorInput::Backspace),
        Key::Delete if plain => Some(EditorInput::Delete),
        _ => None,
    }
}

/// Просмотр без редактируемого буфера оставляет F2 / Shift+F2 у диагностики,
/// но не забирает клавиши у всплывающей панели.
pub(in crate::ui::editor) fn preview_diagnostics(
    ui: &eframe::egui::Ui,
    file: crate::workspace::FileId,
    actions: &mut Vec<crate::presentation::Action>,
) {
    if !eframe::egui::Popup::is_any_open(ui.ctx()) {
        ui.input_mut(|input| {
            if input.focused {
                input.events.retain(|event| {
                    if let Some(direction) = diagnostic_shortcut(event) {
                        actions.push(crate::presentation::Action::NavigateDiagnostic(
                            file, direction,
                        ));
                        false
                    } else {
                        true
                    }
                });
            }
        });
    }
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

fn diagnostic_key(key: Key, modifiers: Modifiers) -> Option<DiagnosticDirection> {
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

#[cfg(test)]
mod tests;
