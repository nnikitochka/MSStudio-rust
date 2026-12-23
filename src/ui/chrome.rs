use eframe::egui::{
    Align2, Area, Id, Order, Rect, Response, Sense, Stroke, StrokeKind, Ui, ViewportCommand, pos2,
    vec2,
};

use crate::{
    localization::Key,
    presentation::{
        Action, Control, MenuModel, RailsModel, StatusModel, ToolbarModel, WindowAction,
    },
    theme::{Palette, metrics},
};

use super::{
    Studio,
    icons::{Icon, glyph},
    widgets::{color, control_response, text, text_width, toolbar_cell},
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
        let button = metrics::TOOLBAR_BUTTON_SIZE;
        let gap = metrics::TOOLBAR_GROUP_GAP;

        actions.extend(self.chrome_icon(ui, "main-menu", toolbar_cell(left, middle), model.menu));
        left += button + 7.;
        left = self.project_widget(ui, left, middle, model, actions);
        left += gap;
        if !model.branch.is_empty() {
            ui.painter().line_segment(
                [
                    pos2(left - gap * 0.5, middle - 8.),
                    pos2(left - gap * 0.5, middle + 8.),
                ],
                Stroke::new(1., color(self.palette.toolbar_border)),
            );
            left = self.branch_widget(ui, left, middle, model, actions) + gap;
        }

        // Системные кнопки имеют 40×40, остальные действия toolbar — 30×30.
        let mut right =
            self.window_controls(ui, rect.right(), middle, &model.window_controls, actions) - gap;

        // Правый action group в IDEA: Run configuration, Run, Debug, Stop, More,
        // затем Search Everywhere и Settings. Обратный обход сохраняет этот порядок.
        for (id, control) in [
            ("settings", model.settings),
            ("search", model.search),
            ("run-more", model.more),
            ("run-stop", model.stop),
            ("run-debug", model.debug),
            ("run", model.run),
        ] {
            if id == "run-more" {
                right -= gap;
            }
            if right - button < left {
                break;
            }
            right -= button;
            actions.extend(self.chrome_icon(ui, id, toolbar_cell(right, middle), control));
        }

        // При узком окне скрываем только неработающий selector, оставляя
        // неперекрывающиеся кнопки и область нативного перетаскивания.
        let config = self.localization.text(model.run_configuration);
        let width = text_width(ui.painter(), config, metrics::BODY_SIZE) + 32.;
        if right - left > width + 15. {
            right -= width;
            let item = Rect::from_min_size(pos2(right, middle - 15.), vec2(width, 30.));
            control_response(ui, "run-configuration", item, config, false).on_hover_text(config);
            text(
                ui.painter(),
                item.left_center() + vec2(6., 0.),
                Align2::LEFT_CENTER,
                config,
                metrics::BODY_SIZE,
                self.palette.muted,
            );
            glyph(
                ui.painter(),
                Icon::ChevronDown,
                item.right_center() - vec2(10., 0.),
                14.,
                self.palette.secondary,
            );
            right -= 4.;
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

    fn chrome_icon(&self, ui: &mut Ui, id: &str, rect: Rect, control: Control) -> Option<Action> {
        let label = self.localization.text(control.label);
        let response = control_response(ui, id, rect, label, control.enabled);
        if response.hovered() && control.enabled {
            ui.painter().rect_filled(
                rect,
                metrics::CONTROL_RADIUS,
                color(self.palette.toolbar_hover),
            );
        }
        let rgb = if control.enabled {
            self.palette.icon
        } else {
            self.palette.secondary
        };
        glyph(ui.painter(), control.icon, rect.center(), 20., rgb);
        let response = response.on_hover_text(label);
        (control.enabled && response.clicked()).then_some(control.action)
    }

    fn project_widget(
        &self,
        ui: &mut Ui,
        left: f32,
        middle: f32,
        model: &ToolbarModel,
        actions: &mut Vec<Action>,
    ) -> f32 {
        let width =
            (30. + text_width(ui.painter(), &model.project, metrics::BODY_SIZE) + 28.).min(240.);
        let rect = Rect::from_min_size(pos2(left, middle - 15.), vec2(width, 30.));
        let control = model.project_button;
        let label = self.localization.text(control.label);
        let response = control_response(ui, "project-selector", rect, label, control.enabled);
        if response.hovered() && control.enabled {
            ui.painter().rect_filled(
                rect,
                metrics::CONTROL_RADIUS,
                color(self.palette.toolbar_hover),
            );
        }
        let logo = Rect::from_center_size(rect.left_center() + vec2(11.5, 0.), vec2(23., 23.));
        ui.painter()
            .rect_filled(logo, 5., color(self.palette.accent));
        glyph(
            ui.painter(),
            Icon::Cube,
            logo.center(),
            16.,
            self.palette.on_accent,
        );
        text(
            &ui.painter()
                .with_clip_rect(rect.with_max_x(rect.right() - 26.)),
            rect.left_center() + vec2(30., 0.),
            Align2::LEFT_CENTER,
            &model.project,
            metrics::BODY_SIZE,
            self.palette.primary,
        );
        glyph(
            ui.painter(),
            control.icon,
            rect.right_center() - vec2(11., 0.),
            14.,
            self.palette.secondary,
        );
        if response.on_hover_text(label).clicked() && control.enabled {
            actions.push(control.action);
        }
        rect.right()
    }

    fn branch_widget(
        &self,
        ui: &mut Ui,
        left: f32,
        middle: f32,
        model: &ToolbarModel,
        actions: &mut Vec<Action>,
    ) -> f32 {
        let width = 22. + text_width(ui.painter(), model.branch, metrics::BODY_SIZE) + 22.;
        let rect = Rect::from_min_size(pos2(left, middle - 15.), vec2(width, 30.));
        let control = model.branch_button;
        let label = self.localization.text(control.label);
        let response = control_response(ui, "branch-selector", rect, label, control.enabled);
        if response.hovered() && control.enabled {
            ui.painter().rect_filled(
                rect,
                metrics::CONTROL_RADIUS,
                color(self.palette.toolbar_hover),
            );
        }
        glyph(
            ui.painter(),
            Icon::Branch,
            rect.left_center() + vec2(9., 0.),
            18.,
            self.palette.muted,
        );
        text(
            ui.painter(),
            rect.left_center() + vec2(22., 0.),
            Align2::LEFT_CENTER,
            model.branch,
            metrics::BODY_SIZE,
            self.palette.primary,
        );
        glyph(
            ui.painter(),
            control.icon,
            rect.right_center() - vec2(9., 0.),
            14.,
            self.palette.secondary,
        );
        if response.on_hover_text(label).clicked() && control.enabled {
            actions.push(control.action);
        }
        rect.right()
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
                let width = model
                    .items
                    .iter()
                    .map(|item| {
                        text_width(
                            ui.painter(),
                            self.localization.text(item.control.label),
                            metrics::BODY_SIZE,
                        ) + text_width(ui.painter(), item.shortcut, metrics::SMALL_SIZE)
                            + 58.
                    })
                    .fold(225., f32::max);
                let height = 8. + model.items.len() as f32 * 27.;
                let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
                ui.painter()
                    .rect_filled(rect, metrics::CONTROL_RADIUS, color(palette.popup));
                ui.painter().rect_stroke(
                    rect,
                    metrics::CONTROL_RADIUS,
                    Stroke::new(1., color(palette.outline)),
                    StrokeKind::Inside,
                );
                let mut row = rect.shrink(4.).with_max_y(rect.top() + 31.);
                for item in &model.items {
                    let control = item.control;
                    let response = menu_item(
                        ui,
                        row,
                        self.localization.text(control.label),
                        item.shortcut,
                        control,
                        palette,
                    );
                    if response.clicked() && control.enabled {
                        actions.push(control.action);
                    }
                    row = row.translate(vec2(0., 27.));
                }
            });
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
        for (id, rect, control, right_stripe) in [
            ("project-tool", project, model.project, false),
            ("terminal-tool", terminal, model.terminal, false),
            ("details-tool", details, model.details, true),
        ] {
            actions.extend(self.rail_button(ui, id, rect, control, right_stripe));
        }
    }

    fn rail_button(
        &self,
        ui: &mut Ui,
        id: &str,
        hit: Rect,
        control: Control,
        right_stripe: bool,
    ) -> Option<Action> {
        // SquareStripeButtonLook paints a 30×30 background inside a 37×40 hit target.
        let painted = Rect::from_min_max(
            hit.min + vec2(if right_stripe { 2. } else { 5. }, 5.),
            hit.max - vec2(if right_stripe { 5. } else { 2. }, 5.),
        );
        let safe_window = ui.max_rect().shrink(resize_inset(ui.ctx()));
        let label = self.localization.text(control.label);
        let response = control_response(ui, id, hit.intersect(safe_window), label, control.enabled);
        let fill = if control.active {
            Some(self.palette.accent)
        } else if control.selected {
            Some(self.palette.toolbar_pressed)
        } else if response.hovered() {
            Some(self.palette.toolbar_hover)
        } else {
            None
        };
        if let Some(rgb) = fill {
            ui.painter()
                .rect_filled(painted, metrics::CONTROL_RADIUS, color(rgb));
        }
        let rgb = if control.active {
            self.palette.on_accent
        } else {
            self.palette.icon
        };
        glyph(ui.painter(), control.icon, painted.center(), 20., rgb);
        let response = response.on_hover_text(label);
        (control.enabled && response.clicked()).then_some(control.action)
    }

    pub(super) fn status_bar(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &StatusModel,
        actions: &mut Vec<Action>,
    ) {
        let palette = self.palette;
        let painter = ui.painter().with_clip_rect(rect);
        let y = rect.center().y;
        let mut right = rect.right() - 8.;

        // Status-bar widgets follow the registered IDEA order: position, ending,
        // encoding, read-only status, notifications. None performs fake editing.
        for (id, icon, key) in [
            ("status-notifications", Icon::Bell, model.notifications),
            ("status-read-only", Icon::Lock, model.notice),
        ] {
            let hit = Rect::from_min_size(pos2(right - 22., y - 11.), vec2(22., 22.));
            let label = self.localization.text(key);
            control_response(ui, id, hit, label, false).on_hover_text(label);
            glyph(&painter, icon, hit.center(), 16., palette.muted);
            right -= 25.;
        }
        if model.language.is_some() {
            let caret = model
                .caret
                .map(|(line, column)| {
                    self.localization
                        .text(Key::StatusLineColumn)
                        .replace("{line}", &line.to_string())
                        .replace("{column}", &column.to_string())
                })
                .unwrap_or_default();
            for (id, value, tooltip) in [
                (
                    "status-encoding",
                    self.localization.text(model.encoding),
                    self.localization.text(model.encoding),
                ),
                (
                    "status-line-ending",
                    self.localization.text(model.line_ending),
                    self.localization.text(model.line_ending),
                ),
                ("status-position", caret.as_str(), caret.as_str()),
            ] {
                if !value.is_empty() {
                    let width = text_width(&painter, value, metrics::SMALL_SIZE);
                    let hit = Rect::from_min_size(
                        pos2(right - width - 6., y - 11.),
                        vec2(width + 12., 22.),
                    );
                    control_response(ui, id, hit, tooltip, false).on_hover_text(tooltip);
                    text(
                        &painter,
                        pos2(right, y),
                        Align2::RIGHT_CENTER,
                        value,
                        metrics::SMALL_SIZE,
                        palette.muted,
                    );
                    right -= width + 14.;
                }
            }
        }

        let painter = painter.with_clip_rect(rect.with_max_x(right));
        let mut left = rect.left() + metrics::RAIL_WIDTH + metrics::ISLAND_INSET;
        text(
            &painter,
            pos2(left, y),
            Align2::LEFT_CENTER,
            &model.project,
            metrics::SMALL_SIZE,
            palette.muted,
        );
        left += text_width(&painter, &model.project, metrics::SMALL_SIZE);
        if let Some(name) = model.file_name.as_ref() {
            for part in model.directory.iter().chain(std::iter::once(name)) {
                glyph(
                    &painter,
                    Icon::ChevronRight,
                    pos2(left + 9.5, y),
                    11.,
                    palette.secondary,
                );
                left += 19.;
                let width = text_width(&painter, part, metrics::SMALL_SIZE);
                if part == name
                    && let Some(action) = model.file_action
                {
                    let hit = Rect::from_min_size(pos2(left - 2., y - 10.), vec2(width + 4., 20.))
                        .intersect(painter.clip_rect());
                    if hit.is_positive() {
                        let response = control_response(ui, "breadcrumb-file", hit, name, true);
                        if response.hovered() {
                            painter.rect_filled(
                                hit,
                                metrics::CONTROL_RADIUS,
                                color(palette.toolbar_hover),
                            );
                        }
                        if response.clicked() {
                            actions.push(action);
                        }
                    }
                }
                text(
                    &painter,
                    pos2(left, y),
                    Align2::LEFT_CENTER,
                    part,
                    metrics::SMALL_SIZE,
                    palette.muted,
                );
                left += width;
            }
        }
    }
}

fn menu_item(
    ui: &mut Ui,
    rect: Rect,
    label: &str,
    shortcut: &str,
    control: Control,
    palette: &Palette,
) -> Response {
    let response = control_response(
        ui,
        ("menu-item", control.action),
        rect,
        label,
        control.enabled,
    );
    if response.hovered() && control.enabled {
        ui.painter()
            .rect_filled(rect, metrics::CONTROL_RADIUS, color(palette.toolbar_hover));
    }
    let rgb = if control.enabled {
        palette.primary
    } else {
        palette.secondary
    };
    glyph(
        ui.painter(),
        control.icon,
        rect.left_center() + vec2(14., 0.),
        17.,
        rgb,
    );
    text(
        ui.painter(),
        rect.left_center() + vec2(28., 0.),
        Align2::LEFT_CENTER,
        label,
        metrics::BODY_SIZE,
        rgb,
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
