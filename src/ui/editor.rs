use std::ops::Range;

use eframe::egui::{
    Align, Align2, Button, Color32, FontId, Id, Layout, Margin, PointerButton, Rect, Role,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo,
    emath::GuiRounding,
    pos2,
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
    scroll::{self, IslandScrollArea},
    widgets::{color, section, text, text_width},
};

// Для огромной однострочной конфигурации держим ограниченный фрагмент,
// но после поиска он должен охватывать найденную колонку, а не только начало.
const MAX_VISIBLE_LINE_COLUMNS: usize = 8192;

mod brace_paint;
pub(super) use brace_paint::BOLD_BRACE_FONT;
mod caret;
pub(super) mod editable;
pub(super) mod find;
mod gutter;
pub(super) mod image;
mod indent_guides;
pub(super) mod links;
mod selection;
mod syntax;
use editable::EditorUpdate;
pub(super) use selection::dnd::takes_escape as drag_takes_escape;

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
        // ScrollArea округляет начало содержимого до физического пикселя.
        // Та же точка отсчёта для верхней полосы сохраняет зазор на дробном масштабе.
        let tab_top = rect.top().round_to_pixels(ui.pixels_per_point()).round_ui();
        let tab_header = rect
            .with_min_y(tab_top)
            .with_max_y(tab_top + metrics::TAB_HEADER_HEIGHT);
        let reveal_tab = if ui.is_enabled() {
            let selected = model.tabs.iter().find(|tab| tab.selected).map(|tab| tab.id);
            ui.ctx().data_mut(|data| {
                let id = Id::unique("editor-tabs-last-selection");
                let selection = (model.epoch, selected);
                let previous = data.get_temp::<(u64, Option<crate::workspace::FileId>)>(id);
                if let Some((epoch, _)) = previous
                    && epoch != model.epoch
                {
                    data.remove::<eframe::egui::scroll_area::State>(scroll::state_id(
                        "editor-tabs",
                        epoch,
                    ));
                    scroll::tabs::clear(data, epoch);
                }
                data.insert_temp(id, selection);
                previous != Some(selection)
            })
        } else {
            false
        };
        let (mut tab_ui, tab_scroll) = scroll::section(
            ui,
            "editor-tabs",
            model.epoch,
            tab_header,
            Layout::left_to_right(Align::Min),
            ScrollArea::horizontal()
                .auto_shrink([false, false])
                .content_margin(Margin {
                    top: metrics::TAB_SCROLLBAR_TOP_INSET,
                    ..Margin::ZERO
                }),
            None,
        );
        // Обычное колесо прокручивает полоску вкладок без Shift. Остальные
        // области сохраняют собственную обработку направления прокрутки.
        tab_ui.style_mut().always_scroll_the_only_direction = true;
        scroll::tabs::show(&mut tab_ui, tab_scroll, ui, tab_header, model.epoch, |ui| {
            ui.add_space(metrics::TAB_FIRST_OFFSET);
            ui.spacing_mut().item_spacing.x = metrics::TAB_SPACING;
            for tab in &model.tabs {
                let rect = self.editor_tab(ui, tab, model.active, actions);
                // Выбранная вкладка становится видимой только при смене
                // выбора, а обычная ручная прокрутка не перехватывается.
                if reveal_tab && tab.selected {
                    ui.scroll_to_rect_animation(
                        rect,
                        None,
                        eframe::egui::style::ScrollAnimation::none(),
                    );
                }
            }
        });

        let body = Rect::from_min_max(
            pos2(rect.left() + 1., tab_header.bottom()),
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
    ) -> Rect {
        let palette = self.palette;
        let id = tab.id;
        let label_start = metrics::TAB_LABEL_INSET + metrics::TAB_LABEL_CONTENT_LEFT;
        let text_start = label_start + metrics::TAB_ICON_SIZE + metrics::TAB_ICON_TEXT_GAP;
        let width = text_start
            + text_width(ui.painter(), &tab.name, metrics::BODY_SIZE)
            + metrics::TAB_LABEL_CONTENT_RIGHT
            + metrics::TAB_ICON_SIZE
            + metrics::TAB_LABEL_INSET;
        let (rect, _) =
            ui.allocate_exact_size(vec2(width, metrics::TAB_LABEL_HEIGHT), Sense::hover());
        let card = rect.shrink2(vec2(metrics::TAB_CARD_INSET, metrics::TAB_LABEL_PADDING_Y));
        let close_center =
            rect.right_center() - vec2(metrics::TAB_LABEL_INSET + metrics::TAB_ICON_SIZE / 2., 0.);
        let close = Rect::from_center_size(
            close_center,
            vec2(metrics::TAB_ICON_SIZE, metrics::TAB_ICON_SIZE),
        );
        let close_label = self
            .localization
            .text(tab.close_label)
            .replace("{file}", &tab.name);

        // У кнопки закрытия приоритет в её зоне. Остальная строка включает
        // и поля TabLabel снизу и сбоку, но не верхний трек.
        let hit = rect.with_min_y(card.top());
        let container = ui.interact(hit, ui.make_persistent_id(("tab-menu", id)), Sense::hover());
        let select = ui.interact(hit, ui.make_persistent_id(("tab", id)), Sense::click());
        select.widget_info(|| {
            WidgetInfo::selected(Role::Tab, ui.is_enabled(), tab.selected, &*tab.name)
        });
        let close = ui.interact(
            close.with_min_y(hit.top()).with_max_y(hit.bottom()),
            ui.make_persistent_id(("close-tab", id)),
            Sense::click(),
        );
        close.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), &close_label));

        let hovered = select.hovered() || close.hovered() || container.context_menu_opened();
        let fill = match (tab.selected, editor_active, hovered) {
            (true, true, _) => Some(palette.tab),
            (_, _, true) => Some(palette.tab_hover),
            (true, false, false) => Some(palette.inactive_tab),
            (false, _, false) => None,
        };
        if let Some(fill) = fill {
            ui.painter()
                .rect_filled(card, metrics::TAB_CARD_RADIUS, color(fill));
        }
        if tab.selected {
            let border = if editor_active {
                palette.tab_border
            } else {
                palette.inactive_tab_border
            };
            ui.painter().rect_stroke(
                card,
                metrics::TAB_CARD_RADIUS,
                Stroke::new(1.0, color(border)),
                StrokeKind::Inside,
            );
        }

        let dimmed = !tab.selected && !hovered;
        let mut icon_painter = ui.painter().clone();
        if dimmed {
            icon_painter.multiply_opacity(0.75);
        }
        file_icon(
            &icon_painter,
            tab.kind,
            rect.left_center() + vec2(label_start + metrics::TAB_ICON_SIZE / 2., 0.),
            palette,
        );
        text(
            ui.painter(),
            rect.left_center() + vec2(text_start, 0.),
            Align2::LEFT_CENTER,
            &tab.name,
            metrics::BODY_SIZE,
            if dimmed {
                palette.tab_dimmed_text
            } else if tab.selected && !editor_active {
                palette.on_accent
            } else {
                palette.primary
            },
        );

        if tab.dirty && !close.hovered() {
            ui.painter()
                .circle_filled(close_center, 3., color(palette.tab_dirty_marker));
        } else if tab.selected || hovered {
            let rgb = if close.hovered() {
                let [r, g, b, a] = palette.tab_close_hover_background.to_be_bytes();
                ui.painter().circle_filled(
                    close_center,
                    metrics::TAB_ICON_SIZE / 2.,
                    Color32::from_rgba_unmultiplied(r, g, b, a),
                );
                palette.tab_close_icon_hover
            } else {
                palette.tab_close_icon
            };
            for dy in [-1., 1.] {
                let leg = vec2(3.2, dy * 3.2);
                ui.painter().line_segment(
                    [close_center - leg, close_center + leg],
                    Stroke::new(1., color(rgb)),
                );
            }
        }
        let modifiers = ui.input(|input| input.modifiers);
        let close = close.on_hover_text(close_label);
        if close.clicked() {
            if modifiers.alt {
                if let Some(others) = tab.context.iter().find(|item| {
                    matches!(item.label, crate::localization::Key::TabMenuCloseOthers)
                        && item.enabled
                }) {
                    actions.push(others.action);
                }
            } else {
                actions.push(tab.close_action);
            }
        } else if close.clicked_by(PointerButton::Middle)
            || select.clicked_by(PointerButton::Middle)
            || (select.clicked() && modifiers.shift)
        {
            actions.push(tab.close_action);
        } else if modifiers.is_none() {
            // Выбор на нажатии, в том числе когда кадр доставил оба события;
            // после двух кликов редактор также выполняет отдельное действие.
            let primary_press =
                ui.input(|input| input.pointer.button_pressed(PointerButton::Primary));
            if (select.is_pointer_button_down_on() && primary_press)
                || (select.clicked()
                    && (primary_press || !select.clicked_by(PointerButton::Primary)))
            {
                actions.push(tab.select_action);
            }
            if select.double_clicked() {
                actions.push(tab.maximize_action);
            }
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
        rect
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
        let gutter = gutter::Gutter::new(ui, rect, active.document.line_count(), &palette.editor);
        let rect = gutter.content();
        let text_inset = f32::from(gutter::TEXT_INSET);
        let saved_offset = active.scroll.map(|[x, y]| vec2(x as f32, y as f32));
        let (mut child, mut scroll) = scroll::section(
            ui,
            "editor-preview",
            owner,
            rect,
            Layout::top_down(Align::Min),
            ScrollArea::both().auto_shrink([false, false]),
            saved_offset,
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
        let brace_paint = if editor_active && enabled && ui.input(|input| input.focused) {
            brace_paint::BracePaint::new(&active.document, active.caret, &palette.editor)
        } else {
            None
        };
        let guide_paint = indent_guides::GuidePaint::new(
            ui,
            &active.document,
            cell_width,
            (editor_active && enabled && ui.input(|input| input.focused)).then_some(active.caret),
            &palette.editor,
        );
        if enabled && active.reveal_caret {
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
            let x = (text_inset
                + if start == 0 { 0. } else { cell_width + 4. }
                + galley
                    .pos_from_cursor(CCursor::new(column.saturating_sub(1) - start))
                    .left()
                - rect.width() * 0.4)
                .max(0.);
            scroll = scroll.scroll_offset(vec2(x, y));
            actions.push(Action::CaretRevealHandled(active.id));
        } else if active.restore_scroll
            && let Some(offset) = saved_offset
        {
            scroll = scroll.scroll_offset(offset);
        }
        if enabled && editor_active && !eframe::egui::Popup::is_any_open(ui.ctx()) {
            ui.input_mut(|input| {
                if input.focused {
                    input.events.retain(|event| {
                        if let Some(direction) = selection::keys::diagnostic_shortcut(event) {
                            actions.push(Action::NavigateDiagnostic(active.id, direction));
                            false
                        } else {
                            true
                        }
                    });
                }
            });
        }
        child.spacing_mut().item_spacing.y = 0.;
        let output = scroll
            .content_margin(eframe::egui::Margin {
                left: 0,
                right: 0,
                top: 6,
                bottom: 0,
            })
            .show_island_rows(
                &mut child,
                metrics::EDITOR_LINE_HEIGHT,
                active.document.line_count(),
                |content, rows| {
                    gutter.forward_wheel(ui, content);
                    // Максимальная ширина оценивается по индексу, а шейпинг шрифта
                    // выполняется только для строк текущего viewport.
                    let visible_columns = active
                        .document
                        .max_line_columns()
                        .min(MAX_VISIBLE_LINE_COLUMNS);
                    content.set_min_width(text_inset + cell_width * visible_columns as f32 + 8.);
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
                        let galley = content.painter().layout_job(document_layout(
                            &active.document,
                            source,
                            offset,
                            &palette.editor,
                            active.epoch == 0,
                        ));
                        let left_skip = if start_column == 0 {
                            0.
                        } else {
                            cell_width + 4.
                        };
                        let inset = text_inset + left_skip;
                        let width = content.available_width().max(inset + galley.size().x + 8.);
                        let (row, response) = content.allocate_exact_size(
                            vec2(width, metrics::EDITOR_LINE_HEIGHT),
                            Sense::click(),
                        );
                        let painter = content.painter();
                        let active_row = editor_active
                            && content.input(|input| input.focused)
                            && index + 1 == line;
                        if active_row {
                            painter.rect_filled(row, 0, color(palette.editor.current_line));
                            gutter.highlight(row);
                        }
                        gutter.number(index + 1, row.center().y, active_row);
                        let number_response = ui.interact(
                            gutter.hit_rect(row),
                            owner.with(("preview-line-number", index)),
                            Sense::click(),
                        );
                        let origin = row.left_center() + vec2(inset, -galley.size().y * 0.5);
                        if let Some(guides) = &guide_paint
                            && start_column == 0
                        {
                            let mut shapes = Vec::new();
                            guides.row(
                                index,
                                row.with_min_x(origin.x),
                                painter.clip_rect(),
                                &mut shapes,
                            );
                            painter.extend(shapes);
                        }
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
                        if number_response.clicked() {
                            actions.push(Action::SetCaret(active.id, index + 1, 1));
                        } else if response.clicked() && !opened {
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
                        painter.galley(origin, galley.clone(), color(palette.editor.text));
                        if let Some(braces) = &brace_paint {
                            braces.preview_row(
                                painter,
                                &galley,
                                origin,
                                offset..offset + source.len(),
                                row,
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
                        if self.syntax_diagnostics(
                            painter,
                            &response.union(number_response),
                            &active.document,
                            index,
                            offset..offset + source.len(),
                            (&galley, origin),
                        ) {
                            gutter.diagnostic(row.center().y);
                        }
                    }
                },
            );
        if gesture.release.is_some() {
            links::clear_press(ui.ctx());
        }
        let offset = super::scroll_offset(output.state.clamped_offset());
        if enabled && active.epoch != 0 && (active.restore_scroll || active.scroll != Some(offset))
        {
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
    fn modal_editor_preserves_scroll_selection_and_pending_reveal() {
        use crate::{
            localization::Localization,
            workspace::{FileId, TextEncoding},
        };
        use eframe::egui::{
            Context, Event, Modifiers, OutputCommand, RawInput, UiBuilder, scroll_area::State,
            text::CCursorRange, text_edit::TextEditState,
        };
        let context = Context::default();
        let studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(600., 420.));
        let source = (0..100)
            .map(|i| format!("key{i}: {} # https://example.test/one\n", "а".repeat(180)))
            .collect::<String>();
        let mut active = EditorDocument {
            epoch: 5,
            id: FileId::Live(9),
            generation: 1,
            editable: true,
            encoding: Some(TextEncoding::Lf { bom: false }),
            document: PreviewText::for_path(source, std::path::Path::new("test.yml")),
            caret: (35, 44),
            scroll: Some([90, 530]),
            restore_scroll: true,
            reveal_caret: false,
        };
        let owner = editable::widget_id(active.epoch, active.id, active.generation);
        let frame = |active: &EditorDocument, enabled: bool, preview: bool, events: Vec<Event>| {
            let mut actions = Vec::new();
            let mut update = None;
            let output = context.run_ui(
                RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let mut render = |ui: &mut Ui| {
                        if preview {
                            studio.preview_document(ui, rect, active, true, &mut actions);
                        } else {
                            update = studio.editable_document(ui, rect, active, true, &mut actions);
                        }
                    };
                    if enabled {
                        render(ui);
                    } else {
                        ui.scope_builder(UiBuilder::new().disabled(), render);
                    }
                },
            );
            (actions, update, output)
        };
        let _ = frame(&active, true, false, vec![]);
        let normal_id = scroll::state_id("editor-text", owner);
        let frozen_id = scroll::frozen_state_id("editor-text");
        let before = State::load(&context, normal_id).unwrap().clamped_offset();
        assert_eq!(before, vec2(90., 530.));
        let mut state = TextEditState::load(&context, owner).unwrap();
        let selection = CCursorRange::two(CCursor::new(0), CCursor::new(7));
        state.cursor.set_char_range(Some(selection));
        state.store(&context, owner);
        active.restore_scroll = false;
        active.reveal_caret = true;
        let (actions, update, output) = frame(
            &active,
            false,
            false,
            vec![
                Event::Text("not an edit".into()),
                Event::Copy,
                Event::Paste("not a paste".into()),
                Event::PointerButton {
                    pos: pos2(550., 100.),
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::CTRL,
                },
                Event::PointerButton {
                    pos: pos2(550., 100.),
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::CTRL,
                },
            ],
        );
        assert!(actions.is_empty() && update.is_none());
        assert!(
            output
                .platform_output
                .commands
                .iter()
                .all(|command| !matches!(
                    command,
                    OutputCommand::OpenUrl(_)
                        | OutputCommand::CopyText(_)
                        | OutputCommand::TextSelectionSettled(_)
                ))
        );
        assert_eq!(
            TextEditState::load(&context, owner)
                .unwrap()
                .cursor
                .char_range(),
            Some(selection)
        );
        assert_eq!(
            State::load(&context, normal_id).unwrap().clamped_offset(),
            before
        );
        assert_eq!(
            State::load(&context, frozen_id).unwrap().clamped_offset(),
            before
        );
        // Реальное действие поиска после закрытия, в отличие от отрисовки его фона, раскрывает каретку.
        let (actions, _, _) = frame(&active, true, false, vec![]);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::CaretRevealHandled(file) if *file==active.id))
        );
        // Виртуальный read-only viewport использует тот же контракт.
        active.reveal_caret = false;
        active.restore_scroll = true;
        let _ = frame(&active, true, true, vec![]);
        let normal_id = scroll::state_id("editor-preview", owner);
        let frozen_id = scroll::frozen_state_id("editor-preview");
        let before = State::load(&context, normal_id).unwrap().clamped_offset();
        assert_eq!(before, vec2(90., 530.));
        active.restore_scroll = false;
        active.reveal_caret = true;
        assert!(frame(&active, false, true, vec![]).0.is_empty());
        assert_eq!(
            State::load(&context, normal_id).unwrap().clamped_offset(),
            before
        );
        assert_eq!(
            State::load(&context, frozen_id).unwrap().clamped_offset(),
            before
        );
        assert!(
            frame(&active, true, true, vec![])
                .0
                .iter()
                .any(|a| matches!(a, Action::CaretRevealHandled(file) if *file==active.id))
        );
    }

    #[test]
    fn file_tab_wheel_scroll_preserves_selection_and_modal_offset() {
        use crate::{localization::Localization, workspace::FileId};
        use eframe::egui::{
            Context, Event, Modifiers, MouseWheelSource, MouseWheelUnit, RawInput, TouchPhase,
            UiBuilder, scroll_area::State,
        };
        let context = Context::default();
        let studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let mut model = studio.presentation.model().editor;
        let sample = &model.tabs[0];
        let commands = sample.context;
        let close_label = sample.close_label;
        model.epoch = 7;
        model.document = None;
        model.tabs = (0..20)
            .map(|index| EditorTab {
                id: FileId::Live(index),
                generation: 1,
                name: format!("tab-{index:02}-long-name.yml").into(),
                kind: crate::workspace::FileKind::Yaml,
                selected: index == 0,
                dirty: false,
                select_action: Action::OpenFile(FileId::Live(index)),
                close_label,
                close_action: Action::Unavailable,
                context: commands,
                maximize_action: Action::Unavailable,
            })
            .collect();
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(600., 400.));
        let frame = |model: &EditorModel, enabled: bool, events: Vec<Event>| {
            let mut actions = Vec::new();
            context
                .run_ui(
                    RawInput {
                        screen_rect: Some(rect),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let mut render = |ui: &mut Ui| {
                            let _ = studio.editor(ui, rect, model, &mut actions);
                        };
                        if enabled {
                            render(ui);
                        } else {
                            ui.scope_builder(UiBuilder::new().disabled(), render);
                        }
                    },
                )
                .drop_without_applying_deltas();
            assert!(actions.is_empty(), "прокрутка не меняет выбранную вкладку");
        };
        let normal_id = scroll::state_id("editor-tabs", model.epoch);
        let offset = || State::load(&context, normal_id).unwrap().clamped_offset().x;
        let strip = pos2(100., 18.);
        let wheel = |model: &EditorModel, enabled: bool, pointer, lines| {
            frame(
                model,
                enabled,
                vec![
                    Event::PointerMoved(pointer),
                    Event::MouseWheel {
                        unit: MouseWheelUnit::Line,
                        delta: vec2(0., lines),
                        phase: TouchPhase::Move,
                        modifiers: Modifiers::NONE,
                        source: MouseWheelSource::Wheel,
                    },
                ],
            );
            // egui постепенно применяет дискретный шаг колеса. Дожидаемся
            // конца прокрутки без зависимости от скорости выполнения теста.
            for _ in 0..30 {
                frame(model, enabled, vec![]);
            }
        };

        frame(&model, true, vec![]);
        assert_eq!(offset(), 0.);
        wheel(&model, true, strip, 3.);
        assert_eq!(offset(), 0.);
        wheel(&model, true, strip, -3.);
        let scrolled = offset();
        assert!(scrolled > 0.);
        wheel(&model, true, pos2(100., 120.), -3.);
        assert_eq!(offset(), scrolled);
        wheel(&model, false, strip, -3.);
        assert_eq!(offset(), scrolled);
        assert_eq!(
            State::load(&context, scroll::frozen_state_id("editor-tabs"))
                .unwrap()
                .clamped_offset()
                .x,
            scrolled
        );
        frame(&model, true, vec![]);
        assert_eq!(offset(), scrolled);

        frame(
            &model,
            true,
            vec![Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(-5., 0.),
                phase: TouchPhase::Move,
                modifiers: Modifiers::NONE,
                source: MouseWheelSource::Trackpad,
            }],
        );
        assert!(offset() > scrolled);
        wheel(&model, true, strip, 50.);
        assert_eq!(offset(), 0.);

        // Прокрутка не блокирует раскрытие вкладки при реальной смене выбора.
        model.tabs[0].selected = false;
        model.tabs[19].selected = true;
        frame(&model, true, vec![]);
        frame(&model, true, vec![]);
        assert!(offset() > 1500.);
        wheel(&model, true, strip, -3.);
        let last = offset();
        wheel(&model, true, strip, -3.);
        assert_eq!(offset(), last);
        // Вкладка раскрывается лишь раз: ручная прокрутка не возвращается к ней.
        wheel(&model, true, strip, 100.);
        assert_eq!(offset(), 0.);
        model.tabs[19].selected = false;
        model.tabs[10].selected = true;
        frame(&model, false, vec![]);
        assert_eq!(offset(), 0.);
        frame(&model, true, vec![]);
        frame(&model, true, vec![]);
        assert!(offset() > 500.);

        model.tabs.truncate(1);
        model.tabs[0].selected = true;
        wheel(&model, true, strip, -3.);
        assert_eq!(offset(), 0.);
    }

    #[test]
    fn file_tab_cards_leave_the_top_bar_lane_clear() {
        use crate::{localization::Localization, workspace::FileId};
        use eframe::egui::{
            Context, Event, FullOutput, Modifiers, MouseWheelSource, MouseWheelUnit, RawInput,
            Shape, TouchPhase, ViewportId, scroll_area::State,
        };

        for scale in [1., 1.25] {
            let context = Context::default();
            let studio = Studio::demo(&context, Localization::russian(), false, false, false);
            let mut model = studio.presentation.model().editor;
            let sample = &model.tabs[0];
            let (close_label, commands) = (sample.close_label, sample.context);
            model.active = true;
            model.document = None;
            model.tabs = (0..20)
                .map(|index| {
                    let id = FileId::Live(index);
                    EditorTab {
                        id,
                        generation: 1,
                        name: format!("tab-{index:02}-long-name.yml").into(),
                        kind: crate::workspace::FileKind::Yaml,
                        selected: index == 0,
                        dirty: false,
                        select_action: Action::OpenFile(id),
                        close_label,
                        close_action: Action::CloseFile(id),
                        context: commands,
                        maximize_action: Action::Unavailable,
                    }
                })
                .collect();
            let rect = Rect::from_min_size(pos2(20.25, 30.25), vec2(600., 400.));
            let mut time = 0.;
            let mut frame = |mut events: Vec<Event>| {
                let modifiers = events
                    .iter()
                    .find_map(|event| match event {
                        Event::PointerButton { modifiers, .. } => Some(*modifiers),
                        _ => None,
                    })
                    .unwrap_or(Modifiers::NONE);
                events.insert(0, Event::ModifiersChanged(modifiers));
                let mut actions = Vec::new();
                time += 0.35;
                let mut input = RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(640., 450.))),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                input
                    .viewports
                    .get_mut(&ViewportId::ROOT)
                    .unwrap()
                    .native_pixels_per_point = Some(scale);
                let output = context.run_ui(input, |ui| {
                    let _ = studio.editor(ui, rect, &model, &mut actions);
                });
                (output, actions)
            };
            let filled = |output: &FullOutput, rgb| {
                output
                    .shapes
                    .iter()
                    .find_map(|clipped| match &clipped.shape {
                        Shape::Rect(shape) if shape.fill == color(rgb) => Some(shape.rect),
                        _ => None,
                    })
            };
            let button = |pos, pressed, button, modifiers| Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            };
            let press =
                |pos, pressed| button(pos, pressed, PointerButton::Primary, Modifiers::NONE);

            let (output, _) = frame(vec![]);
            let selected = filled(&output, studio.palette.tab).unwrap();
            let over_tab = pos2(selected.right() + 20., selected.center().y);
            frame(vec![Event::PointerMoved(over_tab)]);
            let (output, _) = frame(vec![]);
            let hovered = filled(&output, studio.palette.tab_hover).unwrap();
            let thumb = filled(&output, studio.palette.tab_scroll_thumb >> 8).unwrap();
            let over_thumb = thumb.center();
            let (output, _) = frame(vec![Event::PointerMoved(over_thumb)]);
            let hot_thumb = filled(&output, studio.palette.tab_scroll_thumb_hover >> 8).unwrap();
            assert_eq!(filled(&output, studio.palette.tab), Some(selected));
            assert_eq!(hot_thumb.height(), metrics::TAB_SCROLLBAR_HOVER_WIDTH);
            assert_eq!(selected.top() - hot_thumb.bottom(), 1., "масштаб {scale}");
            assert_eq!(hovered.top() - hot_thumb.bottom(), 1., "масштаб {scale}");
            assert_eq!(hovered.left() - selected.right(), 7., "масштаб {scale}");
            assert_eq!(
                selected.left() - rect.left().round_to_pixels(scale).round_ui(),
                7.,
                "масштаб {scale}"
            );
            assert_eq!(selected.height(), metrics::TAB_HEIGHT);
            assert!(selected.bottom() <= rect.top() + metrics::TAB_HEADER_HEIGHT);

            assert!(frame(vec![press(over_thumb, true)]).1.is_empty());
            assert!(frame(vec![press(over_thumb, false)]).1.is_empty());
            frame(vec![Event::PointerMoved(over_tab)]);
            assert_eq!(
                frame(vec![press(over_tab, true)]).1,
                [Action::OpenFile(FileId::Live(1))]
            );
            assert!(frame(vec![press(over_tab, false)]).1.is_empty());
            let close = pos2(hovered.right() - 12., hovered.center().y);
            frame(vec![Event::PointerMoved(close)]);
            assert!(frame(vec![press(close, true)]).1.is_empty());
            assert_eq!(
                frame(vec![press(close, false)]).1,
                [Action::CloseFile(FileId::Live(1))]
            );

            // У полей ISLANDS под карточкой та же зона кнопки; модифицированный
            // клик закрывает вкладку, не выбирая её на нажатии.
            let close_bottom = pos2(close.x, hovered.bottom() + 2.);
            frame(vec![Event::PointerMoved(close_bottom)]);
            assert!(frame(vec![press(close_bottom, true)]).1.is_empty());
            assert_eq!(
                frame(vec![press(close_bottom, false)]).1,
                [Action::CloseFile(FileId::Live(1))]
            );
            frame(vec![Event::PointerMoved(over_tab)]);
            for (key, modifiers) in [
                (PointerButton::Primary, Modifiers::SHIFT),
                (PointerButton::Middle, Modifiers::NONE),
            ] {
                assert!(
                    frame(vec![button(over_tab, true, key, modifiers)])
                        .1
                        .is_empty()
                );
                assert_eq!(
                    frame(vec![button(over_tab, false, key, modifiers)]).1,
                    [Action::CloseFile(FileId::Live(1))]
                );
            }

            let id = scroll::state_id("editor-tabs", model.epoch);
            let offset = || State::load(&context, id).unwrap().clamped_offset().x;
            assert_eq!(offset(), 0.);
            frame(vec![Event::PointerMoved(over_thumb)]);
            let (_, actions) = frame(vec![Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(0., -40.),
                phase: TouchPhase::Move,
                modifiers: Modifiers::NONE,
                source: MouseWheelSource::Wheel,
            }]);
            frame(vec![]);
            assert!(offset() > 0., "колесо работает и над бегунком");
            assert!(actions.is_empty());
        }
    }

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
