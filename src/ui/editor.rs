use std::ops::Range;

use eframe::egui::{
    Align, Color32, FontId, Id, Layout, PointerButton, Rect, Role, Sense, Stroke, StrokeKind, Ui,
    WidgetInfo,
    emath::GuiRounding,
    pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};

use crate::{
    presentation::{
        Action, ContextCommand, EditorBatch, EditorDocument, EditorModel, EditorPluginBoardTab,
        EditorTab, FileKind, PluginBoardAction,
    },
    theme::{EditorPalette, metrics},
    workspace::PreviewText,
};

use super::{
    Studio,
    action_popup::{self, Entry, Trigger},
    icons::{Icon, glyph},
    project::file_icon,
    scroll,
    widgets::{color, header_divider, section, text, text_width},
};

mod brace_paint;
pub(super) use brace_paint::BOLD_BRACE_FONT;
mod caret;
mod code_vision;
pub(super) mod code_vision_popup;
pub(super) mod color_preview;
pub(super) mod completion;
mod context_menu;
mod document_view;
pub(super) mod find;
mod folding;
mod gutter;
mod header;
pub(super) mod image;
mod ime_rows;
mod indent_guides;
mod inspection;
pub(in crate::ui) mod keyboard_commands;
pub(super) mod links;
mod markdown;
mod nbt;
mod numeric_preview;
mod overlay_hit;
mod overview_stripe;
mod selection;
mod selection_occurrences;
mod sticky;
pub(super) mod surface;
mod syntax;
mod tabs;
#[cfg(test)]
mod test_fixture;
pub(super) mod typography;
mod viewport;

pub(super) fn clear_font_layout(context: &eframe::egui::Context) {
    viewport::width::clear(context);
    markdown::clear_font_layout(context);
}

pub(super) type DocumentUpdate = Result<EditorBatch, crate::localization::Key>;

#[derive(Clone, Copy)]
enum TabKey {
    File(crate::workspace::FileId),
    Dependencies(msstudio::projects::ServerRootId),
}

impl TabKey {
    fn persistent_id(self, ui: &Ui, prefix: &'static str) -> Id {
        match self {
            // Идентификаторы существующих файловых вкладок не меняются.
            Self::File(file) => ui.make_persistent_id((prefix, file)),
            Self::Dependencies(root) => ui.make_persistent_id((prefix, "dependencies", root)),
        }
    }
}

#[derive(Clone, Copy)]
enum TabPicture {
    File(FileKind),
    Tool(Icon),
}

/// Одна геометрия, цвета, состояния и действия для файловой и инструментальной вкладки.
struct TabWidget<'a> {
    id: TabKey,
    name: &'a str,
    picture: TabPicture,
    selected: bool,
    dirty: bool,
    select_action: Action,
    close_action: Action,
    close_label: crate::localization::Key,
    context: &'a [ContextCommand],
    maximize_action: Action,
}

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
        let active_owner = model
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
            .map(|d| surface::widget_id(d.epoch, d.id, d.generation));
        context_menu::retain(ui.ctx(), active_owner);
        code_vision_popup::retain(ui.ctx(), active_owner);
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
        let text_document = model.document.as_ref().filter(|_| {
            model.plugin_board.as_ref().is_none_or(|tab| !tab.selected)
                && model.log.as_ref().is_none_or(|log| !log.active)
                && model.large_text.is_none()
                && model.image.is_none()
                && nbt_model.is_none()
                && model.deferred.is_none()
        });
        let owner = |document: &EditorDocument| {
            surface::widget_id(document.epoch, document.id, document.generation)
        };
        selection_occurrences::retain(
            ui.ctx(),
            text_document
                .filter(|doc| doc.editor_buffer.is_some())
                .map(owner),
        );
        overview_stripe::retain(ui.ctx(), text_document.map(owner));
        if model.document.is_none() || model.image.is_some() || model.deferred.is_some() {
            viewport::width::clear(ui.ctx());
        }
        // ScrollArea округляет начало содержимого до физического пикселя.
        // Та же точка отсчёта для верхней полосы сохраняет зазор на дробном масштабе.
        let tab_top = rect.top().round_to_pixels(ui.pixels_per_point()).round_ui();
        let tab_header = rect
            .with_min_y(tab_top)
            .with_max_y(tab_top + metrics::TAB_HEADER_HEIGHT);
        let controls = header::Strip::new(ui, tab_header, model, self.localization);
        let tab_area = controls.tabs(tab_header);
        let reveal_tab = tabs::reveal(ui, model, tab_area);
        let tab_limit = tabs::tab_limit(tab_area.width());
        scroll::tabs::show(ui, "editor-tabs", model.epoch, tab_area, |ui| {
            for tab in &model.tabs {
                let rect = self.editor_tab(ui, tab, tab_limit, model.active, actions);
                // Раскрытие по смене выбора или геометрии, но не при ручной прокрутке.
                if reveal_tab && tab.selected && model.log.as_ref().is_none_or(|log| !log.active) {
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
            if let Some(tab) = &model.plugin_board {
                let rect = self.plugin_board_tab(ui, tab, tab_limit, model.active, actions);
                if reveal_tab && tab.selected {
                    ui.scroll_to_rect_animation(
                        rect,
                        None,
                        eframe::egui::style::ScrollAnimation::none(),
                    );
                }
            }
        });

        let mode_changed = controls.show(self, ui, actions);
        let header = tab_header.intersect(rect);
        let body = Rect::from_min_max(
            pos2(rect.left() + 1., tab_header.bottom()),
            pos2(rect.right() - 1., rect.bottom() - 2.),
        );
        let body_response = ui.interact(body, ui.make_persistent_id("editor-body"), Sense::click());
        if body_response.clicked() {
            actions.push(model.focus_action);
        }
        if let Some(tab) = &model.plugin_board
            && let Some(board) = &tab.model
        {
            header_divider(ui, header, self.palette);
            self.plugin_board_editor(ui, body, tab.root, board, actions);
            return None;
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
        width_limit: f32,
        editor_active: bool,
        actions: &mut Vec<Action>,
    ) -> Rect {
        self.tab_widget(
            ui,
            TabWidget {
                id: TabKey::File(tab.id),
                name: &tab.name,
                picture: TabPicture::File(tab.kind),
                selected: tab.selected,
                dirty: tab.dirty,
                select_action: tab.select_action,
                close_action: tab.close_action,
                close_label: tab.close_label,
                context: &tab.context,
                maximize_action: tab.maximize_action,
            },
            width_limit,
            editor_active,
            actions,
        )
    }

    fn plugin_board_tab(
        &self,
        ui: &mut Ui,
        tab: &EditorPluginBoardTab,
        width_limit: f32,
        editor_active: bool,
        actions: &mut Vec<Action>,
    ) -> Rect {
        self.tab_widget(
            ui,
            TabWidget {
                id: TabKey::Dependencies(tab.root),
                name: &tab.name,
                picture: TabPicture::Tool(Icon::DependencyGraph),
                selected: tab.selected,
                dirty: false,
                select_action: Action::PluginBoard(tab.root, PluginBoardAction::Activate),
                close_action: Action::PluginBoard(tab.root, PluginBoardAction::Close),
                close_label: crate::localization::Key::CloseEditorTab,
                context: &tab.context,
                maximize_action: Action::ToggleAllPanels,
            },
            width_limit,
            editor_active,
            actions,
        )
    }

    fn tab_widget(
        &self,
        ui: &mut Ui,
        tab: TabWidget<'_>,
        width_limit: f32,
        editor_active: bool,
        actions: &mut Vec<Action>,
    ) -> Rect {
        let palette = self.palette;
        let id = tab.id;
        let natural = tabs::natural_name(ui.painter(), tab.name);
        let width = tabs::width(&natural, width_limit);
        let (rect, _) =
            ui.allocate_exact_size(vec2(width, metrics::TAB_LABEL_HEIGHT), Sense::hover());
        if width < metrics::TAB_ICON_SIZE {
            return rect;
        }
        let card = scroll::tabs::card(rect);
        let close_inset = metrics::TAB_LABEL_INSET.min((width - metrics::TAB_ICON_SIZE) * 0.5);
        let close_center =
            rect.right_center() - vec2(close_inset + metrics::TAB_ICON_SIZE / 2., 0.);
        let close = Rect::from_center_size(
            close_center,
            vec2(metrics::TAB_ICON_SIZE, metrics::TAB_ICON_SIZE),
        );
        let close_label = self
            .localization
            .text(tab.close_label)
            .replace("{file}", tab.name);

        // У кнопки закрытия приоритет в её зоне. Остальная строка включает
        // и поля TabLabel снизу и сбоку, но не верхний трек.
        let hit = rect.with_min_y(card.top());
        let container = ui.interact(hit, id.persistent_id(ui, "tab-menu"), Sense::hover());
        let select = ui.interact(hit, id.persistent_id(ui, "tab"), Sense::click());
        select.widget_info(|| {
            WidgetInfo::selected(Role::Tab, ui.is_enabled(), tab.selected, tab.name)
        });
        let close = ui.interact(
            close.with_min_y(hit.top()).with_max_y(hit.bottom()),
            id.persistent_id(ui, "close-tab"),
            Sense::click(),
        );
        close.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), &close_label));

        let hovered = select.hovered() || close.hovered() || container.context_menu_opened();
        scroll::tabs::paint_card(ui, palette, card, tab.selected, editor_active, hovered);

        let dimmed = !tab.selected && !hovered;
        let mut icon_painter = ui.painter().clone();
        if dimmed {
            icon_painter.multiply_opacity(0.75);
        }
        let text_right = close.rect.left() - metrics::TAB_LABEL_CONTENT_RIGHT;
        let has_icon = rect.left() + tabs::TEXT_X <= text_right;
        if has_icon {
            let center = rect.left_center() + vec2(tabs::LABEL_X + metrics::TAB_ICON_SIZE / 2., 0.);
            match tab.picture {
                TabPicture::File(kind) => file_icon(&icon_painter, kind, center, palette),
                TabPicture::Tool(icon) => glyph(
                    &icon_painter,
                    icon,
                    center,
                    metrics::TAB_ICON_SIZE,
                    palette.icon,
                ),
            }
        }
        let text_left = rect.left()
            + if has_icon {
                tabs::TEXT_X
            } else {
                metrics::TAB_LABEL_INSET
            };
        let text_rect = rect.with_min_x(text_left).with_max_x(text_right);
        if text_rect.is_positive()
            && ui.is_rect_visible(text_rect)
            && let Some(fitted) = tabs::fit_name(ui.painter(), natural, text_rect.width())
        {
            ui.painter()
                .with_clip_rect(text_rect.intersect(ui.clip_rect()))
                .galley(
                    text_rect.left_center() - vec2(0., fitted.size().y * 0.5),
                    fitted,
                    scroll::tabs::label_color(palette, tab.selected, editor_active, hovered),
                );
        }
        let select = select.on_hover_text(tab.name);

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
        if let Some(action) =
            action_popup::context_menu(&container, Trigger::Container, palette, || {
                tab.context
                    .iter()
                    .map(|item| Entry::Command {
                        label: self.localization.text(item.label),
                        icon: item.icon,
                        enabled: item.enabled,
                        shortcut: item
                            .shortcut
                            .map(|id| super::keymap::label(&container.ctx, id))
                            .filter(|label| !label.is_empty()),
                        action: item.action,
                    })
                    .collect()
            })
        {
            actions.push(action);
        }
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
    syntax::decorate_todos(job, offset, document.todo_highlights(), palette)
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
