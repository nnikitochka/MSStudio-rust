//! TextEdit отвечает за системный ввод, IME, выделение и undo/redo.
//! Изменённый текст передаётся модели, а не записывается из виджета.
pub(super) mod editing;

use std::borrow::Cow;

use eframe::egui::epaint::text::CharIndex;
use eframe::egui::{
    Align, Event, FontId, Frame, Id, ImeEvent, Layout, Margin, Rect, ScrollArea, Shape, TextBuffer,
    TextEdit, Ui,
    text::{CCursor, CCursorRange, LayoutJob, TextFormat},
    util::undoer::{Settings, Undoer},
};

use msstudio::projects::{ProjectError, validate_text};

use crate::{
    localization::Key,
    presentation::{Action, EditorDocument},
    theme::metrics,
    workspace::{MAX_EDIT_BYTES, PreviewText, TextEncoding},
};

use super::{
    Studio, brace_paint, caret, color, find, gutter, indent_guides, links,
    scroll::{self, IslandScrollArea},
    selection, syntax,
};

pub(crate) enum EditorUpdate {
    Changed {
        id: crate::workspace::FileId,
        epoch: u64,
        generation: u64,
        document: PreviewText,
        caret: (usize, usize),
    },
    Rejected(Key),
}

pub(crate) fn widget_id(epoch: u64, file: crate::workspace::FileId, generation: u64) -> Id {
    Id::unique(("document-text-widget", epoch, file, generation))
}

pub(crate) fn release_widget(data: &mut eframe::egui::util::IdTypeMap, id: Id) {
    editing::pairs::release(data, id);
    data.remove::<eframe::egui::text_edit::TextEditState>(id);
    data.remove::<Composition>(id.with("ime-preview"));
    selection::pointer::release(data, id);
    selection::dnd::release(data, id);
    selection::expand::release(data, id);
    find::release(data, id);
    data.remove::<eframe::egui::scroll_area::State>(scroll::state_id("editor-text", id));
    data.remove::<eframe::egui::scroll_area::State>(scroll::state_id("editor-preview", id));
}

pub(crate) fn release_composition(data: &mut eframe::egui::util::IdTypeMap, id: Id) {
    // Не продолжаем drag после смены вкладки/блокировки редактора.
    selection::dnd::release(data, id);
    editing::pairs::release(data, id);
    let ime_id = id.with("ime-preview");
    if let Some(composition) = data.get_temp::<Composition>(ime_id) {
        // У egui диапазон IME хранится отдельно от выделения. При смене
        // вкладки возвращаем состояние перед незавершённой композицией.
        data.insert_persisted(id, composition.committed_state);
        data.remove::<Composition>(ime_id);
    }
}

pub(crate) fn composition_active(
    context: &eframe::egui::Context,
    document: &EditorDocument,
) -> bool {
    let id = widget_id(document.epoch, document.id, document.generation);
    context.data_mut(|data| {
        data.get_temp::<Composition>(id.with("ime-preview"))
            .is_some()
    })
}

struct EditorBuffer<'a> {
    text: Cow<'a, str>,
    mutable: bool,
    encoding: Option<TextEncoding>,
    rejected: Option<Key>,
    pairs: editing::pairs::Pairs,
}

impl TextBuffer for EditorBuffer<'_> {
    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<EditorBuffer<'static>>()
    }
    fn is_mutable(&self) -> bool {
        self.mutable
    }
    fn as_str(&self) -> &str {
        &self.text
    }
    fn insert_text(&mut self, text: &str, char_index: CharIndex) -> usize {
        if !self.mutable || self.rejected.is_some() {
            return 0;
        }
        let text = if text.contains('\r') {
            Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
        } else {
            Cow::Borrowed(text)
        };
        if let Err(error) = validate_text(&text) {
            self.rejected = Some(match error {
                ProjectError::InvalidText => Key::ProjectInvalidText,
                _ => Key::EditorDocumentLimit,
            });
            return 0;
        }
        let expanded = match self.encoding {
            Some(TextEncoding::Crlf { bom }) => {
                text.bytes().filter(|&b| b == b'\n').count()
                    + self.text.bytes().filter(|&b| b == b'\n').count()
                    + if bom { 3 } else { 0 }
            }
            Some(TextEncoding::Lf { bom: true }) => 3,
            _ => 0,
        };
        if self.text.len() + text.len() + expanded > MAX_EDIT_BYTES {
            self.rejected = Some(Key::EditorDocumentLimit);
            return 0;
        }
        let byte = self.byte_index_from_char_index(char_index).0;
        self.pairs.edited(byte..byte, text.len());
        self.text.to_mut().insert_str(byte, &text);
        text.chars().count()
    }
    fn delete_char_range(&mut self, range: std::ops::Range<CharIndex>) {
        if !self.mutable || self.rejected.is_some() || range.is_empty() {
            return;
        }
        let start = self.byte_index_from_char_index(range.start).0;
        let end = self.byte_index_from_char_index(range.end).0;
        self.pairs.edited(start..end, 0);
        self.text.to_mut().replace_range(start..end, "");
    }
}

#[derive(Clone)]
struct Composition {
    document: PreviewText,
    committed_state: eframe::egui::text_edit::TextEditState,
}

/// TextEdit вызывает layouter до и после изменения собственного буфера.
/// Сохраняем ровно один временный снимок и повторно используем его как
/// при следующем layout этого же текста, так и при передаче модели.
fn layout_snapshot<'a>(
    committed: &'a PreviewText,
    composition: Option<&'a PreviewText>,
    transient: &'a mut Option<PreviewText>,
    source: &str,
) -> &'a PreviewText {
    if source == &*committed.text {
        *transient = None;
        return committed;
    }
    if let Some(previous) = composition.filter(|previous| source == &*previous.text) {
        *transient = None;
        return previous;
    }
    if transient
        .as_ref()
        .is_none_or(|preview| source != &*preview.text)
    {
        let basis = transient.as_ref().or(composition).unwrap_or(committed);
        *transient = Some(basis.edited(source.into()));
    }
    transient.as_ref().expect("projected snapshot")
}

fn editable_layout(document: &PreviewText, palette: &crate::theme::EditorPalette) -> LayoutJob {
    let source = &*document.text;
    let job = if let Some(analysis) = document.highlight_analysis() {
        syntax::layout_fragment(analysis, source, 0, palette)
    } else {
        let mut job = LayoutJob::default();
        job.append(
            source,
            0.,
            TextFormat {
                font_id: FontId::monospace(metrics::BODY_SIZE),
                color: color(palette.text),
                ..Default::default()
            },
        );
        job
    };
    let mut job = links::overlay(job, 0, document.links(), color(palette.link));
    job.wrap.max_width = f32::INFINITY;
    job.keep_trailing_whitespace = true;
    for section in &mut job.sections {
        section.format.line_height = Some(metrics::EDITOR_LINE_HEIGHT);
    }
    job
}

fn bounded_undo(text: &str) -> Undoer<(CCursorRange, String)> {
    Undoer::with_settings(Settings {
        max_undos: (512 * 1024 / text.len().max(1)).clamp(2, 8),
        stable_time: 0.4,
        auto_save_interval: 4.0,
    })
}

fn caret_index(document: &crate::workspace::PreviewText, line: usize, column: usize) -> usize {
    let line = line.saturating_sub(1).min(document.line_count() - 1);
    let whole = document.text[..document.line_range(line).start]
        .chars()
        .count();
    whole
        + column
            .saturating_sub(1)
            .min(document.line(line).chars().count())
}

impl Studio {
    pub(super) fn editable_document(
        &self,
        ui: &mut Ui,
        rect: Rect,
        active: &EditorDocument,
        editor_active: bool,
        actions: &mut Vec<Action>,
    ) -> Option<EditorUpdate> {
        let id = widget_id(active.epoch, active.id, active.generation);
        let enabled = ui.is_enabled();
        selection::dnd::prepare(
            ui,
            id,
            active,
            enabled && active.editable && editor_active && !composition_active(ui.ctx(), active),
        );
        let (rect, mut search) = find::render(
            ui,
            rect,
            active,
            editor_active,
            self.localization,
            self.palette,
        );
        let saved_offset = active
            .scroll
            .map(|[x, y]| eframe::egui::vec2(x as f32, y as f32));
        if !enabled {
            ui.ctx().data_mut(|data| {
                release_composition(data, id);
                selection::pointer::release(data, id);
            });
        }
        let ime_id = id.with("ime-preview");
        let previous = ui
            .ctx()
            .data_mut(|data| data.get_temp::<Composition>(ime_id));
        let line_count = previous.as_ref().map_or_else(
            || active.document.line_count(),
            |comp| comp.document.line_count(),
        );
        let gutter = gutter::Gutter::new(ui, rect, line_count, &self.palette.editor);
        let editor_rect = rect;
        let gutter_click = ui.interact(
            gutter.hit_rect(rect),
            id.with("editor-gutter-click"),
            eframe::egui::Sense::click_and_drag(),
        );
        let rect = gutter.content();
        let (mut child, mut scroll) = scroll::section(
            ui,
            "editor-text",
            id,
            rect,
            Layout::top_down(Align::Min),
            ScrollArea::both().auto_shrink([false, false]),
            saved_offset,
        );
        let mut buffer = EditorBuffer {
            text: if let Some(comp) = &previous {
                Cow::Borrowed(&comp.document.text)
            } else {
                Cow::Borrowed(&active.document.text)
            },
            mutable: active.editable && enabled,
            encoding: active.encoding,
            rejected: None,
            pairs: editing::pairs::load(ui.ctx(), id, &active.document.text),
        };
        let mut state =
            eframe::egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_else(|| {
                let mut state = eframe::egui::text_edit::TextEditState::default();
                state.set_undoer(bounded_undo(&active.document.text));
                state
                    .cursor
                    .set_char_range(Some(CCursorRange::one(CCursor::new(caret_index(
                        &active.document,
                        active.caret.0,
                        active.caret.1,
                    )))));
                state.store(ui.ctx(), id);
                eframe::egui::text_edit::TextEditState::load(ui.ctx(), id)
                    .expect("stored text state")
            });
        if enabled && active.reveal_caret {
            ui.ctx()
                .data_mut(|data| selection::expand::release(data, id));
            state
                .cursor
                .set_char_range(Some(CCursorRange::one(CCursor::new(caret_index(
                    &active.document,
                    active.caret.0,
                    active.caret.1,
                )))));
            state.clone().store(ui.ctx(), id);
            actions.push(Action::CaretRevealHandled(active.id));
        }
        if enabled {
            ui.ctx().memory_mut(|memory| {
                if editor_active && !search.field_focus {
                    memory.request_focus(id);
                } else {
                    memory.surrender_focus(id);
                }
            });
        }
        let receives_input = enabled && ui.ctx().memory(|memory| memory.has_focus(id));
        let (committed, preedit) = if receives_input {
            ui.input(|input| {
                let mut committed = false;
                let mut preedit = None;
                for event in &input.events {
                    let has_composition = preedit.unwrap_or(previous.is_some());
                    // Wayland может присылать пустые обновления при движении
                    // каретки; как и TextEdit, игнорируем их вне композиции.
                    match event {
                        Event::Ime(ImeEvent::Preedit { text, .. })
                            if !matches!(text.as_str(), "\n" | "\r")
                                && (has_composition || !text.is_empty()) =>
                        {
                            preedit = Some(!text.is_empty());
                        }
                        Event::Ime(ImeEvent::Commit(text))
                            if !matches!(text.as_str(), "\n" | "\r")
                                && (has_composition || !text.is_empty()) =>
                        {
                            committed |= !text.is_empty();
                            preedit = Some(false);
                        }
                        _ => {}
                    }
                }
                (committed, preedit)
            })
        } else {
            (false, None)
        };
        // Копируем ограниченную историю только при начале реального IME:
        // отложенное подтверждение не должно попадать в историю отмены.
        let composition_restore = if previous.is_none() && preedit == Some(true) {
            let mut restore = eframe::egui::text_edit::TextEditState::default();
            restore.set_undoer(state.undoer());
            restore.cursor = state.cursor;
            Some(restore)
        } else {
            None
        };
        if !receives_input
            || !buffer.mutable
            || previous.is_some()
            || preedit.is_some()
            || active.reveal_caret
            || ui.input(|input| input.pointer.any_down() || input.pointer.any_released())
        {
            buffer.pairs.clear();
        }
        let mut editing_keys = if receives_input {
            editing::take(
                &child,
                previous.is_none() && preedit.is_none(),
                buffer.mutable,
                active.document.syntax_format(),
                !buffer.pairs.is_empty(),
            )
        } else {
            editing::Commands::default()
        };
        let search_edit_end = if enabled
            && previous.is_none()
            && preedit.is_none()
            && let Some(edit) = search.edit.take()
        {
            let end = edit.resume;
            buffer.pairs.clear();
            editing_keys.push_replace(edit.range, edit.text);
            Some(end)
        } else {
            None
        };
        let mut drop_queued = false;
        if let Some(drop) = selection::dnd::take_drop(
            ui,
            id,
            active,
            enabled
                && receives_input
                && buffer.mutable
                && previous.is_none()
                && preedit.is_none()
                && search_edit_end.is_none()
                && !search.rejected,
            state.cursor.char_range(),
        ) {
            editing_keys.push_selected_replace(drop.range, drop.text, drop.selection);
            drop_queued = true;
        }
        let keys = if enabled
            && (receives_input
                || ui.input(|input| {
                    (input.pointer.any_down() || input.pointer.any_released())
                        && input
                            .pointer
                            .interact_pos()
                            .is_some_and(|position| editor_rect.contains(position))
                })) {
            selection::keys::take(
                &child,
                receives_input && previous.is_none() && preedit.is_none(),
            )
        } else {
            selection::keys::KeyPlan::default()
        };
        let mut transient = None;
        let composition = previous.as_ref().map(|previous| &previous.document);
        let composing = preedit.unwrap_or(composition.is_some());
        // Обычную каретку рисуем после окончательного выбора диапазона.
        // Виджету оставляем его курсор только для настоящего IME preedit.
        let native_cursor = &mut child.visuals_mut().text_cursor;
        native_cursor.blink = false;
        native_cursor.stroke = if composing {
            eframe::egui::Stroke::new(
                metrics::EDITOR_CARET_WIDTH,
                color(self.palette.editor.caret),
            )
        } else {
            eframe::egui::Stroke::NONE
        };
        if enabled && active.reveal_caret {
            let y = ((active.caret.0.saturating_sub(1)) as f32 * metrics::EDITOR_LINE_HEIGHT
                - rect.height() * 0.4)
                .max(0.);
            let cell = ui
                .painter()
                .layout_no_wrap(
                    "M".to_owned(),
                    FontId::monospace(metrics::BODY_SIZE),
                    color(self.palette.editor.text),
                )
                .size()
                .x;
            let x = (f32::from(gutter::TEXT_INSET)
                + cell * active.caret.1.saturating_sub(1) as f32
                - rect.width() * 0.4)
                .max(0.);
            scroll = scroll.scroll_offset(eframe::egui::vec2(x, y));
        } else if active.restore_scroll
            && let Some(offset) = saved_offset
        {
            scroll = scroll.scroll_offset(offset);
        }
        let gesture = links::gesture(ui.ctx());
        if !enabled || gesture.press.is_some() {
            links::clear_press(ui.ctx());
        }
        let mut link_caret = None;
        let render_id = if enabled {
            id
        } else {
            Id::unique("frozen-editor-text")
        };
        let mut gutter_selected = false;
        let output = scroll.show_island(&mut child, |content| {
            gutter.forward_wheel(ui, content);
            let ui = content;
            let (changed, edited_caret) = if editing_keys.is_empty() {
                (false, None)
            } else {
                editing::apply(
                    ui,
                    id,
                    &mut state,
                    &mut buffer,
                    &active.document,
                    editing_keys,
                    |state, buffer, command| {
                        let document = layout_snapshot(
                            &active.document,
                            composition,
                            &mut transient,
                            buffer.as_str(),
                        );
                        let job = editable_layout(document, &self.palette.editor);
                        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
                        selection::navigate(ui, id, state, &galley, document, &[command])
                    },
                )
            };
            let found_caret = if !changed
                && !composing
                && let Some(target) = &search.jump
            {
                let start = CCursor::new(active.document.text[..target.start].chars().count());
                let (range, byte) = if search.select_jump {
                    let end = CCursor::new(
                        start.index.0 + active.document.text[target.clone()].chars().count(),
                    );
                    (CCursorRange::two(start, end), target.end)
                } else {
                    (CCursorRange::one(start), target.start)
                };
                state.cursor.set_char_range(Some(range));
                state.clone().store(ui.ctx(), id);
                ui.ctx()
                    .data_mut(|data| selection::expand::release(data, id));
                let (line, column) = active.document.line_column(byte);
                actions.push(Action::SetCaret(active.id, line, column));
                (!search.select_jump).then_some((range.primary, 0.))
            } else {
                None
            };
            let navigated = if keys.before.is_empty() {
                edited_caret.or(found_caret)
            } else {
                // На смешанном вводе навигация работает уже с изменённым снимком.
                let document = layout_snapshot(
                    &active.document,
                    composition,
                    &mut transient,
                    buffer.as_str(),
                );
                let job = editable_layout(document, &self.palette.editor);
                let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
                selection::navigate(ui, id, &mut state, &galley, document, &keys.before)
                    .or(edited_caret.or(found_caret))
            };
            let mut plain_galley = None;
            let mut layouter = |ui: &Ui, buffer: &dyn TextBuffer, _: f32| {
                let document = layout_snapshot(
                    &active.document,
                    composition,
                    &mut transient,
                    buffer.as_str(),
                );
                let job = editable_layout(document, &self.palette.editor);
                let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
                plain_galley = Some(galley.clone());
                galley
            };
            // TextEdit takes selection colors from the current visuals. Keep
            // them local to the editor: IDEA uses a distinct editor selection
            // scheme from the tree/list selection.
            let current_line = ui.painter().add(Shape::Noop);
            let guides_layer = ui.painter().add(Shape::Noop);
            let search_shapes = ui.painter().add(Shape::Noop);
            let shapes = selection::paint_start(ui);
            let native_fill = ui.visuals().selection.bg_fill;
            if !composing {
                ui.visuals_mut().selection.bg_fill = eframe::egui::Color32::TRANSPARENT;
            }
            let commands_before = ui.ctx().output(|output| output.commands.len());
            let mut edit = TextEdit::multiline(&mut buffer)
                .code_editor()
                .id(render_id)
                .interactive(enabled)
                .frame(Frame::NONE.inner_margin(Margin {
                    left: gutter::TEXT_INSET,
                    right: 7,
                    top: 6,
                    bottom: 3,
                }))
                .desired_rows(1)
                .min_size(eframe::egui::vec2(
                    (rect.width() - 12.).max(1.),
                    (rect.height() - 12.).max(1.),
                ))
                .desired_width(rect.width())
                .layouter(&mut layouter)
                .show(ui);
            if !composing {
                ui.visuals_mut().selection.bg_fill = native_fill;
            }
            if changed {
                edit.response.mark_changed();
            }
            let drag = selection::dnd::observe(
                ui,
                &mut edit,
                active,
                state.cursor.char_range(),
                commands_before,
                enabled && buffer.mutable && previous.is_none() && preedit.is_none(),
            );
            let clear_anchor = edit.response.changed()
                || composing
                || active.reveal_caret
                || edit.response.is_pointer_button_down_on()
                || edit.response.clicked();
            if enabled && clear_anchor && !drag.owned {
                ui.ctx()
                    .data_mut(|data| selection::expand::release(data, id));
            }
            let navigated = if !keys.after.is_empty() && edit.response.has_focus() {
                let document = layout_snapshot(
                    &active.document,
                    composition,
                    &mut transient,
                    buffer.as_str(),
                );
                let after = selection::navigate(
                    ui,
                    id,
                    &mut edit.state,
                    &edit.galley,
                    document,
                    &keys.after,
                );
                if after.is_some() {
                    edit.cursor_range = edit.state.cursor.char_range();
                }
                after.or(navigated)
            } else {
                navigated
            };
            let pointer_enabled = enabled && previous.is_none() && preedit.is_none() && !drag.owned;
            let gutter_caret = if pointer_enabled {
                selection::pointer::select_gutter(ui, &mut edit, &gutter_click, commands_before)
            } else {
                None
            };
            let navigated = if let Some(cursor) = gutter_caret {
                gutter_selected = true;
                ui.ctx()
                    .data_mut(|data| selection::expand::release(data, id));
                edit.response.request_focus();
                let target = edit
                    .galley
                    .pos_from_cursor(cursor)
                    .translate(edit.galley_pos.to_vec2());
                // Ведём каретку по Y, при этом не сбрасываем горизонтальный
                // offset документа на первый столбец вслед за концом строки.
                let x = ui.clip_rect().center().x;
                ui.scroll_to_rect(target.with_min_x(x).with_max_x(x), None);
                None
            } else if pointer_enabled {
                selection::pointer::select(ui, &mut edit, commands_before, &active.document)
                    .map(|cursor| (cursor, 0.))
                    .or(navigated)
            } else {
                navigated
            };
            if let Some((cursor, page_scroll)) = navigated {
                if page_scroll == 0. {
                    ui.scroll_to_rect(
                        edit.galley
                            .pos_from_cursor(cursor)
                            .translate(edit.galley_pos.to_vec2()),
                        None,
                    );
                } else {
                    ui.scroll_with_delta_animation(
                        eframe::egui::vec2(0., -page_scroll),
                        eframe::egui::style::ScrollAnimation::none(),
                    );
                }
            }
            let origin = edit.galley_pos;
            let clip = ui.clip_rect();
            let painter = ui.painter();
            let first = edit
                .galley
                .rows
                .partition_point(|row| row.rect().bottom() + origin.y < clip.top());
            let same_text = buffer.as_str() == &*active.document.text;
            if same_text
                && !composing
                && let Some(matches) = search.ranges(&active.document.text)
            {
                painter.set(
                    search_shapes,
                    find::mark(
                        clip,
                        origin,
                        &edit.galley,
                        &active.document,
                        matches,
                        &self.palette.editor,
                    ),
                );
            }
            let analyzed = same_text && active.document.analysis().is_some();
            let links_current = enabled && analyzed && previous.is_none() && preedit.is_none();
            let find_link = |position| {
                links::hit(
                    &edit.galley,
                    0,
                    active.document.links(),
                    origin,
                    clip,
                    position,
                )
            };
            if enabled
                && same_text
                && edit.response.hovered()
                && let Some(position) = edit.response.hover_pos()
                && let Some(hit) = find_link(position)
            {
                links::underline(painter, hit.rect, color(self.palette.editor.link));
                if links_current && (!active.editable || ui.input(|input| input.modifiers.ctrl)) {
                    ui.ctx()
                        .set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
                }
            }
            let primary_clicked = edit
                .response
                .clicked_by(eframe::egui::PointerButton::Primary);
            if links_current
                && (edit.response.is_pointer_button_down_on() || primary_clicked)
                && let Some((position, ctrl)) = gesture.press
                && (!active.editable || ctrl)
                && let Some(hit) = find_link(position)
            {
                links::remember_press(
                    ui.ctx(),
                    id,
                    active.document.text.clone(),
                    hit.range,
                    state.cursor.char_range(),
                    active.caret,
                );
            }
            if links_current
                && primary_clicked
                && let Some((position, ctrl)) = gesture.release
                && (!active.editable || ctrl)
                && let Some(hit) = find_link(position)
                && let Some(press) =
                    links::matching_press(ui.ctx(), id, &active.document.text, hit.range)
                && links::open(ui.ctx(), &active.document.text, hit.range)
            {
                // Ctrl+клик переходит по адресу, но не меняет прежнее
                // выделение, положение каретки или содержимое документа.
                edit.cursor_range = press.selection;
                edit.state.cursor.set_char_range(press.selection);
                edit.state.clone().store(ui.ctx(), id);
                link_caret = Some(press.caret);
                ui.ctx().request_repaint();
            }
            let has_focus = enabled && ui.memory(|memory| memory.has_focus(id));
            if has_focus {
                selection::expand::keep(ui.ctx(), id, edit.state.cursor.char_range());
            }
            let saved_range = state.cursor.char_range();
            let range = if has_focus {
                edit.state.cursor.char_range()
            } else {
                // TextEdit сворачивает собственный диапазон без фокуса. Для
                // неактивного документа оставляем прежнее выделение.
                if enabled && !edit.response.changed() {
                    edit.state.cursor.set_char_range(saved_range);
                    edit.state.clone().store(ui.ctx(), id);
                }
                saved_range
            };
            if !composing && let Some(plain) = plain_galley {
                let range = range.filter(|range| !range.is_empty());
                let palette = &self.palette.editor;
                let active = has_focus && ui.input(|input| input.focused);
                let fill = color(if active {
                    palette.selection
                } else {
                    palette.inactive_selection
                });
                let newline_width = range.map_or(0., |_| {
                    ui.fonts_mut(|fonts| {
                        fonts.glyph_width(&FontId::monospace(metrics::BODY_SIZE), 'M')
                    })
                });
                selection::replace_paint(ui, shapes, &edit, plain, range, fill, newline_width);
            }
            let pointer_pressed = edit.response.is_pointer_button_down_on()
                && ui.input(|input| {
                    input
                        .pointer
                        .button_pressed(eframe::egui::PointerButton::Primary)
                });
            selection::dnd::paint(ui, &edit, drag, color(self.palette.editor.caret));
            let ordinary_caret = has_focus && !composing && !drag.dragging();
            if same_text
                && ordinary_caret
                && ui.input(|input| input.focused)
                && let Some(range) = range.filter(|range| range.is_empty())
            {
                let caret = edit.galley.layout_from_cursor(range.primary);
                if let Some(braces) = brace_paint::BracePaint::new(
                    &active.document,
                    (caret.row + 1, caret.column.0 + 1),
                    &self.palette.editor,
                ) {
                    braces.editable(
                        &painter.with_clip_rect(clip.intersect(edit.text_clip_rect)),
                        &edit.galley,
                        edit.galley_pos - eframe::egui::vec2(edit.galley.rect.left(), 0.),
                        search.ranges(&active.document.text),
                    );
                }
            }
            caret::paint(
                ui,
                id,
                &edit,
                range
                    .filter(|_| ordinary_caret)
                    .map(|range| selection::expand::anchor(ui.ctx(), id, range)),
                active.reveal_caret
                    || edit.response.changed()
                    || pointer_pressed
                    || (gutter_selected
                        && ui.input(|input| {
                            input
                                .pointer
                                .button_pressed(eframe::egui::PointerButton::Primary)
                        }))
                    || navigated.is_some(),
                color(self.palette.editor.caret),
            );
            let caret_row = range
                .filter(|_| has_focus && ui.input(|input| input.focused))
                .map(|range| selection::expand::anchor(ui.ctx(), id, range))
                .map(|cursor| edit.galley.layout_from_cursor(cursor).row);
            let guide_paint = if same_text && !composing {
                let cell = ui.fonts_mut(|fonts| {
                    fonts.glyph_width(&FontId::monospace(metrics::BODY_SIZE), ' ')
                });
                let caret = range
                    .filter(|_| ordinary_caret && ui.input(|input| input.focused))
                    .map(|range| selection::expand::anchor(ui.ctx(), id, range))
                    .map(|cursor| {
                        let position = edit.galley.layout_from_cursor(cursor);
                        (position.row + 1, position.column.0 + 1)
                    });
                indent_guides::GuidePaint::new(
                    ui,
                    &active.document,
                    cell,
                    caret,
                    &self.palette.editor,
                )
            } else {
                None
            };
            let mut guide_shapes = Vec::new();
            let mut char_offset = None;
            let mut labels = edit.galley.rows.iter().enumerate().skip(first);
            for (index, row) in &mut labels {
                let row_rect = row.rect().translate(origin.to_vec2());
                if row_rect.top() > clip.bottom() {
                    break;
                }
                if let Some(guides) = &guide_paint {
                    let bottom = edit
                        .galley
                        .rows
                        .get(index + 1)
                        .map_or_else(|| row_rect.bottom(), |next| origin.y + next.pos.y);
                    guides.row(
                        index,
                        row_rect.with_min_x(origin.x).with_max_y(bottom),
                        clip,
                        &mut guide_shapes,
                    );
                }
                let active_row = caret_row == Some(index);
                if active_row {
                    gutter.highlight(row_rect);
                    painter.set(
                        current_line,
                        Shape::rect_filled(
                            row_rect.with_min_x(clip.left()).with_max_x(clip.right()),
                            0.,
                            color(self.palette.editor.current_line),
                        ),
                    );
                }
                gutter.number(index + 1, row_rect.center().y, active_row);
                if analyzed && index < active.document.line_count() {
                    let line = active.document.line_range(index);
                    for diagnostic in syntax::errors_on_line(&active.document, index) {
                        let base = *char_offset.get_or_insert_with(|| {
                            active.document.text[..line.start].chars().count()
                        });
                        let location = |offset: usize| {
                            let end = active
                                .document
                                .text
                                .floor_char_boundary(offset.clamp(line.start, line.end));
                            origin.x
                                + edit
                                    .galley
                                    .pos_from_cursor(CCursor::new(
                                        base + active.document.text[line.start..end]
                                            .chars()
                                            .count(),
                                    ))
                                    .left()
                        };
                        let left = location(diagnostic.range.start);
                        let right = location(diagnostic.range.end).max(left + 5.);
                        let error = color(self.palette.editor.error);
                        let y = row_rect.bottom() - 2.;
                        syntax::error_wave(painter, left, right, y, error);
                        gutter.diagnostic(row_rect.center().y);
                    }
                }
                char_offset = None;
            }
            if !guide_shapes.is_empty() {
                painter.set(guides_layer, Shape::Vec(guide_shapes));
            }
            edit
        });
        let edit = output.inner;
        if !enabled {
            // egui сбрасывает диапазон, потерявший фокус, даже без событий.
            // Его временное состояние не должно затрагивать выбранный текст,
            // каретку и историю отмены настоящего документа.
            ui.ctx()
                .data_mut(|data| data.remove::<eframe::egui::text_edit::TextEditState>(render_id));
            return None;
        }
        if gesture.release.is_some() {
            links::clear_press(ui.ctx());
        }
        if enabled
            && (edit.response.clicked()
                || edit.response.is_pointer_button_down_on()
                || gutter_selected)
        {
            actions.push(Action::FocusEditor);
        }
        if enabled
            && editor_active
            && (active.reveal_caret
                || !receives_input && !ui.ctx().memory(|mem| mem.focused().is_some()))
        {
            edit.response.request_focus();
        }
        let offset = super::super::scroll_offset(output.state.clamped_offset());
        if enabled && (active.restore_scroll || active.scroll != Some(offset)) {
            actions.push(Action::SetEditorScroll(active.id, offset[0], offset[1]));
        }
        if enabled
            && receives_input
            && edit.response.has_focus()
            && !buffer.pairs.is_empty()
            && buffer.rejected.is_none()
            && !search.rejected
            && previous.is_none()
            && preedit.is_none()
            && let Some(range) = edit.cursor_range
        {
            let head = buffer.byte_index_from_char_index(range.primary.index).0;
            let anchor = buffer.byte_index_from_char_index(range.secondary.index).0;
            buffer
                .pairs
                .retain_selection(buffer.text.as_ref(), head, anchor);
            if !buffer.pairs.is_empty() {
                let snapshot = layout_snapshot(
                    &active.document,
                    composition,
                    &mut transient,
                    buffer.as_str(),
                );
                buffer.pairs.persist(ui.ctx(), id, snapshot.text.clone());
            } else {
                ui.ctx().data_mut(|data| editing::pairs::release(data, id));
            }
        } else {
            ui.ctx().data_mut(|data| editing::pairs::release(data, id));
        }
        if let Some(caret) = link_caret {
            actions.push(Action::SetCaret(active.id, caret.0, caret.1));
            return None;
        }
        let caret = edit
            .cursor_range
            .map(|range| {
                let caret = selection::expand::anchor(ui.ctx(), id, range);
                let location = edit.galley.layout_from_cursor(caret);
                (location.row + 1, location.column.0 + 1)
            })
            .unwrap_or(active.caret);

        if search.rejected {
            return Some(EditorUpdate::Rejected(Key::EditorDocumentLimit));
        }
        if let Some(reason) = buffer.rejected {
            if search_edit_end.is_some() || drop_queued {
                // Проверка отклоняет весь атомарный edit до касания буфера.
                return Some(EditorUpdate::Rejected(reason));
            }
            let mut state = eframe::egui::text_edit::TextEditState::default();
            state.set_undoer(bounded_undo(&active.document.text));
            state
                .cursor
                .set_char_range(Some(CCursorRange::one(CCursor::new(caret_index(
                    &active.document,
                    active.caret.0,
                    active.caret.1,
                )))));
            state.store(ui.ctx(), id);
            ui.ctx().data_mut(|data| data.remove::<Composition>(ime_id));
            return Some(EditorUpdate::Rejected(reason));
        }
        if enabled && (preedit == Some(true) || previous.is_some() && preedit.is_none()) {
            // Tab и переключение фокуса могут совпасть с preedit в одном кадре.
            // Нельзя считать потерю фокуса подтверждением временного текста.
            if !edit.response.has_focus() {
                ui.ctx().data_mut(|data| data.remove::<Composition>(ime_id));
                if let Some(restore) = previous
                    .as_ref()
                    .map(|old| old.committed_state.clone())
                    .or(composition_restore)
                {
                    restore.store(ui.ctx(), id);
                }
                ui.ctx().request_repaint();
                return None;
            }
            // Незавершённый IME-ввод никогда не отправляется в автосохранение.
            if matches!(buffer.text, Cow::Owned(_)) {
                let document = layout_snapshot(
                    &active.document,
                    composition,
                    &mut transient,
                    buffer.as_str(),
                )
                .clone();
                if let Some(committed_state) = previous
                    .as_ref()
                    .map(|previous| previous.committed_state.clone())
                    .or(composition_restore)
                {
                    ui.ctx().data_mut(|data| {
                        data.insert_temp(
                            ime_id,
                            Composition {
                                document,
                                committed_state,
                            },
                        )
                    });
                }
            }
            return None;
        }
        if let Some(previous) = &previous {
            ui.ctx().data_mut(|data| data.remove::<Composition>(ime_id));
            if !committed {
                previous.committed_state.clone().store(ui.ctx(), id);
                ui.ctx().request_repaint();
                return None;
            }
        }
        if enabled && edit.response.changed() && *buffer.text != *active.document.text {
            if let Some(end) = search_edit_end {
                find::resume(ui.ctx(), id, end);
            }
            let document = layout_snapshot(
                &active.document,
                composition,
                &mut transient,
                buffer.as_str(),
            )
            .clone();
            return Some(EditorUpdate::Changed {
                id: active.id,
                epoch: active.epoch,
                generation: active.generation,
                document,
                caret,
            });
        }
        if enabled && edit.response.has_focus() && caret != active.caret {
            actions.push(Action::SetCaret(active.id, caret.0, caret.1));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_buffer_rejects_pasted_binary_controls() {
        let mut buffer = EditorBuffer {
            text: Cow::Borrowed("исходный текст"),
            mutable: true,
            encoding: Some(TextEncoding::Lf { bom: false }),
            rejected: None,
            pairs: editing::pairs::Pairs::default(),
        };
        assert_eq!(buffer.insert_text("цвет\u{1b}[0m", CharIndex(0)), 0);
        assert!(matches!(buffer.rejected, Some(Key::ProjectInvalidText)));
        assert_eq!(buffer.as_str(), "исходный текст");
    }

    #[test]
    fn text_buffer_checks_raw_byte_bound_and_paste_line_endings() {
        let mut buffer = EditorBuffer {
            text: Cow::Borrowed(""),
            mutable: true,
            encoding: Some(TextEncoding::Crlf { bom: true }),
            rejected: None,
            pairs: editing::pairs::Pairs::default(),
        };
        assert_eq!(buffer.insert_text("Ё\r\n😀", CharIndex(0)), 3);
        assert_eq!(buffer.as_str(), "Ё\n😀");
        assert_eq!(
            buffer.insert_text(&"a".repeat(MAX_EDIT_BYTES), CharIndex(0)),
            0
        );
        assert!(matches!(buffer.rejected, Some(Key::EditorDocumentLimit)));
    }

    #[test]
    fn same_frame_editor_layout_keeps_colors_for_all_supported_formats() {
        use crate::theme::ISLAND_DARK;
        let cases = [
            (
                "config.yml",
                "name: \"Игрок🚀\"\ncount: 42\n",
                "name: \"Игрок😀a\"\ncount: 42\n",
                "count",
                0xcf8e6d,
            ),
            (
                "config.toml",
                "name = \"Игрок🚀\"\ncount = 42\n",
                "name = \"Игрок😀a\"\ncount = 42\n",
                "42",
                0x2aacb8,
            ),
            (
                "config.properties",
                "name=Игрок🚀\ncount=42\n",
                "name=Игрок😀a\ncount=42\n",
                "count",
                0xcf8e6d,
            ),
            (
                "config.json",
                "{\"name\": \"Игрок🚀\", \"count\":42}",
                "{\"name\": \"Игрок😀a\", \"count\":42}",
                "42",
                0x2aacb8,
            ),
        ];
        for (path, old, updated, unchanged, rgb) in cases {
            let committed = PreviewText::for_path(old.into(), std::path::Path::new(path));
            let mut transient = None;
            let projected = layout_snapshot(&committed, None, &mut transient, updated).clone();
            assert!(projected.analysis().is_none(), "{path}");
            assert!(projected.highlight_analysis().is_some(), "{path}");
            let job = editable_layout(&projected, &ISLAND_DARK.editor);
            assert_eq!(job.text, updated);
            let start = updated.find(unchanged).unwrap();
            let section = job
                .sections
                .iter()
                .find(|section| {
                    section.byte_range.start.0 <= start && start < section.byte_range.end.0
                })
                .unwrap();
            assert_eq!(section.format.color, color(rgb), "{path}");
            // Повторный layout того же изменённого буфера не пересчитывает
            // диапазоны и не выделяет ещё один снимок.
            let repeated = layout_snapshot(&committed, None, &mut transient, updated);
            assert!(std::ptr::eq(
                projected.highlight_analysis().unwrap(),
                repeated.highlight_analysis().unwrap()
            ));
        }
    }

    #[test]
    fn pending_layout_never_keeps_stale_invalid_escape_effects() {
        use crate::theme::ISLAND_DARK;
        let before = "bad=\\uG123\nname=привет\n";
        let after = "bad=\\uG123\nname=привет🚀\n";
        let committed =
            PreviewText::for_path(before.into(), std::path::Path::new("config.properties"));
        assert!(committed.first_error().is_some());
        let mut transient = None;
        let projected = layout_snapshot(&committed, None, &mut transient, after);
        assert!(projected.analysis().is_none());
        assert!(projected.first_error().is_none());
        let job = editable_layout(projected, &ISLAND_DARK.editor);
        assert!(job.sections.iter().all(|section| {
            section.format.underline.width == 0.
                && section.format.color != color(ISLAND_DARK.editor.properties_invalid_escape)
        }));
    }
}
