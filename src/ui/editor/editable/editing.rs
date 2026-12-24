//! Небольшой адаптер IDEA-команд к нативному TextEdit. Обычный ввод,
//! IME, мышь, undo/redo и доступность остаются в штатном виджете.
mod document;
pub(super) mod pairs;

use eframe::egui::{
    Event, Id, Key, TextBuffer, Ui,
    os::OperatingSystem,
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
};

use super::{EditorBuffer, selection};
use crate::workspace::{PreviewText, SyntaxFormat};
use document::{Edit, Operation, Selection};

#[derive(Default)]
pub(super) struct Commands(Vec<Command>);

impl Commands {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn push_selected_replace(
        &mut self,
        range: std::ops::Range<usize>,
        text: String,
        selection: std::ops::Range<usize>,
    ) {
        self.0.insert(
            0,
            Command::Replace(Edit {
                range,
                text,
                selection: Selection {
                    head: selection.start,
                    anchor: selection.end,
                },
            }),
        );
    }

    pub fn push_replace(&mut self, range: std::ops::Range<usize>, text: String) {
        self.0
            .insert(0, Command::Replace(Edit::replace(range, text)));
    }
}

enum Command {
    Operation(Operation),
    Insert(String),
    Type(String),
    Delete { backwards: bool },
    Replace(Edit),
    Undo { redo: bool },
    Copy,
    Navigate(selection::keys::Command),
}

fn operation(event: &Event, os: OperatingSystem) -> Option<Operation> {
    let Event::Key {
        key,
        modifiers,
        pressed: true,
        ..
    } = event
    else {
        return None;
    };
    let m = modifiers;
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
                down: *key == Key::ArrowDown,
            })
        }
        _ => None,
    }
}

fn history(event: &Event) -> Option<Command> {
    let Event::Key {
        key: Key::Z,
        modifiers,
        pressed: true,
        ..
    } = event
    else {
        return None;
    };
    (modifiers.command && !modifiers.alt).then_some(Command::Undo {
        redo: modifiers.shift,
    })
}

fn copy_or_cut(event: &Event, mutable: bool) -> Option<Command> {
    match event {
        Event::Copy => Some(Command::Copy),
        Event::Cut if mutable => Some(Command::Operation(Operation::Cut)),
        _ => None,
    }
}

fn blocked(event: &Event, os: OperatingSystem) -> bool {
    let Event::Key {
        key,
        modifiers,
        pressed: true,
        ..
    } = event
    else {
        return false;
    };
    *key == Key::Tab
        || matches!(operation(event, os), Some(Operation::DeleteLine))
        || (os == OperatingSystem::Nix
            && modifiers.ctrl
            && !(modifiers.alt || modifiers.mac_cmd)
            && matches!(key, Key::H | Key::K | Key::U))
}

fn harmless(event: &Event, os: OperatingSystem) -> bool {
    match event {
        Event::Ime(
            eframe::egui::ImeEvent::Preedit { text, .. } | eframe::egui::ImeEvent::Commit(text),
        ) => text.is_empty(),
        Event::Key {
            key,
            modifiers,
            pressed: true,
            ..
        } => {
            // Символьная клавиша здесь лишь уведомление, фактический символ
            // winit передаёт отдельным Event::Text.
            blocked(event, os)
                || (key.symbol_or_name().chars().count() == 1
                    || matches!(key, Key::Space | Key::Quote))
                    && (!modifiers.command || matches!(key, Key::C | Key::X | Key::V))
        }
        Event::Ime(_)
        | Event::AccessKitActionRequest(_)
        | Event::MiddleClickPaste { .. }
        | Event::Cut => false,
        _ => true,
    }
}

/// Забираем только префикс перед первой нативной операцией, порядок которой
/// нельзя воспроизвести без дублирования TextEdit. Остаток остаётся виджету.
pub(super) fn take(
    ui: &Ui,
    allow: bool,
    mutable: bool,
    format: Option<SyntaxFormat>,
    has_pairs: bool,
) -> Commands {
    let os = ui.ctx().os();
    let deletion = |event: &Event| match *event {
        Event::Key {
            key: Key::Backspace,
            pressed: true,
            modifiers,
            ..
        } if modifiers.is_none() => Some(true),
        Event::Key {
            key: Key::Delete,
            pressed: true,
            modifiers,
            ..
        } if modifiers.is_none() => Some(false),
        _ => None,
    };
    let typed_pair =
        |event: &Event| matches!(event, Event::Text(text) if pairs::trigger(text, format));
    let command = |event: &Event| {
        if let Some(command) = copy_or_cut(event, mutable) {
            return Some(command);
        }
        if mutable {
            if let Some(backwards) = deletion(event) {
                return Some(Command::Delete { backwards });
            }
            if let Some(operation) = operation(event, os) {
                return Some(Command::Operation(operation));
            }
            if let Some(command) = history(event) {
                return Some(command);
            }
            match event {
                Event::Paste(text) if !text.is_empty() => {
                    return Some(Command::Insert(text.clone()));
                }
                Event::Text(text) if !text.is_empty() && !matches!(text.as_str(), "\n" | "\r") => {
                    return Some(Command::Type(text.clone()));
                }
                _ => {}
            }
        }
        selection::keys::command(event).map(Command::Navigate)
    };
    ui.ctx().input_mut(|input| {
        let pair_frame = has_pairs || input.events.iter().any(typed_pair);
        let custom = |event: &Event| {
            mutable
                && (operation(event, os).is_some()
                    || history(event).is_some()
                    || typed_pair(event)
                    || pair_frame && deletion(event) == Some(true))
                || copy_or_cut(event, mutable).is_some()
        };
        let stable =
            allow && input.focused && !input.pointer.any_down() && !input.pointer.any_released();
        let mut end = 0;
        if stable && input.events.iter().any(custom) {
            for (index, event) in input.events.iter().enumerate() {
                if command(event).is_none() && !harmless(event, os) {
                    break;
                }
                if custom(event) {
                    end = index + 1;
                }
            }
        }
        let commands = input.events[..end].iter().filter_map(command).collect();
        let mut i = 0;
        input.events.retain(|event| {
            let from_plan = i < end && command(event).is_some();
            i += 1;
            !from_plan && !blocked(event, os)
        });
        Commands(commands)
    })
}

pub(in crate::ui::editor) fn copy(ui: &Ui, text: &str, range: CCursorRange) {
    let empty = range.is_empty();
    let range = document::copy_range(text, byte_selection(text, range));
    if !range.is_empty() {
        let mut copied = text[range].to_owned();
        if empty && !copied.ends_with('\n') {
            copied.push('\n');
        }
        ui.ctx().copy_text(copied);
    }
}

fn byte_at(text: &str, cursor: CCursor) -> usize {
    text.char_indices()
        .nth(cursor.index.0)
        .map_or(text.len(), |(byte, _)| byte)
}

fn byte_selection(text: &str, cursors: CCursorRange) -> Selection {
    Selection {
        head: byte_at(text, cursors.primary),
        anchor: byte_at(text, cursors.secondary),
    }
}

fn cursor_range(text: &str, selection: Selection) -> CCursorRange {
    let cursor = |byte: usize| CCursor::new(text[..byte].chars().count());
    CCursorRange::two(cursor(selection.anchor), cursor(selection.head))
}

pub(super) fn apply(
    ui: &Ui,
    id: Id,
    state: &mut TextEditState,
    buffer: &mut EditorBuffer<'_>,
    document: &PreviewText,
    commands: Commands,
    mut navigate: impl FnMut(
        &mut TextEditState,
        &EditorBuffer<'_>,
        selection::keys::Command,
    ) -> Option<(CCursor, f32)>,
) -> (bool, Option<(CCursor, f32)>) {
    let mut undo = None;
    let mut changed = false;
    let mut navigated = None;
    for command in commands.0 {
        let old_range = state.cursor.char_range().unwrap_or_default();
        let old_text = buffer.text.as_ref();
        let mut generated = None;
        let edit = match command {
            Command::Navigate(nav) => {
                navigated = navigate(state, buffer, nav).or(navigated);
                if let Some(range) = state.cursor.char_range() {
                    let selection = byte_selection(buffer.text.as_ref(), range);
                    buffer.pairs.retain_selection(
                        buffer.text.as_ref(),
                        selection.head,
                        selection.anchor,
                    );
                }
                continue;
            }
            Command::Copy => {
                copy(ui, old_text, old_range);
                continue;
            }
            Command::Undo { redo } => {
                let undoer = undo.get_or_insert_with(|| state.undoer());
                let current = (old_range, old_text.to_owned());
                let entry = if redo {
                    undoer.redo(&current).cloned()
                } else {
                    let mut checkpoint = current.clone();
                    loop {
                        let Some(entry) = undoer.undo(&checkpoint).cloned() else {
                            break None;
                        };
                        if entry.1 != current.1 || !undoer.has_undo(&entry) {
                            break Some(entry);
                        }
                        // Поиск мог передвинуть каретку после записи undo.
                        // Переход между двумя диапазонами одного текста
                        // не считается самостоятельным изменением файла.
                        checkpoint = entry;
                    }
                };
                if let Some((range, text)) = entry {
                    changed |= text != current.1;
                    buffer.pairs.clear();
                    buffer.text = std::borrow::Cow::Owned(text);
                    state.cursor.set_char_range(Some(range));
                    navigated = Some((range.primary, 0.));
                    ui.ctx()
                        .data_mut(|data| selection::expand::release(data, id));
                }
                continue;
            }
            Command::Operation(operation) => {
                if operation == Operation::Cut {
                    copy(ui, old_text, old_range);
                }
                let selected = byte_selection(old_text, old_range);
                let format = document.syntax_format();
                let yaml_marker = operation == Operation::Enter
                    && format == Some(SyntaxFormat::Yaml)
                    && yaml_sequence_marker(document, old_text, selected.sorted().start);
                let analysis =
                    if operation == Operation::ToggleComment && old_text == &*document.text {
                        document.analysis()
                    } else {
                        None
                    };
                operation.edit(old_text, selected, format, yaml_marker, analysis)
            }
            Command::Replace(edit) => Some(edit),
            Command::Delete { backwards } => {
                let selection = byte_selection(old_text, old_range);
                if backwards {
                    buffer
                        .pairs
                        .backspace(old_text, selection, document.syntax_format())
                } else {
                    let mut range = selection.sorted();
                    if range.is_empty() {
                        range.end += old_text[range.end..]
                            .chars()
                            .next()
                            .map_or(0, char::len_utf8);
                    }
                    (!range.is_empty()).then(|| Edit::replace(range, String::new()))
                }
            }
            Command::Type(text) if pairs::trigger(&text, document.syntax_format()) => {
                let typed = buffer.pairs.type_text(
                    old_text,
                    byte_selection(old_text, old_range),
                    text,
                    document,
                );
                generated = typed.generated;
                Some(typed.edit)
            }
            Command::Type(text) | Command::Insert(text) => {
                let text = if text.contains('\r') {
                    text.replace("\r\n", "\n").replace('\r', "\n")
                } else {
                    text
                };
                Some(Edit::replace(
                    byte_selection(old_text, old_range).sorted(),
                    text,
                ))
            }
        };
        let Some(edit) = edit else { continue };
        if edit.range.is_empty() && edit.text.is_empty() {
            // Overtype — только каретка, без копирования документа и undo.
            let new_range = cursor_range(old_text, edit.selection);
            state.cursor.set_char_range(Some(new_range));
            navigated = Some((new_range.primary, 0.));
            ui.ctx()
                .data_mut(|data| selection::expand::release(data, id));
            continue;
        }
        let before = old_text.to_owned();
        let Some(new_range) = replace(buffer, edit) else {
            break;
        };
        let undoer = undo.get_or_insert_with(|| state.undoer());
        if before != buffer.as_str() {
            changed = true;
            if let Some(pair) = generated {
                buffer.pairs.register(pair);
            }
            undoer.add_undo(&(old_range, before));
            let newest = (new_range, buffer.as_str().to_owned());
            // feed_state забывает redo при смене ветки; add_undo этого не делает.
            undoer.feed_state(ui.input(|input| input.time), &newest);
            undoer.add_undo(&newest);
        }
        state.cursor.set_char_range(Some(new_range));
        let selection = byte_selection(buffer.text.as_ref(), new_range);
        buffer
            .pairs
            .retain_selection(buffer.text.as_ref(), selection.head, selection.anchor);
        navigated = Some((new_range.primary, 0.));
        ui.ctx()
            .data_mut(|data| selection::expand::release(data, id));
    }
    if let Some(undoer) = undo {
        state.set_undoer(undoer);
    }
    if navigated.is_some() {
        state.clone().store(ui.ctx(), id);
    }
    (changed, navigated)
}

fn yaml_sequence_marker(document: &PreviewText, source: &str, at: usize) -> bool {
    use crate::workspace::SyntaxAnalysis;
    use msstudio::yaml::YamlHighlightKind;
    let row = source[..at].rfind('\n').map_or(0, |lf| lf + 1);
    let Some(relative) = source[row..at]
        .bytes()
        .position(|byte| !matches!(byte, b' ' | b'\t'))
    else {
        return false;
    };
    let marker = row + relative;
    if source.as_bytes()[marker] != b'-'
        || document.text.as_bytes().get(..=marker) != source.as_bytes().get(..=marker)
    {
        return false;
    }
    let Some(SyntaxAnalysis::Yaml(analysis)) = document.analysis() else {
        return false;
    };
    let index = analysis
        .highlights
        .partition_point(|token| token.range.end <= marker);
    analysis.highlights.get(index).is_some_and(|token| {
        token.range == (marker..marker + 1) && token.kind == YamlHighlightKind::Punctuation
    })
}

fn replace(buffer: &mut EditorBuffer<'_>, edit: Edit) -> Option<CCursorRange> {
    use crate::{
        localization::Key as Label,
        workspace::{MAX_EDIT_BYTES, TextEncoding},
    };
    use msstudio::projects::{ProjectError, validate_text};

    if !buffer.mutable || buffer.rejected.is_some() {
        return None;
    }
    if let Err(error) = validate_text(&edit.text) {
        buffer.rejected = Some(match error {
            ProjectError::InvalidText => Label::ProjectInvalidText,
            _ => Label::EditorDocumentLimit,
        });
        return None;
    }
    let source = buffer.as_str();
    let mut bytes = source.len() - edit.range.len() + edit.text.len();
    let count_lf = |text: &str| text.bytes().filter(|&b| b == b'\n').count();
    match buffer.encoding {
        Some(TextEncoding::Crlf { bom }) => {
            bytes +=
                count_lf(source) - count_lf(&source[edit.range.clone()]) + count_lf(&edit.text);
            bytes += usize::from(bom) * 3;
        }
        Some(TextEncoding::Lf { bom: true }) => bytes += 3,
        _ => {}
    }
    if bytes > MAX_EDIT_BYTES {
        buffer.rejected = Some(Label::EditorDocumentLimit);
        return None;
    }
    buffer.pairs.edited(edit.range.clone(), edit.text.len());
    buffer.text.to_mut().replace_range(edit.range, &edit.text);
    Some(cursor_range(buffer.as_str(), edit.selection))
}
