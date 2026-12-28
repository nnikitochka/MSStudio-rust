//! Сочетания клавиш редактора и охрана активного жеста.
#[cfg(test)]
use eframe::egui::os::OperatingSystem;
use eframe::egui::{Event, Key, Modifiers};
use msstudio::keymap::ActionId;

use crate::ui::keymap::{self, Bindings};

use crate::presentation::{DiagnosticDirection, EditorInput, EditorMove, EditorOperation};

/// Компоновка текста и обычная навигация остаются нативными; действия
/// редактора берутся из действующей карты сочетаний.
pub(super) fn key_command(
    bindings: &Bindings,
    key: Key,
    physical_key: Option<Key>,
    mods: Modifiers,
) -> Option<EditorInput> {
    let plain = !(mods.ctrl || mods.alt || mods.command || mods.mac_cmd);
    let shift = mods.shift;
    let movement = |direction| {
        Some(EditorInput::Move {
            direction,
            extend: shift,
        })
    };
    let operation = |op| Some(EditorInput::Operation(op));

    for (action, command) in [
        (
            ActionId::ToggleComment,
            EditorInput::Operation(EditorOperation::ToggleComment),
        ),
        (
            ActionId::DuplicateLine,
            EditorInput::Operation(EditorOperation::Duplicate),
        ),
        (
            ActionId::DeleteLine,
            EditorInput::Operation(EditorOperation::DeleteLine),
        ),
        (
            ActionId::MoveLineUp,
            EditorInput::Operation(EditorOperation::MoveLine { down: false }),
        ),
        (
            ActionId::MoveLineDown,
            EditorInput::Operation(EditorOperation::MoveLine { down: true }),
        ),
        (
            ActionId::ExpandSelection,
            EditorInput::ExpandSelection { shrink: false },
        ),
        (
            ActionId::ShrinkSelection,
            EditorInput::ExpandSelection { shrink: true },
        ),
        (ActionId::Undo, EditorInput::Undo),
        (ActionId::Redo, EditorInput::Redo),
        (ActionId::EditorSelectAll, EditorInput::SelectAll),
        (ActionId::EditorCopy, EditorInput::Copy),
        (ActionId::EditorCut, EditorInput::Cut),
        (ActionId::ScrollLineUp, EditorInput::ScrollRows(-1)),
        (ActionId::ScrollLineDown, EditorInput::ScrollRows(1)),
        (
            ActionId::NextDiagnostic,
            EditorInput::Diagnostic(DiagnosticDirection::Next),
        ),
        (
            ActionId::PreviousDiagnostic,
            EditorInput::Diagnostic(DiagnosticDirection::Previous),
        ),
        (
            ActionId::DocumentStart,
            EditorInput::Move {
                direction: EditorMove::DocumentStart,
                extend: false,
            },
        ),
        (
            ActionId::DocumentEnd,
            EditorInput::Move {
                direction: EditorMove::DocumentEnd,
                extend: false,
            },
        ),
        (
            ActionId::ExtendDocumentStart,
            EditorInput::Move {
                direction: EditorMove::DocumentStart,
                extend: true,
            },
        ),
        (
            ActionId::ExtendDocumentEnd,
            EditorInput::Move {
                direction: EditorMove::DocumentEnd,
                extend: true,
            },
        ),
        (
            ActionId::DeleteWordLeft,
            EditorInput::DeleteWord { backward: true },
        ),
        (
            ActionId::DeleteWordRight,
            EditorInput::DeleteWord { backward: false },
        ),
        (
            ActionId::WordLeft,
            EditorInput::Move {
                direction: EditorMove::WordLeft,
                extend: false,
            },
        ),
        (
            ActionId::WordRight,
            EditorInput::Move {
                direction: EditorMove::WordRight,
                extend: false,
            },
        ),
        (
            ActionId::ExtendWordLeft,
            EditorInput::Move {
                direction: EditorMove::WordLeft,
                extend: true,
            },
        ),
        (
            ActionId::ExtendWordRight,
            EditorInput::Move {
                direction: EditorMove::WordRight,
                extend: true,
            },
        ),
        (
            ActionId::LineStart,
            EditorInput::Move {
                direction: EditorMove::Home,
                extend: false,
            },
        ),
        (
            ActionId::LineEnd,
            EditorInput::Move {
                direction: EditorMove::End,
                extend: false,
            },
        ),
        (
            ActionId::ExtendLineStart,
            EditorInput::Move {
                direction: EditorMove::Home,
                extend: true,
            },
        ),
        (
            ActionId::ExtendLineEnd,
            EditorInput::Move {
                direction: EditorMove::End,
                extend: true,
            },
        ),
    ] {
        if bindings.matches_key(action, key, physical_key, mods) {
            return Some(command);
        }
    }

    match key {
        Key::Tab if plain => operation(if shift {
            EditorOperation::Unindent
        } else {
            EditorOperation::Indent
        }),
        Key::Enter if plain && !shift => operation(EditorOperation::Enter),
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
        let bindings = keymap::active(ui.ctx());
        ui.input_mut(|input| {
            if input.focused {
                input.events.retain(|event| {
                    if let Some(direction) = diagnostic_shortcut(&bindings, event) {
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

fn diagnostic_shortcut(bindings: &Bindings, event: &Event) -> Option<DiagnosticDirection> {
    if bindings.matches(ActionId::NextDiagnostic, event) {
        Some(DiagnosticDirection::Next)
    } else if bindings.matches(ActionId::PreviousDiagnostic, event) {
        Some(DiagnosticDirection::Previous)
    } else {
        None
    }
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
