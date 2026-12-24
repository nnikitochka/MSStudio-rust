//! Отличия клавиш навигации IDEA от стандартного TextEdit.
use unicode_general_category::{GeneralCategory, get_general_category};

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

/// Перехватываем только начальную навигацию в сфокусированном редакторе.
/// Остаток пакета сохраняет порядок: например, Copy после Shift+Home
/// работает с новым диапазоном, но движение после вставки остаётся TextEdit.
pub(super) fn take(ui: &Ui) -> Vec<(Key, Modifiers)> {
    let os = ui.ctx().os();
    let Some((limit, keys)) = ui.input(|input| {
        if !input.focused || input.pointer.any_down() || input.pointer.any_released() {
            return None;
        }
        let limit = input.events.iter().position(|event| matches!(event,
            Event::Text(_) | Event::Ime(_) | Event::Paste(_) | Event::Cut | Event::Copy
            | Event::MiddleClickPaste { .. } | Event::AccessKitActionRequest(_)
        ) || matches!(event, Event::Key { pressed: true, .. } if navigation(event).is_none()))
            .unwrap_or(input.events.len());
        let prefix = &input.events[..limit];
        prefix
            .iter()
            .filter_map(navigation)
            .any(|(key, mods)| special(os, key, mods))
            .then(|| (limit, prefix.iter().filter_map(navigation).collect()))
    }) else {
        return Vec::new();
    };
    ui.ctx().input_mut(|input| {
        let mut index = 0;
        input.events.retain(|event| {
            let keep = index >= limit || navigation(event).is_none();
            index += 1;
            keep
        });
    });
    keys
}

pub(super) fn apply(
    os: OperatingSystem,
    galley: &Galley,
    mut range: CCursorRange,
    keys: &[(Key, Modifiers)],
    page: f32,
) -> (CCursorRange, f32) {
    let mut view_scroll = 0.;
    for &(key, mods) in keys {
        if !special(os, key, mods) {
            range.on_key_press(os, galley, &mods, key);
            continue;
        }
        let (destination, desired_x) = match key {
            Key::Home | Key::End => (
                smart_line_edge(galley, range.primary, key == Key::Home),
                None,
            ),
            Key::PageUp | Key::PageDown => {
                let delta = if key == Key::PageUp { -page } else { page };
                view_scroll += delta;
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
            range = CCursorRange::one(destination);
        }
        range.h_pos = desired_x;
    }
    (range, view_scroll)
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
    } else if matches!(
        get_general_category(c),
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
            | GeneralCategory::LetterNumber
            | GeneralCategory::DecimalNumber
            | GeneralCategory::CurrencySymbol
            | GeneralCategory::ConnectorPunctuation
            | GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::Format
    ) {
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
