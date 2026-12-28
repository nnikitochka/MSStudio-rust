//! Стиль меню Project View локален: остальным popup редактора не передаётся.
use eframe::egui::{
    Align, Context, Id, Layout, Margin, Popup, PopupCloseBehavior, PopupKind, Pos2, Response,
    Style, Ui,
    containers::menu::{MenuConfig, SubMenu},
};

use super::super::{
    Studio,
    action_popup::{
        MenuRow, Trailing, command_width, idea_menu_style, limit_width, row, separator,
    },
};
use crate::{
    localization::Key,
    presentation::{
        Action, ContextCommand, FilePathKind, ProjectMenuEntry, ProjectRow, TreePathPicker,
        project_row_menu,
    },
    theme::metrics,
};

const PICKER_ANCHOR: &str = "project-copy-path-anchor";
const PICKER_FOCUSED: &str = "project-copy-path-initial-focus";

pub(in crate::ui) fn clear_picker_anchor(ctx: &Context) {
    ctx.data_mut(|data| {
        data.remove::<Pos2>(Id::unique(PICKER_ANCHOR));
        data.remove::<bool>(Id::unique(PICKER_FOCUSED));
    });
}

fn path_picker_style(style: &mut Style) {
    idea_menu_style(style);
    style.spacing.menu_margin = Margin::symmetric(
        metrics::PROJECT_MENU_OUTER_X,
        metrics::PROJECT_PATH_PICKER_OUTER_Y,
    );
}

fn command_shortcut(ui: &Ui, command: &ContextCommand) -> Option<String> {
    command
        .shortcut
        .map(|id| crate::ui::keymap::label(ui.ctx(), id))
        .filter(|label| !label.is_empty())
        .or_else(|| (command.label == Key::TreeOpen).then(|| "Enter".to_owned()))
}

impl Studio {
    fn idea_command(
        &self,
        ui: &mut Ui,
        width: f32,
        command: ContextCommand,
        actions: &mut Vec<Action>,
    ) -> bool {
        let shortcut = command_shortcut(ui, &command);
        let response = row(
            ui,
            self.palette,
            width,
            MenuRow {
                label: self.localization.text(command.label),
                icon: command.icon,
                enabled: command.enabled,
                trailing: shortcut
                    .as_deref()
                    .map_or(Trailing::None, Trailing::Shortcut),
            },
        );
        if command.enabled && response.clicked() {
            actions.push(command.action);
            ui.close();
            true
        } else {
            false
        }
    }

    pub(super) fn project_context_menu(
        &self,
        response: &Response,
        model: &ProjectRow,
        actions: &mut Vec<Action>,
    ) {
        if response.secondary_clicked() {
            response.request_focus();
        }
        Popup::context_menu(response)
            .style(idea_menu_style)
            .show(|ui| {
                self.project_menu_entries(ui, project_row_menu(&self.presentation, model), actions);
            });
    }

    fn project_menu_entries(
        &self,
        ui: &mut Ui,
        entries: Vec<ProjectMenuEntry>,
        actions: &mut Vec<Action>,
    ) {
        let width = limit_width(
            ui,
            entries.iter().fold(0.0_f32, |width, entry| {
                width.max(match entry {
                    ProjectMenuEntry::Command(c) => command_width(
                        ui,
                        self.localization.text(c.label),
                        command_shortcut(ui, c).as_deref(),
                        false,
                    ),
                    ProjectMenuEntry::Submenu { label, .. } => {
                        command_width(ui, self.localization.text(*label), None, true)
                    }
                    ProjectMenuEntry::Separator => 0.,
                })
            }),
        );
        ui.set_width(width);
        for entry in entries {
            match entry {
                ProjectMenuEntry::Separator => separator(ui, width),
                ProjectMenuEntry::Command(c) => {
                    if self.idea_command(ui, width, c, actions) {
                        break;
                    }
                }
                ProjectMenuEntry::Submenu {
                    label,
                    enabled,
                    children,
                } => {
                    let response = row(
                        ui,
                        self.palette,
                        width,
                        MenuRow {
                            label: self.localization.text(label),
                            icon: None,
                            enabled,
                            trailing: Trailing::Arrow,
                        },
                    );
                    if enabled {
                        SubMenu::new()
                            .config(MenuConfig::new().style(idea_menu_style).submenu_gap(0.))
                            .show(ui, &response, |ui| {
                                let child_width = limit_width(
                                    ui,
                                    children.iter().fold(0.0_f32, |width, c| {
                                        width.max(command_width(
                                            ui,
                                            self.localization.text(c.label),
                                            command_shortcut(ui, c).as_deref(),
                                            false,
                                        ))
                                    }),
                                );
                                ui.set_width(child_width);
                                for command in children {
                                    if self.idea_command(ui, child_width, command, actions) {
                                        break;
                                    }
                                }
                            });
                    }
                }
            }
        }
    }

    pub(super) fn project_blank_menu(
        &self,
        response: &Response,
        entries: Vec<ProjectMenuEntry>,
        actions: &mut Vec<Action>,
    ) {
        if response.secondary_clicked() {
            response.request_focus();
        }
        Popup::context_menu(response)
            .style(idea_menu_style)
            .show(|ui| {
                self.project_menu_entries(ui, entries, actions);
            });
    }

    pub(in crate::ui) fn tree_path_popup(
        &self,
        ui: &mut Ui,
        model: &TreePathPicker,
    ) -> Vec<Action> {
        let anchor_id = Id::unique(PICKER_ANCHOR);
        let previous = ui.ctx().data(|data| data.get_temp::<Pos2>(anchor_id));
        let anchor = previous.unwrap_or_else(|| {
            ui.ctx()
                .pointer_hover_pos()
                .unwrap_or(ui.max_rect().center())
        });
        ui.ctx()
            .data_mut(|data| data.insert_temp(anchor_id, anchor));
        let mut actions = Vec::new();
        let mut open = ui.ctx().input(|input| input.focused);
        let popup = Popup::new(
            Id::unique("project-copy-path-picker"),
            ui.ctx().clone(),
            anchor,
            ui.layer_id(),
        )
        .kind(PopupKind::Menu)
        .layout(Layout::top_down_justified(Align::Min))
        .style(path_picker_style)
        .open_bool(&mut open)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let width = limit_width(ui, metrics::PROJECT_PATH_PICKER_WIDTH);
            ui.set_width(width);
            ui.strong(self.localization.text(Key::TreePathPickerTitle));
            separator(ui, width);
            // Не обрабатываем chord, которым закрывают popup или уже
            // передали фокус другому владельцу ввода в этом же кадре.
            let popup_focused = ui
                .memory(|mem| mem.focused())
                .and_then(|id| ui.ctx().read_response(id))
                .is_some_and(|response| response.layer_id == ui.layer_id());
            if model.choices[0].enabled
                && super::clipboard::take_picker_absolute(ui.ctx(), popup_focused)
            {
                actions.push(Action::ChooseTreePath(FilePathKind::Absolute));
                ui.close();
                return;
            }
            for (i, choice) in model.choices.iter().enumerate() {
                if i == 2 {
                    separator(ui, width);
                }
                let shortcut = choice
                    .shortcut
                    .map(|id| crate::ui::keymap::label(ui.ctx(), id))
                    .filter(|label| !label.is_empty());
                let response = row(
                    ui,
                    self.palette,
                    width,
                    MenuRow {
                        label: self.localization.text(choice.label),
                        icon: None,
                        enabled: choice.enabled,
                        trailing: Trailing::Preview {
                            text: &choice.preview,
                            shortcut: shortcut.as_deref(),
                        },
                    },
                )
                .on_hover_text(&choice.preview);
                // Если это sizing pass, реальный первый ряд получит
                // фокус в следующем проходе, а не невидимый виджет.
                if choice.enabled
                    && !ui.is_sizing_pass()
                    && !ui.ctx().data(|data| {
                        data.get_temp::<bool>(Id::unique(PICKER_FOCUSED))
                            .unwrap_or(false)
                    })
                {
                    response.request_focus();
                    ui.ctx()
                        .data_mut(|data| data.insert_temp(Id::unique(PICKER_FOCUSED), true));
                }
                if choice.enabled && response.clicked() {
                    actions.push(choice.action);
                    ui.close();
                    break;
                }
            }
        });
        if !open || popup.is_none() {
            clear_picker_anchor(ui.ctx());
            if actions.is_empty() {
                actions.push(Action::CloseTreePathPicker);
            }
        }
        if !actions.is_empty() {
            ui.ctx().request_repaint();
        }
        actions
    }
}
