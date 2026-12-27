//! Правая форма основных конфигов; только представление и Action.
use eframe::egui::{
    Align, Button, Checkbox, ComboBox, DragValue, Label, Layout, Margin, Rect, RichText,
    ScrollArea, Ui, vec2,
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
        Action, ConfigurationChange, ConfigurationDocumentModel, ConfigurationFieldRow,
        ConfigurationFieldSpec, ConfigurationModel, ConfigurationValue, ConfigurationValueKind,
        Control, Icon, PanelId,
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
        let area = ScrollArea::vertical()
            .min_scrolled_height(0.)
            .auto_shrink([false, false])
            .content_margin(Margin {
                left: INSET,
                right: INSET + metrics::SCROLLBAR_WIDTH as i8 + metrics::SCROLLBAR_EDGE_INSET as i8,
                top: VERTICAL_STEP as i8,
                ..panel_bottom_margin()
            });
        let owner = (
            model.root,
            model.document.as_ref().map(|document| document.file),
        );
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
            if let Some(name) = &model.root_name {
                ui.add(Label::new(RichText::new(name).weak().size(metrics::SMALL_SIZE)).truncate())
                    .on_hover_text(name);
            }
            for file in &model.files {
                let response = ui
                    .add_enabled(
                        !model.opening,
                        Button::new(
                            RichText::new(file.kind.path())
                                .strong()
                                .size(metrics::BODY_SIZE),
                        )
                        .selected(file.selected)
                        .truncate()
                        .min_size(vec2(ui.available_width().max(0.), ROW_HEIGHT)),
                    )
                    .on_hover_text(file.kind.path());
                if response.clicked() {
                    actions.push(file.action);
                }
            }
            if let Some(notice) = model.notice {
                self.configuration_note(ui, notice);
            }
            if let Some(document) = &model.document {
                ui.separator();
                ui.push_id((model.root, document.file), |ui| {
                    self.configuration_document(ui, document, model.active, actions);
                });
            }
        });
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

    fn configuration_document(
        &self,
        ui: &mut Ui,
        document: &ConfigurationDocumentModel,
        active: bool,
        actions: &mut Vec<Action>,
    ) {
        // При меньшей ширине — общая вертикальная ось. Две колонки
        // включаются только если целиком помещаются ВСЕ подписи.
        let width = ui.available_width().max(0.);
        let gap = ui.spacing().item_spacing.x;
        let longest = document
            .kind
            .fields()
            .iter()
            .map(|spec| {
                text_width(
                    ui.painter(),
                    self.localization.text(spec.label),
                    metrics::BODY_SIZE,
                )
            })
            .fold(0., f32::max);
        let wide = width >= 360. && longest + CONTROL_WIDTH + gap <= width;
        for field in &document.fields {
            let spec = &document.kind.fields()[usize::from(field.index)];
            ui.push_id(field.index, |ui| {
                let (next, owns) = if wide {
                    ui.horizontal(|ui| {
                        self.configuration_label(ui, spec, Some(width - CONTROL_WIDTH - gap));
                        self.configuration_control(
                            ui,
                            spec,
                            field,
                            document.target.is_some(),
                            CONTROL_WIDTH,
                        )
                    })
                    .inner
                } else {
                    self.configuration_label(ui, spec, None);
                    self.configuration_control(
                        ui,
                        spec,
                        field,
                        document.target.is_some(),
                        ui.available_width(),
                    )
                };
                if owns && !active {
                    actions.push(Action::FocusPanel(PanelId::Configuration));
                }
                if let (Some(target), Some(value)) = (document.target, next) {
                    actions.push(Action::SetConfiguration(ConfigurationChange {
                        target,
                        field: field.index,
                        value,
                    }));
                }
            });
        }
        if let Some(notice) = document.notice {
            self.configuration_note(ui, notice);
        }
        self.configuration_note(ui, Key::ConfigurationHint);
    }

    fn configuration_label(&self, ui: &mut Ui, spec: &ConfigurationFieldSpec, width: Option<f32>) {
        let label =
            Label::new(RichText::new(self.localization.text(spec.label)).size(metrics::BODY_SIZE));
        let response = if let Some(width) = width {
            ui.add_sized(
                vec2(width.max(0.), ROW_HEIGHT),
                label.halign(Align::Min).truncate(),
            )
        } else {
            ui.add(label.wrap())
        };
        response.on_hover_ui(|ui| {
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
        });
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
                let response = ui.add(Checkbox::without_text(&mut value));
                (
                    response
                        .changed()
                        .then_some(ConfigurationValue::Bool(value)),
                    response.clicked() || response.has_focus() || response.changed(),
                )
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
                (
                    response
                        .changed()
                        .then_some(ConfigurationValue::Integer(value)),
                    response.clicked() || response.has_focus() || response.changed(),
                )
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
                response.response.on_hover_text(selected);
                let next = response.inner.flatten();
                (next, owns || next.is_some())
            }
            _ => (None, false),
        })
        .inner
    }
}
