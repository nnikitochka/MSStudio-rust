//! Полоса поиска в одном документе. Отдельна от проектного поиска.
mod paint;
mod query;
#[cfg(test)]
mod tests;

use std::{ops::Range, sync::Arc};

use eframe::egui::{
    Align, Button, Context, Event, Frame as WidgetFrame, Id, ImeEvent, Key as KeyboardKey, Layout,
    Rect, RichText, Stroke, TextEdit, Ui, pos2,
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
    util::IdTypeMap,
    vec2,
};

use crate::{
    localization::{Key, Localization},
    presentation::EditorDocument,
    theme::{Palette, metrics},
    workspace::{MAX_EDIT_BYTES, TextSource},
};

use super::{color, editable::widget_id, section};

use query::{Matches, Options, QUERY_LIMIT, REPLACEMENT_LIMIT};

pub(super) use paint::{mark, mark_row};
pub(super) use query::Edit;

const ROW: f32 = 31.;
const PAD: f32 = 6.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Find,
    Replace,
}

// Поиск не должен удерживать рабочий буфер собственного редактора:
// его ревизия уникальна даже после undo.
#[derive(Clone)]
enum SourceIdentity {
    Legacy(TextSource),
    Experimental(msstudio::editor_engine::Revision),
}

impl SourceIdentity {
    fn new(source: &TextSource) -> Self {
        match source {
            TextSource::Legacy(_) => Self::Legacy(source.clone()),
            TextSource::Experimental(snapshot) => Self::Experimental(snapshot.revision()),
        }
    }

    fn matches(&self, source: &TextSource) -> bool {
        match (self, source) {
            (Self::Legacy(old), TextSource::Legacy(_)) => old.same_identity(source),
            (Self::Experimental(old), TextSource::Experimental(snapshot)) => {
                *old == snapshot.revision()
            }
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

pub(in crate::ui) fn takes_escape(
    context: &Context,
    editor: &crate::presentation::EditorModel,
) -> bool {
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

fn initial_caret<'a>(
    context: &Context,
    widget: Id,
    doc: &'a EditorDocument,
) -> (usize, Option<&'a str>) {
    let text = &doc.document.text;
    if let Some(model) = &doc.experimental {
        let start = model.primary.anchor.min(model.primary.head);
        let end = model.primary.anchor.max(model.primary.head);
        let selected = text.get(start..end).filter(|selected| !selected.is_empty());
        return (start, selected);
    }
    if let Some(range) =
        TextEditState::load(context, widget).and_then(|state| state.cursor.char_range())
    {
        let primary = char_to_byte(text, range.primary.index.0);
        let secondary = char_to_byte(text, range.secondary.index.0);
        let selection = &text[primary.min(secondary)..primary.max(secondary)];
        let selecting = !selection.is_empty();
        return if selecting {
            (primary.min(secondary), Some(selection))
        } else {
            (primary, None)
        };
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

fn open_shortcut(ui: &Ui) -> Option<Mode> {
    let mut mode = None;
    ui.input_mut(|input| {
        input.events.retain(|event| {
            if let Event::Key {
                key,
                pressed: true,
                repeat: false,
                modifiers: m,
                ..
            } = event
                && (m.command || m.ctrl)
                && !m.shift
                && !m.alt
            {
                mode = match key {
                    KeyboardKey::F => Some(Mode::Find),
                    KeyboardKey::R => Some(Mode::Replace),
                    _ => return true,
                };
                false
            } else {
                true
            }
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

fn keyboard(ui: &Ui, query: Id, replacement: Id, composing: bool) -> Intent {
    let query_focus = ui.memory(|mem| mem.has_focus(query));
    let replace_focus = ui.memory(|mem| mem.has_focus(replacement));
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
        input.events.retain(|event| {
        if let Event::Key { key, pressed: true, repeat, modifiers: m, .. } = event
            && !m.alt && !m.ctrl && !m.command
        {
            match key {
                KeyboardKey::Escape if m.is_none() && !composing => result.close = true,
                KeyboardKey::F3 => result.move_back = Some(m.shift),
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

#[allow(clippy::too_many_arguments)]
fn field(
    ui: &mut Ui,
    rect: Rect,
    id: Id,
    value: &mut String,
    hint: &str,
    limit: usize,
    theme: &Palette,
    error: bool,
) -> eframe::egui::Response {
    let background = if error {
        theme.editor.find_error
    } else {
        theme.editor.find_field
    };
    let frame = WidgetFrame::new()
        .inner_margin(eframe::egui::Margin::symmetric(6, 3))
        .corner_radius(5)
        .fill(color(background))
        .stroke(Stroke::new(
            1.,
            color(if ui.memory(|mem| mem.has_focus(id)) {
                theme.accent
            } else {
                theme.editor.find_border
            }),
        ));
    ui.put(
        rect,
        TextEdit::singleline(value)
            .id(id)
            .hint_text(hint)
            .char_limit(limit)
            .return_key(None)
            .event_filter(eframe::egui::EventFilter {
                escape: true,
                vertical_arrows: true,
                horizontal_arrows: true,
                tab: false,
            })
            .frame(frame)
            .desired_width((rect.width() - 12.).max(1.)),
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

fn controls(
    ui: &mut Ui,
    rect: Rect,
    widget: Id,
    state: &mut State,
    language: Localization,
    theme: &Palette,
) -> Intent {
    let mut bar = section(
        ui,
        widget.with("find-bar"),
        rect,
        Layout::left_to_right(Align::Center),
    );
    let y = rect.top();
    let x = rect.left() + PAD;
    let [query_id, replace_id] = [widget.with("find-query"), widget.with("find-replacement")];
    let (caption, error) = status(state, language);
    let status_width = 88.;
    let right = rect.right() - PAD;
    let input_end = (right - status_width - 5. * 26.).max(x + 24.);
    let _ = field(
        &mut bar,
        Rect::from_min_max(pos2(x, y + 3.), pos2(input_end, y + ROW - 3.)),
        query_id,
        &mut state.query,
        language.text(Key::EditorFindQuery),
        QUERY_LIMIT,
        theme,
        error,
    );
    let button = |ui: &mut Ui, index, label, title, checked, enabled| {
        let button_x = input_end + f32::from(index) * 26.;
        let bounds = Rect::from_min_size(pos2(button_x + 2., y + 3.), vec2(24., ROW - 6.));
        ui.add_enabled_ui(enabled, |ui| {
            ui.put(
                bounds,
                Button::new(RichText::new(label).size(metrics::BODY_SIZE))
                    .wrap_mode(eframe::egui::TextWrapMode::Extend)
                    .selected(checked),
            )
            .on_hover_text(language.text(title))
        })
        .inner
        .clicked()
    };
    if button(
        &mut bar,
        0_u8,
        "Aa",
        Key::EditorFindCase,
        state.options.case,
        true,
    ) {
        state.options.case = !state.options.case;
    }
    if button(
        &mut bar,
        1,
        "W",
        Key::EditorFindWords,
        state.options.words,
        true,
    ) {
        state.options.words = !state.options.words;
    }
    let count = state
        .snapshot
        .as_ref()
        .map_or(0, |snapshot| snapshot.matches.ranges.len());
    let mut intent = Intent::default();
    if button(&mut bar, 2, "↑", Key::EditorFindPrevious, false, count > 0) {
        intent.move_back = Some(true);
    }
    if button(&mut bar, 3, "↓", Key::EditorFindNext, false, count > 0) {
        intent.move_back = Some(false);
    }
    intent.close = button(&mut bar, 4, "×", Key::EditorFindClose, false, true);
    let clip = Rect::from_min_max(pos2(input_end + 5. * 26., y), pos2(right, y + ROW));
    bar.painter()
        .with_clip_rect(clip.intersect(bar.clip_rect()))
        .text(
            pos2(clip.left() + 4., clip.center().y),
            eframe::egui::Align2::LEFT_CENTER,
            caption,
            eframe::egui::FontId::proportional(metrics::BODY_SIZE),
            color(if error { theme.danger } else { theme.muted }),
        );
    if state.mode == Some(Mode::Replace) {
        let button_width = 124.;
        let end = (right - 2. * button_width).max(x + 24.);
        let y = y + ROW;
        let _ = field(
            &mut bar,
            Rect::from_min_max(pos2(x, y + 3.), pos2(end, y + ROW - 3.)),
            replace_id,
            &mut state.replacement,
            language.text(Key::EditorFindReplacement),
            REPLACEMENT_LIMIT,
            theme,
            false,
        );
        let complete = state
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| !snapshot.matches.limited);
        for (index, key, enabled) in [
            (0., Key::EditorFindReplace, count > 0),
            (1., Key::EditorFindReplaceAll, count > 0 && complete),
        ] {
            let at = end + index * button_width + 3.;
            let bounds = Rect::from_min_size(pos2(at, y + 3.), vec2(button_width - 3., ROW - 6.));
            if bar
                .add_enabled_ui(enabled, |ui| {
                    ui.put(bounds, Button::new(language.text(key)))
                })
                .inner
                .clicked()
            {
                intent.replace = Some(index > 0.);
            }
        }
    }
    bar.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1., color(theme.editor.find_border)),
    );
    intent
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
    let id = state_id(widget);
    let enabled = ui.is_enabled()
        && editor_active
        && !eframe::egui::Popup::is_any_open(ui.ctx())
        && (doc.experimental.is_none()
            || ui.input(|input| input.focused && input.viewport().visible() != Some(false)));
    let mut state = ui
        .ctx()
        .data_mut(|data| data.get_temp::<State>(id))
        .unwrap_or_default();
    let composing_document = if doc.experimental.is_some() {
        super::experimental::composition_active(ui.ctx(), widget)
    } else {
        super::editable::composition_active(ui.ctx(), doc)
    };
    let body_has_pointer = super::experimental::pointer_captured(ui.ctx(), doc);
    let open = if enabled && !composing_document && !body_has_pointer {
        open_shortcut(ui)
    } else {
        None
    };
    if state.mode.is_none() && open.is_none() {
        return (body, EditorFind::default());
    }

    // Не вычисляем координаты каретки, пока запрос и снимок неизменны.
    let mut caret = None;
    if !doc.editable && state.mode == Some(Mode::Replace) {
        state.mode = Some(Mode::Find);
    }
    if let Some(mode) = open {
        state.mode = Some(if mode == Mode::Replace && !doc.editable {
            Mode::Find
        } else {
            mode
        });
        let (byte, selected) = initial_caret(ui.ctx(), widget, doc);
        caret = Some(byte);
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
            snapshot.source.matches(&doc.document.text)
                && snapshot.query == state.query
                && snapshot.options == state.options
        })
    };
    let advancing = enabled && state.resume.is_some() && needs_refresh(&state);
    if needs_refresh(&state) {
        let byte = *caret.get_or_insert_with(|| initial_caret(ui.ctx(), widget, doc).0);
        state.refresh(&doc.document.text, byte);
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
    let body_captured = body_has_pointer || (doc.experimental.is_some() && composing_document);
    let composing =
        enabled && !body_captured && observe_ime(ui, [query_id, replace_id], &mut state);
    let previous_field = ui
        .memory(|mem| mem.focused())
        .filter(|id| *id == query_id || *id == replace_id);
    let keyboard = if enabled && !body_captured {
        keyboard(ui, query_id, replace_id, composing)
    } else {
        Intent::default()
    };
    let before_input = keyboard
        .replacement_before_input
        .then(|| state.replacement.clone());
    let bar_height = if state.mode == Some(Mode::Replace) {
        2. * ROW
    } else {
        ROW
    };
    let bar = body.with_max_y((body.top() + bar_height).min(body.bottom()));
    let mut buttons = if body_captured {
        // Пока документ владеет IME или перетаскиванием, поле поиска
        // не заимствует его события, в том числе Escape.
        ui.scope_builder(eframe::egui::UiBuilder::new().disabled(), |ui| {
            controls(ui, bar, widget, &mut state, language, theme)
        })
        .inner
    } else {
        controls(ui, bar, widget, &mut state, language, theme)
    };
    if !enabled || body_captured {
        buttons = Intent::default();
    } else if (buttons.move_back.is_some() || buttons.replace.is_some())
        && let Some(previous_field) = previous_field
    {
        ui.memory_mut(|mem| mem.request_focus(previous_field));
    }
    if keyboard.close || buttons.close {
        let jump = state.match_range();
        state.mode = None;
        state.snapshot = None;
        state.current = None;
        state.resume = None;
        state.composing_field = None;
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
        let byte = *caret.get_or_insert_with(|| initial_caret(ui.ctx(), widget, doc).0);
        state.refresh(&doc.document.text, byte);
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
        && doc.editable
        && state.mode == Some(Mode::Replace)
        && let Some(all) = keyboard.replace.or(buttons.replace)
        && let Some(snapshot) = &state.snapshot
    {
        edit = snapshot.matches.replacement(
            &doc.document.text,
            state.current,
            all,
            before_input.as_deref().unwrap_or(&state.replacement),
            MAX_EDIT_BYTES,
        );
        rejected = edit.is_none() && state.current.is_some() && (!all || !snapshot.matches.limited);
        if edit
            .as_ref()
            .is_some_and(|edit| doc.document.text[edit.range.clone()] == edit.text)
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
        field_focus: composing
            || ui.memory(|mem| mem.has_focus(query_id) || mem.has_focus(replace_id)),
    };
    if ui.is_enabled() {
        ui.ctx().data_mut(|data| data.insert_temp(id, state));
        if changed || step.is_some() || open.is_some() {
            ui.ctx().request_repaint();
        }
    }
    (body.with_min_y(bar.bottom()), frame)
}
