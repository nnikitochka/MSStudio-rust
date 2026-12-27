use std::ops::Range;

use eframe::egui::{
    Align, Align2, Button, Color32, FontId, Id, Layout, Margin, PointerButton, Rect, Role,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo,
    emath::GuiRounding,
    pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};

use crate::{
    presentation::{Action, EditorBatch, EditorDocument, EditorModel, EditorTab},
    theme::{EditorPalette, metrics},
    workspace::PreviewText,
};

use super::{
    Studio,
    icons::{Icon, glyph},
    project::file_icon,
    scroll,
    widgets::{color, header_divider, section, text, text_width},
};

mod brace_paint;
pub(super) use brace_paint::BOLD_BRACE_FONT;
mod caret;
pub(super) mod color_preview;
pub(super) mod completion;
mod context_menu;
mod document_view;
pub(super) mod find;
mod folding;
mod gutter;
pub(super) mod image;
mod ime_rows;
mod indent_guides;
mod inspection;
pub(in crate::ui) mod keyboard_commands;
pub(super) mod links;
mod markdown;
mod nbt;
mod overlay_hit;
mod selection;
mod selection_occurrences;
mod sticky;
pub(super) mod surface;
mod syntax;
#[cfg(test)]
mod test_fixture;
pub(super) mod typography;
mod viewport;
use viewport::{Viewport, VisualLine};

pub(super) fn clear_font_layout(context: &eframe::egui::Context) {
    viewport::width::clear(context);
    markdown::clear_font_layout(context);
}

pub(super) type DocumentUpdate = Result<EditorBatch, crate::localization::Key>;

impl Studio {
    pub(super) fn editor(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &EditorModel,
        actions: &mut Vec<Action>,
    ) -> Option<DocumentUpdate> {
        find::retain_log_viewer(ui.ctx(), model.log.as_ref().map(|log| log.id));
        let nbt_model = model
            .nbt
            .as_ref()
            .filter(|_| model.log.as_ref().is_none_or(|log| !log.active));
        context_menu::retain(
            ui.ctx(),
            model
                .document
                .as_ref()
                .filter(|document| {
                    ui.is_enabled()
                        && document.editor_buffer.is_some()
                        && model.log.as_ref().is_none_or(|log| !log.active)
                        && model.large_text.is_none()
                        && model.image.is_none()
                        && nbt_model.is_none()
                        && model.deferred.is_none()
                })
                .map(|d| surface::widget_id(d.epoch, d.id, d.generation)),
        );
        nbt::retain(ui.ctx(), nbt_model);
        find::retain_large_viewer(
            ui.ctx(),
            model
                .large_text
                .as_ref()
                .map(|large| find::large_widget(model.epoch, large.id)),
        );
        let log_inactive = model
            .log
            .as_ref()
            .is_none_or(|log| !log.active || log.page.is_none());
        let large_inactive = model
            .large_text
            .as_ref()
            .is_none_or(|large| large.page.is_none());
        if log_inactive && large_inactive {
            super::logs::selection::clear(ui.ctx());
            super::continuous_text::clear(ui.ctx());
        }
        selection_occurrences::retain(
            ui.ctx(),
            model
                .document
                .as_ref()
                .filter(|document| {
                    document.editor_buffer.is_some()
                        && model.log.as_ref().is_none_or(|log| !log.active)
                        && model.large_text.is_none()
                        && model.image.is_none()
                        && nbt_model.is_none()
                        && model.deferred.is_none()
                })
                .map(|document| {
                    surface::widget_id(document.epoch, document.id, document.generation)
                }),
        );
        if model.document.is_none() || model.image.is_some() || model.deferred.is_some() {
            viewport::width::clear(ui.ctx());
        }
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
                let selection = (
                    model.epoch,
                    selected,
                    model
                        .log
                        .as_ref()
                        .filter(|log| log.active)
                        .map(|log| log.id),
                );
                let previous =
                    data.get_temp::<(u64, Option<crate::workspace::FileId>, Option<u64>)>(id);
                if let Some((epoch, _, _)) = previous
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
        let markdown_owner = model
            .document
            .as_ref()
            .filter(|d| d.document.is_markdown() && d.editor_buffer.is_some())
            .map(|d| surface::widget_id(d.epoch, d.id, d.generation));
        let nbt_save = model.document.as_ref().and_then(|document| {
            let edit = document.nbt_edit.as_ref()?;
            (model.log.as_ref().is_none_or(|log| !log.active)
                && (edit.saving
                    || edit.notice.is_some()
                    || model
                        .tabs
                        .iter()
                        .any(|tab| tab.id == document.id && tab.dirty)))
            .then_some((document, edit))
        });
        let mut mode_changed = false;
        let control_width = if markdown_owner.is_some() {
            220_f32.min(tab_header.width() * 0.5)
        } else if model.full_mode.is_some() {
            170_f32.min(tab_header.width() * 0.5)
        } else if nbt_save.is_some() {
            138_f32.min(tab_header.width() * 0.5)
        } else {
            0.
        };
        let tab_area = tab_header.with_max_x(tab_header.right() - control_width);
        let (mut tab_ui, tab_scroll) = scroll::section(
            ui,
            "editor-tabs",
            model.epoch,
            tab_area,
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
        scroll::tabs::show(&mut tab_ui, tab_scroll, ui, tab_area, model.epoch, |ui| {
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
            if let Some(log) = &model.log {
                let rect = self.log_tab(ui, log, model.active, actions);
                if reveal_tab && log.active {
                    ui.scroll_to_rect_animation(
                        rect,
                        None,
                        eframe::egui::style::ScrollAnimation::none(),
                    );
                }
            }
        });

        if let Some(owner) = markdown_owner {
            let controls = tab_header.with_min_x(tab_area.right() + 2.);
            let mut child = section(
                ui,
                ("markdown-mode", owner),
                controls,
                Layout::left_to_right(Align::Center),
            );
            let mode = markdown::mode(ui.ctx(), owner);
            let options = [
                (
                    markdown::Mode::Source,
                    crate::localization::Key::MarkdownSource,
                ),
                (markdown::Mode::Live, crate::localization::Key::MarkdownLive),
            ];
            for (choice, key) in options {
                if control_width < 210. && mode == choice {
                    continue;
                }
                let label = self.localization.text(key);
                let name = if control_width < 120. { "MD" } else { label };
                if child
                    .selectable_label(mode == choice, name)
                    .on_hover_text(label)
                    .clicked()
                    && mode != choice
                {
                    markdown::set_mode(ui.ctx(), owner, choice);
                    surface::invalidate_composition(ui.ctx(), owner);
                    surface::release_inactive_in_context(ui.ctx());
                    actions.push(Action::FocusEditor);
                    mode_changed = true;
                    ui.ctx().request_repaint();
                }
            }
        }
        if let Some((id, can_switch)) = model.full_mode {
            let controls = tab_header.with_min_x(tab_area.right() + 2.);
            let mut child = section(
                ui,
                "full-editor-mode",
                controls,
                Layout::left_to_right(Align::Center),
            );
            let response = child
                .add_enabled(
                    can_switch,
                    eframe::egui::Button::new(
                        self.localization
                            .text(crate::localization::Key::LargeTextEconomic),
                    ),
                )
                .on_disabled_hover_text(
                    self.localization
                        .text(crate::localization::Key::LargeTextEconomicPending),
                );
            if response.clicked() {
                actions.push(Action::OpenEconomicFile(id));
                mode_changed = true;
            }
        }
        if let Some((document, edit)) = nbt_save {
            use crate::localization::Key;
            let controls = tab_header.with_min_x(tab_area.right() + 2.);
            let mut child = section(
                ui,
                "nbt-save",
                controls,
                Layout::right_to_left(Align::Center),
            );
            let status = edit.notice.or(edit.saving.then_some(Key::NbtSaving));
            let tooltip = if let Some(status) = status {
                format!(
                    "{}\n{}",
                    self.localization.text(status),
                    self.localization.text(Key::NbtEditExplicit)
                )
            } else {
                self.localization.text(Key::NbtEditExplicit).to_owned()
            };
            if child
                .add_enabled(
                    document.editable && edit.can_save,
                    Button::new(self.localization.text(Key::NbtSave)),
                )
                .on_hover_text(&tooltip)
                .on_disabled_hover_text(&tooltip)
                .clicked()
            {
                actions.push(Action::FocusEditor);
                actions.push(Action::SaveNbt(document.id));
            }
            if edit.notice.is_some() {
                child
                    .label(eframe::egui::RichText::new("!").color(color(self.palette.warning)))
                    .on_hover_text(tooltip);
            }
        }
        let header = tab_header.intersect(rect);
        let body = Rect::from_min_max(
            pos2(rect.left() + 1., tab_header.bottom()),
            pos2(rect.right() - 1., rect.bottom() - 2.),
        );
        let body_response = ui.interact(body, ui.make_persistent_id("editor-body"), Sense::click());
        if body_response.clicked() {
            actions.push(model.focus_action);
        }
        if let Some(log) = &model.log
            && log.active
        {
            if !self.log_viewer(ui, body, log, model.active, actions) {
                header_divider(ui, header, self.palette);
            }
            return None;
        }
        if let Some(large) = &model.large_text {
            if !self.large_text_viewer(ui, body, model.epoch, large, model.active, actions) {
                header_divider(ui, header, self.palette);
            }
            return None;
        }
        if let Some(image) = &model.image {
            header_divider(ui, header, self.palette);
            self.image_view(ui, body, image);
            return None;
        }
        if let Some(nbt) = nbt_model {
            if !self.nbt_view(ui, body, nbt, model.active, actions) {
                header_divider(ui, header, self.palette);
            }
            return None;
        }
        if let Some(deferred) = &model.deferred {
            header_divider(ui, header, self.palette);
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
            Some(active) => {
                let update = if mode_changed {
                    // A header click changes input ownership/geometry. Do not
                    // apply a mixed pointer+keyboard packet to old positions.
                    ui.add_enabled_ui(false, |ui| {
                        self.virtual_document(ui, body, active, false, &mut Vec::new())
                    });
                    None
                } else {
                    self.virtual_document(ui, body, active, model.active, actions)
                };
                // Find меняет режим в ходе render. Рисуем границу только после
                // обработки открытия/закрытия текущей полосы, не меняя layout.
                if !find::is_open(ui.ctx(), active) {
                    header_divider(ui, header, self.palette);
                }
                update
            }
            None => {
                header_divider(ui, header, self.palette);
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

    fn empty_editor(&self, ui: &Ui, rect: Rect, model: &EditorModel) {
        let painter = ui.painter().with_clip_rect(rect);
        let width = (rect.width() - 16.).max(1.);
        let prompt = super::widgets::centered_galley(
            &painter,
            self.localization.text(model.empty_prompt),
            metrics::BODY_SIZE,
            self.palette.muted,
            width,
        );
        let hint = super::widgets::centered_galley(
            &painter,
            self.localization.text(model.empty_shortcut),
            metrics::SMALL_SIZE,
            self.palette.muted,
            width,
        );
        let show_hint = prompt.size().y + hint.size().y + 8. <= (rect.height() - 8.).max(0.);
        let text_height = prompt.size().y + if show_hint { hint.size().y + 8. } else { 0. };
        let show_icon = text_height + 44. <= (rect.height() - 8.).max(0.);
        let height = text_height + if show_icon { 44. } else { 0. };
        let mut y = rect.center().y - height / 2.;
        if show_icon {
            glyph(
                &painter,
                Icon::Cube,
                pos2(rect.center().x, y + 17.),
                34.,
                self.palette.secondary,
            );
            y += 44.;
        }
        painter.galley(
            pos2(
                rect.center().x - prompt.rect.center().x,
                y - prompt.rect.top(),
            ),
            prompt.clone(),
            color(self.palette.muted),
        );
        if show_hint {
            y += prompt.size().y + 8.;
            painter.galley(
                pos2(rect.center().x - hint.rect.center().x, y - hint.rect.top()),
                hint,
                color(self.palette.muted),
            );
        }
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
mod tests;
