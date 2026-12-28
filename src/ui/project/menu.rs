//! Контекстные команды файлового дерева: проекция в общую оболочку меню.
use eframe::egui::{Context, Response, Ui};

use super::super::{
    Studio,
    action_popup::{Entry, Trigger, context_menu},
};
use crate::{
    localization::{Key, Localization},
    presentation::{Action, ProjectMenuEntry, ProjectRow, project_row_menu},
};

fn menu_entry(
    ctx: &Context,
    localization: Localization,
    entry: ProjectMenuEntry,
) -> Entry<'static, Action> {
    let shortcut = |id| {
        let label = crate::ui::keymap::label(ctx, id);
        (!label.is_empty()).then_some(label)
    };
    match entry {
        ProjectMenuEntry::Command(command) => Entry::Command {
            label: localization.text(command.label),
            icon: command.icon,
            enabled: command.enabled,
            shortcut: command
                .shortcut
                .and_then(shortcut)
                .or_else(|| (command.label == Key::TreeOpen).then(|| "Enter".to_owned())),
            action: command.action,
        },
        ProjectMenuEntry::Preview { command, text } => Entry::Preview {
            label: localization.text(command.label),
            enabled: command.enabled,
            shortcut: command.shortcut.and_then(shortcut),
            activate: (command.label == Key::TreeCopyAbsolutePath).then_some(path_shortcut),
            text,
            action: command.action,
        },
        ProjectMenuEntry::Submenu {
            label,
            enabled,
            children,
        } => Entry::Submenu {
            label: localization.text(label),
            enabled,
            entries: children
                .into_iter()
                .map(|entry| menu_entry(ctx, localization, entry))
                .collect(),
        },
        ProjectMenuEntry::Separator => Entry::Separator,
    }
}

fn path_shortcut(ui: &Ui) -> bool {
    let popup_focused = ui
        .memory(|mem| mem.focused())
        .and_then(|id| ui.ctx().read_response(id))
        .is_some_and(|response| response.layer_id == ui.layer_id());
    super::clipboard::take_path_shortcut(ui.ctx(), popup_focused)
}

impl Studio {
    pub(super) fn project_context_menu(
        &self,
        response: &Response,
        model: &ProjectRow,
        actions: &mut Vec<Action>,
    ) {
        self.show_project_menu(
            response,
            || project_row_menu(&self.presentation, model),
            actions,
        );
    }

    pub(super) fn project_blank_menu(
        &self,
        response: &Response,
        entries: Vec<ProjectMenuEntry>,
        actions: &mut Vec<Action>,
    ) {
        self.show_project_menu(response, || entries, actions);
    }

    fn show_project_menu(
        &self,
        response: &Response,
        entries: impl FnOnce() -> Vec<ProjectMenuEntry>,
        actions: &mut Vec<Action>,
    ) {
        if response.secondary_clicked() {
            response.request_focus();
        }
        actions.extend(context_menu(
            response,
            Trigger::Widget,
            self.palette,
            || {
                entries()
                    .into_iter()
                    .map(|entry| menu_entry(&response.ctx, self.localization, entry))
                    .collect()
            },
        ));
    }
}
