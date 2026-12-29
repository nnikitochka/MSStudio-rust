use super::*;

fn default_key_command(
    key: Key,
    physical: Option<Key>,
    mods: Modifiers,
    os: OperatingSystem,
) -> Option<EditorInput> {
    let ctx = eframe::egui::Context::default();
    ctx.set_os(os);
    key_command(&keymap::active(&ctx), key, physical, mods)
}

const CTRL: Modifiers = Modifiers::CTRL.plus(Modifiers::COMMAND);
const CMD: Modifiers = Modifiers::MAC_CMD.plus(Modifiers::COMMAND);
const OPTION: Modifiers = Modifiers::ALT;
const SHIFT: Modifiers = Modifiers::SHIFT;

macro_rules! mapped {
    ($os:expr, $key:ident, $mods:expr, $pattern:pat) => {
        assert!(
            matches!(
                default_key_command(Key::$key, None, $mods, $os),
                Some($pattern)
            ),
            "{:?} {:?} {:?}",
            $os,
            Key::$key,
            $mods,
        )
    };
}

#[test]
fn linux_and_windows_use_the_same_editor_commands() {
    for os in [OperatingSystem::Nix, OperatingSystem::Windows] {
        mapped!(
            os,
            Backspace,
            CTRL,
            EditorInput::DeleteWord { backward: true }
        );
        mapped!(
            os,
            Delete,
            CTRL,
            EditorInput::DeleteWord { backward: false }
        );
        mapped!(
            os,
            ArrowLeft,
            CTRL,
            EditorInput::Move {
                direction: EditorMove::WordLeft,
                extend: false
            }
        );
        mapped!(
            os,
            ArrowRight,
            CTRL,
            EditorInput::Move {
                direction: EditorMove::WordRight,
                extend: false
            }
        );
        mapped!(
            os,
            ArrowLeft,
            CTRL | SHIFT,
            EditorInput::Move {
                direction: EditorMove::WordLeft,
                extend: true
            }
        );
        mapped!(
            os,
            ArrowRight,
            CTRL | SHIFT,
            EditorInput::Move {
                direction: EditorMove::WordRight,
                extend: true
            }
        );
        mapped!(os, ArrowUp, CTRL, EditorInput::ScrollRows(-1));
        mapped!(os, ArrowDown, CTRL, EditorInput::ScrollRows(1));
        mapped!(
            os,
            ArrowUp,
            OPTION | SHIFT,
            EditorInput::Operation(EditorOperation::MoveLine { down: false })
        );
        mapped!(
            os,
            ArrowDown,
            OPTION | SHIFT,
            EditorInput::Operation(EditorOperation::MoveLine { down: true })
        );
        mapped!(os, W, CTRL, EditorInput::ExpandSelection { shrink: false });
        mapped!(
            os,
            W,
            CTRL | SHIFT,
            EditorInput::ExpandSelection { shrink: true }
        );
        mapped!(
            os,
            Slash,
            CTRL,
            EditorInput::Operation(EditorOperation::ToggleComment)
        );
        mapped!(
            os,
            D,
            CTRL,
            EditorInput::Operation(EditorOperation::Duplicate)
        );
        mapped!(
            os,
            Y,
            CTRL,
            EditorInput::Operation(EditorOperation::DeleteLine)
        );
        mapped!(os, Z, CTRL, EditorInput::Undo);
        mapped!(os, Z, CTRL | SHIFT, EditorInput::Redo);
        mapped!(os, A, CTRL, EditorInput::SelectAll);
        mapped!(
            os,
            Home,
            CTRL,
            EditorInput::Move {
                direction: EditorMove::DocumentStart,
                extend: false
            }
        );
        mapped!(
            os,
            End,
            CTRL | SHIFT,
            EditorInput::Move {
                direction: EditorMove::DocumentEnd,
                extend: true
            }
        );
        mapped!(os, Backspace, Modifiers::NONE, EditorInput::Backspace);
        for (key, mods) in [
            (Key::Backspace, CTRL | SHIFT),
            (Key::ArrowUp, CTRL | SHIFT),
            (Key::ArrowLeft, OPTION),
            (Key::ArrowRight, OPTION | SHIFT),
            (Key::W, CMD),
        ] {
            assert!(default_key_command(key, None, mods, os).is_none());
        }
    }
}

#[test]
fn mac_uses_idea_option_and_command_without_reserved_chords() {
    let mac = OperatingSystem::Mac;
    mapped!(
        mac,
        Backspace,
        OPTION,
        EditorInput::DeleteWord { backward: true }
    );
    mapped!(
        mac,
        Delete,
        OPTION,
        EditorInput::DeleteWord { backward: false }
    );
    mapped!(
        mac,
        ArrowLeft,
        OPTION,
        EditorInput::Move {
            direction: EditorMove::WordLeft,
            extend: false
        }
    );
    mapped!(
        mac,
        ArrowRight,
        OPTION | SHIFT,
        EditorInput::Move {
            direction: EditorMove::WordRight,
            extend: true
        }
    );
    mapped!(
        mac,
        ArrowUp,
        OPTION,
        EditorInput::ExpandSelection { shrink: false }
    );
    mapped!(
        mac,
        ArrowDown,
        OPTION,
        EditorInput::ExpandSelection { shrink: true }
    );
    mapped!(
        mac,
        ArrowUp,
        OPTION | SHIFT,
        EditorInput::Operation(EditorOperation::MoveLine { down: false })
    );
    mapped!(
        mac,
        ArrowDown,
        OPTION | SHIFT,
        EditorInput::Operation(EditorOperation::MoveLine { down: true })
    );
    mapped!(
        mac,
        Slash,
        CMD,
        EditorInput::Operation(EditorOperation::ToggleComment)
    );
    mapped!(
        mac,
        D,
        CMD,
        EditorInput::Operation(EditorOperation::Duplicate)
    );
    mapped!(
        mac,
        Backspace,
        CMD,
        EditorInput::Operation(EditorOperation::DeleteLine)
    );
    mapped!(mac, Z, CMD, EditorInput::Undo);
    mapped!(mac, Z, CMD | SHIFT, EditorInput::Redo);
    mapped!(mac, A, CMD, EditorInput::SelectAll);
    mapped!(
        mac,
        ArrowLeft,
        CMD,
        EditorInput::Move {
            direction: EditorMove::Home,
            extend: false
        }
    );
    mapped!(
        mac,
        ArrowRight,
        CMD | SHIFT,
        EditorInput::Move {
            direction: EditorMove::End,
            extend: true
        }
    );
    mapped!(
        mac,
        Home,
        CMD | SHIFT,
        EditorInput::Move {
            direction: EditorMove::DocumentStart,
            extend: true
        }
    );
    mapped!(
        mac,
        End,
        CMD,
        EditorInput::Move {
            direction: EditorMove::DocumentEnd,
            extend: false
        }
    );
    for (key, mods) in [
        (Key::ArrowUp, CMD),
        (Key::ArrowDown, CMD),
        (Key::W, CMD),
        (Key::W, Modifiers::CTRL),
        (Key::D, Modifiers::CTRL),
        (Key::Backspace, Modifiers::CTRL),
        (Key::Delete, CMD),
        (Key::Z, CMD | OPTION),
        (Key::ArrowLeft, CMD | OPTION),
        (Key::ArrowRight, CMD | Modifiers::CTRL),
    ] {
        assert!(
            default_key_command(key, None, mods, mac).is_none(),
            "{key:?} {mods:?}"
        );
    }
}

#[test]
fn altgr_never_interprets_text_chords_as_editing_commands() {
    for os in [
        OperatingSystem::Nix,
        OperatingSystem::Windows,
        OperatingSystem::Mac,
    ] {
        for key in [
            Key::Backspace,
            Key::Delete,
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::ArrowUp,
            Key::ArrowDown,
            Key::W,
            Key::Slash,
            Key::D,
            Key::Y,
            Key::Z,
            Key::A,
            Key::Home,
            Key::End,
        ] {
            for mods in [Modifiers::CTRL | OPTION, CTRL | OPTION | SHIFT] {
                assert!(
                    default_key_command(key, None, mods, os).is_none(),
                    "{os:?} {key:?} {mods:?}"
                );
            }
        }
        mapped!(
            os,
            Tab,
            SHIFT,
            EditorInput::Operation(EditorOperation::Unindent)
        );
        mapped!(
            os,
            Enter,
            Modifiers::NONE,
            EditorInput::Operation(EditorOperation::Enter)
        );
    }
}
