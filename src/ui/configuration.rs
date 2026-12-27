//! Тематическая форма настроек сборки; только представление и Action.
use eframe::egui::{
    Align, Button, Checkbox, ComboBox, DragValue, Label, Layout, Margin, Rect, Response, RichText,
    ScrollArea, Sense, TextWrapMode, Ui, pos2, vec2,
};

use super::{
    Studio,
    scroll::{self, IslandScrollArea, panel_bottom_margin},
    tool_windows::Heading,
    widgets::{header_divider, section, text_width},
};
use crate::{
    localization::Key,
    presentation::{
        Action, ConfigurationChange, ConfigurationFieldRow, ConfigurationFieldSpec,
        ConfigurationModel, ConfigurationValue, ConfigurationValueKind, Control, Icon, PanelId,
    },
    theme::metrics,
};

const INSET: i8 = 12;
const ROW_HEIGHT: f32 = 28.;
const VERTICAL_STEP: f32 = 8.;
const CONTROL_WIDTH: f32 = 136.;

impl Studio {
    pub(super) fn configuration_panel(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &ConfigurationModel,
        actions: &mut Vec<Action>,
    ) {
        let mut pane = section(ui, "configuration-pane", rect, Layout::top_down(Align::Min));
        let header = self.tool_window_heading(
            &mut pane,
            rect,
            Heading {
                title: self.localization.text(Key::ConfigurationTitle),
                hide: Control {
                    label: Key::ConfigurationHide,
                    icon: Icon::HideToolWindow,
                    action: Action::HidePanel(PanelId::Configuration),
                    enabled: true,
                    selected: false,
                    active: false,
                },
                focus: Action::FocusPanel(PanelId::Configuration),
                maximize: Action::TogglePanelMaximized(PanelId::Configuration),
                active: model.active,
                title_width: None,
            },
            actions,
        );
        header_divider(&pane, header, self.palette);
        let body = rect.with_min_y(header.bottom());
        // При экстремальном сжатии остаётся заголовок; у невидимых
        // элементов формы не создаём активных hit-областей.
        if body.width()
            < INSET as f32 * 2. + metrics::SCROLLBAR_WIDTH + metrics::SCROLLBAR_EDGE_INSET + 40.
            || !body.is_positive()
        {
            return;
        }
        let body = self.configuration_groups(&mut pane, body, model, actions);
        if !body.is_positive() {
            return;
        }
        let area = ScrollArea::vertical()
            .min_scrolled_height(0.)
            .auto_shrink([false, false])
            .content_margin(Margin {
                left: INSET,
                right: INSET + metrics::SCROLLBAR_WIDTH as i8 + metrics::SCROLLBAR_EDGE_INSET as i8,
                top: VERTICAL_STEP as i8,
                ..panel_bottom_margin()
            });
        let owner = (model.root, model.selected);
        let (mut content, area) = scroll::section(
            &mut pane,
            "configuration-content",
            owner,
            body,
            Layout::top_down(Align::Min),
            area,
            None,
        );
        area.show_island(&mut content, |ui| {
            ui.spacing_mut().item_spacing = vec2(VERTICAL_STEP, VERTICAL_STEP);
            ui.spacing_mut().interact_size.y = ROW_HEIGHT;
            if let Some(notice) = model.notice {
                self.configuration_note(ui, notice);
            } else if model.loading {
                self.configuration_note(ui, Key::ConfigurationUpdating);
            }
            self.configuration_fields(ui, model, actions);
        });
    }

    /// Выбор раздела остаётся сверху при прокрутке полей. Узкая панель
    /// использует тот же набор действий через компактный выпадающий список.
    fn configuration_groups(
        &self,
        pane: &mut Ui,
        body: Rect,
        model: &ConfigurationModel,
        actions: &mut Vec<Action>,
    ) -> Rect {
        let inset = f32::from(INSET);
        let mut top = body.top() + VERTICAL_STEP;
        let width =
            body.width() - 2. * inset - metrics::SCROLLBAR_WIDTH - metrics::SCROLLBAR_EDGE_INSET;
        if let Some(name) = &model.root_name
            && body.bottom() - top >= ROW_HEIGHT
        {
            let rect = Rect::from_min_size(pos2(body.left() + inset, top), vec2(width, ROW_HEIGHT));
            let mut name_ui = section(
                pane,
                ("configuration-root", model.root),
                rect,
                Layout::left_to_right(Align::Center),
            );
            name_ui
                .add(Label::new(RichText::new(name).weak().size(metrics::SMALL_SIZE)).truncate())
                .on_hover_text(name);
            top = rect.bottom() + VERTICAL_STEP;
        }
        if !model.groups.is_empty() {
            if body.bottom() - top < ROW_HEIGHT {
                return body.with_min_y(body.bottom());
            }
            let rect = Rect::from_min_size(pos2(body.left() + inset, top), vec2(width, ROW_HEIGHT));
            // Смена сборки/выбранного раздела не переносит открытый popup.
            let mut groups = section(
                pane,
                ("configuration-groups", model.root, model.selected),
                rect,
                Layout::left_to_right(Align::Center),
            );
            groups.spacing_mut().item_spacing.x = VERTICAL_STEP;
            groups.spacing_mut().interact_size.y = ROW_HEIGHT;
            let padding = 2. * groups.spacing().button_padding.x + 4.;
            let required = model
                .groups
                .iter()
                .map(|row| {
                    text_width(
                        groups.painter(),
                        self.localization.text(row.group.label()),
                        metrics::BODY_SIZE,
                    ) + padding
                })
                .sum::<f32>()
                + VERTICAL_STEP * model.groups.len().saturating_sub(1) as f32;
            if required <= width {
                for row in &model.groups {
                    groups.push_id(row.group, |ui| {
                        let label = self.localization.text(row.group.label());
                        let response = ui.add(
                            Button::new(RichText::new(label).size(metrics::BODY_SIZE))
                                .selected(row.selected)
                                .min_size(vec2(0., ROW_HEIGHT)),
                        );
                        if response.clicked() {
                            actions.push(row.action);
                        } else if response.has_focus() && !model.active {
                            actions.push(Action::FocusPanel(PanelId::Configuration));
                        }
                    });
                }
            } else {
                let selected = model.selected.map_or(
                    self.localization.text(Key::ConfigurationChooseFile),
                    |group| self.localization.text(group.label()),
                );
                let response = ComboBox::from_id_salt("group-selector")
                    .width(width)
                    .truncate()
                    .selected_text(selected)
                    .show_ui(&mut groups, |ui| {
                        for row in &model.groups {
                            if ui
                                .selectable_label(
                                    row.selected,
                                    self.localization.text(row.group.label()),
                                )
                                .clicked()
                            {
                                actions.push(row.action);
                            }
                        }
                    });
                if (response.response.clicked() || response.response.has_focus()) && !model.active {
                    actions.push(Action::FocusPanel(PanelId::Configuration));
                }
                response.response.on_hover_text(selected);
            }
            top = rect.bottom() + VERTICAL_STEP;
        }
        body.with_min_y(top.min(body.bottom()))
    }

    fn configuration_note(&self, ui: &mut Ui, key: Key) {
        ui.add(
            Label::new(
                RichText::new(self.localization.text(key))
                    .size(metrics::SMALL_SIZE)
                    .weak(),
            )
            .wrap(),
        );
    }

    fn configuration_fields(
        &self,
        ui: &mut Ui,
        model: &ConfigurationModel,
        actions: &mut Vec<Action>,
    ) {
        if model.fields.is_empty() {
            return;
        }
        // Подписи небулевых полей используют общую левую колонку.
        // Булевы поля — одна штатная checkbox-строка с кликабельным текстом.
        let width = ui.available_width().max(0.);
        let gap = ui.spacing().item_spacing.x;
        let longest = model
            .fields
            .iter()
            .filter_map(|field| {
                let spec = field.kind.fields().get(usize::from(field.index))?;
                (!matches!(spec.kind, ConfigurationValueKind::Bool)).then(|| {
                    text_width(
                        ui.painter(),
                        self.localization.text(spec.label),
                        metrics::BODY_SIZE,
                    )
                })
            })
            .fold(0., f32::max);
        let wide = width >= 360. && longest + CONTROL_WIDTH + gap <= width;
        for field in &model.fields {
            let Some(spec) = field.kind.fields().get(usize::from(field.index)) else {
                continue;
            };
            ui.push_id((field.kind, field.index), |ui| {
                let (next, owns) = if matches!(spec.kind, ConfigurationValueKind::Bool) {
                    self.configuration_control(ui, spec, field, field.target.is_some(), width)
                } else if wide {
                    let (row, _) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::hover());
                    let label = row.with_max_x(row.right() - CONTROL_WIDTH - gap);
                    let mut label_ui =
                        section(ui, "label", label, Layout::left_to_right(Align::Center));
                    self.configuration_label(&mut label_ui, spec, field);
                    let control = row.with_min_x(label.right() + gap);
                    let mut control_ui =
                        section(ui, "control", control, Layout::left_to_right(Align::Center));
                    self.configuration_control(
                        &mut control_ui,
                        spec,
                        field,
                        field.target.is_some(),
                        CONTROL_WIDTH,
                    )
                } else {
                    self.configuration_label(ui, spec, field);
                    self.configuration_control(
                        ui,
                        spec,
                        field,
                        field.target.is_some(),
                        ui.available_width(),
                    )
                };
                if owns && !model.active {
                    actions.push(Action::FocusPanel(PanelId::Configuration));
                }
                if let (Some(target), Some(value)) = (field.target, next) {
                    actions.push(Action::SetConfiguration(ConfigurationChange::new(
                        target,
                        field.index,
                        value,
                    )));
                }
            });
        }
        self.configuration_note(ui, Key::ConfigurationHint);
    }

    fn configuration_label(
        &self,
        ui: &mut Ui,
        spec: &ConfigurationFieldSpec,
        field: &ConfigurationFieldRow,
    ) {
        let label =
            Label::new(RichText::new(self.localization.text(spec.label)).size(metrics::BODY_SIZE));
        let response = ui.add(label.wrap());
        self.configuration_tooltip(response, spec, field);
    }

    fn configuration_tooltip(
        &self,
        response: Response,
        spec: &ConfigurationFieldSpec,
        field: &ConfigurationFieldRow,
    ) {
        let hint = |ui: &mut Ui| {
            ui.weak(field.kind.path());
            ui.weak(spec.path.join("."));
            match spec.label {
                Key::ConfigurationOnlineMode => {
                    ui.label(self.localization.text(Key::ConfigurationOnlineModeHelp));
                }
                Key::ConfigurationBungeecord => {
                    ui.label(self.localization.text(Key::ConfigurationBungeecordHelp));
                }
                _ => {}
            }
        };
        if response.enabled() {
            response.on_hover_ui(hint);
        } else {
            response.on_disabled_hover_ui(hint);
        }
    }

    fn configuration_control(
        &self,
        ui: &mut Ui,
        spec: &ConfigurationFieldSpec,
        field: &ConfigurationFieldRow,
        editable: bool,
        width: f32,
    ) -> (Option<ConfigurationValue>, bool) {
        if width < 40. {
            return (None, false);
        }
        ui.add_enabled_ui(editable, |ui| match (spec.kind, field.value) {
            (ConfigurationValueKind::Bool, ConfigurationValue::Bool(mut value)) => {
                ui.style_mut().wrap_mode = Some(TextWrapMode::Wrap);
                let response = ui.add(Checkbox::new(
                    &mut value,
                    RichText::new(self.localization.text(spec.label)).size(metrics::BODY_SIZE),
                ));
                let next = response
                    .changed()
                    .then_some(ConfigurationValue::Bool(value));
                let owns = response.clicked() || response.has_focus() || response.changed();
                self.configuration_tooltip(response, spec, field);
                (next, owns)
            }
            (
                ConfigurationValueKind::Integer { min, max },
                ConfigurationValue::Integer(mut value),
            ) => {
                let response = ui.add_sized(
                    vec2(width, ROW_HEIGHT),
                    DragValue::new(&mut value)
                        .range(min..=max)
                        .update_while_editing(false),
                );
                let next = response
                    .changed()
                    .then_some(ConfigurationValue::Integer(value));
                let owns = response.clicked() || response.has_focus() || response.changed();
                self.configuration_tooltip(response, spec, field);
                (next, owns)
            }
            (ConfigurationValueKind::Choice(choices), ConfigurationValue::Choice(current)) => {
                let Some(choice) = choices.get(usize::from(current)) else {
                    return (None, false);
                };
                let selected = self.localization.text(choice.label);
                let response = ComboBox::from_id_salt("choice")
                    .width(width)
                    .truncate()
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        let mut next = None;
                        for (i, choice) in choices.iter().enumerate() {
                            let index = i as u8;
                            if ui
                                .selectable_label(
                                    index == current,
                                    self.localization.text(choice.label),
                                )
                                .clicked()
                                && index != current
                            {
                                next = Some(ConfigurationValue::Choice(index));
                            }
                        }
                        next
                    });
                let owns = response.response.clicked() || response.response.has_focus();
                self.configuration_tooltip(response.response, spec, field);
                let next = response.inner.flatten();
                (next, owns || next.is_some())
            }
            _ => (None, false),
        })
        .inner
    }
}
