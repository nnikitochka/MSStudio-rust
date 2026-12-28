//! Прокручиваемые тематические вкладки над независимой формой настроек.

use eframe::egui::{Id, Rect, Ui};
#[cfg(test)]
use eframe::egui::{Sense, vec2};
use msstudio::projects::ServerRootId;

use crate::{
    localization::Localization,
    presentation::{Action, ConfigurationGroup, ConfigurationModel, PanelId},
    theme::Palette,
};

use super::super::scroll::tabs;

const ROLE: &str = "configuration-groups";

#[derive(Clone, Copy, PartialEq)]
struct RevealKey {
    root: Option<ServerRootId>,
    selected: Option<ConfigurationGroup>,
    groups: u8,
    physical_width: f32,
    scale: f32,
}

fn reveal_selection(ui: &Ui, model: &ConfigurationModel, rect: Rect) -> bool {
    if !ui.is_enabled() {
        return false;
    }
    let scale = ui.pixels_per_point();
    let key = RevealKey {
        root: model.root,
        selected: model.selected,
        groups: model
            .groups
            .iter()
            .fold(0, |mask, row| mask | (1 << row.group as u8)),
        physical_width: (rect.width() * scale).round(),
        scale,
    };
    ui.ctx().data_mut(|data| {
        let id = Id::unique("configuration-groups-last-selection");
        let previous = data.get_temp::<RevealKey>(id);
        if let Some(previous) = previous.filter(|previous| previous.root != key.root) {
            tabs::clear(data, ROLE, previous.root);
        }
        data.insert_temp(id, key);
        previous != Some(key)
    })
}

pub(super) fn show(
    pane: &mut Ui,
    body: Rect,
    model: &ConfigurationModel,
    localization: Localization,
    palette: &Palette,
    actions: &mut Vec<Action>,
) -> Rect {
    if model.groups.is_empty() {
        return body;
    }
    let Some(header) = tabs::label_header(pane, body) else {
        return body.with_min_y(body.bottom());
    };
    let reveal = reveal_selection(pane, model, header);
    tabs::LabelStrip {
        role: ROLE,
        header,
        palette,
        active: model.active,
        reveal,
    }
    .show(
        pane,
        model.root,
        model.groups.iter().map(|row| {
            (
                row.group,
                localization.text(row.group.label()),
                row.selected,
            )
        }),
        |group, clicked| {
            if clicked {
                if let Some(row) = model.groups.iter().find(|row| row.group == group) {
                    actions.push(row.action);
                }
            } else {
                actions.push(Action::FocusPanel(PanelId::Configuration));
            }
        },
    );
    body.with_min_y(header.bottom())
}

#[cfg(test)]
mod tests;
