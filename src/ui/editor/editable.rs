//! TextEdit отвечает за системный ввод, IME, выделение и undo/redo.
//! Изменённый текст передаётся модели, а не записывается из виджета.
use std::borrow::Cow;

use eframe::egui::epaint::text::CharIndex;
use eframe::egui::{
    Align, Align2, Event, FontId, Frame, Id, ImeEvent, Layout, Margin, Rect, ScrollArea,
    TextBuffer, TextEdit, Ui, pos2,
    text::{CCursor, CCursorRange, LayoutJob, TextFormat},
    util::undoer::{Settings, Undoer},
};

use crate::{
    presentation::{Action, EditorDocument},
    theme::metrics,
    workspace::{MAX_EDIT_BYTES, TextEncoding},
};

use super::{PREVIEW_TEXT_INSET, Studio, color, section, yaml};

pub(crate) enum EditorUpdate {
    Changed {
        id: crate::workspace::FileId,
        text: String,
        caret: (usize, usize),
    },
    Limit,
}

pub(crate) fn widget_id(epoch: u64, file: crate::workspace::FileId, generation: u64) -> Id {
    Id::unique(("document-text-widget", epoch, file, generation))
}

pub(crate) fn release_widget(data: &mut eframe::egui::util::IdTypeMap, id: Id) {
    data.remove::<eframe::egui::text_edit::TextEditState>(id);
    data.remove::<Composition>(id.with("ime-preview"));
}

struct EditorBuffer<'a> {
    text: Cow<'a, str>,
    mutable: bool,
    encoding: Option<TextEncoding>,
    rejected: bool,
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
        if !self.mutable || self.rejected {
            return 0;
        }
        let text = if text.contains('\r') {
            Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
        } else {
            Cow::Borrowed(text)
        };
        let expanded = match self.encoding {
            Some(TextEncoding::Crlf { bom }) => {
                text.bytes().filter(|&b| b == b'\n').count()
                    + self.text.bytes().filter(|&b| b == b'\n').count()
                    + if bom { 3 } else { 0 }
            }
            Some(TextEncoding::Lf { bom: true }) => 3,
            _ => 0,
        };
        if text.contains('\0') || self.text.len() + text.len() + expanded > MAX_EDIT_BYTES {
            self.rejected = true;
            return 0;
        }
        let byte = self.byte_index_from_char_index(char_index).0;
        self.text.to_mut().insert_str(byte, &text);
        text.chars().count()
    }
    fn delete_char_range(&mut self, range: std::ops::Range<CharIndex>) {
        if !self.mutable || self.rejected || range.is_empty() {
            return;
        }
        let start = self.byte_index_from_char_index(range.start).0;
        let end = self.byte_index_from_char_index(range.end).0;
        self.text.to_mut().replace_range(start..end, "");
    }
}

#[derive(Clone, Default)]
struct Composition {
    text: String,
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
        let mut child = section(ui, id, rect, Layout::top_down(Align::Min));
        let enabled = child.is_enabled();
        // Цвет курсора не меняется в простое и не запрашивает новые кадры.
        child.visuals_mut().text_cursor.blink = false;
        let ime_id = id.with("ime-preview");
        let previous = ui
            .ctx()
            .data_mut(|data| data.get_temp::<Composition>(ime_id));
        let mut buffer = EditorBuffer {
            text: if let Some(comp) = &previous {
                Cow::Borrowed(&comp.text)
            } else {
                Cow::Borrowed(&active.document.text)
            },
            mutable: active.editable && enabled,
            encoding: active.encoding,
            rejected: false,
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
        if active.reveal_caret {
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
        if enabled && editor_active {
            ui.ctx().memory_mut(|memory| memory.request_focus(id));
        }
        let receives_input = enabled && ui.ctx().memory(|memory| memory.has_focus(id));
        let (committed, preedit) = if receives_input {
            ui.input(|input| {
                let mut committed = false;
                let mut preedit = None;
                for event in &input.events {
                    match event {
                        Event::Ime(ImeEvent::Preedit { text, .. }) => {
                            preedit = Some(!text.is_empty())
                        }
                        Event::Ime(ImeEvent::Commit(_)) => {
                            committed = true;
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
        let mut layouter = |ui: &Ui, buffer: &dyn TextBuffer, _: f32| {
            let source = buffer.as_str();
            let palette = &self.palette.editor;
            let mut job = if let Some(analysis) = active.document.yaml()
                && source == &*active.document.text
            {
                yaml::layout_fragment(analysis, source, 0, palette)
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
            job.wrap.max_width = f32::INFINITY;
            job.keep_trailing_whitespace = true;
            for section in &mut job.sections {
                section.format.line_height = Some(metrics::EDITOR_LINE_HEIGHT);
            }
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        };
        let mut scroll = ScrollArea::both().auto_shrink([false, false]);
        if active.reveal_caret {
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
            let x = (PREVIEW_TEXT_INSET + cell * active.caret.1.saturating_sub(1) as f32
                - rect.width() * 0.4)
                .max(0.);
            scroll = scroll.scroll_offset(eframe::egui::vec2(x, y));
        } else if active.restore_scroll
            && let Some([x, y]) = active.scroll
        {
            scroll = scroll.scroll_offset(eframe::egui::vec2(x as f32, y as f32));
        }
        let output = scroll.show(&mut child, |ui| {
            let edit = TextEdit::multiline(&mut buffer)
                .code_editor()
                .id(id)
                .frame(Frame::NONE.inner_margin(Margin {
                    left: PREVIEW_TEXT_INSET as i8,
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
            let origin = edit.galley_pos;
            let clip = ui.clip_rect();
            let painter = ui.painter();
            let first = edit
                .galley
                .rows
                .partition_point(|row| row.rect().bottom() + origin.y < clip.top());
            let mut char_offset = None;
            let mut labels = edit.galley.rows.iter().enumerate().skip(first);
            for (index, row) in &mut labels {
                let row_rect = row.rect().translate(origin.to_vec2());
                if row_rect.top() > clip.bottom() {
                    break;
                }
                painter.text(
                    pos2(origin.x - PREVIEW_TEXT_INSET + 32., row_rect.center().y),
                    Align2::RIGHT_CENTER,
                    (index + 1).to_string(),
                    FontId::monospace(metrics::BODY_SIZE),
                    color(self.palette.editor.gutter),
                );
                if buffer.as_str() == &*active.document.text
                    && let Some(analysis) = active.document.yaml()
                {
                    for diagnostic in analysis.diagnostics.iter().filter(|item| {
                        matches!(
                            item.kind,
                            msstudio::yaml::YamlDiagnosticKind::Syntax
                                | msstudio::yaml::YamlDiagnosticKind::DuplicateKey
                                | msstudio::yaml::YamlDiagnosticKind::UnknownAlias
                        )
                    }) {
                        if index >= active.document.line_count() {
                            break;
                        }
                        let line = active.document.line_range(index);
                        if active.document.line_index(diagnostic.range.start) > index
                            || active.document.line_index(
                                diagnostic
                                    .range
                                    .end
                                    .saturating_sub(1)
                                    .max(diagnostic.range.start),
                            ) < index
                        {
                            continue;
                        }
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
                        painter.line_segment(
                            [pos2(left, y), pos2(right, y)],
                            eframe::egui::Stroke::new(1., error),
                        );
                        painter.circle_filled(
                            pos2(origin.x - PREVIEW_TEXT_INSET + 11., row_rect.center().y),
                            3.,
                            error,
                        );
                    }
                }
                char_offset = None;
            }
            edit
        });
        let edit = output.inner;
        if enabled && edit.response.clicked() {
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
        let caret = edit
            .cursor_range
            .map(|range| {
                let location = edit.galley.layout_from_cursor(range.primary);
                (location.row + 1, location.column.0 + 1)
            })
            .unwrap_or(active.caret);

        if buffer.rejected {
            let mut state = edit.state;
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
            return Some(EditorUpdate::Limit);
        }
        if enabled
            && edit.response.has_focus()
            && (preedit == Some(true) || previous.is_some() && preedit.is_none())
        {
            // Незавершённый IME-ввод никогда не отправляется в автосохранение.
            if let Cow::Owned(composition) = buffer.text {
                ui.ctx()
                    .data_mut(|data| data.insert_temp(ime_id, Composition { text: composition }));
            }
            return None;
        }
        if previous.is_some() {
            ui.ctx().data_mut(|data| data.remove::<Composition>(ime_id));
            if !committed {
                state
                    .cursor
                    .set_char_range(Some(CCursorRange::one(CCursor::new(caret_index(
                        &active.document,
                        active.caret.0,
                        active.caret.1,
                    )))));
                state.store(ui.ctx(), id);
                return None;
            }
        }
        if enabled && edit.response.changed() && *buffer.text != *active.document.text {
            return Some(EditorUpdate::Changed {
                id: active.id,
                text: buffer.text.into_owned(),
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
    fn text_buffer_checks_raw_byte_bound_and_paste_line_endings() {
        let mut buffer = EditorBuffer {
            text: Cow::Borrowed(""),
            mutable: true,
            encoding: Some(TextEncoding::Crlf { bom: true }),
            rejected: false,
        };
        assert_eq!(buffer.insert_text("Ё\r\n😀", CharIndex(0)), 3);
        assert_eq!(buffer.as_str(), "Ё\n😀");
        assert_eq!(
            buffer.insert_text(&"a".repeat(MAX_EDIT_BYTES), CharIndex(0)),
            0
        );
        assert!(buffer.rejected);
    }
}
