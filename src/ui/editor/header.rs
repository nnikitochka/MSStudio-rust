//! Действия шапки получают собственные слоты до расчёта ширины ленты вкладок.
use eframe::egui::{Align, Button, Color32, Id, Layout, Rect, Response, TextStyle, Ui, vec2};

use super::{Studio, markdown, section, surface};
use crate::ui::keymap;
use crate::{
    localization::{Key, Localization},
    presentation::{Action, EditorDocument, EditorModel, EditorNbtEdit},
    theme::metrics,
    workspace::FileId,
};
use msstudio::keymap::ActionId;

const INSET: f32 = 4.;
const GAP: f32 = 4.;
const BUTTON_HEIGHT: f32 = 24.;
const MIN_TAB_LANE: f32 = 75.;

#[derive(Clone, Copy)]
enum Command {
    Markdown { owner: Id, mode: markdown::Mode },
    Economic(FileId),
    Save(FileId),
}

#[derive(Clone, Copy)]
struct Control {
    command: Command,
    label: Key,
    short: Key,
    enabled: bool,
    selected: Option<bool>,
    notice: Option<Key>,
}

fn save_hint(ui: &Ui, localization: Localization) -> String {
    let shortcut = keymap::label(ui.ctx(), ActionId::SaveNbt);
    let prefix = if shortcut.is_empty() {
        String::new()
    } else {
        format!("{shortcut} — ")
    };
    localization
        .text(Key::NbtEditExplicit)
        .replace("{prefix}", &prefix)
}

impl Control {
    fn draw(self, ui: &mut Ui, localization: Localization, short: bool, width: f32) -> Response {
        let label = localization.text(self.label);
        let mut button =
            Button::new(localization.text(if short { self.short } else { self.label }));
        if let Some(selected) = self.selected {
            button = button.selected(selected).frame_when_inactive(selected);
        }
        let response = ui
            .add_enabled(
                self.enabled,
                button.truncate().min_size(vec2(width, BUTTON_HEIGHT)),
            )
            .accessible_name(label)
            .on_hover_text(label);
        if let Some(notice) = self.notice {
            if notice == Key::NbtEditExplicit {
                response.on_disabled_hover_text(save_hint(ui, localization))
            } else {
                response.on_disabled_hover_text(localization.text(notice))
            }
        } else {
            response
        }
    }

    fn width(self, ui: &Ui, localization: Localization, short: bool) -> f32 {
        if short && matches!(self.command, Command::Markdown { .. }) {
            // При переключении ширина ленты не зависит от того, какая надпись показана.
            return button_width(ui, localization.text(Key::MarkdownSourceShort))
                .max(button_width(ui, localization.text(Key::MarkdownLiveShort)));
        }
        button_width(
            ui,
            localization.text(if short { self.short } else { self.label }),
        )
    }

    fn dispatch(self, ui: &Ui, actions: &mut Vec<Action>) -> bool {
        match self.command {
            Command::Markdown { owner, mode } => {
                if markdown::mode(ui.ctx(), owner) == mode {
                    return false;
                }
                markdown::set_mode(ui.ctx(), owner, mode);
                surface::invalidate_composition(ui.ctx(), owner);
                surface::release_inactive_in_context(ui.ctx());
                actions.push(Action::FocusEditor);
                ui.ctx().request_repaint();
                true
            }
            Command::Economic(id) => {
                actions.push(Action::OpenEconomicFile(id));
                true
            }
            Command::Save(id) => {
                actions.push(Action::FocusEditor);
                actions.push(Action::SaveNbt(id));
                // Команда сохранения не меняет режим поверхности.
                false
            }
        }
    }
}

enum Arrangement {
    Direct { short: bool },
    Menu,
}

pub(super) struct Strip {
    full: [Option<Control>; 3],
    compact: [Option<Control>; 3],
    arrangement: Arrangement,
    area: Rect,
    nbt_notice: Option<Key>,
}

impl Strip {
    pub(super) fn new(
        ui: &Ui,
        header: Rect,
        model: &EditorModel,
        localization: Localization,
    ) -> Self {
        let mut full = [None; 3];
        let mut compact = [None; 3];
        let mut nbt_notice = None;
        if model.log.as_ref().is_none_or(|log| !log.active) {
            if let Some(document) = model.document.as_ref().filter(|document| {
                document.document.is_markdown() && document.editor_buffer.is_some()
            }) {
                let owner = surface::widget_id(document.epoch, document.id, document.generation);
                let current = markdown::mode(ui.ctx(), owner);
                for (i, (mode, label, short)) in [
                    (
                        markdown::Mode::Source,
                        Key::MarkdownSource,
                        Key::MarkdownSourceShort,
                    ),
                    (
                        markdown::Mode::Live,
                        Key::MarkdownLive,
                        Key::MarkdownLiveShort,
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    let control = Control {
                        command: Command::Markdown { owner, mode },
                        label,
                        short,
                        enabled: true,
                        selected: Some(current == mode),
                        notice: None,
                    };
                    full[i] = Some(control);
                    if current != mode {
                        compact[0] = Some(Control {
                            selected: None,
                            ..control
                        });
                    }
                }
            }
            let trailing = if let Some((id, can_switch)) = model.full_mode {
                Some(Control {
                    command: Command::Economic(id),
                    label: Key::LargeTextEconomic,
                    short: Key::LargeTextEconomicShort,
                    enabled: can_switch,
                    selected: None,
                    notice: (!can_switch).then_some(Key::LargeTextEconomicPending),
                })
            } else {
                visible_save(model).map(|(document, edit)| {
                    nbt_notice = edit.notice;
                    Control {
                        command: Command::Save(document.id),
                        label: Key::NbtSave,
                        short: Key::NbtSave,
                        enabled: document.editable && edit.can_save,
                        selected: None,
                        notice: edit
                            .notice
                            .or(edit.saving.then_some(Key::NbtSaving))
                            .or(Some(Key::NbtEditExplicit)),
                    }
                })
            };
            full[2] = trailing;
            compact[2] = trailing;
        }

        let budget = (header.width() - MIN_TAB_LANE).max(0.);
        let preferred = width(ui, localization, &full, false, nbt_notice);
        let compact_width = width(ui, localization, &compact, true, nbt_notice);
        let (width, arrangement) = if preferred <= budget {
            (preferred, Arrangement::Direct { short: false })
        } else if compact_width <= budget {
            (compact_width, Arrangement::Direct { short: true })
        } else {
            (
                (button_width(ui, "⋯") + 2. * INSET).min(header.width().max(0.)),
                Arrangement::Menu,
            )
        };
        let area = header.with_min_x(header.right() - width);
        Self {
            full,
            compact,
            arrangement,
            area,
            nbt_notice,
        }
    }

    pub(super) fn tabs(&self, header: Rect) -> Rect {
        header.with_max_x(self.area.left())
    }

    pub(super) fn show(self, studio: &Studio, ui: &mut Ui, actions: &mut Vec<Action>) -> bool {
        let area = self.area.shrink2(vec2(INSET, 0.));
        if !area.is_positive() {
            return false;
        }
        let localization = studio.localization;
        let mut ui = section(
            ui,
            "editor-header-controls",
            area,
            Layout::left_to_right(Align::Center),
        );
        ui.spacing_mut().item_spacing.x = GAP;
        let mut changed = false;
        match self.arrangement {
            Arrangement::Direct { short } => {
                let controls = if short { self.compact } else { self.full };
                for (index, control) in controls.into_iter().enumerate() {
                    let Some(control) = control else { continue };
                    let width = control.width(&ui, localization, short);
                    let response = ui
                        .push_id(index, |ui| control.draw(ui, localization, short, width))
                        .inner;
                    let response = if matches!(control.command, Command::Save(_)) {
                        response.on_hover_text(save_hint(&ui, localization))
                    } else {
                        response
                    };
                    if response.clicked() {
                        changed |= control.dispatch(&ui, actions);
                    }
                }
                if let Some(notice) = self.nbt_notice {
                    ui.colored_label(super::color(studio.palette.warning), "!")
                        .on_hover_text(localization.text(notice));
                }
            }
            Arrangement::Menu => {
                let name = localization.text(Key::EditorHeaderActions);
                ui.menu_button("⋯", |ui| {
                    for control in self.full.into_iter().flatten() {
                        let label = localization.text(control.label);
                        let button = if let Some(selected) = control.selected {
                            Button::selectable(selected, label)
                        } else {
                            Button::new(label)
                        };
                        let response = ui.add_enabled(control.enabled, button);
                        let response = match control.notice {
                            Some(Key::NbtEditExplicit) => {
                                let hint = save_hint(ui, localization);
                                if control.enabled {
                                    response.on_hover_text(hint)
                                } else {
                                    response.on_disabled_hover_text(hint)
                                }
                            }
                            Some(notice) => {
                                response.on_disabled_hover_text(localization.text(notice))
                            }
                            None => response,
                        };
                        if response.clicked() {
                            changed |= control.dispatch(ui, actions);
                            ui.close();
                        }
                    }
                    if let Some(notice) = self.nbt_notice {
                        ui.colored_label(
                            super::color(studio.palette.warning),
                            localization.text(notice),
                        );
                    }
                })
                .response
                .accessible_name(name)
                .on_hover_text(name);
            }
        }
        changed
    }
}

fn visible_save(model: &EditorModel) -> Option<(&EditorDocument, &EditorNbtEdit)> {
    let document = model.document.as_ref()?;
    let edit = document.nbt_edit.as_ref()?;
    (edit.saving
        || edit.notice.is_some()
        || model
            .tabs
            .iter()
            .any(|tab| tab.id == document.id && tab.dirty))
    .then_some((document, edit))
}

fn width(
    ui: &Ui,
    localization: Localization,
    controls: &[Option<Control>],
    compact: bool,
    notice: Option<Key>,
) -> f32 {
    let buttons = controls.iter().flatten();
    let count = buttons.clone().count();
    if count == 0 {
        return 0.;
    }
    let notice_width = if notice.is_some() {
        super::text_width(ui.painter(), "!", metrics::BODY_SIZE).ceil() + GAP
    } else {
        0.
    };
    2. * INSET
        + (count - 1) as f32 * GAP
        + buttons
            .map(|button| button.width(ui, localization, compact))
            .sum::<f32>()
        + notice_width
}

fn button_width(ui: &Ui, label: &str) -> f32 {
    let font = TextStyle::Body.resolve(ui.style());
    let width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, Color32::WHITE)
        .size()
        .x;
    // Размер надписи и шрифт взяты из того же стиля, что и у кнопки.
    // Два дополнительных пункта учитывают округление рамки в egui.
    (width + 2. * ui.spacing().button_padding.x + 2.).ceil()
}

#[cfg(test)]
mod tests;
