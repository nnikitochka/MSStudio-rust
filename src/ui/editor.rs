use std::ops::Range;

use eframe::egui::{
    Align, Align2, Button, FontId, Layout, PointerButton, Rect, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, pos2,
    text::{CCursor, LayoutJob, TextFormat},
    vec2,
};

use crate::{
    presentation::{Action, EditorDocument, EditorModel, EditorTab},
    theme::{EditorPalette, metrics},
    workspace::PreviewText,
};

use super::{
    Studio,
    icons::{Icon, glyph},
    project::file_icon,
    widgets::{IconButton, color, interactive, section, text, text_width},
};

// Для огромной однострочной конфигурации держим ограниченный фрагмент,
// но после поиска он должен охватывать найденную колонку, а не только начало.
const MAX_VISIBLE_LINE_COLUMNS: usize = 8192;
const PREVIEW_TEXT_INSET: f32 = 51.;

pub(super) mod editable;
pub(super) mod image;
pub(super) mod links;
mod syntax;
use editable::EditorUpdate;

fn display_start(column: usize) -> usize {
    let index = column.saturating_sub(1);
    if index >= MAX_VISIBLE_LINE_COLUMNS - msstudio::config_search::MAX_QUERY_CHARS {
        index.saturating_sub(MAX_VISIBLE_LINE_COLUMNS / 2)
    } else {
        0
    }
}

fn preview_slice(line: &str, start_column: usize) -> (&str, bool, usize) {
    let start = line
        .char_indices()
        .nth(start_column)
        .map_or(line.len(), |(byte, _)| byte);
    let remaining = &line[start..];
    let end = remaining
        .char_indices()
        .nth(MAX_VISIBLE_LINE_COLUMNS)
        .map_or(remaining.len(), |(byte, _)| byte);
    (&remaining[..end], end < remaining.len(), start)
}

impl Studio {
    pub(super) fn editor(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &EditorModel,
        actions: &mut Vec<Action>,
    ) -> Option<EditorUpdate> {
        let tabs = rect
            .with_max_y(rect.top() + metrics::PANE_HEADER_HEIGHT - 4.0)
            .shrink2(vec2(5., 0.));
        let mut tab_ui = section(
            ui,
            "editor-tabs",
            tabs,
            Layout::left_to_right(Align::Center),
        );
        ScrollArea::horizontal()
            .auto_shrink([false, false])
            .show(&mut tab_ui, |ui| {
                for tab in &model.tabs {
                    self.editor_tab(ui, tab, model.active, actions);
                    ui.add_space(4.);
                }
            });

        let body = Rect::from_min_max(
            pos2(rect.left() + 1., tabs.bottom()),
            pos2(rect.right() - 1., rect.bottom() - 2.),
        );
        let body_response = ui.interact(body, ui.make_persistent_id("editor-body"), Sense::click());
        if body_response.clicked() {
            actions.push(model.focus_action);
        }
        if let Some(image) = &model.image {
            self.image_view(ui, body, image);
            return None;
        }
        if let Some(deferred) = &model.deferred {
            let mut child = section(
                ui,
                ("deferred-document", deferred.id),
                body,
                Layout::top_down(Align::Center),
            );
            child.add_space((body.height() * 0.5 - 35.).max(0.));
            child.label(
                eframe::egui::RichText::new(self.localization.text(deferred.notice))
                    .color(color(self.palette.muted)),
            );
            if deferred.retry
                && child
                    .button(
                        self.localization
                            .text(crate::localization::Key::EditorRetry),
                    )
                    .clicked()
            {
                actions.push(Action::OpenFile(deferred.id));
            }
            return None;
        }
        match &model.document {
            Some(active)
                if active.generation != 0 && !active.document.pathological_editor_size() =>
            {
                self.editable_document(ui, body, active, model.active, actions)
            }
            Some(active) => {
                self.preview_document(ui, body, active, model.active, actions);
                None
            }
            None => {
                self.empty_editor(ui, body, model);
                None
            }
        }
    }

    fn editor_tab(
        &self,
        ui: &mut Ui,
        tab: &EditorTab,
        editor_active: bool,
        actions: &mut Vec<Action>,
    ) {
        let palette = self.palette;
        let id = tab.id;
        let width = text_width(ui.painter(), &tab.name, metrics::BODY_SIZE)
            + 60.
            + if tab.dirty { 11. } else { 0. };
        let (rect, container) =
            ui.allocate_exact_size(vec2(width, metrics::TAB_HEIGHT), Sense::hover());
        let close = rect.with_min_x(rect.right() - 29.);
        // Закрытие вкладки имеет отдельную область ввода, не совпадающую с выбором.
        let body = rect.with_max_x(close.left());
        let select = interactive(ui, ("tab", id), body, &tab.name);
        if tab.selected || select.hovered() {
            ui.painter().rect_filled(
                rect,
                metrics::CONTROL_RADIUS,
                color(if tab.selected {
                    if editor_active {
                        palette.tab
                    } else {
                        palette.inactive_tab
                    }
                } else {
                    palette.tab_hover
                }),
            );
        }
        if tab.selected {
            ui.painter().rect_stroke(
                rect,
                metrics::CONTROL_RADIUS,
                Stroke::new(
                    1.0,
                    color(if editor_active {
                        palette.tab_border
                    } else {
                        palette.inactive_tab_border
                    }),
                ),
                StrokeKind::Inside,
            );
        }

        file_icon(
            ui.painter(),
            tab.kind,
            rect.left_center() + vec2(16., 0.),
            palette,
        );
        text(
            ui.painter(),
            rect.left_center() + vec2(29., 0.),
            Align2::LEFT_CENTER,
            &tab.name,
            metrics::BODY_SIZE,
            if tab.selected {
                palette.primary
            } else {
                palette.muted
            },
        );

        if tab.dirty {
            ui.painter().circle_filled(
                pos2(close.left() - 9., close.center().y),
                2.8,
                color(palette.accent),
            );
        }

        let label = self
            .localization
            .text(tab.close_label)
            .replace("{file}", &tab.name);
        let close_response =
            IconButton::new(Icon::X)
                .side(12.)
                .show(ui, ("close-tab", id), close, &label, palette);
        let shift_close =
            select.clicked_by(PointerButton::Primary) && ui.input(|input| input.modifiers.shift);
        if close_response.clicked()
            || close_response.clicked_by(PointerButton::Middle)
            || select.clicked_by(PointerButton::Middle)
            || shift_close
        {
            actions.push(tab.close_action);
        } else if select.double_clicked() {
            actions.push(tab.select_action);
            actions.push(tab.maximize_action);
        } else if select.clicked() {
            actions.push(tab.select_action);
        }

        // ПКМ адресован вкладке под мышью, даже если выбрана другая вкладка.
        container.container_context_menu(|ui| {
            for item in &tab.context {
                if ui
                    .add_enabled(
                        item.enabled,
                        Button::new(self.localization.text(item.label)),
                    )
                    .clicked()
                {
                    actions.push(item.action);
                    ui.close();
                }
            }
        });
    }

    fn preview_document(
        &self,
        ui: &mut Ui,
        rect: Rect,
        active: &EditorDocument,
        editor_active: bool,
        actions: &mut Vec<Action>,
    ) {
        let palette = self.palette;
        let owner = editable::widget_id(active.epoch, active.id, active.generation);
        let gesture = links::gesture(ui.ctx());
        let enabled = ui.is_enabled();
        let authoritative = enabled && active.document.analysis().is_some();
        if !enabled || gesture.press.is_some() {
            links::clear_press(ui.ctx());
        }
        let mut child = section(
            ui,
            ("editor-preview", active.epoch, active.id),
            rect,
            Layout::top_down(Align::Min),
        );
        let cell_width = ui
            .painter()
            .layout_no_wrap(
                "M".into(),
                FontId::monospace(metrics::BODY_SIZE),
                color(palette.editor.text),
            )
            .size()
            .x;
        let mut scroll = ScrollArea::both().auto_shrink([false, false]);
        if active.reveal_caret {
            // Прямой offset работает и для строки за пределами виртуализированного
            // viewport: не ждём, пока scroll_to_me увидит отрисованную строку.
            let (line, column) = active.caret;
            let y = ((line.saturating_sub(1)) as f32 * metrics::EDITOR_LINE_HEIGHT
                - rect.height() * 0.4)
                .max(0.);
            let start = display_start(column);
            let (source, _, byte) = preview_slice(active.document.line(line - 1), start);
            let offset = active.document.line_range(line - 1).start + byte;
            let galley = ui.painter().layout_job(document_layout(
                &active.document,
                source,
                offset,
                &palette.editor,
                active.epoch == 0,
            ));
            let x = (PREVIEW_TEXT_INSET
                + galley
                    .pos_from_cursor(CCursor::new(column.saturating_sub(1) - start))
                    .left()
                - rect.width() * 0.4)
                .max(0.);
            scroll = scroll.scroll_offset(vec2(x, y));
            actions.push(Action::CaretRevealHandled(active.id));
        } else if active.restore_scroll
            && let Some([x, y]) = active.scroll
        {
            scroll = scroll.scroll_offset(vec2(x as f32, y as f32));
        }
        let output = scroll
            .content_margin(eframe::egui::Margin {
                left: 0,
                right: 0,
                top: 6,
                bottom: 0,
            })
            .show_rows(
                &mut child,
                metrics::EDITOR_LINE_HEIGHT,
                active.document.line_count(),
                |ui, rows| {
                    // Максимальная ширина оценивается по индексу, а шейпинг шрифта
                    // выполняется только для строк текущего viewport.
                    let visible_columns = active
                        .document
                        .max_line_columns()
                        .min(MAX_VISIBLE_LINE_COLUMNS);
                    ui.set_min_width(PREVIEW_TEXT_INSET + cell_width * visible_columns as f32 + 8.);
                    for index in rows {
                        let full = active.document.line(index);
                        let (line, column) = active.caret;
                        let start_column = if index + 1 == line {
                            display_start(column)
                        } else {
                            0
                        };
                        let (source, clipped_right, byte) = preview_slice(full, start_column);
                        let offset = active.document.line_range(index).start + byte;
                        let galley = ui.painter().layout_job(document_layout(
                            &active.document,
                            source,
                            offset,
                            &palette.editor,
                            active.epoch == 0,
                        ));
                        let width = ui
                            .available_width()
                            .max(PREVIEW_TEXT_INSET + galley.size().x + 8.);
                        let (row, response) = ui.allocate_exact_size(
                            vec2(width, metrics::EDITOR_LINE_HEIGHT),
                            Sense::click(),
                        );
                        let painter = ui.painter();
                        if index + 1 == line {
                            painter.rect_filled(row, 0, color(palette.editor.current_line));
                        }
                        painter.text(
                            row.left_center() + vec2(32., 0.),
                            Align2::RIGHT_CENTER,
                            (index + 1).to_string(),
                            FontId::monospace(metrics::BODY_SIZE),
                            color(palette.editor.gutter),
                        );
                        let origin =
                            row.left_center() + vec2(PREVIEW_TEXT_INSET, -galley.size().y * 0.5);
                        let find_link = |position| {
                            links::hit(
                                &galley,
                                offset,
                                active.document.links(),
                                origin,
                                painter.clip_rect(),
                                position,
                            )
                        };
                        if enabled
                            && response.hovered()
                            && let Some(position) = response.hover_pos()
                            && let Some(hit) = find_link(position)
                        {
                            links::underline(painter, hit.rect, color(palette.editor.link));
                            if authoritative {
                                ui.ctx()
                                    .set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
                            }
                        }
                        let primary_clicked =
                            response.clicked_by(eframe::egui::PointerButton::Primary);
                        if authoritative
                            && (response.is_pointer_button_down_on() || primary_clicked)
                            && let Some((position, _)) = gesture.press
                            && let Some(hit) = find_link(position)
                        {
                            links::remember_press(
                                ui.ctx(),
                                owner,
                                active.document.text.clone(),
                                hit.range,
                                None,
                                active.caret,
                            );
                        }
                        let opened = authoritative
                            && primary_clicked
                            && gesture
                                .release
                                .and_then(|(position, _)| find_link(position))
                                .is_some_and(|hit| {
                                    links::matching_press(
                                        ui.ctx(),
                                        owner,
                                        &active.document.text,
                                        hit.range,
                                    )
                                    .is_some()
                                        && links::open(ui.ctx(), &active.document.text, hit.range)
                                });
                        if response.clicked() && !opened {
                            let col = response.interact_pointer_pos().map_or(1, |position| {
                                if source.is_empty() || position.x < origin.x {
                                    1
                                } else {
                                    galley.cursor_from_pos(position - origin).index.0 + 1
                                }
                            });
                            actions.push(Action::SetCaret(
                                active.id,
                                index + 1,
                                start_column + col,
                            ));
                        }
                        if start_column != 0 {
                            painter.text(
                                pos2(origin.x - 4., row.center().y),
                                Align2::RIGHT_CENTER,
                                "…",
                                FontId::monospace(metrics::BODY_SIZE),
                                color(palette.editor.comment),
                            );
                        }
                        if clipped_right {
                            painter.text(
                                pos2(origin.x + galley.size().x + 4., row.center().y),
                                Align2::LEFT_CENTER,
                                "…",
                                FontId::monospace(metrics::BODY_SIZE),
                                color(palette.editor.comment),
                            );
                        }
                        if index + 1 == line
                            && editor_active
                            && column > start_column
                            && column - start_column <= source.chars().count() + 1
                        {
                            let x = if source.is_empty() {
                                origin.x
                            } else {
                                origin.x
                                    + galley
                                        .pos_from_cursor(CCursor::new(column - start_column - 1))
                                        .left()
                            };
                            painter.line_segment(
                                [pos2(x, row.top() + 2.), pos2(x, row.bottom() - 2.)],
                                Stroke::new(1., color(palette.accent)),
                            );
                        }
                        self.syntax_diagnostics(
                            painter,
                            &response,
                            &active.document,
                            index,
                            offset..offset + source.len(),
                            &galley,
                        );
                        painter.galley(origin, galley, color(palette.editor.text));
                    }
                },
            );
        if gesture.release.is_some() {
            links::clear_press(ui.ctx());
        }
        let offset = super::scroll_offset(output.state.clamped_offset());
        if active.epoch != 0 && (active.restore_scroll || active.scroll != Some(offset)) {
            actions.push(Action::SetEditorScroll(active.id, offset[0], offset[1]));
        }
    }

    fn empty_editor(&self, ui: &Ui, rect: Rect, model: &EditorModel) {
        let painter = ui.painter().with_clip_rect(rect);
        let center = rect.center();
        glyph(
            &painter,
            Icon::Cube,
            center - vec2(0., 24.),
            34.,
            self.palette.secondary,
        );
        text(
            &painter,
            center + vec2(0., 10.),
            Align2::CENTER_CENTER,
            self.localization.text(model.empty_prompt),
            metrics::BODY_SIZE,
            self.palette.muted,
        );
        text(
            &painter,
            center + vec2(0., 36.),
            Align2::CENTER_CENTER,
            self.localization.text(model.empty_shortcut),
            metrics::SMALL_SIZE,
            self.palette.muted,
        );
    }
}

fn document_layout(
    document: &PreviewText,
    source: &str,
    offset: usize,
    palette: &EditorPalette,
    demo: bool,
) -> LayoutJob {
    let job = if let Some(analysis) = document.highlight_analysis() {
        syntax::layout_fragment(analysis, source, offset, palette)
    } else if demo {
        highlighted_line(source, palette)
    } else {
        LayoutJob::simple_singleline(
            source.to_owned(),
            FontId::monospace(metrics::BODY_SIZE),
            color(palette.text),
        )
    };
    links::overlay(job, offset, document.links(), color(palette.link))
}

fn highlighted_line(line: &str, palette: &EditorPalette) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mut cursor = 0;
    let format = |rgb| TextFormat {
        font_id: FontId::monospace(metrics::BODY_SIZE),
        color: color(rgb),
        ..Default::default()
    };
    for (range, rgb) in highlights(line, palette) {
        if range.start > cursor {
            job.append(&line[cursor..range.start], 0., format(palette.text));
        }
        job.append(&line[range.clone()], 0., format(rgb));
        cursor = range.end;
    }
    if cursor < line.len() {
        job.append(&line[cursor..], 0., format(palette.text));
    }
    job
}

/// Небольшой токенизатор демонстрационных исходников, не полноценный парсер.
fn highlights(line: &str, palette: &EditorPalette) -> Vec<(Range<usize>, u32)> {
    let mut highlights = Vec::new();
    let mut chars = line.char_indices().peekable();
    let mut function_name = false;
    while let Some((start, ch)) = chars.next() {
        let mut end = start + ch.len_utf8();
        let color = match ch {
            '/' if chars.peek().is_some_and(|(_, next)| *next == '/') => {
                end = line.len();
                chars.by_ref().for_each(drop);
                Some(palette.comment)
            }
            '#' if line[..start].trim().is_empty() => {
                end = line.len();
                chars.by_ref().for_each(drop);
                Some(palette.comment)
            }
            '\'' | '"' => {
                let mut escaped = false;
                for (idx, next) in chars.by_ref() {
                    end = idx + next.len_utf8();
                    if next == ch && !escaped {
                        break;
                    }
                    escaped = next == '\\' && !escaped;
                }
                Some(palette.string)
            }
            '0'..='9' => {
                while let Some((idx, next)) =
                    chars.next_if(|(_, next)| next.is_ascii_digit() || *next == '.')
                {
                    end = idx + next.len_utf8();
                }
                Some(palette.number)
            }
            _ if ch.is_alphabetic() || ch == '_' => {
                while let Some((idx, next)) =
                    chars.next_if(|(_, next)| next.is_alphanumeric() || *next == '_')
                {
                    end = idx + next.len_utf8();
                }
                let word = &line[start..end];
                let color = match word {
                    "package" | "import" | "class" | "private" | "lateinit" | "val" | "var"
                    | "override" | "fun" | "return" | "true" | "false" => Some(palette.keyword),
                    _ if function_name => Some(palette.function),
                    _ => None,
                };
                function_name = word == "fun";
                color
            }
            _ => None,
        };
        if let Some(color) = color {
            highlights.push((start..end, color));
        }
    }
    highlights
}

#[cfg(test)]
mod tests {
    use crate::theme::ISLAND_DARK;

    use super::*;

    #[test]
    fn sample_highlights_keep_unicode_boundaries() {
        let text = r#"fun пример() = "Привет" // комментарий"#;
        let ranges = highlights(text, &ISLAND_DARK.editor);
        assert_eq!(
            ranges
                .iter()
                .map(|(range, _)| &text[range.clone()])
                .collect::<Vec<_>>(),
            ["fun", "пример", "\"Привет\"", "// комментарий"],
        );
    }

    #[test]
    fn live_preview_without_analyzer_is_neutral_plain_text() {
        let source = r#"fun пример() = "Привет 42" // не Kotlin"#;
        let document =
            PreviewText::for_path(source.to_owned(), std::path::Path::new("note.custom"));
        let palette = &ISLAND_DARK.editor;
        let job = document_layout(&document, source, 0, palette, false);
        assert_eq!(job.text, source);
        assert_eq!(job.sections.len(), 1);
        assert_eq!(job.sections[0].format.color, color(palette.text));
    }

    #[test]
    fn search_jump_keeps_a_match_far_into_a_long_unicode_line_visible() {
        let line = format!("{}needle{}", "Ж".repeat(20_000), "я".repeat(20_000));
        let column = 20_001;
        let start = display_start(column);
        let (source, clipped_right, byte_start) = preview_slice(&line, start);
        assert_eq!(byte_start, start * "Ж".len());
        assert!(start > 0 && clipped_right);
        assert_eq!(source.chars().count(), MAX_VISIBLE_LINE_COLUMNS);
        let relative = column - 1 - start;
        let byte = source.char_indices().nth(relative).unwrap().0;
        assert!(source[byte..].starts_with("needle"));
        assert_eq!(display_start(31), 0);
    }
}
