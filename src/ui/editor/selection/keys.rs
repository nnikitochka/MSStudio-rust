//! Отличия клавиш навигации IDEA от стандартного TextEdit.
use crate::{presentation::DiagnosticDirection, workspace::word_char};

use eframe::egui::{
    Event, Galley, Key, Modifiers, Ui,
    os::OperatingSystem,
    text::{CCursor, CCursorRange},
};

fn navigation(event: &Event) -> Option<(Key, Modifiers)> {
    match *event {
        Event::Key {
            pressed: true,
            key,
            modifiers,
            ..
        } if matches!(
            key,
            Key::ArrowLeft
                | Key::ArrowRight
                | Key::ArrowUp
                | Key::ArrowDown
                | Key::Home
                | Key::End
                | Key::PageUp
                | Key::PageDown
        ) || key == Key::A && modifiers.command =>
        {
            Some((key, modifiers))
        }
        _ => None,
    }
}

fn special(os: OperatingSystem, key: Key, mods: Modifiers) -> bool {
    !mods.alt
        && !mods.mac_cmd
        && match key {
            Key::Home | Key::End | Key::PageUp | Key::PageDown => !mods.ctrl,
            Key::ArrowLeft | Key::ArrowRight => os == OperatingSystem::Nix && mods.ctrl,
            _ => false,
        }
}

#[derive(Clone, Copy)]
pub(in crate::ui::editor) enum Command {
    Move(Key, Modifiers),
    Expand { shrink: bool },
    Diagnostic(DiagnosticDirection),
    Copy,
}

fn ctrl_w(event: &Event) -> bool {
    matches!(*event, Event::Key { key: Key::W, pressed: true, modifiers, .. } if modifiers.ctrl)
}

pub(in crate::ui) fn diagnostic_shortcut(event: &Event) -> Option<DiagnosticDirection> {
    let Event::Key {
        key: Key::F2,
        pressed: true,
        modifiers,
        ..
    } = event
    else {
        return None;
    };
    (!modifiers.alt && !modifiers.ctrl && !modifiers.command && !modifiers.mac_cmd).then_some(
        if modifiers.shift {
            DiagnosticDirection::Previous
        } else {
            DiagnosticDirection::Next
        },
    )
}

pub(in crate::ui::editor) fn command(event: &Event) -> Option<Command> {
    if let Some(direction) = diagnostic_shortcut(event) {
        return Some(Command::Diagnostic(direction));
    }
    if ctrl_w(event)
        && let Event::Key { modifiers, .. } = event
    {
        return (!modifiers.alt && !modifiers.mac_cmd).then_some(Command::Expand {
            shrink: modifiers.shift,
        });
    }
    if matches!(event, Event::Copy) {
        return Some(Command::Copy);
    }
    navigation(event).map(|(key, modifiers)| Command::Move(key, modifiers))
}

#[derive(Default)]
pub(in crate::ui::editor) struct KeyPlan {
    pub(in crate::ui::editor) before: Vec<Command>,
    pub(in crate::ui::editor) after: Vec<Command>,
}

// TextEdit редактирует текст целым пакетом. Извлекаем только безопасную
// навигацию в начале/конце; Copy выполняется у того диапазона, который
// действительно существовал в этот момент. Не переставляем команды через
// ввод, вставку, вырезание или IME. Ни один Ctrl+W не доходит до Unix-delete.
pub(in crate::ui::editor) fn take(ui: &Ui, allow_navigation: bool) -> KeyPlan {
    let os = ui.ctx().os();
    let (begin, end, plan) = ui.input(|input| {
        if !allow_navigation
            || !input.focused
            || input.pointer.any_down()
            || input.pointer.any_released()
        {
            return (0, input.events.len(), KeyPlan::default());
        }
        let barrier = |event: &Event| match event {
            Event::Text(_)
            | Event::Paste(_)
            | Event::Cut
            | Event::MiddleClickPaste { .. }
            | Event::AccessKitActionRequest(_) => true,
            // Пустые уведомления Wayland вне композиции безвредны.
            Event::Ime(
                eframe::egui::ImeEvent::Preedit { text, .. } | eframe::egui::ImeEvent::Commit(text),
            ) => !text.is_empty(),
            Event::Key { pressed: true, .. } => command(event).is_none() && !ctrl_w(event),
            _ => false,
        };
        let count = input.events.len();
        let mut barriers = input
            .events
            .iter()
            .enumerate()
            .filter(|(_, event)| barrier(event));
        let first = barriers.next().map(|(index, _)| index);
        let last = barriers.next_back().map(|(index, _)| index).or(first);
        let begin = first.unwrap_or(count);
        let end = last.map_or(count, |index| index + 1);
        let prefix = &input.events[..begin];
        let suffix = &input.events[end..];
        let before = if prefix
            .iter()
            .filter_map(command)
            .any(|command| match command {
                Command::Expand { .. } | Command::Diagnostic(_) => true,
                Command::Move(key, mods) => special(os, key, mods),
                Command::Copy => false,
            }) {
            prefix.iter().filter_map(command).collect()
        } else {
            Vec::new()
        };
        let after = if suffix
            .iter()
            .filter_map(command)
            .any(|command| matches!(command, Command::Expand { .. } | Command::Diagnostic(_)))
        {
            suffix.iter().filter_map(command).collect()
        } else {
            Vec::new()
        };
        (begin, end, KeyPlan { before, after })
    });
    let pre = !plan.before.is_empty();
    let post = !plan.after.is_empty();
    ui.ctx().input_mut(|input| {
        let mut i = 0;
        input.events.retain(|event| {
            let from_plan = (pre && i < begin || post && i >= end) && command(event).is_some();
            i += 1;
            !from_plan && !ctrl_w(event)
        });
    });
    plan
}

pub(super) fn apply_motion(
    os: OperatingSystem,
    galley: &Galley,
    range: &mut CCursorRange,
    key: Key,
    mods: Modifiers,
    page: f32,
) -> f32 {
    if !special(os, key, mods) {
        range.on_key_press(os, galley, &mods, key);
        return 0.;
    }
    let mut view_scroll = 0.;
    let (destination, desired_x) = match key {
        Key::Home | Key::End => (
            smart_line_edge(galley, range.primary, key == Key::Home),
            None,
        ),
        Key::PageUp | Key::PageDown => {
            let delta = if key == Key::PageUp { -page } else { page };
            view_scroll = delta;
            let caret = galley.pos_from_cursor(range.primary);
            let x = range.h_pos.unwrap_or(caret.left());
            (
                galley.cursor_from_pos(eframe::egui::vec2(x, caret.center().y + delta)),
                Some(x),
            )
        }
        _ => (
            word_edge(galley, range.primary, key == Key::ArrowLeft),
            None,
        ),
    };
    if mods.shift {
        range.primary = destination;
    } else {
        *range = CCursorRange::one(destination);
    }
    range.h_pos = desired_x;
    view_scroll
}

fn smart_line_edge(galley: &Galley, cursor: CCursor, home: bool) -> CCursor {
    let row = &galley.rows[galley.layout_from_cursor(cursor).row];
    let is_indent = |c| matches!(c, ' ' | '\t');
    if home {
        let start = galley.cursor_begin_of_row(&cursor);
        let first = row
            .glyphs
            .iter()
            .take_while(|glyph| is_indent(glyph.chr))
            .count();
        let first = start + first;
        if cursor == start || first.index < cursor.index {
            first
        } else {
            start
        }
    } else {
        let end = galley.cursor_end_of_row(&cursor);
        let trailing = row
            .glyphs
            .iter()
            .rev()
            .take_while(|glyph| is_indent(glyph.chr))
            .count();
        let last = end - trailing;
        if last == cursor { end } else { last }
    }
}

#[derive(PartialEq, Eq)]
enum CharClass {
    Word,
    Punctuation,
    Space,
}

fn class(c: char) -> CharClass {
    if c.is_whitespace() {
        CharClass::Space
    } else if word_char(c) {
        CharClass::Word
    } else {
        CharClass::Punctuation
    }
}

fn word_edge(galley: &Galley, cursor: CCursor, backward: bool) -> CCursor {
    let text = galley.text();
    let byte = text
        .char_indices()
        .nth(cursor.index.0)
        .map_or(text.len(), |(byte, _)| byte);
    fn count(chars: impl Iterator<Item = char>) -> usize {
        let mut chars = chars.peekable();
        let mut n = 0;
        while chars.next_if(|c| class(*c) == CharClass::Space).is_some() {
            n += 1;
        }
        if let Some(first) = chars.next() {
            n += 1 + chars.take_while(|c| class(*c) == class(first)).count();
        }
        n
    }
    // DEFAULT: вперёд ограничиваем ближайшим началом следующей строки,
    // назад — концом предыдущей. У самой границы отдельный шаг выбирает LF.
    if backward {
        let previous_end = text[..byte].rfind('\n').unwrap_or(0);
        cursor - count(text[previous_end..byte].chars().rev())
    } else {
        let next_start = text[byte..]
            .find('\n')
            .map_or(text.len(), |index| byte + index + 1);
        cursor + count(text[byte..next_start].chars())
    }
}
