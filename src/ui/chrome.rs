use eframe::egui::{
    Align2, Area, Id, Order, Rect, Response, Sense, Stroke, Ui, ViewportCommand, pos2, vec2,
};

use crate::{
    presentation::{Action, MenuModel, RailsModel, StatusModel, ToolbarModel, WindowAction},
    theme::{Palette, metrics},
};

use super::{
    Studio,
    icons::{Icon, glyph},
    widgets::{color, control_action, interactive, island, text, text_width, toolbar_cell},
    window::resize_inset,
};

impl Studio {
    pub(super) fn toolbar(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &ToolbarModel,
        actions: &mut Vec<Action>,
    ) {
        let middle = rect.center().y;
        let mut left = rect.left() + 6.;
        let mut right = rect.right() - 6.;
        let button = metrics::TOOLBAR_BUTTON_SIZE;
        let palette = self.palette;

        actions.extend(control_action(
            ui,
            "main-menu",
            toolbar_cell(left, middle),
            model.menu,
            self.localization,
            palette,
            18.,
        ));
        left += button + 7.;
        let logo = Rect::from_center_size(pos2(left + 11.5, middle), vec2(23., 23.));
        ui.painter().rect_filled(logo, 5., color(palette.accent));
        glyph(
            ui.painter(),
            Icon::Cube,
            logo.center(),
            16.,
            palette.on_accent,
        );
        left += 30.;
        text(
            ui.painter(),
            pos2(left, middle),
            Align2::LEFT_CENTER,
            model.project,
            metrics::BODY_SIZE,
            palette.primary,
        );
        left += text_width(ui.painter(), model.project, metrics::BODY_SIZE) + 15.;
        glyph(
            ui.painter(),
            Icon::ChevronDown,
            pos2(left, middle),
            14.,
            palette.secondary,
        );
        left += 15.;
        ui.painter().line_segment(
            [pos2(left, middle - 8.), pos2(left, middle + 8.)],
            Stroke::new(1., color(palette.outline)),
        );
        left += 12.;
        glyph(
            ui.painter(),
            Icon::Branch,
            pos2(left + 8., middle),
            16.,
            palette.muted,
        );
        left += 20.;
        text(
            ui.painter(),
            pos2(left, middle),
            Align2::LEFT_CENTER,
            model.branch,
            metrics::BODY_SIZE,
            palette.muted,
        );
        left += text_width(ui.painter(), model.branch, metrics::BODY_SIZE) + 10.;
        glyph(
            ui.painter(),
            Icon::ChevronDown,
            pos2(left, middle),
            14.,
            palette.secondary,
        );
        left += 14.;

        right = self.window_controls(ui, right, middle, &model.window_controls, actions);
        right -= button + 5.;
        actions.extend(control_action(
            ui,
            "toolbar-details",
            toolbar_cell(right, middle),
            model.details,
            self.localization,
            palette,
            18.,
        ));

        let preview = self.localization.text(model.preview);
        let width = text_width(ui.painter(), preview, metrics::BODY_SIZE) + 34.;
        if right - left > width + 15. {
            right -= width;
            glyph(
                ui.painter(),
                Icon::Run,
                pos2(right + 12., middle),
                17.,
                palette.success,
            );
            text(
                ui.painter(),
                pos2(right + 26., middle),
                Align2::LEFT_CENTER,
                preview,
                metrics::BODY_SIZE,
                palette.muted,
            );
        }

        if right > left {
            let drag = ui.interact(
                Rect::from_min_max(
                    pos2(left, rect.top() + resize_inset(ui.ctx())),
                    pos2(right, rect.bottom()),
                ),
                Id::unique("title-drag-region"),
                Sense::click_and_drag(),
            );
            if drag.double_clicked() {
                actions.push(Action::Window(WindowAction::ToggleMaximize));
            } else if drag.drag_started_by(eframe::egui::PointerButton::Primary) {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
        }
    }

    pub(super) fn main_menu(
        &self,
        ui: &Ui,
        anchor: eframe::egui::Pos2,
        model: &MenuModel,
        actions: &mut Vec<Action>,
    ) {
        let palette = self.palette;
        let popup = Area::new(Id::unique("main-menu-popup"))
            .order(Order::Foreground)
            .fixed_pos(anchor + vec2(6., -2.))
            .show(ui.ctx(), |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(225., 62.), Sense::hover());
                island(ui, rect, palette);
                ui.painter().rect_stroke(
                    rect,
                    metrics::ISLAND_RADIUS,
                    Stroke::new(1., color(palette.outline)),
                    eframe::egui::StrokeKind::Inside,
                );
                let mut row = rect.shrink(4.).with_max_y(rect.top() + 31.);
                for item in &model.items {
                    let control = item.control;
                    if menu_item(
                        ui,
                        control.action,
                        row,
                        self.localization.text(control.label),
                        item.shortcut,
                        control.icon,
                        palette,
                    )
                    .clicked()
                        && control.enabled
                    {
                        actions.push(control.action);
                    }
                    row = row.translate(vec2(0., 27.));
                }
            });
        // Нажатие за пределами меню закрывает его, кроме кнопки, уже переключающей состояние.
        let menu_button = toolbar_cell(anchor.x + 6., anchor.y - metrics::HEADER_HEIGHT * 0.5);
        if ui.input(|input| {
            input.pointer.any_pressed()
                && input.pointer.interact_pos().is_some_and(|position| {
                    !popup.response.rect.contains(position) && !menu_button.contains(position)
                })
        }) {
            actions.push(Action::CloseMenu);
        }
    }

    pub(super) fn rails(
        &self,
        ui: &mut Ui,
        left: Rect,
        right: Rect,
        model: &RailsModel,
        actions: &mut Vec<Action>,
    ) {
        let size = vec2(metrics::RAIL_BUTTON_WIDTH, metrics::RAIL_BUTTON_HEIGHT);
        let project =
            Rect::from_center_size(pos2(left.center().x, left.top() + size.y * 0.5), size);
        let terminal =
            Rect::from_center_size(pos2(left.center().x, left.bottom() - size.y * 0.5), size);
        let details =
            Rect::from_center_size(pos2(right.center().x, right.top() + size.y * 0.5), size);
        for (id, rect, control) in [
            ("project-tool", project, model.project),
            ("terminal-tool", terminal, model.terminal),
            ("details-tool", details, model.details),
        ] {
            actions.extend(control_action(
                ui,
                id,
                rect,
                control,
                self.localization,
                self.palette,
                20.,
            ));
        }
    }

    pub(super) fn status_bar(&self, ui: &Ui, rect: Rect, model: &StatusModel) {
        let palette = self.palette;
        let painter = ui.painter().with_clip_rect(rect);
        let y = rect.center().y;
        let mut right = rect.right() - metrics::RAIL_WIDTH;
        for value in [
            model.language.unwrap_or(""),
            self.localization.text(model.encoding),
            self.localization.text(model.notice),
        ] {
            if !value.is_empty() {
                text(
                    &painter,
                    pos2(right, y),
                    Align2::RIGHT_CENTER,
                    value,
                    metrics::SMALL_SIZE,
                    palette.muted,
                );
                right -= text_width(&painter, value, metrics::SMALL_SIZE) + 14.;
            }
        }
        let painter = painter.with_clip_rect(rect.with_max_x(right));
        let mut left = rect.left() + metrics::RAIL_WIDTH;
        text(
            &painter,
            pos2(left, y),
            Align2::LEFT_CENTER,
            model.project,
            metrics::SMALL_SIZE,
            palette.muted,
        );
        left += text_width(&painter, model.project, metrics::SMALL_SIZE);
        if let Some(name) = model.file_name {
            for part in model.directory.iter().chain(std::iter::once(&name)) {
                glyph(
                    &painter,
                    Icon::ChevronRight,
                    pos2(left + 9.5, y),
                    11.,
                    palette.secondary,
                );
                left += 19.;
                text(
                    &painter,
                    pos2(left, y),
                    Align2::LEFT_CENTER,
                    part,
                    metrics::SMALL_SIZE,
                    palette.muted,
                );
                left += text_width(&painter, part, metrics::SMALL_SIZE);
            }
        }
    }
}

fn menu_item(
    ui: &mut Ui,
    id: Action,
    rect: Rect,
    label: &str,
    shortcut: &str,
    icon: Icon,
    palette: &Palette,
) -> Response {
    let response = interactive(ui, id, rect, label);
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, metrics::CONTROL_RADIUS, color(palette.hover));
    }
    glyph(
        ui.painter(),
        icon,
        rect.left_center() + vec2(14., 0.),
        17.,
        palette.icon,
    );
    text(
        ui.painter(),
        rect.left_center() + vec2(28., 0.),
        Align2::LEFT_CENTER,
        label,
        metrics::BODY_SIZE,
        palette.primary,
    );
    text(
        ui.painter(),
        rect.right_center() - vec2(6., 0.),
        Align2::RIGHT_CENTER,
        shortcut,
        metrics::SMALL_SIZE,
        palette.secondary,
    );
    response
}
