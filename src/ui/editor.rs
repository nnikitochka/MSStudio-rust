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
pub(super) mod find;
mod folding;
mod gutter;
pub(super) mod image;
mod indent_guides;
mod inspection;
pub(in crate::ui) mod keyboard_commands;
pub(super) mod links;
mod markdown;
mod nbt;
mod nbt_edit;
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
        nbt_edit::retain(
            ui.ctx(),
            model
                .document
                .as_ref()
                .filter(|_| model.log.as_ref().is_none_or(|log| !log.active)),
        );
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
            let status = edit.notice.or(if edit.saving {
                Some(Key::NbtSaving)
            } else if edit.analysis.is_none() {
                Some(Key::NbtAnalysisPending)
            } else {
                None
            });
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
                    document.editable && !edit.saving && edit.analysis.is_some(),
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

    fn virtual_document(
        &self,
        ui: &mut Ui,
        rect: Rect,
        active: &EditorDocument,
        editor_active: bool,
        actions: &mut Vec<Action>,
    ) -> Option<Result<EditorBatch, crate::localization::Key>> {
        #[cfg(test)]
        crate::ui::test_support::ui_lab::observe::region(ui, "workbench.document", rect);
        let palette = self.palette;
        // Workspace возвращает визуальную координату каретки, а не
        // конец структурного выделения. Не сканируем строку повторно.
        let displayed_caret = active.caret;
        let owner = surface::widget_id(active.epoch, active.id, active.generation);
        // Владелец клавиатуры — зарегистрированный focusable widget egui.
        // Регистрируем до Find: его явный возврат фокуса после клика по
        // кнопке закрытия не должен отменяться проверкой hover в egui.
        if active.editor_buffer.is_some() {
            ui.interact(rect, owner, eframe::egui::Sense::focusable_noninteractive());
        }
        let gesture = links::gesture(ui.ctx());
        let enabled = ui.is_enabled();
        let authoritative = enabled && active.document.analysis().is_some();
        if !enabled || gesture.press.is_some() {
            links::clear_press(ui.ctx());
        }
        // Find/Replace работает с каноническим буфером собственного редактора.
        // Виртуальный preview больших файлов сохраняет прежний режим.
        let (rect, search) = if active.editor_buffer.is_some() {
            find::render(ui, rect, active, editor_active, self.localization, palette)
        } else {
            (rect, find::EditorFind::default())
        };
        let mut viewport = Viewport::new(ui, rect, active.document.line_count(), &palette.editor);
        let typography = viewport.typography;
        let mut editor_surface = surface::Surface::new(
            ui,
            active,
            owner,
            rect,
            viewport.gutter.content(),
            editor_active,
            search.field_focus,
        );
        if let Some(surface) = &mut editor_surface {
            inspection::exclude_presses(ui.ctx(), owner, surface);
            for bounds in self.completion.bounds(owner).into_iter().flatten() {
                surface.preserve_focus_for_overlay(bounds);
            }
            if let Some(bounds) = overlay_hit::Layer::Sticky.previous(ui.ctx(), owner) {
                surface.exclude_control_presses(bounds);
            }
        }
        let projection = editor_surface
            .as_mut()
            .and_then(surface::Surface::take_projection);
        if let Some(projection) = &projection {
            if projection.row_count() != active.document.line_count() {
                viewport = Viewport::new(ui, rect, projection.row_count(), &palette.editor);
            }
            viewport.project(projection.metrics());
            if let Some(surface) = &mut editor_surface {
                surface.update_projection_viewport(viewport.gutter.content());
            }
        }
        color_preview::begin(
            ui.ctx(),
            active,
            editor_surface
                .as_ref()
                .is_some_and(surface::Surface::has_focus),
        );
        let folding_active = projection.is_none() && folding::projection(active).is_some();
        let count = if folding_active {
            folding::row_count(active)
        } else {
            active.document.line_count()
        };
        if folding_active {
            viewport.project((count, 0));
        }
        let caret_byte = active
            .editor_buffer
            .as_ref()
            .map_or(0, |model| model.displayed_caret);
        let caret_row = if folding_active {
            folding::visual(active, displayed_caret.0 - 1)
        } else {
            displayed_caret.0 - 1
        };
        let live = (active.document.is_markdown()
            && active.editor_buffer.is_some()
            && markdown::mode(ui.ctx(), owner) == markdown::Mode::Live
            && projection.is_none()
            && editor_surface.as_ref().is_none_or(|s| !s.composing()))
        .then(|| markdown::View::new(active, viewport.gutter.content().width(), editor_active));
        let geometry = live.map(|view| markdown::geometry(ui, owner, active, view));
        if let Some(surface) = &mut editor_surface {
            surface.set_markdown(live, geometry.clone());
        }
        let layout_line = |painter: &eframe::egui::Painter, index: usize, column: Option<usize>| {
            folding::layout(
                painter,
                active,
                index,
                column,
                live,
                &palette.editor,
                self.localization,
            )
        };
        let gutter = &viewport.gutter;
        if let Some(surface) = &mut editor_surface {
            surface.discard_projection_wheel(ui);
        }
        let matches = search.ranges(&active.document.text);
        let occurrences = selection_occurrences::prepare(
            ui.ctx(),
            active,
            owner,
            enabled
                && projection.is_none()
                && self
                    .presentation
                    .appearance()
                    .highlight_selection_occurrences
                && editor_surface
                    .as_ref()
                    .is_some_and(|surface| !surface.composing()),
            &search,
        );
        let row_marks = matches
            .map(|(ranges, current)| (ranges, current, palette.editor.find_result))
            .or_else(|| {
                occurrences.as_ref().map(|matches| {
                    (
                        matches.ranges.as_ref(),
                        None,
                        palette.editor.selection_occurrence,
                    )
                })
            });

        let cell_width = viewport.cell_width;
        if geometry.is_some() {
            viewport::width::clear(ui.ctx());
        }
        let extent = geometry.is_none().then(|| {
            let width = folding_active
                .then(|| {
                    viewport::width::measure_folded(
                        ui,
                        owner,
                        active,
                        cell_width,
                        &palette.editor,
                        self.localization,
                    )
                })
                .flatten()
                .unwrap_or_else(|| {
                    viewport::width::measure(
                        ui,
                        owner,
                        &active.document,
                        cell_width,
                        &palette.editor,
                        active.epoch == 0,
                        displayed_caret,
                    )
                });
            let width = width
                + if active.nbt_edit.is_some() && projection.is_none() {
                    nbt_edit::HINT_EXTENT
                } else {
                    0.
                };
            projection.as_ref().map_or(width, |projection| {
                width.max(projection.content_width(ui.painter(), &active.document, &palette.editor))
            })
        });
        let saved_offset = active.scroll.map(|[x, y]| vec2(x as f32, y as f32));
        // Только один временный viewport для IME. Отмена/смена вкладки
        // не сохраняют его виртуальные координаты как положение документа.
        let (role, scroll_owner) = if projection.is_some() {
            ("editor-ime-projection", Id::unique("active-editor-ime"))
        } else if live.is_some() {
            ("editor-markdown-preview", owner)
        } else {
            ("editor-preview", owner)
        };
        let (mut child, mut scroll) = viewport.scroller(ui, role, scroll_owner, saved_offset);
        let scrollbar_track = inspection::scrollbar_track(
            gutter.content(),
            active.document.syntax_format().is_some(),
        );
        if let Some(track) = scrollbar_track {
            scroll = scroll.scroll_bar_rect(track);
        }
        let mut requested_offset = None;
        let mut reveal_handled = false;
        let page_delta = enabled
            .then(|| {
                surface::vertical::take_page(
                    ui.ctx(),
                    owner,
                    active.editor_buffer.as_ref().map(|model| model.revision),
                )
            })
            .flatten()
            .filter(|_| {
                editor_surface
                    .as_ref()
                    .is_some_and(surface::Surface::has_focus)
            });

        let preview_focused = editor_active && ui.input(|input| input.focused);
        let editor_focused = editor_surface
            .as_ref()
            .map_or(preview_focused, surface::Surface::has_focus);
        let ordinary_caret = editor_surface.as_ref().map_or(
            preview_focused && enabled,
            surface::Surface::draws_current_caret,
        );
        let single_caret = active
            .editor_buffer
            .as_ref()
            .is_none_or(|model| model.primary.head == model.primary.anchor);
        let brace_paint = (ordinary_caret && single_caret)
            .then(|| {
                brace_paint::BracePaint::new(&active.document, displayed_caret, &palette.editor)
            })
            .flatten();
        let guide_caret = ordinary_caret
            || editor_focused
                && editor_surface
                    .as_ref()
                    .is_some_and(surface::Surface::composing);
        let guide_paint = indent_guides::GuidePaint::new(
            ui,
            &active.document,
            cell_width,
            guide_caret.then_some(displayed_caret),
            &palette.editor,
        );
        // До show_rows вычисляем только одну дополнительную строку,
        // если активная IME-каретка оказалась за видимой областью.
        let mut projection_caret_line = projection.as_ref().and_then(|projection| {
            projection.layout(
                ui.painter(),
                &active.document,
                projection.caret_row(),
                &palette.editor,
            )
        });
        let projection_caret_x = projection_caret_line
            .as_ref()
            .and_then(|line| line.caret_x());
        if let Some(projection) = &projection {
            if let Some(surface) = &editor_surface
                && surface.projection_changed()
                && let Some(x) = projection_caret_x
            {
                let previous = if surface.projection_started() {
                    saved_offset.unwrap_or_default()
                } else {
                    eframe::egui::scroll_area::State::load(
                        ui.ctx(),
                        scroll::state_id(role, scroll_owner),
                    )
                    .map(|state| state.clamped_offset())
                    .unwrap_or_default()
                };
                requested_offset = Some(surface.reveal_offset(x, projection.caret_row(), previous));
            }
        } else if enabled && (active.reveal_caret || markdown::take_mode_reveal(ui.ctx(), owner)) {
            // Прямой offset работает и для строки за пределами виртуализированного
            // viewport: не ждём, пока scroll_to_me увидит отрисованную строку.
            let column = displayed_caret.1;
            let visual = layout_line(ui.painter(), caret_row, Some(column));
            let x = visual
                .source_caret_x(caret_byte, column, cell_width)
                .unwrap_or(0.);
            let scroll_anchor = if let Some(buffer) = &active.editor_buffer
                && selection_occurrences::take_center(ui.ctx(), owner, buffer.revision, caret_byte)
            {
                0.5
            } else {
                0.4
            };
            let offset = if let Some(g) = &geometry {
                let mut g = g.lock().unwrap();
                g.set(caret_row, visual.height());
                vec2(
                    (x - viewport.gutter.content().width() * 0.4).max(0.),
                    (g.top(caret_row)
                        + visual.caret_y(active.editor_buffer.as_ref().unwrap().displayed_caret)
                        - viewport.gutter.content().height() * scroll_anchor)
                        .clamp(
                            0.,
                            viewport::max_scroll_y(
                                g.total(),
                                viewport.gutter.content().height(),
                                typography,
                            ),
                        ),
                )
            } else {
                viewport.reveal_offset(caret_row, x, count, scroll_anchor)
            };
            requested_offset = Some(offset);
            reveal_handled = true;
        } else if (active.restore_scroll
            || editor_surface
                .as_ref()
                .is_some_and(surface::Surface::restore_projection))
            && let Some(offset) = saved_offset
        {
            requested_offset = Some(offset);
        } else if let Some(delta) = page_delta {
            let previous = saved_offset.unwrap_or_default();
            requested_offset = Some(vec2(previous.x, (previous.y + delta).max(0.)));
        } else if let Some(y) = folding::restored_y(ui, active, owner, geometry.as_deref()) {
            requested_offset = Some(vec2(saved_offset.unwrap_or_default().x, y));
        }
        if projection.is_none()
            && !active.restore_scroll
            && !active.reveal_caret
            && page_delta.is_none()
            && let Some(surface) = &editor_surface
            && (surface.needs_reveal() || surface.reveal_projection_exit())
        {
            let column = displayed_caret.1;
            let visual = layout_line(ui.painter(), caret_row, Some(column));
            if let Some(x) = visual.source_caret_x(caret_byte, column, cell_width) {
                let mut offset = surface.reveal_line_offset(
                    x,
                    caret_row,
                    &visual,
                    saved_offset.unwrap_or_default(),
                    cell_width,
                );
                if geometry.is_none() {
                    offset.y = sticky::Layout::reveal_y(
                        active,
                        gutter.content(),
                        typography.line_height(),
                        caret_row,
                        offset.y,
                    );
                }
                requested_offset = Some(offset);
            }
        }
        // Не рисуем с прежним X за пределами новой ширины файла
        // или увеличенного окна. Ограничиваем и явно запрошенные reveal.
        if let Some(width) = extent {
            let max_x = (width - gutter.content().width()).max(0.);
            if let Some(offset) = &mut requested_offset {
                offset.x = offset.x.clamp(0., max_x);
            } else {
                let current = eframe::egui::scroll_area::State::load(
                    ui.ctx(),
                    scroll::state_id(role, scroll_owner),
                )
                .map_or(saved_offset.unwrap_or_default().x, |state| {
                    state.clamped_offset().x
                });
                if current > max_x || max_x == 0. {
                    scroll = scroll.horizontal_scroll_offset(current.clamp(0., max_x));
                }
            }
        }
        if let Some(offset) = requested_offset {
            scroll = scroll.scroll_offset(offset);
        }
        if editor_surface.is_none()
            && enabled
            && editor_active
            && !eframe::egui::Popup::is_any_open(ui.ctx())
        {
            ui.input_mut(|input| {
                if input.focused {
                    input.events.retain(|event| {
                        if let Some(direction) = keyboard_commands::diagnostic_shortcut(event) {
                            actions.push(Action::NavigateDiagnostic(active.id, direction));
                            false
                        } else {
                            true
                        }
                    });
                }
            });
        }
        let mut sticky_hovered = false;
        let mut eof_bottom = None;
        let mut nbt_popup = None;
        let inspection_status = crate::presentation::SyntaxStatus::from_document(&active.document);
        let mut inspection_caret = None;
        let stripe_painter = ui
            .painter()
            .with_clip_rect(gutter.content().intersect(ui.clip_rect()));
        let mut stripe_layer = None;
        let mut opening = false;
        let mut popup_hit = None;
        let popup_ready = editor_surface
            .as_ref()
            .is_some_and(|surface| surface.can_open_context_menu(ui));
        let mut keyboard_popup = popup_ready
            && projection.is_none()
            && editor_surface
                .as_ref()
                .is_some_and(surface::Surface::has_focus)
            && context_menu::keyboard(ui);
        let draw_rows = |content: &mut Ui, rows: Range<usize>| {
            if let Some(projection) = &projection
                && let Some(surface) = &mut editor_surface
            {
                for index in rows {
                    let is_caret = index == projection.caret_row();
                    let sense = Sense::click_and_drag();
                    if let Some(source) = projection.source_row(index) {
                        let visual = VisualLine::layout(
                            content.painter(),
                            &active.document,
                            source,
                            None,
                            &palette.editor,
                            false,
                        );
                        let (row, response) = viewport::document_row(
                            content,
                            visual.width(cell_width),
                            typography.line_height(),
                            sense,
                        );
                        if index + 1 == projection.row_count() {
                            eof_bottom = Some(row.bottom());
                        }
                        gutter.number(index + 1, row.center().y, false);
                        let number = ui.interact(
                            gutter.hit_rect(row),
                            owner.with(("ime-line-number", index)),
                            sense,
                        );
                        let origin = visual.origin(row, cell_width);
                        surface.collect_row_hits(
                            content,
                            &visual,
                            origin,
                            &response,
                            &number,
                            (source, cell_width),
                        );
                        if let Some(guides) = &guide_paint
                            && visual.first_fragment()
                        {
                            let mut shapes = Vec::new();
                            guides.row(
                                source,
                                row.with_min_x(origin.x),
                                content.painter().clip_rect(),
                                &mut shapes,
                            );
                            content.painter().extend(shapes);
                        }
                        visual.paint(content.painter(), origin, row, &palette.editor);
                    } else {
                        let visual = if is_caret {
                            projection_caret_line.take()
                        } else {
                            projection.layout(
                                content.painter(),
                                &active.document,
                                index,
                                &palette.editor,
                            )
                        };
                        let Some(visual) = visual else {
                            continue;
                        };
                        let (row, response) = viewport::document_row(
                            content,
                            visual.width(),
                            typography.line_height(),
                            sense,
                        );
                        if index + 1 == projection.row_count() {
                            eof_bottom = Some(row.bottom());
                        }
                        if is_caret {
                            content.painter().rect_filled(
                                row,
                                0,
                                color(palette.editor.current_line),
                            );
                            gutter.highlight(row);
                        }
                        gutter.number(index + 1, row.center().y, is_caret);
                        let number = ui.interact(
                            gutter.hit_rect(row),
                            owner.with(("ime-line-number", index)),
                            sense,
                        );
                        surface.collect_projected_hits(
                            content,
                            &visual,
                            (&response, &number),
                            visual.origin(row),
                            (index, projection.row_count()),
                        );
                        if let Some(guides) = &guide_paint
                            && let Some(source) = projection.inline_source_row(index)
                        {
                            let mut shapes = Vec::new();
                            guides.projected_row(
                                source,
                                visual.galley.text(),
                                row.with_min_x(visual.origin(row).x),
                                content.painter().clip_rect(),
                                &mut shapes,
                            );
                            content.painter().extend(shapes);
                        }
                        if let Some(caret) = visual.paint(
                            content,
                            row,
                            gutter.content(),
                            owner,
                            surface.projection_changed(),
                            &palette.editor,
                        ) {
                            inspection_caret = Some(caret.min);
                            surface.set_projection_cursor(caret);
                        }
                    }
                }
                return;
            }
            let original_clip = content.clip_rect();
            let sticky_layout = if geometry.is_none() && active.editor_buffer.is_some() {
                sticky::Layout::at_rows(
                    active,
                    content,
                    rect,
                    gutter,
                    &rows,
                    typography.line_height(),
                    count,
                )
            } else {
                sticky::Layout::default()
            };
            let visible = sticky_layout
                .visible_rows()
                .chain(rows.clone())
                .map(|visual| folding::physical(active, visual));
            if !color_preview::prepare_visible(content.ctx(), active, visible) {
                // Полный размер уже зарезервирован. Не рисуем исходник и
                // не регистрируем ввод или hit-цели невидимых строк.
                opening = true;
                return;
            }
            if let Some(covered) = sticky_layout.covered() {
                content.set_clip_rect(sticky_layout.clip(original_clip));
                if let Some(surface) = &mut editor_surface {
                    surface.sticky_occlusion(covered);
                }
            }
            let column = displayed_caret.1;
            let anchors = folding::anchors(active, rows.clone());
            let sense = if editor_surface.is_some() {
                Sense::click_and_drag()
            } else {
                Sense::click()
            };
            for index in rows {
                let physical = folding::physical(active, index);
                let visual = layout_line(
                    content.painter(),
                    index,
                    (index == caret_row).then_some(column),
                );
                if let Some(g) = &geometry {
                    g.lock().unwrap().set(index, visual.height());
                }
                let range = visual.range();
                let galley = &visual.galley;
                let width = visual.width(cell_width);
                let (row, response) = if live.is_some() {
                    content.allocate_exact_size(
                        vec2(content.available_width().max(width), visual.height()),
                        sense,
                    )
                } else {
                    viewport::document_row(content, width, visual.height(), sense)
                };
                if index + 1 == count {
                    eof_bottom = Some(row.bottom());
                }
                let painter = content.painter();
                let active_row = editor_focused && index == caret_row;
                if active_row {
                    if !visual.is_markdown() {
                        painter.rect_filled(row, 0, color(palette.editor.current_line));
                    }
                    gutter.highlight(row);
                }
                visual.decorate(painter, row);
                gutter.number(physical + 1, row.center().y, active_row);
                let number_response = ui.interact(
                    sticky_layout.clip(gutter.hit_rect(row)),
                    owner.with(("preview-line-number", index)),
                    sense,
                );
                let origin = visual.origin(row, cell_width);
                if index == caret_row && inspection_status.is_some() {
                    inspection_caret = visual
                        .source_caret_x(caret_byte, column, cell_width)
                        .map(|x| pos2(row.left() + x, row.top()));
                }

                if active.nbt_edit.is_some()
                    && let Some(popup) = nbt_edit::paint(
                        content,
                        active,
                        &visual,
                        row,
                        origin,
                        &mut editor_surface,
                        palette,
                        self.localization,
                        actions,
                    )
                {
                    nbt_popup = Some(popup);
                }
                if popup_ready && let Some(surface) = &editor_surface {
                    if keyboard_popup && index == caret_row {
                        let x = visual
                            .source_caret_x(caret_byte, column, cell_width)
                            .unwrap_or(0.);
                        popup_hit = Some(context_menu::Hit {
                            position: pos2(row.left() + x, row.bottom()),
                            byte: caret_byte,
                            section: context_menu::section(
                                active,
                                caret_byte,
                                physical,
                                anchors.get(&index).map(|a| a.region),
                            ),
                            keyboard: true,
                            preserves_selection: true,
                        });
                        keyboard_popup = false;
                    }
                    if response.secondary_clicked()
                        && let Some(position) = response.interact_pointer_pos()
                        && painter.clip_rect().contains(position)
                    {
                        let (byte, preserves_selection) = surface.context_point(
                            &visual,
                            (origin, row),
                            position,
                            physical,
                            cell_width,
                        );
                        let source_row = active.document.line_index(byte);
                        popup_hit = Some(context_menu::Hit {
                            position,
                            byte,
                            section: context_menu::section(
                                active,
                                byte,
                                source_row,
                                anchors.get(&index).map(|a| a.region),
                            ),
                            keyboard: false,
                            preserves_selection,
                        });
                    }
                }
                if let Some(anchor) = anchors.get(&index) {
                    let label = if matches!(anchor.marker, folding::Marker::Collapsed) {
                        crate::localization::Key::FoldExpand
                    } else {
                        crate::localization::Key::FoldCollapse
                    };
                    let button = gutter.folding_marker(
                        ui,
                        row,
                        owner.with(("fold-marker", anchor.region)),
                        anchor.marker,
                        self.localization.text(label),
                        sticky_layout.clip(rect),
                    );
                    if let Some(surface) = &mut editor_surface {
                        surface.fold_control(&button);
                    }
                    if button.clicked()
                        && let Some(action) = folding::marker_action(active, anchor)
                    {
                        actions.push(action);
                    }
                }
                if let Some(map) = visual.fold_map() {
                    for (range, glyphs) in map.placeholders() {
                        for (part, mark) in folding::glyph_rects(galley, glyphs, origin)
                            .into_iter()
                            .enumerate()
                        {
                            painter.rect_filled(mark, 2., color(palette.editor.folded_background));
                            let button = content
                                .interact(
                                    mark.intersect(painter.clip_rect()),
                                    owner.with(("fold-placeholder", range.start, range.end, part)),
                                    Sense::click(),
                                )
                                .on_hover_text(
                                    self.localization.text(crate::localization::Key::FoldExpand),
                                )
                                .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
                            if let Some(surface) = &mut editor_surface {
                                surface.fold_control(&button);
                            }
                            if popup_ready
                                && button.secondary_clicked()
                                && let Some(position) = button.interact_pointer_pos()
                            {
                                popup_hit = Some(context_menu::Hit {
                                    position,
                                    byte: range.start,
                                    section: Some(range.clone()),
                                    keyboard: false,
                                    preserves_selection: editor_surface.as_ref().is_some_and(|s| {
                                        s.context_point(
                                            &visual,
                                            (origin, row),
                                            position,
                                            physical,
                                            cell_width,
                                        )
                                        .1
                                    }),
                                });
                            }
                            if button.clicked()
                                && let Some(action) = folding::expand_action(active, range.clone())
                            {
                                actions.push(action);
                            }
                        }
                    }
                }
                if let Some(guides) = &guide_paint
                    && visual.first_fragment()
                    && visual
                        .fold_map()
                        .is_none_or(|map| map.placeholders().next().is_none())
                {
                    let mut shapes = Vec::new();
                    guides.row(
                        physical,
                        row.with_min_x(origin.x),
                        painter.clip_rect(),
                        &mut shapes,
                    );
                    painter.extend(shapes);
                }
                let occurrence_band = occurrences
                    .as_ref()
                    .and_then(|_| visual.unwrapped_row_band(row));
                if let Some((ranges, current, background)) = row_marks
                    && visual.is_mapped()
                {
                    let first = ranges.partition_point(|r| r.end <= range.start);
                    for (n, m) in ranges[first..]
                        .iter()
                        .take_while(|r| r.start < range.end)
                        .enumerate()
                    {
                        for mark in visual.range_rects(
                            m.start.max(range.start)..m.end.min(range.end),
                            origin,
                            0.,
                        ) {
                            let mark = occurrence_band
                                .map_or(mark, |band| Rect::from_x_y_ranges(mark.x_range(), band));
                            painter.rect_filled(mark, 0., color(background));
                            if current == Some(first + n) {
                                painter.rect_stroke(
                                    mark,
                                    2.,
                                    Stroke::new(1., color(palette.editor.caret)),
                                    StrokeKind::Inside,
                                );
                            }
                        }
                    }
                } else if let Some((ranges, current, background)) = row_marks
                    && let Some(shaped_row) = galley.rows.first()
                {
                    let mut shapes = Vec::new();
                    find::mark_row(
                        (painter.clip_rect(), occurrence_band),
                        origin,
                        shaped_row,
                        &active.document,
                        range.clone(),
                        (ranges, current),
                        (background, &palette.editor),
                        &mut shapes,
                    );
                    painter.extend(shapes);
                }
                let find_link = |position| {
                    folding::link_hit(
                        &visual,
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
                    if editor_surface.as_ref().map_or(authoritative, |surface| {
                        surface.links_current()
                            && (!active.editable || ui.input(|input| input.modifiers.ctrl))
                    }) {
                        ui.ctx()
                            .set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
                    }
                }
                let primary_clicked = response.clicked_by(eframe::egui::PointerButton::Primary);
                if editor_surface.is_none()
                    && authoritative
                    && (response.is_pointer_button_down_on() || primary_clicked)
                    && let Some((position, _)) = gesture.press
                    && let Some(hit) = find_link(position)
                {
                    links::remember_press(ui.ctx(), owner, active.document.text.clone(), hit.range);
                }
                let opened = editor_surface.is_none()
                    && authoritative
                    && primary_clicked
                    && gesture
                        .release
                        .and_then(|(position, _)| find_link(position))
                        .is_some_and(|hit| {
                            links::matching_press(ui.ctx(), owner, &active.document.text, hit.range)
                                .is_some()
                                && links::open(ui.ctx(), &active.document.text, hit.range)
                        });
                if let Some(surface) = &mut editor_surface {
                    surface.task_widget(content, &visual, origin, &response);
                    surface.collect_row_hits(
                        content,
                        &visual,
                        origin,
                        &response,
                        &number_response,
                        (physical, cell_width),
                    );
                    surface.paint_selection(content, &visual, (origin, row), physical, cell_width);
                    if index == caret_row {
                        surface.set_caret_rect(&visual, origin, row);
                        if let Some(start) = self.completion.anchor_start(owner) {
                            surface.set_completion_anchor(&visual, origin, row, start);
                        }
                    }
                } else if number_response.clicked() {
                    actions.push(Action::SetCaret(active.id, physical + 1, 1));
                } else if response.clicked() && !opened {
                    let (_, column) =
                        visual.hit(response.interact_pointer_pos().unwrap_or(origin), origin);
                    actions.push(Action::SetCaret(active.id, physical + 1, column));
                }
                visual.paint(painter, origin, row, &palette.editor);
                if let Some(braces) = &brace_paint {
                    if visual.fold_map().is_some() {
                        braces.folded_row(painter, &visual, origin, row, matches);
                    } else {
                        braces.preview_row(painter, galley, origin, range.clone(), row, matches);
                    }
                }
                if editor_surface.is_none()
                    && index == caret_row
                    && editor_active
                    && let Some(local_x) = visual.caret_x(column, cell_width)
                {
                    let x = row.left() + local_x;
                    painter.line_segment(
                        [pos2(x, row.top() + 2.), pos2(x, row.bottom() - 2.)],
                        Stroke::new(1., color(palette.accent)),
                    );
                }
                let combined = response.union(number_response);
                let error = if visual.fold_map().is_some() {
                    self.folded_diagnostics(painter, &combined, &active.document, &visual, origin)
                } else if !visual.is_markdown() {
                    self.syntax_diagnostics(
                        painter,
                        &combined,
                        &active.document,
                        physical,
                        (&visual, origin),
                    )
                } else {
                    false
                };
                if error {
                    gutter.diagnostic(row.center().y);
                }
            }
            if let Some(surface) = &editor_surface {
                surface.finish_selection(content, cell_width, &palette.editor);
                surface.auto_scroll(content);
            }
            content.set_clip_rect(original_clip);
            if ui.is_enabled() {
                overlay_hit::Layer::Sticky.remember(ui.ctx(), owner, sticky_layout.covered());
            }
            // Нативный статус IDEA находится выше sticky. Учитываем
            // видимую hit-цель предыдущего кадра и фактическую новую
            // геометрию, определённую при разметке строки.
            let status_occlusion = [
                inspection::control_bounds(ui.ctx(), owner),
                inspection::candidate_bounds(
                    ui,
                    rect,
                    inspection_status.as_ref(),
                    inspection_caret,
                    editor_surface
                        .as_ref()
                        .is_some_and(surface::Surface::composing),
                ),
            ]
            .into_iter()
            .flatten()
            .reduce(|first, second| first.union(second));
            sticky_hovered = sticky_layout.paint(
                ui,
                active,
                owner,
                gutter,
                cell_width,
                palette,
                self.localization,
                status_occlusion,
                actions,
            );
            if occurrences.is_some() {
                // Та же поверхность отрисовки — после строк, до бегунка ScrollArea.
                stripe_layer = Some(stripe_painter.add(eframe::egui::Shape::Noop));
            }
        };
        let output = if let Some(g) = &geometry {
            viewport.show_markdown(ui, &mut child, scroll, g, draw_rows)
        } else {
            viewport.show(
                ui,
                &mut child,
                scroll,
                &active.document,
                extent.expect("text extent"),
                draw_rows,
            )
        };
        nbt_edit::finish(ui.ctx(), nbt_popup);
        if gesture.release.is_some() {
            links::clear_press(ui.ctx());
        }
        if let Some(projection) = &projection
            && let Some(surface) = &mut editor_surface
            && let Some(x) = projection_caret_x
        {
            // Реальный адрес IME-каретки нужен платформе и за пределами
            // viewport, если пользователь прокрутил композицию вручную.
            let offset = output.state.clamped_offset();
            let at = output.inner_rect.min
                + vec2(
                    x - offset.x,
                    f32::from(viewport::CONTENT_TOP)
                        + projection.caret_row() as f32 * typography.line_height()
                        - offset.y,
                );
            surface.set_projection_cursor_if_missing(Rect::from_min_size(
                at,
                vec2(metrics::EDITOR_CARET_WIDTH, typography.line_height()),
            ));
        }
        if projection.is_none() && enabled {
            folding::remember_scroll(
                ui,
                active,
                owner,
                geometry.as_deref(),
                output.state.clamped_offset().y,
            );
        }
        let offset = super::scroll_offset(output.state.clamped_offset());
        if projection.is_none()
            && enabled
            && active.epoch != 0
            && (active.restore_scroll || active.scroll != Some(offset))
        {
            actions.push(Action::SetEditorScroll(active.id, offset[0], offset[1]));
        }
        if opening {
            surface::release_inactive_in_context(ui.ctx());
            overlay_hit::Layer::Sticky.remember(ui.ctx(), owner, None);
            return None;
        }
        if reveal_handled {
            actions.push(Action::CaretRevealHandled(active.id));
        }
        let composing = editor_surface
            .as_ref()
            .is_some_and(surface::Surface::composing);
        let candidate_inspection_bounds = inspection::candidate_bounds(
            ui,
            rect,
            inspection_status.as_ref(),
            inspection_caret,
            composing,
        );
        let update = editor_surface.and_then(|mut surface| {
            let tail_click = surface.collect_eof_press(
                ui,
                viewport::eof_tail(
                    eof_bottom,
                    output.inner_rect,
                    output.content_size,
                    gutter.content().intersect(ui.clip_rect()),
                ),
            );
            if popup_ready && let Some(position) = tail_click {
                popup_hit = Some(context_menu::Hit {
                    position,
                    byte: active.document.text.len(),
                    section: None,
                    keyboard: false,
                    preserves_selection: false,
                });
            }
            if keyboard_popup && popup_hit.is_none() {
                popup_hit = Some(context_menu::Hit {
                    position: gutter.content().left_top(),
                    byte: caret_byte,
                    section: context_menu::section(active, caret_byte, displayed_caret.0 - 1, None),
                    keyboard: true,
                    preserves_selection: true,
                });
            }
            let popup_hit = popup_hit.filter(|hit| {
                hit.keyboard
                    || (gutter.content().contains(hit.position)
                        && !candidate_inspection_bounds
                            .is_some_and(|bounds| bounds.contains(hit.position))
                        && !self
                            .completion
                            .bounds(owner)
                            .into_iter()
                            .flatten()
                            .any(|r| r.contains(hit.position))
                        && !overlay_hit::Layer::Sticky
                            .previous(ui.ctx(), owner)
                            .is_some_and(|r| r.contains(hit.position)))
            });
            if let context_menu::Outcome::Captured(update) =
                context_menu::show(self, ui, active, owner, popup_hit, actions)
            {
                return update;
            }
            surface.configure_scroll(ui, &output, cell_width);
            // Пресекаем попадание в реальный widget текущего кадра после
            // определения его геометрии, но до обработки text/PRIMARY.
            if let Some(bounds) = candidate_inspection_bounds {
                surface.exclude_control_presses(bounds);
            }
            let target = stripe_layer
                .zip(occurrences.as_ref())
                .and_then(|(layer, matches)| {
                    let geometry = geometry.as_ref().map(|g| g.lock().unwrap());
                    selection_occurrences::stripe(
                        ui,
                        (&stripe_painter, layer),
                        selection_occurrences::Stripe {
                            track: scrollbar_track.unwrap_or(output.inner_rect),
                            inner: output.inner_rect,
                            offset_y: output.state.clamped_offset().y,
                            content_height: output.content_size.y,
                            obscured: candidate_inspection_bounds,
                        },
                        matches,
                        palette.editor.selection_occurrence_stripe,
                        |byte| {
                            let physical = active.document.line_index(byte);
                            let row = if folding_active {
                                folding::visual(active, physical)
                            } else {
                                physical
                            };
                            f32::from(viewport::CONTENT_TOP)
                                + geometry.as_ref().map_or_else(
                                    || row as f32 * typography.line_height(),
                                    |geometry| geometry.top(row),
                                )
                        },
                        &mut surface,
                    )
                });
            let input = surface.finish(ui, &palette.editor, actions);
            if let Some(target) = target
                && input.as_ref().is_none_or(|batch| {
                    batch.as_ref().is_ok_and(|batch| {
                        batch.commands.iter().all(|command| {
                            matches!(command, crate::presentation::EditorInput::EndTyping)
                        })
                    })
                })
                && let Some(jump) = selection_occurrences::jump(ui, active, owner, target, actions)
            {
                return Some(Ok(jump));
            }
            surface::find_input::merge(active, search, input)
        });
        if sticky_hovered {
            ui.ctx()
                .set_cursor_icon(eframe::egui::CursorIcon::PointingHand);
        }
        self.inspection_widget(
            ui,
            rect,
            active,
            inspection_status.as_ref(),
            owner,
            inspection_caret,
            composing,
            update.as_ref(),
            actions,
        );
        update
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
mod tests {
    use crate::theme::ISLAND_DARK;
    use crate::ui::test_support::HeadlessContextExt;

    use super::*;

    #[test]
    fn tab_divider_disappears_only_while_active_document_search_is_open() {
        use crate::localization::{Key, Localization};
        use eframe::egui::{Context, Event, Key as KeyboardKey, Modifiers, RawInput, Shape};

        let ctx = Context::default();
        ctx.set_os(eframe::egui::os::OperatingSystem::Windows);
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(680., 420.));
        let (_, document) = test_fixture::editor("first: needle\n", "first.yml", true);
        let mut model = EditorModel {
            log: None,
            epoch: document.epoch,
            tabs: vec![],
            document: Some(document),
            image: None,
            nbt: None,
            deferred: None,
            large_text: None,
            full_mode: None,
            empty_prompt: Key::EditorEmpty,
            empty_shortcut: Key::EditorEmptyShortcut,
            active: true,
            focus_action: Action::FocusEditor,
        };
        let frame = |model: &EditorModel, events, should_show| {
            let output = ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let _ = studio.editor(ui, rect, model, &mut Vec::new());
                },
            );
            let found = output.shapes.iter().any(|shape| {
                matches!(&shape.shape, Shape::Rect(line)
                if line.fill == color(ISLAND_DARK.header_divider)
                    && line.rect.width() > rect.width() - 2.
                    && line.rect.height() == 1.
                    && line.rect.bottom() == metrics::TAB_HEADER_HEIGHT)
            });
            assert_eq!(found, should_show);
            output.drop_without_applying_deltas();
        };
        let key = |key, modifiers, pressed| Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed,
            repeat: false,
        };
        frame(&model, vec![], true);
        frame(&model, vec![key(KeyboardKey::F, ctrl, true)], false);
        frame(&model, vec![key(KeyboardKey::F, ctrl, false)], false);
        frame(&model, vec![key(KeyboardKey::R, ctrl, true)], false);
        frame(&model, vec![key(KeyboardKey::R, ctrl, false)], false);
        // Смена вкладки не наследует состояние поиска другого документа.
        let first = model.document.take().unwrap();
        let (_, mut second) = test_fixture::editor("second: value\n", "second.yml", true);
        second.id = crate::workspace::FileId::Commands;
        model.document = Some(second);
        frame(&model, vec![], true);
        model.document = Some(first);
        frame(&model, vec![], false);
        frame(
            &model,
            vec![key(KeyboardKey::Escape, Modifiers::NONE, true)],
            true,
        );
        frame(
            &model,
            vec![key(KeyboardKey::Escape, Modifiers::NONE, false)],
            true,
        );
        model.document = None;
        frame(&model, vec![], true);
    }

    #[test]
    fn tab_divider_follows_rendered_log_and_large_file_search() {
        use crate::{
            localization::{Key, Localization},
            presentation::{DisplayLogPage, EditorLargeText, LogViewerModel},
            workspace::FileId,
        };
        use eframe::egui::{Context, Event, Key as KeyboardKey, Modifiers, RawInput, Shape};
        use msstudio::projects::{LargeTextPage, LogWindow, LoggerProfile};
        use std::sync::Arc;

        let ctx = Context::default();
        ctx.set_os(eframe::egui::os::OperatingSystem::Windows);
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(680., 420.));
        let raw = b"first needle\nsecond\n";
        let log = LogViewerModel {
            id: 77,
            name: Arc::from("latest.log"),
            active: true,
            page: Some(DisplayLogPage::from_window(
                LogWindow {
                    offset: 0,
                    end: raw.len() as u64,
                    total: raw.len() as u64,
                    anchor: 0,
                    seek: true,
                    context_start: 0,
                    context_starts_line: true,
                    bytes: raw.to_vec(),
                },
                Arc::new(LoggerProfile::fallback()),
            )),
            busy: false,
            notice: None,
            seed_query: None,
        };
        let mut model = EditorModel {
            log: Some(log),
            epoch: 1,
            tabs: vec![],
            document: None,
            image: None,
            nbt: None,
            deferred: None,
            large_text: None,
            full_mode: None,
            empty_prompt: Key::EditorEmpty,
            empty_shortcut: Key::EditorEmptyShortcut,
            active: true,
            focus_action: Action::FocusEditor,
        };
        let frame = |model: &EditorModel, events, should_show| {
            let output = ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let _ = studio.editor(ui, rect, model, &mut Vec::new());
                },
            );
            let found = output.shapes.iter().any(|shape| {
                matches!(&shape.shape, Shape::Rect(line)
                if line.fill == color(ISLAND_DARK.header_divider)
                    && line.rect.width() > rect.width() - 2.
                    && line.rect.height() == 1.
                    && line.rect.bottom() == metrics::TAB_HEADER_HEIGHT)
            });
            assert_eq!(found, should_show);
            output.drop_without_applying_deltas();
        };
        let key = |key, modifiers, pressed| Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed,
            repeat: false,
        };
        let find = |pressed| vec![key(KeyboardKey::F, ctrl, pressed)];
        let escape = |pressed| vec![key(KeyboardKey::Escape, Modifiers::NONE, pressed)];
        frame(&model, vec![], true);
        frame(&model, find(true), false);
        frame(&model, find(false), false);
        // Потеря фокуса не закрывает реально видимую полосу.
        model.active = false;
        frame(&model, vec![], false);
        model.active = true;
        // Сохранённое состояние открыто, но содержимое лога ещё не получено.
        let page = model.log.as_mut().unwrap().page.take();
        model.log.as_mut().unwrap().busy = true;
        frame(&model, vec![], true);
        model.log.as_mut().unwrap().page = page;
        model.log.as_mut().unwrap().busy = false;
        frame(&model, vec![], false);
        // Поиск открытого лога не влияет на соседнюю вкладку конфигурации.
        model.log.as_mut().unwrap().active = false;
        let (_, document) = test_fixture::editor("a: needle\n", "a.yml", true);
        model.document = Some(document);
        frame(&model, vec![], true);
        model.document = None;
        model.log.as_mut().unwrap().active = true;
        frame(&model, vec![], false);
        frame(&model, escape(true), true);
        frame(&model, escape(false), true);
        frame(&model, find(true), false);
        frame(&model, find(false), false);
        model.log.as_mut().unwrap().id = 78;
        frame(&model, vec![], true);
        model.log = None;
        frame(&model, vec![], true);

        // Экономный просмотр использует ту же полосу Find и своё состояние.
        let text: Arc<str> = Arc::from("large needle\n");
        model.large_text = Some(EditorLargeText {
            id: FileId::Live(9),
            stream_generation: 1,
            size: text.len() as u64,
            page: Some(LargeTextPage {
                offset: 0,
                end: text.len() as u64,
                total: text.len() as u64,
                anchor: 0,
                seek: true,
                text,
            }),
            loading: false,
            error: None,
            full_error: None,
        });
        frame(&model, vec![], true);
        frame(&model, find(true), false);
        frame(&model, find(false), false);
        let page = model.large_text.as_mut().unwrap().page.take();
        model.large_text.as_mut().unwrap().loading = true;
        frame(&model, vec![], true);
        model.large_text.as_mut().unwrap().page = page;
        model.large_text.as_mut().unwrap().loading = false;
        frame(&model, vec![], false);
        frame(&model, escape(true), true);
        frame(&model, escape(false), true);
    }

    #[test]
    fn modal_editor_preserves_scroll_selection_and_pending_reveal() {
        use crate::{localization::Localization, presentation::BufferView, workspace::FileId};
        use eframe::egui::{
            Context, Event, Modifiers, OutputCommand, RawInput, UiBuilder, scroll_area::State,
        };
        use msstudio::editor_engine::{EditorBuffer, Selection, TextLimit};

        let context = Context::default();
        let studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(640., 400.));
        let source = (format!("key: {}\n", "x".repeat(130))).repeat(150);
        let buffer = EditorBuffer::new(source, TextLimit::default()).unwrap();
        let document =
            PreviewText::for_engine_snapshot(buffer.view().clone(), std::path::Path::new("x.yml"));
        let selection = Selection { anchor: 0, head: 7 };
        let mut active = EditorDocument {
            folding: None,
            nbt_edit: None,
            epoch: 1,
            id: FileId::Live(7),
            generation: 1,
            editable: true,
            editor_buffer: Some(BufferView {
                revision: buffer.revision(),
                caret_count: 1,
                primary: selection,
                displayed_caret: 7,
            }),
            document,
            caret: (1, 8),
            scroll: Some([90, 530]),
            restore_scroll: true,
            reveal_caret: false,
        };
        let owner = surface::widget_id(active.epoch, active.id, active.generation);
        let normal_id = scroll::state_id("editor-preview", owner);
        let frozen_id = scroll::frozen_state_id("editor-preview");
        let frame = |active: &EditorDocument, enabled: bool, events: Vec<Event>| {
            let mut actions = Vec::new();
            let mut update = None;
            let output = context.run_headless_ui(
                RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let mut render = |ui: &mut Ui| {
                        update = studio.virtual_document(ui, rect, active, true, &mut actions);
                    };
                    if enabled {
                        render(ui)
                    } else {
                        ui.scope_builder(UiBuilder::new().disabled(), render);
                    }
                },
            );
            (actions, update, output)
        };
        for preview in [false, true] {
            if preview {
                active.editor_buffer = None;
            }
            active.restore_scroll = true;
            active.reveal_caret = false;
            let (_, _, output) = frame(&active, true, vec![]);
            output.drop_without_applying_deltas();
            let before = State::load(&context, normal_id).unwrap().clamped_offset();
            assert_eq!(before, vec2(90., 530.));
            active.restore_scroll = false;
            active.reveal_caret = true;
            let (actions, update, output) = frame(
                &active,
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
            output.drop_without_applying_deltas();
            assert_eq!(
                State::load(&context, normal_id).unwrap().clamped_offset(),
                before
            );
            assert_eq!(
                State::load(&context, frozen_id).unwrap().clamped_offset(),
                before
            );
            if let Some(model) = &active.editor_buffer {
                assert_eq!(model.primary, selection);
            }
            let (actions, _, output) = frame(&active, true, vec![]);
            assert!(
                actions
                    .iter()
                    .any(|a| matches!(a,Action::CaretRevealHandled(file) if *file==active.id))
            );
            output.drop_without_applying_deltas();
        }
    }

    #[test]
    fn custom_selection_has_idea_seams_newline_width_and_unmodified_glyph_colors() {
        use crate::{
            localization::Localization, presentation::BufferView, theme::ISLAND_DARK,
            workspace::FileId,
        };
        use eframe::egui::{Context, RawInput, Shape, ViewportId};
        use msstudio::editor_engine::{EditorBuffer, Selection, TextLimit};
        let source = "  plugin-profiling: false\n  connection-throttle: 4000\n  query-plugins: true\n  deprecated-verbose: default\n  shutdown-message: Server closed";
        let anchor = source.find("\n  query-plugins").unwrap();
        let end = source.find("\n  shutdown-message").unwrap();
        let buffer = EditorBuffer::new(source.into(), TextLimit::default()).unwrap();
        let document = PreviewText::for_engine_snapshot(
            buffer.view().clone(),
            std::path::Path::new("test.yml"),
        );
        let doc = EditorDocument {
            folding: None,
            nbt_edit: None,
            epoch: 1,
            id: FileId::Live(7),
            generation: 1,
            editable: true,
            editor_buffer: Some(BufferView {
                revision: buffer.revision(),
                caret_count: 1,
                primary: Selection {
                    anchor: end,
                    head: anchor,
                },
                displayed_caret: anchor,
            }),
            caret: document.line_column(anchor),
            document,
            scroll: None,
            restore_scroll: false,
            reveal_caret: false,
        };
        for scale in [1_f32, 1.25, 2.] {
            let context = Context::default();
            let studio = Studio::demo(&context, Localization::russian(), false, false, false);
            let area = Rect::from_min_size(pos2(0., 0.), vec2(680., 420.));
            let frame = |active: bool| {
                let mut raw = RawInput {
                    screen_rect: Some(area),
                    focused: true,
                    ..Default::default()
                };
                raw.viewports
                    .get_mut(&ViewportId::ROOT)
                    .unwrap()
                    .native_pixels_per_point = Some(scale);
                context.run_headless_ui(raw, |ui| {
                    let _ = studio.virtual_document(ui, area, &doc, active, &mut Vec::new());
                })
            };
            let output = frame(true);
            let fill = color(ISLAND_DARK.editor.selection);
            let meshes = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Mesh(mesh)
                        if mesh.vertices.iter().any(|vertex| vertex.color == fill) =>
                    {
                        Some(mesh)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(meshes.len(), 3);
            let first_width = meshes[0].calc_bounds().width();
            assert!(first_width < 20.);
            let upper = meshes[1].calc_bounds();
            let lower = meshes[2].calc_bounds();
            assert!((upper.bottom() - lower.top()).abs() < 1. / scale);
            let x_at = |mesh: &eframe::egui::epaint::Mesh, y: f32| {
                mesh.vertices
                    .iter()
                    .filter(|vertex| vertex.color == fill && (vertex.pos.y - y).abs() < 0.02)
                    .map(|vertex| vertex.pos.x)
                    .fold(f32::INFINITY, f32::min)
            };
            assert!((x_at(meshes[1], upper.bottom()) - x_at(meshes[2], lower.top())).abs() < 0.02);
            let fg = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Text(text) if text.galley.text().contains("query-plugins") => Some(
                        text.galley
                            .job
                            .sections
                            .iter()
                            .map(|section| section.format.color)
                            .collect::<Vec<_>>(),
                    ),
                    _ => None,
                })
                .unwrap();
            output.drop_without_applying_deltas();
            let inactive = frame(false);
            let inactive_fill = color(ISLAND_DARK.editor.inactive_selection);
            assert!(inactive.shapes.iter().any(|shape|matches!(&shape.shape,Shape::Mesh(mesh) if mesh.vertices.iter().any(|vertex|vertex.color==inactive_fill))));
            assert!(inactive.shapes.iter().any(|shape|matches!(&shape.shape,Shape::Text(text) if text.galley.text().contains("query-plugins") && text.galley.job.sections.iter().map(|section|section.format.color).eq(fg.iter().copied()))));
            inactive.drop_without_applying_deltas();
        }
    }

    #[test]
    fn idle_ime_notifications_and_copy_do_not_restart_the_visible_caret_or_selection() {
        use crate::{localization::Localization, presentation::EditorBatch, theme::ISLAND_DARK};
        use eframe::egui::{Context, Event, ImeEvent, Key, Modifiers, RawInput, Shape};
        use msstudio::editor_engine::Selection;
        let ctx = Context::default();
        ctx.set_os(eframe::egui::os::OperatingSystem::Nix);
        let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
        let source = "alpha: beta\nsecond: gamma\n";
        let (mut workspace, mut document) = test_fixture::editor(source, "test.yml", true);
        test_fixture::select(
            &mut workspace,
            &mut document,
            Selection {
                anchor: 11,
                head: 7,
            },
        );
        let area = Rect::from_min_size(pos2(0., 0.), vec2(680., 420.));
        let frame = |workspace: &mut _, document: &mut EditorDocument, time, active, events| {
            let mut actions = Vec::new();
            let mut update = None;
            let output = ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(area),
                    focused: true,
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let target = EditorBatch {
                        epoch: document.epoch,
                        id: document.id,
                        generation: document.generation,
                        revision: document.editor_buffer.as_ref().unwrap().revision,
                        commands: Vec::new(),
                    };
                    if active && let Some(input) = surface::take_prepaint_input(ui.ctx(), target) {
                        test_fixture::apply(
                            ui.ctx(),
                            workspace,
                            document,
                            Some(Ok(input)),
                            Vec::new(),
                        );
                    }
                    update = studio.virtual_document(ui, area, document, active, &mut actions);
                },
            );
            test_fixture::apply(&ctx, workspace, document, update, actions);
            let caret = output.shapes.iter().any(|shape| matches!(&shape.shape, Shape::Path(path) if path.fill == color(ISLAND_DARK.editor.caret)));
            let selection = |fill| {
                output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        Shape::Mesh(mesh)
                            if mesh
                                .vertices
                                .iter()
                                .any(|vertex| vertex.color == color(fill)) =>
                        {
                            Some(mesh.calc_bounds())
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let active_fill = selection(ISLAND_DARK.editor.selection);
            let inactive_fill = selection(ISLAND_DARK.editor.inactive_selection);
            output.drop_without_applying_deltas();
            (caret, active_fill, inactive_fill)
        };
        let empty = || {
            Event::Ime(ImeEvent::Preedit {
                text: String::new(),
                active_range_chars: Some(0..0),
            })
        };
        let key = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let initial = frame(&mut workspace, &mut document, 10., true, vec![]);
        assert!(initial.0);
        assert!(!initial.1.is_empty());
        for (time, events, visible) in [
            (10.2, vec![empty()], true),
            (10.6, vec![empty()], false),
            (
                10.8,
                vec![Event::Ime(ImeEvent::Commit(String::new()))],
                false,
            ),
            (11.05, vec![empty()], true),
            (11.6, vec![Event::Copy], false),
            (11.65, vec![key(Key::ArrowUp, Modifiers::CTRL)], false),
        ] {
            let next = frame(&mut workspace, &mut document, time, true, events);
            assert_eq!(next.0, visible, "caret at {time}");
            assert_eq!(next.1, initial.1, "selection at {time}");
        }
        let inactive = frame(&mut workspace, &mut document, 11.7, false, vec![]);
        assert!(!inactive.0 && inactive.1.is_empty());
        assert_eq!(inactive.2, initial.1);
        let restored = frame(&mut workspace, &mut document, 11.8, true, vec![]);
        assert!(restored.0);
        assert_eq!(restored.1, initial.1);
        assert_eq!(document.document.text.as_ref(), source);
        let before = frame(&mut workspace, &mut document, 12.4, true, vec![]);
        assert!(!before.0);
        let byte = document.editor_buffer.as_ref().unwrap().displayed_caret;
        let edited = frame(
            &mut workspace,
            &mut document,
            12.5,
            true,
            vec![key(Key::Delete, Modifiers::NONE)],
        );
        assert!(edited.0);
        assert!(edited.1.is_empty());
        assert_eq!(
            document.editor_buffer.as_ref().unwrap().displayed_caret,
            byte
        );
        assert_ne!(document.document.text.as_ref(), source);
        let hidden = frame(&mut workspace, &mut document, 13.1, true, vec![empty()]);
        assert!(!hidden.0);
        let undo = frame(
            &mut workspace,
            &mut document,
            13.2,
            true,
            vec![key(Key::Z, Modifiers::CTRL)],
        );
        assert!(undo.0);
        assert_eq!(document.document.text.as_ref(), source);
    }

    #[test]
    fn multiline_ime_projects_visible_rows_without_persisting_scroll_or_editing_then_escape_restores()
     {
        use crate::{
            localization::Localization,
            presentation::{BufferView, EditorInput},
            workspace::FileId,
        };
        use eframe::egui::{
            Context, Event, ImeEvent, Key, Modifiers, RawInput, Shape, scroll_area::State,
        };
        use msstudio::editor_engine::{EditorBuffer, Selection, TextLimit};

        let context = Context::default();
        let studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let source = format!(
            "{}first old\n{}last tail\n{}",
            "before\n".repeat(20),
            "middle\n".repeat(100),
            "after\n".repeat(200)
        );
        let start = source.find("old").unwrap();
        let end = source.find(" tail").unwrap();
        let buffer = EditorBuffer::new(source.clone(), TextLimit::default()).unwrap();
        let document =
            PreviewText::for_engine_snapshot(buffer.view().clone(), std::path::Path::new("x.txt"));
        let mut active = EditorDocument {
            folding: None,
            nbt_edit: None,
            epoch: 1,
            id: FileId::Live(7),
            generation: 1,
            editable: true,
            editor_buffer: Some(BufferView {
                revision: buffer.revision(),
                caret_count: 1,
                primary: Selection {
                    anchor: start,
                    head: end,
                },
                displayed_caret: end,
            }),
            document,
            caret: (122, 5),
            scroll: Some([0, 400]),
            restore_scroll: true,
            reveal_caret: false,
        };
        let rect = Rect::from_min_size(pos2(20., 50.), vec2(640., 390.));
        let owner = surface::widget_id(active.epoch, active.id, active.generation);
        let source_scroll = scroll::state_id("editor-preview", owner);
        let ime_scroll = scroll::state_id("editor-ime-projection", Id::unique("active-editor-ime"));
        let frame = |active: &EditorDocument, events: Vec<Event>| {
            let mut actions = Vec::new();
            let mut response = None;
            let output = context.run_headless_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(800., 500.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    response = studio.virtual_document(ui, rect, active, true, &mut actions);
                },
            );
            (actions, response, output)
        };
        let (_, _, output) = frame(&active, vec![]);
        output.drop_without_applying_deltas();
        assert_eq!(
            State::load(&context, source_scroll)
                .unwrap()
                .clamped_offset()
                .y,
            400.
        );
        active.restore_scroll = false;
        let (actions, response, output) = frame(
            &active,
            vec![Event::Ime(ImeEvent::Preedit {
                text: "甲\n🐈\n字".into(),
                active_range_chars: Some(2..2),
            })],
        );
        assert!(matches!(
            response.and_then(Result::ok).unwrap().commands.as_slice(),
            [EditorInput::EndTyping]
        ));
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::SetEditorScroll(..)))
        );
        assert_eq!(
            State::load(&context, source_scroll)
                .unwrap()
                .clamped_offset()
                .y,
            400.
        );
        assert!(
            State::load(&context, ime_scroll)
                .unwrap()
                .clamped_offset()
                .y
                < 1000.
        );
        let texts = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(texts.contains(&"first 甲") && texts.contains(&"🐈") && texts.contains(&"字 tail"));
        assert!(!texts.contains(&"middle"));
        let caret = output.platform_output.ime.as_ref().unwrap().cursor_rect;
        assert!(rect.contains(caret.center()));
        output.drop_without_applying_deltas();
        let initial_ime = State::load(&context, ime_scroll).unwrap().clamped_offset();
        let (actions, _, output) = frame(
            &active,
            vec![
                Event::PointerMoved(rect.center()),
                Event::MouseWheel {
                    unit: eframe::egui::MouseWheelUnit::Point,
                    delta: vec2(0., -80.),
                    modifiers: Modifiers::NONE,
                    source: eframe::egui::MouseWheelSource::Wheel,
                    phase: eframe::egui::TouchPhase::Move,
                },
            ],
        );
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::SetEditorScroll(..)))
        );
        assert_eq!(
            State::load(&context, source_scroll)
                .unwrap()
                .clamped_offset()
                .y,
            400.
        );
        assert_ne!(
            State::load(&context, ime_scroll).unwrap().clamped_offset(),
            initial_ime
        );
        output.drop_without_applying_deltas();

        let (actions, response, output) = frame(
            &active,
            vec![Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(response.is_none());
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::SetEditorScroll(..)))
        );
        output.drop_without_applying_deltas();
        for _ in 0..5 {
            let (actions, response, output) = frame(&active, vec![]);
            assert!(response.is_none());
            assert!(
                !actions
                    .iter()
                    .any(|a| matches!(a, Action::SetEditorScroll(..)))
            );
            output.drop_without_applying_deltas();
        }
        assert_eq!(
            State::load(&context, source_scroll)
                .unwrap()
                .clamped_offset()
                .y,
            400.
        );
        assert_eq!(&*active.document.text, source.as_str());
        assert_eq!(
            active.editor_buffer.as_ref().unwrap().primary,
            Selection {
                anchor: start,
                head: end
            }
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
                .run_headless_ui(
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
                let output = context.run_headless_ui(input, |ui| {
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
}
