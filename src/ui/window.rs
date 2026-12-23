use super::{
    Studio,
    widgets::{control_action, toolbar_cell},
};
use crate::{
    presentation::{Action, Control, WindowAction},
    theme::metrics,
};
use eframe::egui::{
    CursorIcon, Id, Rect, Sense, Ui, ViewportCommand, pos2, viewport::ResizeDirection,
};

impl Studio {
    pub(super) fn window_controls(
        &self,
        ui: &mut Ui,
        mut right: f32,
        middle: f32,
        controls: &[Control],
        actions: &mut Vec<Action>,
    ) -> f32 {
        for control in controls {
            right -= metrics::TOOLBAR_BUTTON_SIZE;
            actions.extend(control_action(
                ui,
                ("window", control.action),
                toolbar_cell(right, middle),
                *control,
                self.localization,
                self.palette,
                18.,
            ));
            right -= 2.;
        }
        right
    }

    /// Внешняя рамка окна отвечает только за нативный resize, а не за раскладку IDE.
    pub(super) fn resize_window(&self, ui: &mut Ui, rect: Rect) {
        if ui.input(|input| input.viewport().maximized == Some(true)) {
            return;
        }
        const EDGE: f32 = 4.;
        let inner = rect.shrink(EDGE);
        for (id, edge, direction, cursor) in [
            (
                "north",
                Rect::from_min_max(
                    pos2(inner.left(), rect.top()),
                    pos2(inner.right(), inner.top()),
                ),
                ResizeDirection::North,
                CursorIcon::ResizeVertical,
            ),
            (
                "south",
                Rect::from_min_max(
                    pos2(inner.left(), inner.bottom()),
                    pos2(inner.right(), rect.bottom()),
                ),
                ResizeDirection::South,
                CursorIcon::ResizeVertical,
            ),
            (
                "west",
                Rect::from_min_max(
                    pos2(rect.left(), inner.top()),
                    pos2(inner.left(), inner.bottom()),
                ),
                ResizeDirection::West,
                CursorIcon::ResizeHorizontal,
            ),
            (
                "east",
                Rect::from_min_max(
                    pos2(inner.right(), inner.top()),
                    pos2(rect.right(), inner.bottom()),
                ),
                ResizeDirection::East,
                CursorIcon::ResizeHorizontal,
            ),
            (
                "nw",
                Rect::from_min_max(rect.min, inner.min),
                ResizeDirection::NorthWest,
                CursorIcon::ResizeNwSe,
            ),
            (
                "ne",
                Rect::from_min_max(
                    pos2(inner.right(), rect.top()),
                    pos2(rect.right(), inner.top()),
                ),
                ResizeDirection::NorthEast,
                CursorIcon::ResizeNeSw,
            ),
            (
                "sw",
                Rect::from_min_max(
                    pos2(rect.left(), inner.bottom()),
                    pos2(inner.left(), rect.bottom()),
                ),
                ResizeDirection::SouthWest,
                CursorIcon::ResizeNeSw,
            ),
            (
                "se",
                Rect::from_min_max(inner.max, rect.max),
                ResizeDirection::SouthEast,
                CursorIcon::ResizeNwSe,
            ),
        ] {
            let response = ui
                .interact(edge, Id::unique(("resize", id)), Sense::drag())
                .on_hover_cursor(cursor);
            if response.drag_started() {
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::BeginResize(direction));
            }
        }
    }
}

/// Единственный адаптер семантических действий к командам нативного окна.
pub(super) fn apply_window_action(context: &eframe::egui::Context, action: WindowAction) {
    let command = match action {
        WindowAction::Minimize => ViewportCommand::Minimized(true),
        WindowAction::Close => ViewportCommand::Close,
        WindowAction::ToggleMaximize => {
            let maximized = context.input(|input| input.viewport().maximized.unwrap_or(false));
            ViewportCommand::Maximized(!maximized)
        }
    };
    context.send_viewport_cmd(command);
}
