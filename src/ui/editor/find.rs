//! Полоса поиска в одном документе. Отдельна от проектного поиска.
mod bar;
mod paint;
mod query;
#[cfg(test)]
mod tests;

use std::{ops::Range, sync::Arc};

use eframe::egui::{
    Context, Event, Id, ImeEvent, Key as KeyboardKey, Rect, Ui,
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
    util::IdTypeMap,
};
use msstudio::keymap::ActionId;

use crate::{
    localization::{Key, Localization},
    presentation::EditorDocument,
    theme::Palette,
    ui::keymap,
    workspace::{MAX_EDIT_BYTES, TextSource},
};

use super::surface::widget_id;

use query::QUERY_LIMIT;

pub(super) use paint::mark_row;
pub(super) use query::{Edit, Matches, Options};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Find,
    Replace,
}

// Поиск не должен удерживать рабочий буфер собственного редактора:
// его ревизия уникальна даже после undo.
#[derive(Clone)]
enum SourceIdentity {
    Static(TextSource),
    Buffer(msstudio::editor_engine::Revision),
}

impl SourceIdentity {
    fn new(source: &TextSource) -> Self {
        match source {
            TextSource::Static(_) => Self::Static(source.clone()),
            TextSource::Buffer(snapshot) => Self::Buffer(snapshot.revision()),
        }
    }

    fn matches(&self, source: &TextSource) -> bool {
        match (self, source) {
            (Self::Static(old), TextSource::Static(_)) => old.same_identity(source),
            (Self::Buffer(old), TextSource::Buffer(snapshot)) => *old == snapshot.revision(),
            _ => false,
        }
    }
}

#[derive(Clone)]
struct Snapshot {
    source: SourceIdentity,
    query: String,
    options: Options,
    matches: Arc<Matches>,
}

#[derive(Clone, Default)]
struct State {
    mode: Option<Mode>,
    query: String,
    replacement: String,
    options: Options,
    snapshot: Option<Snapshot>,
    current: Option<usize>,
    resume: Option<usize>,
    composing_field: Option<Id>,
    field_width: Option<f32>,
    splitter_start: Option<f32>,
}

#[derive(Default)]
pub(super) struct EditorFind {
    snapshot: Option<Snapshot>,
    current: Option<usize>,
    pub jump: Option<Range<usize>>,
    pub select_jump: bool,
    pub edit: Option<Edit>,
    pub field_focus: bool,
    pub rejected: bool,
    pub open: bool,
}

impl EditorFind {
    pub fn ranges<'a>(&'a self, text: &TextSource) -> Option<(&'a [Range<usize>], Option<usize>)> {
        let snapshot = self.snapshot.as_ref()?;
        snapshot
            .source
            .matches(text)
            .then_some((&snapshot.matches.ranges, self.current))
    }
}

impl State {
    fn refresh(&mut self, source: &TextSource, caret: usize) -> bool {
        if self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.source.matches(source)
                && self.query == snapshot.query
                && self.options == snapshot.options
        }) {
            return false;
        }
        let matches = Arc::new(Matches::collect(source, &self.query, self.options));
        self.current = matches.near(self.resume.take().unwrap_or(caret));
        self.snapshot = Some(Snapshot {
            source: SourceIdentity::new(source),
            query: self.query.clone(),
            options: self.options,
            matches,
        });
        true
    }

    fn step(&mut self, back: bool) {
        if let Some(snapshot) = &self.snapshot {
            self.current = snapshot.matches.step(self.current, back);
        }
    }

    fn match_range(&self) -> Option<Range<usize>> {
        self.snapshot
            .as_ref()?
            .matches
            .ranges
            .get(self.current?)
            .cloned()
    }
}

// Cc/W относятся к последнему поиску в файле проекта: запрос, выбор
// текущего результата и раскрытие панели по-прежнему принадлежат вкладке.
fn occurrence_options_id() -> Id {
    Id::unique("editor-find-project-occurrence-options")
}

pub(super) fn occurrence_options(context: &Context, epoch: u64) -> Options {
    context
        .data(|data| data.get_temp::<(u64, Options)>(occurrence_options_id()))
        .filter(|(owner, _)| *owner == epoch)
        .map_or_else(Options::default, |(_, options)| options)
}

fn state_id(widget: Id) -> Id {
    widget.with("document-find")
}

pub(super) fn release(data: &mut IdTypeMap, widget: Id) {
    data.remove::<State>(state_id(widget));
    for field in [widget.with("find-query"), widget.with("find-replacement")] {
        data.remove::<TextEditState>(field);
    }
}

pub(in crate::ui) fn resume(context: &Context, widget: Id, byte: usize) {
    context.data_mut(|data| {
        if let Some(mut state) = data.get_temp::<State>(state_id(widget)) {
            state.resume = Some(byte);
            data.insert_temp(state_id(widget), state);
        }
    });
}

/// Текущее состояние полосы после обработки событий в render. Оно не
/// зависит от фокуса поля: открытый поиск может оставаться над документом.
pub(super) fn is_open(context: &Context, doc: &EditorDocument) -> bool {
    if doc.editor_buffer.is_none() {
        return false;
    }
    let id = state_id(widget_id(doc.epoch, doc.id, doc.generation));
    context.data_mut(|data| {
        data.get_temp::<State>(id)
            .is_some_and(|state| state.mode.is_some())
    })
}

pub(in crate::ui) fn takes_escape(
    context: &Context,
    editor: &crate::presentation::EditorModel,
) -> bool {
    if let Some(log) = editor.log.as_ref().filter(|log| log.active) {
        return editor.active
            && context.data_mut(|data| {
                data.get_temp::<State>(state_id(log_widget(log.id)))
                    .is_some_and(|state| state.mode.is_some())
            });
    }
    if let Some(large) = &editor.large_text {
        return editor.active
            && context.data_mut(|data| {
                data.get_temp::<State>(state_id(large_widget(editor.epoch, large.id)))
                    .is_some_and(|state| state.mode.is_some())
            });
    }
    if let Some(nbt) = &editor.nbt {
        return editor.active && super::nbt::takes_escape(context, nbt);
    }
    let Some(document) = &editor.document else {
        return false;
    };
    if !editor.active || document.generation == 0 || document.document.pathological_editor_size() {
        return false;
    }
    let id = state_id(widget_id(document.epoch, document.id, document.generation));
    context.data_mut(|data| {
        data.get_temp::<State>(id)
            .is_some_and(|state| state.mode.is_some())
    })
}

fn char_to_byte(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map_or(text.len(), |(byte, _)| byte)
}

fn initial_caret(doc: &EditorDocument) -> (usize, Option<&str>) {
    let text = &doc.document.text;
    if let Some(model) = &doc.editor_buffer {
        let range = model.primary.range();
        let at = range.start;
        return (at, text.get(range).filter(|selected| !selected.is_empty()));
    }
    let line = doc
        .caret
        .0
        .saturating_sub(1)
        .min(doc.document.line_count().saturating_sub(1));
    let bytes = doc.document.line_range(line);
    (
        bytes.start + char_to_byte(&text[bytes], doc.caret.1.saturating_sub(1)),
        None,
    )
}

fn open_shortcut(ui: &Ui, replace_shortcut: bool) -> Option<Mode> {
    let bindings = keymap::active(ui.ctx());
    let mut mode = None;
    ui.input_mut(|input| {
        let mut next_text = None;
        input.events.retain(|event| {
            if next_text
                .take()
                .is_some_and(|key| keymap::paired_text(key, event))
            {
                return false;
            }
            let candidate = if bindings.matches(ActionId::Find, event) {
                Mode::Find
            } else if replace_shortcut && bindings.matches(ActionId::Replace, event) {
                Mode::Replace
            } else {
                return true;
            };
            if let Event::Key { key, repeat, .. } = event {
                next_text = Some(*key);
                if !repeat {
                    mode = Some(candidate);
                }
            }
            false
        });
    });
    mode
}

#[derive(Default)]
struct Intent {
    close: bool,
    move_back: Option<bool>,
    replace: Option<bool>,
    replacement_before_input: bool,
    toggle_mode: bool,
    focus: Option<Id>,
    keep_focus: bool,
}

// Текстовые поля egui ведут собственную IME-композицию. Подтверждение
// её клавишей Enter никогда не является командой замены файла.
fn observe_ime(ui: &Ui, fields: [Id; 2], state: &mut State) -> bool {
    let focused = ui
        .memory(|mem| mem.focused())
        .filter(|id| fields.contains(id));
    if state.composing_field != focused {
        state.composing_field = None;
    }
    let mut composing = state.composing_field.is_some();
    if let Some(field) = focused {
        ui.input(|input| {
            for event in &input.events {
                match event {
                    Event::Ime(ImeEvent::Preedit { text, .. }) if !text.is_empty() => {
                        state.composing_field = Some(field);
                        composing = true;
                    }
                    Event::Ime(ImeEvent::Preedit { .. } | ImeEvent::Commit(_)) => {
                        composing |= state.composing_field.take().is_some();
                    }
                    _ => {}
                }
            }
        });
    }
    composing
}

fn keyboard(ui: &Ui, widget: Id, query: Id, replacement: Id, composing: bool) -> Intent {
    let tab = if !composing {
        ui.input(|input| {
            input.events.iter().find_map(|event| match event {
                Event::Key {
                    key: KeyboardKey::Tab,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.is_none() || modifiers.shift_only() => Some(modifiers.shift),
                _ => None,
            })
        })
        .and_then(|backwards| bar::tab_target(ui.ctx(), widget, backwards))
    } else {
        None
    };
    let query_focus = ui.memory(|mem| mem.has_focus(query));
    let replace_focus = ui.memory(|mem| mem.has_focus(replacement));
    let bindings = keymap::active(ui.ctx());
    let mut result = Intent::default();
    ui.input_mut(|input| {
        let changes_text = |event: &Event| matches!(
            event,
            Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Ime(_)
                | Event::Key { key: KeyboardKey::Backspace | KeyboardKey::Delete, pressed: true, .. }
        );
        let mut allow_replace = true;
        if replace_focus && !composing && let Some(index) = input.events.iter().position(|event| {
            matches!(event, Event::Key { key: KeyboardKey::Enter, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none())
        }) {
            let before = input.events[..index].iter().any(changes_text);
            let after = input.events[index + 1..].iter().any(changes_text);
            result.replacement_before_input = after && !before;
            // При изменениях с обеих сторон Enter один TextEdit не может
            // отдать промежуточный текст. Требуем повторного явного действия.
            allow_replace = !before || !after;
        }
        let mut next_text = None;
        input.events.retain(|event| {
        if next_text.take().is_some_and(|key| keymap::paired_text(key, event)) {
            return false;
        }
        let step = if !composing && bindings.matches(ActionId::FindNext, event) {
            Some(false)
        } else if !composing && bindings.matches(ActionId::FindPrevious, event) {
            Some(true)
        } else {
            None
        };
        if let Some(back) = step {
            if let Event::Key { key, .. } = event {
                next_text = Some(*key);
            }
            result.move_back = Some(back);
            return false;
        }
        if let Event::Key { key, pressed: true, repeat, modifiers: m, .. } = event
            && !m.alt && !m.ctrl && !m.command
        {
            match key {
                KeyboardKey::Tab if tab.is_some() => result.focus = tab,
                KeyboardKey::Escape if m.is_none() && !composing => result.close = true,
                KeyboardKey::Enter if query_focus && !composing => result.move_back = Some(m.shift),
                KeyboardKey::ArrowUp | KeyboardKey::ArrowDown if query_focus && m.is_none() && !composing => {
                    result.move_back = Some(*key == KeyboardKey::ArrowUp);
                }
                KeyboardKey::Enter if replace_focus && m.is_none() && !composing => {
                    if !repeat && allow_replace {
                        result.replace = Some(false);
                    }
                }
                _ => return true,
            }
            false
        } else {
            true
        }
        });
    });
    result
}

fn status(state: &State, language: Localization) -> (String, bool) {
    let Some(snapshot) = state.snapshot.as_ref().filter(|_| !state.query.is_empty()) else {
        return (String::new(), false);
    };
    if snapshot.matches.limited {
        return (
            language
                .text(Key::EditorFindLimit)
                .replace("{count}", &snapshot.matches.ranges.len().to_string()),
            false,
        );
    }
    let Some(index) = state.current else {
        return (language.text(Key::EditorFindNotFound).to_owned(), true);
    };
    (
        language
            .text(Key::EditorFindCount)
            .replace("{current}", &(index + 1).to_string())
            .replace("{count}", &snapshot.matches.ranges.len().to_string()),
        false,
    )
}

fn selection(ui: &Ui, id: Id, value: &str) {
    let mut state = TextEditState::load(ui.ctx(), id).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::two(
        CCursor::new(0),
        CCursor::new(value.chars().count()),
    )));
    state.store(ui.ctx(), id);
}

pub(super) fn render(
    ui: &mut Ui,
    body: Rect,
    doc: &EditorDocument,
    editor_active: bool,
    language: Localization,
    theme: &Palette,
) -> (Rect, EditorFind) {
    let widget = widget_id(doc.epoch, doc.id, doc.generation);
    let target = FindTarget {
        widget,
        project_epoch: Some(doc.epoch),
        source: &doc.document.text,
        editor_active,
        document_editable: doc.document_editable,
        editable: doc.editable,
        edit_limit: doc.document.editor_limit(),
        replace_shortcut: true,
        buffer: doc.editor_buffer.is_some(),
        composing_document: super::surface::composition_active(ui.ctx(), widget),
        body_has_pointer: super::surface::pointer_captured(ui.ctx(), doc),
        seed: None,
        loaded_scope: false,
    };
    render_target(ui, body, target, || initial_caret(doc), language, theme)
}

struct FindTarget<'a> {
    widget: Id,
    project_epoch: Option<u64>,
    source: &'a TextSource,
    editor_active: bool,
    document_editable: bool,
    editable: bool,
    edit_limit: usize,
    replace_shortcut: bool,
    buffer: bool,
    composing_document: bool,
    body_has_pointer: bool,
    seed: Option<&'a str>,
    loaded_scope: bool,
}

fn render_target<'a>(
    ui: &mut Ui,
    body: Rect,
    target: FindTarget<'a>,
    initial: impl Fn() -> (usize, Option<&'a str>),
    language: Localization,
    theme: &Palette,
) -> (Rect, EditorFind) {
    let FindTarget {
        widget,
        project_epoch,
        source,
        editor_active,
        document_editable,
        editable,
        edit_limit,
        replace_shortcut,
        buffer,
        composing_document,
        body_has_pointer,
        seed,
        loaded_scope,
    } = target;
    let id = state_id(widget);
    let enabled = ui.is_enabled()
        && editor_active
        && !eframe::egui::Popup::is_any_open(ui.ctx())
        && (!buffer
            || ui.input(|input| input.focused && input.viewport().visible() != Some(false)));
    let mut state = ui
        .ctx()
        .data_mut(|data| data.get_temp::<State>(id))
        .unwrap_or_default();
    let open = if enabled && !composing_document && !body_has_pointer {
        open_shortcut(ui, replace_shortcut)
    } else {
        None
    };
    if state.mode.is_none() && open.is_none() {
        return (body, EditorFind::default());
    }

    // Не вычисляем координаты каретки, пока запрос и снимок неизменны.
    let mut caret = None;
    if !document_editable && state.mode == Some(Mode::Replace) {
        state.mode = Some(Mode::Find);
    }
    if let Some(mode) = open {
        if let Some(epoch) = project_epoch {
            state.options = occurrence_options(ui.ctx(), epoch);
        }
        state.mode = Some(if mode == Mode::Replace && !document_editable {
            Mode::Find
        } else {
            mode
        });
        let (byte, selected) = initial();
        caret = Some(byte);
        let selected = selected.or_else(|| state.query.is_empty().then_some(seed).flatten());
        if let Some(selected) = selected {
            state.query = if !selected.contains(['\n', '\r'])
                && selected.chars().nth(QUERY_LIMIT).is_none()
            {
                selected.to_owned()
            } else {
                // Частичный запрос мог бы заменить не выделенный текст.
                String::new()
            };
        }
    }
    let needs_refresh = |state: &State| {
        !state.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.source.matches(source)
                && snapshot.query == state.query
                && snapshot.options == state.options
        })
    };
    let advancing = enabled && state.resume.is_some() && needs_refresh(&state);
    if needs_refresh(&state) {
        let byte = *caret.get_or_insert_with(|| initial().0);
        state.refresh(source, byte);
    }

    if let Some(byte) = caret
        && open.is_some()
        && let Some(snapshot) = &state.snapshot
    {
        state.current = snapshot.matches.near(byte);
    }

    let [query_id, replace_id] = [widget.with("find-query"), widget.with("find-replacement")];
    if open.is_some() {
        ui.memory_mut(|mem| mem.request_focus(query_id));
        selection(ui, query_id, &state.query);
    }
    let body_captured = body_has_pointer || (buffer && composing_document);
    let composing =
        enabled && !body_captured && observe_ime(ui, [query_id, replace_id], &mut state);
    let previous_field = bar::focused(ui.ctx(), widget);
    let keyboard = if enabled && !body_captured {
        keyboard(ui, widget, query_id, replace_id, composing)
    } else {
        Intent::default()
    };
    if let Some(field) = keyboard.focus {
        ui.memory_mut(|mem| {
            mem.move_focus(eframe::egui::FocusDirection::None);
            mem.request_focus(field);
        });
    }
    let before_input = keyboard
        .replacement_before_input
        .then(|| state.replacement.clone());
    let options_before = state.options;
    let mut draw = |ui: &mut Ui| {
        bar::render(
            ui,
            body,
            &mut state,
            bar::Appearance {
                widget,
                language,
                theme,
                document_editable,
                editable,
                composing,
                loaded_scope,
            },
        )
    };
    let (bar, mut buttons) = if body_captured {
        // Пока документ владеет IME или перетаскиванием, поле поиска
        // не заимствует его события, в том числе Escape.
        ui.scope_builder(eframe::egui::UiBuilder::new().disabled(), |ui| draw(ui))
            .inner
    } else {
        draw(ui)
    };
    if !enabled || body_captured {
        buttons = Intent::default();
    } else {
        if buttons.toggle_mode && editable && !composing {
            state.mode = Some(if state.mode == Some(Mode::Replace) {
                Mode::Find
            } else {
                Mode::Replace
            });
            // При сворачивании замены фокус всегда остаётся в доступном поле.
            state.splitter_start = None;
            ui.ctx().request_repaint();
        }
        let next_focus = buttons
            .focus
            .or_else(|| buttons.toggle_mode.then_some(query_id))
            .or_else(|| {
                (buttons.move_back.is_some() || buttons.replace.is_some() || buttons.keep_focus)
                    .then_some(previous_field.unwrap_or(query_id))
            });
        if let Some(field) = next_focus {
            ui.memory_mut(|mem| mem.request_focus(field));
        }
    }
    if enabled
        && options_before != state.options
        && let Some(epoch) = project_epoch
    {
        ui.ctx()
            .data_mut(|data| data.insert_temp(occurrence_options_id(), (epoch, state.options)));
    }
    if keyboard.close || buttons.close {
        let jump = state.match_range();
        state.mode = None;
        state.snapshot = None;
        state.current = None;
        state.resume = None;
        state.composing_field = None;
        state.splitter_start = None;
        // Egui may release a field on Esc before it has drawn this frame.
        // None of this frame's keyboard input belongs to the document yet.
        ui.input_mut(|input| {
            input.events.retain(|event| {
                !matches!(
                    event,
                    Event::Text(_)
                        | Event::Paste(_)
                        | Event::Copy
                        | Event::Cut
                        | Event::Ime(_)
                        | Event::Key { pressed: true, .. }
                )
            })
        });
        ui.memory_mut(|mem| mem.request_focus(widget));
        ui.ctx().data_mut(|data| data.insert_temp(id, state));
        return (
            body,
            EditorFind {
                jump,
                select_jump: true,
                ..Default::default()
            },
        );
    }
    let changed = needs_refresh(&state);
    if changed {
        let byte = *caret.get_or_insert_with(|| initial().0);
        state.refresh(source, byte);
    }
    let step = keyboard.move_back.or(buttons.move_back);
    if let Some(back) = step {
        state.step(back);
    }
    let mut jump = (changed || advancing || step.is_some() || open.is_some())
        .then(|| state.match_range())
        .flatten();
    let mut edit = None;
    let mut rejected = false;
    if !composing
        && enabled
        && editable
        && state.mode == Some(Mode::Replace)
        && let Some(all) = keyboard.replace.or(buttons.replace)
        && let Some(snapshot) = &state.snapshot
    {
        edit = snapshot.matches.replacement(
            source,
            state.current,
            all,
            before_input.as_deref().unwrap_or(&state.replacement),
            edit_limit,
        );
        rejected = edit.is_none() && state.current.is_some() && (!all || !snapshot.matches.limited);
        if edit
            .as_ref()
            .is_some_and(|edit| source[edit.range.clone()] == edit.text)
        {
            edit = None;
            state.step(false);
            jump = state.match_range();
        }
    }
    let frame = EditorFind {
        snapshot: state.snapshot.clone(),
        current: state.current,
        jump: jump.filter(|_| enabled),
        edit,
        rejected,
        select_jump: false,
        open: true,
        field_focus: composing || bar::focused(ui.ctx(), widget).is_some(),
    };
    if ui.is_enabled() {
        ui.ctx().data_mut(|data| data.insert_temp(id, state));
        if changed || step.is_some() || open.is_some() {
            ui.ctx().request_repaint();
        }
    }
    (body.with_min_y(bar.bottom()), frame)
}

pub(in crate::ui) fn log_widget(id: u64) -> Id {
    Id::unique(("log-viewer-find", id))
}

pub(in crate::ui) fn large_widget(epoch: u64, id: crate::workspace::FileId) -> Id {
    Id::unique(("large-file-find", epoch, id))
}

#[derive(Clone)]
pub(in crate::ui) struct LogMarks {
    matches: Arc<Matches>,
    current: Option<usize>,
}
impl LogMarks {
    pub fn ranges(&self) -> &[Range<usize>] {
        &self.matches.ranges
    }
    pub fn current(&self) -> Option<usize> {
        self.current
    }
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.matches, &other.matches) && self.current == other.current
    }
}

pub(in crate::ui) struct LogFindFrame {
    pub marks: Option<LogMarks>,
    pub jump: Option<Range<usize>>,
}

/// Same Find bar, keyboard model and match engine; no replacement mode,
/// no EditorBatch or mutable configuration identity for log pages.
pub(in crate::ui) struct LogFindTarget<'a> {
    pub widget: Id,
    pub text: &'a Arc<str>,
    pub editor_active: bool,
    pub seed: Option<&'a str>,
    pub initial_byte: usize,
    pub loaded_scope: bool,
}
pub(in crate::ui) fn render_log(
    ui: &mut Ui,
    body: Rect,
    input: LogFindTarget<'_>,
    language: Localization,
    theme: &Palette,
) -> (Rect, LogFindFrame) {
    let LogFindTarget {
        widget,
        text,
        editor_active,
        seed,
        initial_byte,
        loaded_scope,
    } = input;
    let source = TextSource::Static(text.clone());
    ui.interact(
        body,
        widget,
        eframe::egui::Sense::focusable_noninteractive(),
    );
    let editor_active =
        editor_active && ui.input(|i| i.focused && i.viewport().visible() != Some(false));
    if !editor_active && let Some(field) = bar::focused(ui.ctx(), widget) {
        ui.memory_mut(|mem| mem.surrender_focus(field));
    }
    let target = FindTarget {
        widget,
        project_epoch: None,
        source: &source,
        editor_active,
        document_editable: false,
        editable: false,
        edit_limit: MAX_EDIT_BYTES,
        replace_shortcut: false,
        buffer: false,
        composing_document: false,
        body_has_pointer: false,
        seed,
        loaded_scope,
    };
    let (body, frame) = if editor_active {
        render_target(ui, body, target, || (initial_byte, None), language, theme)
    } else {
        ui.scope_builder(eframe::egui::UiBuilder::new().disabled(), |ui| {
            render_target(ui, body, target, || (initial_byte, None), language, theme)
        })
        .inner
    };
    debug_assert!(frame.edit.is_none());
    let marks = frame
        .snapshot
        .filter(|snapshot| snapshot.source.matches(&source))
        .map(|snapshot| LogMarks {
            matches: snapshot.matches,
            current: frame.current,
        });
    (
        body,
        LogFindFrame {
            marks,
            jump: frame.jump,
        },
    )
}
pub(in crate::ui) fn retain_log_viewer(context: &Context, id: Option<u64>) {
    retain_page_viewer(
        context,
        Id::unique("log-viewer-find-owner"),
        id.map(log_widget),
    );
}

pub(in crate::ui) fn retain_large_viewer(context: &Context, id: Option<Id>) {
    retain_page_viewer(context, Id::unique("large-viewer-find-owner"), id);
}

fn retain_page_viewer(context: &Context, key: Id, id: Option<Id>) {
    context.data_mut(|data| {
        let old = data.get_temp::<Id>(key);
        if old != id {
            if let Some(old) = old {
                release(data, old);
            }
            if let Some(id) = id {
                data.insert_temp(key, id);
            } else {
                data.remove::<Id>(key);
            }
        }
    });
}
