//! Каталог действий, их платформенные назначения и области ввода.

use serde::{Deserialize, Serialize};

use super::{Binding, KeyCode, Modifiers, Platform, Stroke};
use KeyCode::*;
use Modifiers as M;

/// Области, в которых действие может видеть клавиатурное событие.
/// «Поиск» и NBT пересекаются с редактором, но не с деревом и консолью.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    Global,
    Workbench,
    Editor,
    Find,
    Tree,
    Terminal,
    Colors,
    Nbt,
}

impl Scope {
    pub fn overlaps(self, other: Self) -> bool {
        use Scope::*;
        match (self, other) {
            (Global, _) | (_, Global) => true,
            (Workbench, Terminal) | (Terminal, Workbench) => false,
            (Workbench, _) | (_, Workbench) => true,
            (Editor | Find | Nbt, Editor | Find | Nbt) => true,
            _ => self == other,
        }
    }
}

const fn key(modifiers: Modifiers, key: KeyCode) -> Binding {
    Binding::Stroke(Stroke { key, modifiers })
}

macro_rules! actions {
    ($($action:ident : $scope:ident => [$($other:expr),*] ; [$($mac:expr),*]),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum ActionId {
            $($action),+
        }

        impl ActionId {
            pub const ALL: &'static [Self] = &[$(Self::$action),+];

            pub const fn scope(self) -> Scope {
                match self {
                    $(Self::$action => Scope::$scope),+
                }
            }

            pub fn defaults(self, platform: Platform) -> &'static [Binding] {
                match (self, platform) {
                    $((Self::$action, Platform::Other) => const { &[$($other),*] },
                      (Self::$action, Platform::Mac) => const { &[$($mac),*] }),+
                }
            }
        }
    };
}

actions! {
    OpenSettings: Global => [key(M::CTRL_ALT, S)]; [key(M::CTRL_ALT, S)],
    SearchEverywhere: Workbench => [Binding::DoubleShift]; [Binding::DoubleShift],
    ToggleProject: Global => [key(M::ALT, Num1)]; [key(M::ALT, Num1)],
    ToggleTerminal: Global => [key(M::ALT, F12)]; [key(M::ALT, F12)],
    ToggleAllPanels: Workbench => [key(M::CTRL_SHIFT, F12)]; [key(M::CTRL_SHIFT, F12)],
    HideActivePanel: Workbench => [key(M::SHIFT, Escape)]; [key(M::SHIFT, Escape)],
    SwitcherNext: Workbench => [key(M::CTRL, Tab)]; [key(M::CTRL, Tab)],
    SwitcherPrevious: Workbench => [key(M::CTRL_SHIFT, Tab)]; [key(M::CTRL_SHIFT, Tab)],
    CloseContent: Workbench => [key(M::CTRL, F4)]; [key(M::CMD, W)],
    PreviousFile: Workbench => [key(M::ALT, ArrowLeft), key(M::ALT_SHIFT, ArrowLeft)]; [key(M::CTRL_SHIFT, ArrowLeft)],
    NextFile: Workbench => [key(M::ALT, ArrowRight), key(M::ALT_SHIFT, ArrowRight)]; [key(M::CTRL_SHIFT, ArrowRight)],
    ZoomIn: Workbench => [
        key(M::CTRL, Plus), key(M::CTRL, Equals),
        key(M::CTRL_SHIFT, Plus), key(M::CTRL_SHIFT, Equals)
    ]; [
        key(M::CMD, Plus), key(M::CMD, Equals),
        key(M::CMD_SHIFT, Plus), key(M::CMD_SHIFT, Equals)
    ],
    ZoomOut: Workbench => [key(M::CTRL, Minus)]; [key(M::CMD, Minus)],
    ZoomReset: Workbench => [key(M::CTRL, Num0)]; [key(M::CMD, Num0)],
    TreeCopy: Tree => [key(M::CTRL, C)]; [key(M::CMD, C)],
    TreeCut: Tree => [key(M::CTRL, X)]; [key(M::CMD, X)],
    TreePaste: Tree => [key(M::CTRL, V)]; [key(M::CMD, V)],
    TreeUndo: Tree => [key(M::CTRL, Z)]; [key(M::CMD, Z)],
    TreeSelectAll: Tree => [key(M::CTRL, A)]; [key(M::CMD, A)],
    TreeCopyPath: Tree => [key(M::CTRL_SHIFT, C)]; [key(M::CTRL_SHIFT, C)],
    TreeRename: Tree => [key(M::SHIFT, F6)]; [key(M::SHIFT, F6)],
    TreeDelete: Tree => [key(M::NONE, Delete)]; [key(M::NONE, Delete)],
    TerminalSelectAll: Terminal => [key(M::CTRL_SHIFT, A), key(M::CTRL, A)]; [key(M::CMD, A), key(M::CTRL_SHIFT, A), key(M::CTRL, A)],
    TerminalCopy: Terminal => [key(M::CTRL_SHIFT, C)]; [key(M::CTRL_SHIFT, C), key(M::CMD, C), key(M::CMD, X)],
    TerminalPaste: Terminal => [key(M::CTRL_SHIFT, V)]; [key(M::CTRL_SHIFT, V), key(M::CMD, V)],
    TerminalNewTab: Terminal => [key(M::CTRL_SHIFT, T)]; [
        key(M::CTRL_SHIFT, T), key(M::CMD, T), key(M::CMD_SHIFT, T)
    ],
    ColorsUndo: Colors => [key(M::CTRL, Z)]; [key(M::CMD, Z)],
    ColorsRedo: Colors => [key(M::CTRL_SHIFT, Z)]; [key(M::CMD_SHIFT, Z)],
    ToggleComment: Editor => [key(M::CTRL, Slash)]; [key(M::CMD, Slash)],
    DuplicateLine: Editor => [key(M::CTRL, D)]; [key(M::CMD, D)],
    DeleteLine: Editor => [key(M::CTRL, Y)]; [key(M::CMD, Backspace)],
    MoveLineUp: Editor => [key(M::ALT_SHIFT, ArrowUp)]; [key(M::ALT_SHIFT, ArrowUp)],
    MoveLineDown: Editor => [key(M::ALT_SHIFT, ArrowDown)]; [key(M::ALT_SHIFT, ArrowDown)],
    ExpandSelection: Editor => [key(M::CTRL, W)]; [key(M::ALT, ArrowUp)],
    ShrinkSelection: Editor => [key(M::CTRL_SHIFT, W)]; [key(M::ALT, ArrowDown)],
    Undo: Editor => [key(M::CTRL, Z)]; [key(M::CMD, Z)],
    Redo: Editor => [key(M::CTRL_SHIFT, Z)]; [key(M::CMD_SHIFT, Z)],
    EditorSelectAll: Editor => [key(M::CTRL, A)]; [key(M::CMD, A)],
    EditorCopy: Editor => [key(M::CTRL, C)]; [key(M::CMD, C)],
    EditorCut: Editor => [key(M::CTRL, X)]; [key(M::CMD, X)],
    EditorPaste: Editor => [key(M::CTRL, V)]; [key(M::CMD, V)],
    ScrollLineUp: Editor => [key(M::CTRL, ArrowUp)]; [],
    ScrollLineDown: Editor => [key(M::CTRL, ArrowDown)]; [],
    NextDiagnostic: Editor => [key(M::NONE, F2)]; [key(M::NONE, F2)],
    PreviousDiagnostic: Editor => [key(M::SHIFT, F2)]; [key(M::SHIFT, F2)],
    Find: Find => [key(M::CTRL, F)]; [key(M::CMD, F)],
    Replace: Find => [key(M::CTRL, R)]; [key(M::CMD, R)],
    FindNext: Find => [key(M::NONE, F3)]; [key(M::NONE, F3)],
    FindPrevious: Find => [key(M::SHIFT, F3)]; [key(M::SHIFT, F3)],
    Complete: Editor => [key(M::CTRL, Space)]; [key(M::CTRL, Space)],
    EditorContextMenu: Editor => [key(M::NONE, Menu)]; [key(M::NONE, Menu)],
    DeleteWordLeft: Editor => [key(M::CTRL, Backspace)]; [key(M::ALT, Backspace)],
    DeleteWordRight: Editor => [key(M::CTRL, Delete)]; [key(M::ALT, Delete)],
    WordLeft: Editor => [key(M::CTRL, ArrowLeft)]; [key(M::ALT, ArrowLeft)],
    WordRight: Editor => [key(M::CTRL, ArrowRight)]; [key(M::ALT, ArrowRight)],
    ExtendWordLeft: Editor => [key(M::CTRL_SHIFT, ArrowLeft)]; [key(M::ALT_SHIFT, ArrowLeft)],
    ExtendWordRight: Editor => [key(M::CTRL_SHIFT, ArrowRight)]; [key(M::ALT_SHIFT, ArrowRight)],
    LineStart: Editor => []; [key(M::CMD, ArrowLeft)],
    LineEnd: Editor => []; [key(M::CMD, ArrowRight)],
    ExtendLineStart: Editor => []; [key(M::CMD_SHIFT, ArrowLeft)],
    ExtendLineEnd: Editor => []; [key(M::CMD_SHIFT, ArrowRight)],
    DocumentStart: Editor => [key(M::CTRL, Home)]; [key(M::CMD, Home)],
    DocumentEnd: Editor => [key(M::CTRL, End)]; [key(M::CMD, End)],
    ExtendDocumentStart: Editor => [key(M::CTRL_SHIFT, Home)]; [key(M::CMD_SHIFT, Home)],
    ExtendDocumentEnd: Editor => [key(M::CTRL_SHIFT, End)]; [key(M::CMD_SHIFT, End)],
    SaveNbt: Nbt => [key(M::CTRL, S)]; [key(M::CTRL, S)],
}
