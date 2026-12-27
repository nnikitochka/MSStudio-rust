use eframe::egui::{
    Align2, Area, Id, Order, Popup, Rect, Response, ScrollArea, Sense, Stroke, StrokeKind, Ui,
    ViewportCommand, pos2, vec2,
};

use crate::{
    localization::Key,
    presentation::{
        Action, Control, MenuModel, NotificationSeverity, RailsModel, StatusModel, ToolbarModel,
        WindowAction,
    },
    theme::{Palette, metrics},
};

use super::{
    Studio,
    icons::{Icon, glyph},
    scroll::IslandScrollArea,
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
        let window_left =
            self.window_controls(ui, rect.right(), middle, &model.window_controls, actions);
        let mut right = window_left - gap;
        #[cfg(test)]
        super::test_support::ui_lab::observe::region(
            ui,
            "chrome.window-controls",
            rect.with_min_x(window_left),
        );
        let root_min = if model.add_root.is_some() {
            2. * metrics::ROOT_CHIP_BUTTON_SIZE + metrics::ROOT_CHIP_GAP
        } else {
            0.
        };
        let project_max = (right - left - 2. * gap - root_min - metrics::TOOLBAR_DRAG_MIN).max(60.);
        left = self.project_widget(ui, left, middle, project_max, model, actions);
        left += gap;
        let run_slot = model
            .server_run
            .as_ref()
            .map(|run| self.terminal.run_slot(&run.binding));
        if model.add_root.is_some() {
            // Оставляем место настоящим Run/Stop, поиску и нативному drag
            // прежде, чем раздать оставшуюся ширину плашкам сборок.
            let run_width = if run_slot.is_some() {
                super::server_run::minimum_width()
            } else {
                0.
            };
            let hard_limit = (right - left - metrics::TOOLBAR_DRAG_MIN - gap).max(0.);
            let available = (hard_limit - 2. * button - run_width)
                .max(root_min.min(hard_limit))
                .min(hard_limit);
            let start = left;
            left = self.roots_widget(ui, left, middle, available, model, actions);
            #[cfg(test)]
            if left > start {
                super::test_support::ui_lab::observe::region(
                    ui,
                    "chrome.roots",
                    rect.with_min_x(start).with_max_x(left),
                );
            }
            let _ = start;
            left += gap;
        }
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

        for (id, control) in [("settings", model.settings), ("search", model.search)] {
            let next_right = right - button;
            if next_right < left + metrics::TOOLBAR_DRAG_MIN {
                break;
            }
            right = next_right;
            actions.extend(self.chrome_icon(ui, id, toolbar_cell(right, middle), control));
        }
        if let (Some(run), Some(slot)) = (&model.server_run, run_slot) {
            right = self.server_run_widget(
                ui,
                toolbar_cell(right, middle)
                    .with_min_x(left + metrics::TOOLBAR_DRAG_MIN)
                    .with_max_x(right),
                run,
                slot,
                model,
                actions,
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

    fn roots_widget(
        &self,
        ui: &mut Ui,
        mut left: f32,
        middle: f32,
        available: f32,
        model: &ToolbarModel,
        actions: &mut Vec<Action>,
    ) -> f32 {
        let limit = left + available;
        let widths = model
            .roots
            .iter()
            .map(|root| {
                (text_width(ui.painter(), &root.name, metrics::BODY_SIZE)
                    + 2. * metrics::ROOT_CHIP_PADDING)
                    .clamp(metrics::ROOT_CHIP_MIN_WIDTH, metrics::ROOT_CHIP_MAX_WIDTH)
            })
            .collect::<Vec<_>>();
        let selected = model.roots.iter().position(|root| root.selected);
        let slots = root_chip_slots(&widths, selected, available);
        for (index, width) in &slots {
            let root = &model.roots[*index];
            let rect = Rect::from_center_size(
                pos2(left + width / 2., middle),
                vec2(*width, metrics::ROOT_CHIP_HEIGHT),
            );
            let response = control_response(
                ui,
                ("server-root", root.id),
                rect,
                &root.name,
                model.roots_enabled,
            );
            let fill = if root.selected {
                self.palette.tab
            } else if response.hovered() && model.roots_enabled {
                self.palette.toolbar_hover
            } else {
                self.palette.toolbar_pressed
            };
            ui.painter()
                .rect_filled(rect, metrics::CONTROL_RADIUS, color(fill));
            if root.selected {
                ui.painter().rect_stroke(
                    rect,
                    metrics::CONTROL_RADIUS,
                    Stroke::new(1., color(self.palette.tab_border)),
                    StrokeKind::Inside,
                );
            }
            root_chip_text(
                ui,
                rect,
                &root.name,
                if model.roots_enabled && root.controls.health.is_none() {
                    self.palette.primary
                } else {
                    self.palette.muted
                },
            );
            let tooltip = if let Some(key) = root.controls.health {
                format!("{} · {}", root.name, self.localization.text(key))
            } else {
                root.name.to_string()
            };
            let response = response.on_hover_text(tooltip);
            if response.clicked() && model.roots_enabled {
                actions.push(root.action);
            }
            if root.controls.enabled {
                response.context_menu(|ui| self.root_context_menu(ui, root.controls, actions));
            }
            left = rect.right() + metrics::ROOT_CHIP_GAP;
        }
        if slots.len() < model.roots.len() && left + metrics::ROOT_CHIP_BUTTON_SIZE <= limit {
            let rect = root_button(left, middle);
            let label = self.localization.text(Key::ToolbarRootOverflow);
            let response =
                control_response(ui, "server-root-overflow", rect, label, model.roots_enabled);
            if response.hovered() && model.roots_enabled {
                ui.painter().rect_filled(
                    rect,
                    metrics::CONTROL_RADIUS,
                    color(self.palette.toolbar_hover),
                );
            }
            glyph(
                ui.painter(),
                Icon::ChevronDown,
                rect.center(),
                16.,
                self.palette.icon,
            );
            let response = response.on_hover_text(label);
            if model.roots_enabled {
                Popup::menu(&response).show(|ui| {
                    ui.set_min_width(160.);
                    ui.set_max_width(260.);
                    let area = ScrollArea::vertical().max_height(280.);
                    area.show_island(ui, |ui| {
                        for (index, root) in model.roots.iter().enumerate() {
                            if !slots.iter().any(|(visible, _)| *visible == index)
                                && ui
                                    .selectable_label(root.selected, root.name.as_ref())
                                    .clicked()
                            {
                                actions.push(root.action);
                                ui.close();
                            }
                        }
                    });
                });
            }
            left = rect.right() + metrics::ROOT_CHIP_GAP;
        }
        if let Some(control) = model.add_root
            && left + metrics::ROOT_CHIP_BUTTON_SIZE <= limit
        {
            let rect = root_button(left, middle);
            actions.extend(self.chrome_icon(ui, "add-server-root", rect, control));
            left = rect.right();
        }
        left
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
        max_width: f32,
        model: &ToolbarModel,
        actions: &mut Vec<Action>,
    ) -> f32 {
        const CONTROL: f32 = 30.;
        const LOGO: f32 = 23.;
        const INSET: f32 = (CONTROL - LOGO) * 0.5;
        const LABEL: f32 = INSET + LOGO + 7.;
        let width = (LABEL + text_width(ui.painter(), &model.project, metrics::BODY_SIZE) + 28.)
            .min(240.)
            .min(max_width);
        let rect = Rect::from_min_size(pos2(left, middle - CONTROL * 0.5), vec2(width, CONTROL));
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
        let logo = Rect::from_center_size(
            rect.left_center() + vec2(INSET + LOGO * 0.5, 0.),
            vec2(LOGO, LOGO),
        );
        #[cfg(test)]
        {
            super::test_support::ui_lab::observe::response(ui, "chrome.project", &response);
            super::test_support::ui_lab::observe::region(ui, "chrome.project.logo", logo);
        }
        ui.painter()
            .rect_filled(logo, 5., color(self.palette.accent));
        glyph(
            ui.painter(),
            Icon::Cube,
            logo.center(),
            16.,
            self.palette.on_accent,
        );
        let label_rect = rect
            .with_min_x(rect.left() + LABEL)
            .with_max_x(rect.right() - 26.);
        if label_rect.width() > 0. {
            let painter = ui.painter().with_clip_rect(label_rect);
            let mut job = eframe::egui::text::LayoutJob::simple(
                model.project.to_string(),
                eframe::egui::FontId::proportional(metrics::BODY_SIZE),
                color(self.palette.primary),
                label_rect.width(),
            );
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            let galley = painter.layout_job(job);
            painter.galley(
                label_rect.left_center() - vec2(0., galley.size().y / 2.),
                galley,
                color(self.palette.primary),
            );
        }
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
                #[cfg(test)]
                crate::ui::test_support::ui_lab::observe::region(ui, "workbench.menu", rect);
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
        self.rail(
            ui,
            left,
            false,
            2,
            &[
                ("project-tool", model.project, None),
                ("plugins-tool", model.plugins, None),
                ("colors-tool", model.colors, None),
                ("terminal-tool", model.terminal, None),
                ("problems-tool", model.problems, None),
                ("server-tool", model.server, None),
            ],
            actions,
        );
        self.rail(
            ui,
            right,
            true,
            3,
            &[
                ("configuration-tool", model.configuration, None),
                ("logs-tool", model.logs, None),
                (
                    "notifications-tool",
                    model.notifications,
                    model.notification_unread,
                ),
            ],
            actions,
        );
    }

    fn rail(
        &self,
        ui: &mut Ui,
        rect: Rect,
        right: bool,
        top_count: usize,
        tools: &[(&str, Control, Option<NotificationSeverity>)],
        actions: &mut Vec<Action>,
    ) {
        let slots = RailSlots::new(rect, top_count, tools.len());
        let safe_window = ui
            .max_rect()
            .shrink(resize_inset(ui.ctx()))
            .intersect(ui.clip_rect());
        for (index, &(id, control, unread)) in tools[..slots.visible].iter().enumerate() {
            let hit = slots.rect(index);
            let label = self.localization.text(control.label);
            let target = hit.intersect(safe_window);
            if !target.is_positive() {
                continue;
            }
            let response = control_response(ui, id, target, label, control.enabled);
            self.draw_rail_button(
                ui,
                &response,
                hit,
                right,
                RailStyle {
                    icon: control.icon,
                    active: control.active,
                    selected: control.selected,
                    unread,
                },
            );
            if response.clicked() && control.enabled {
                actions.push(control.action);
            }
            rail_tooltip(&response, right, label);
        }
        if slots.overflow() {
            let hit = slots.rect(slots.visible);
            let target = hit.intersect(safe_window);
            if !target.is_positive() {
                return;
            }
            let hidden = &tools[slots.visible..];
            let label = self.localization.text(Key::SwitcherToolWindows);
            let id = if right {
                "right-tools-overflow"
            } else {
                "left-tools-overflow"
            };
            let response = control_response(ui, id, target, label, true);
            self.draw_rail_button(
                ui,
                &response,
                hit,
                right,
                RailStyle {
                    icon: Icon::More,
                    active: hidden.iter().any(|(_, control, _)| control.active),
                    selected: hidden.iter().any(|(_, control, _)| control.selected),
                    unread: hidden.iter().filter_map(|&(_, _, unread)| unread).max(),
                },
            );
            rail_tooltip(&response, right, label);
            Popup::menu(&response)
                .align(rail_popup_alignment(right))
                .show(|ui| {
                    ui.set_min_width(160.);
                    ScrollArea::vertical()
                        .max_height((safe_window.height() - 12.).max(0.))
                        .min_scrolled_height(0.)
                        .show_island(ui, |ui| {
                            for &(_, control, _) in hidden {
                                if ui
                                    .add_enabled(
                                        control.enabled,
                                        eframe::egui::Button::selectable(
                                            control.active || control.selected,
                                            self.localization.text(control.label),
                                        ),
                                    )
                                    .clicked()
                                {
                                    actions.push(control.action);
                                    ui.close();
                                }
                            }
                        });
                });
        }
    }

    fn draw_rail_button(
        &self,
        ui: &Ui,
        response: &Response,
        hit: Rect,
        right: bool,
        style: RailStyle,
    ) {
        let painted = stripe_button_rect(hit, right);
        let painter = ui.painter().with_clip_rect(hit);
        let fill = if style.active {
            Some(self.palette.accent)
        } else if style.selected {
            Some(self.palette.toolbar_pressed)
        } else if response.hovered() {
            Some(self.palette.toolbar_hover)
        } else {
            None
        };
        if let Some(rgb) = fill {
            painter.rect_filled(painted, metrics::CONTROL_RADIUS, color(rgb));
        }
        let rgb = if style.active {
            self.palette.on_accent
        } else {
            self.palette.icon
        };
        glyph(&painter, style.icon, painted.center(), 20., rgb);
        if let Some(severity) = style.unread {
            let at = painted.center()
                + vec2(
                    metrics::NOTIFICATION_DOT_OFFSET,
                    -metrics::NOTIFICATION_DOT_OFFSET,
                );
            let back = fill.unwrap_or(self.palette.window);
            painter.circle_filled(at, metrics::NOTIFICATION_DOT_RADIUS + 1., color(back));
            painter.circle_filled(
                at,
                metrics::NOTIFICATION_DOT_RADIUS,
                color(super::notifications::severity_color(self.palette, severity)),
            );
        }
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

        // Индикатор автосохранения открывает повторную попытку только после ошибки.
        let hit = Rect::from_min_size(pos2(right - 22., y - 11.), vec2(22., 22.));
        let label = self.localization.text(model.notice);
        let response = control_response(
            ui,
            "status-read-only",
            hit,
            label,
            model.retry_save.is_some(),
        )
        .on_hover_text(label);
        if response.clicked()
            && let Some(action) = model.retry_save
        {
            actions.push(action);
        }
        glyph(
            &painter,
            Icon::Lock,
            hit.center(),
            16.,
            if model.save_error {
                palette.editor.error
            } else {
                palette.muted
            },
        );
        right -= 25.;
        if model.image_view {
            if let Some((width, height)) = model.image_dimensions {
                let format = model.language.unwrap_or("");
                let label = self
                    .localization
                    .text(Key::ImageDimensions)
                    .replace("{width}", &width.to_string())
                    .replace("{height}", &height.to_string())
                    .replace("{format}", format);
                text(
                    &painter,
                    pos2(right, y),
                    Align2::RIGHT_CENTER,
                    &label,
                    metrics::SMALL_SIZE,
                    palette.muted,
                );
                right -= text_width(&painter, &label, metrics::SMALL_SIZE) + 14.;
            }
        } else if model.language.is_some() && !model.deferred_view && !model.nbt_view {
            if model.save_error
                || matches!(
                    model.notice,
                    Key::EditorSaving
                        | Key::EditorRecovered
                        | Key::EditorLarge
                        | Key::EditorMixedEndings
                )
            {
                let key = if model.save_error {
                    Key::EditorSaveAttention
                } else {
                    model.notice
                };
                let label = self.localization.text(key);
                let width = text_width(&painter, label, metrics::SMALL_SIZE);
                let hit =
                    Rect::from_min_size(pos2(right - width - 6., y - 11.), vec2(width + 12., 22.));
                let response = control_response(
                    ui,
                    "status-autosave",
                    hit,
                    label,
                    model.retry_save.is_some(),
                )
                .on_hover_text(self.localization.text(model.notice));
                if response.clicked()
                    && let Some(action) = model.retry_save
                {
                    actions.push(action);
                }
                text(
                    &painter,
                    pos2(right, y),
                    Align2::RIGHT_CENTER,
                    label,
                    metrics::SMALL_SIZE,
                    if model.save_error {
                        palette.editor.error
                    } else {
                        palette.muted
                    },
                );
                right -= width + 14.;
            }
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

        right -= self.font_progress_inline(
            ui,
            rect.with_min_x(rect.left() + metrics::RAIL_WIDTH + 56.)
                .with_max_x(right),
        );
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

fn root_chip_text(ui: &Ui, rect: Rect, value: &str, rgb: u32) {
    // Полное имя доступно в tooltip; длинная плашка не обрезает глиф посередине.
    let text_rect = rect.shrink2(vec2(metrics::ROOT_CHIP_PADDING, 0.));
    let mut job = eframe::egui::text::LayoutJob::simple(
        value.to_owned(),
        eframe::egui::FontId::proportional(metrics::BODY_SIZE),
        color(rgb),
        text_rect.width(),
    );
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let painter = ui.painter().with_clip_rect(text_rect);
    let galley = painter.layout_job(job);
    let origin = text_rect.left_center() - vec2(0., galley.size().y / 2.);
    painter.galley(origin, galley, color(rgb));
}

fn root_button(left: f32, middle: f32) -> Rect {
    Rect::from_center_size(
        pos2(left + metrics::ROOT_CHIP_BUTTON_SIZE / 2., middle),
        vec2(metrics::ROOT_CHIP_BUTTON_SIZE, metrics::ROOT_CHIP_HEIGHT),
    )
}

fn root_chip_slots(widths: &[f32], selected: Option<usize>, available: f32) -> Vec<(usize, f32)> {
    let plus = metrics::ROOT_CHIP_BUTTON_SIZE;
    let gap = metrics::ROOT_CHIP_GAP;
    let all: f32 = widths.iter().map(|width| width + gap).sum();
    if all + plus <= available {
        return widths.iter().copied().enumerate().collect();
    }
    let mut budget = (available - 2. * plus - gap).max(0.);
    let mut slots = Vec::new();
    if let Some(index) = selected.filter(|&index| index < widths.len()) {
        let width = widths[index].min((budget - gap).max(0.));
        if width >= metrics::ROOT_CHIP_MIN_WIDTH {
            slots.push((index, width));
            budget -= width + gap;
        }
    }
    for (index, &width) in widths.iter().enumerate() {
        if selected != Some(index) && width + gap <= budget {
            slots.push((index, width));
            budget -= width + gap;
        }
    }
    slots.sort_by_key(|&(index, _)| index);
    slots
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

struct RailStyle {
    icon: Icon,
    active: bool,
    selected: bool,
    unread: Option<NotificationSeverity>,
}

struct RailSlots {
    rail: Rect,
    height: f32,
    count: usize,
    top_count: usize,
    visible: usize,
}

impl RailSlots {
    const MIN_HEIGHT: f32 = 24.;

    fn new(rail: Rect, top_count: usize, tool_count: usize) -> Self {
        // У обеих групп один бюджет высоты. При переполнении последний
        // доступный слот открывает меню, а скрытые кнопки не занимают hit-зоны.
        let count = if rail.is_positive() {
            ((rail.height() / Self::MIN_HEIGHT) as usize).min(tool_count)
        } else {
            0
        };
        let visible = if count < tool_count {
            count.saturating_sub(1)
        } else {
            count
        };
        let top_count = if count < tool_count {
            visible
        } else {
            top_count
        };
        let height = (rail.height() / count.max(1) as f32)
            .floor()
            .min(metrics::RAIL_BUTTON_HEIGHT);
        Self {
            rail,
            height,
            count,
            top_count,
            visible,
        }
    }

    fn overflow(&self) -> bool {
        self.visible < self.count
    }

    fn rect(&self, index: usize) -> Rect {
        let width = self.rail.width().min(metrics::RAIL_BUTTON_WIDTH);
        let x = self.rail.center().x - width * 0.5;
        let edge = |i| {
            if index < self.top_count {
                self.rail.top() + i as f32 * self.height
            } else {
                self.rail.bottom() - (self.count - i) as f32 * self.height
            }
        };
        Rect::from_min_max(pos2(x, edge(index)), pos2(x + width, edge(index + 1)))
    }
}

fn rail_popup_alignment(right: bool) -> eframe::egui::RectAlign {
    if right {
        eframe::egui::RectAlign::LEFT
    } else {
        eframe::egui::RectAlign::RIGHT
    }
}

fn rail_tooltip(response: &Response, right: bool, label: &str) {
    let mut tooltip = eframe::egui::Tooltip::for_enabled(response);
    tooltip.popup = tooltip.popup.align(rail_popup_alignment(right));
    tooltip.show(|ui| ui.label(label));
}

fn stripe_button_rect(hit: Rect, right: bool) -> Rect {
    // Сохраняем площадку 30×30 в обычном режиме и зеркальные боковые поля.
    let (left, right) = if right { (2., 5.) } else { (5., 2.) };
    let vertical_inset = ((hit.height() - 30.) * 0.5).clamp(2., 5.);
    Rect::from_min_max(
        hit.min + vec2(left, vertical_inset),
        hit.max - vec2(right, vertical_inset),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_stripe_buttons_have_mirrored_outer_margins() {
        let hit = Rect::from_min_size(pos2(0., 0.), vec2(37., 40.));
        let left = stripe_button_rect(hit, false);
        let right = stripe_button_rect(hit, true);
        assert_eq!(left.size(), vec2(30., 30.));
        assert_eq!(right.size(), left.size());
        assert_eq!(left.left(), hit.right() - right.right());
        assert_eq!(right.left(), hit.right() - left.right());
    }

    fn rail_rect(height: f32) -> Rect {
        Rect::from_min_size(pos2(3.5, 40.75), vec2(metrics::RAIL_WIDTH, height))
    }

    fn assert_rail_fits(slots: &RailSlots) {
        for index in 0..slots.count {
            let rect = slots.rect(index);
            assert!(slots.rail.contains_rect(rect));
            assert!(rect.height() >= RailSlots::MIN_HEIGHT);
            assert!(stripe_button_rect(rect, false).height() >= 20.);
            if index > 0 {
                assert!(slots.rect(index - 1).bottom() <= rect.top());
            }
        }
    }

    #[test]
    fn roomy_rails_keep_default_geometry_and_anchors() {
        let rect = rail_rect(353.);
        let left = RailSlots::new(rect, 2, 6);
        assert_eq!(left.visible, 6);
        assert_eq!(left.rect(0).top(), rect.top());
        assert_eq!(left.rect(1).bottom(), rect.top() + 80.);
        assert_eq!(left.rect(2).top(), rect.bottom() - 160.);
        assert_eq!(left.rect(5).bottom(), rect.bottom());
        assert_eq!(left.height, metrics::RAIL_BUTTON_HEIGHT);
        assert_rail_fits(&left);

        let right = RailSlots::new(rect, 3, 3);
        assert_eq!(right.visible, 3);
        assert_eq!(right.rect(0).top(), rect.top());
        assert_eq!(right.rect(2).bottom(), rect.top() + 120.);
        assert_eq!(right.height, metrics::RAIL_BUTTON_HEIGHT);
        assert_rail_fits(&right);
    }

    #[test]
    fn left_rail_fits_at_minimum_window_and_interface_scales() {
        for scale in [0.9, 1., 1.1, 1.25, 1.5] {
            let height = 420. / scale - metrics::HEADER_HEIGHT - metrics::STATUS_HEIGHT;
            let left = RailSlots::new(rail_rect(height), 2, 6);
            assert_eq!(left.visible, 6);
            assert!(!left.overflow());
            assert_rail_fits(&left);
        }
        let exactly_minimum = RailSlots::new(rail_rect(144.), 2, 6);
        assert_eq!(exactly_minimum.height, RailSlots::MIN_HEIGHT);
        assert!(!exactly_minimum.overflow());
        assert_rail_fits(&exactly_minimum);
    }

    #[test]
    fn short_rails_allocate_only_visible_targets_and_overflow_button() {
        for (top_count, tool_count) in [(2, 6), (3, 3)] {
            for height in [0., 23.99, 24., 47.99, 48., 71.9, 73., 143.9, 213.] {
                let slots = RailSlots::new(rail_rect(height), top_count, tool_count);
                let capacity = ((height / RailSlots::MIN_HEIGHT) as usize).min(tool_count);
                assert_eq!(slots.count, capacity);
                assert_eq!(slots.overflow(), capacity > 0 && capacity < tool_count);
                if slots.overflow() {
                    assert_eq!(slots.visible + 1, capacity);
                    assert_eq!(slots.rect(slots.visible).bottom(), slots.rail.bottom());
                }
                assert_rail_fits(&slots);
            }
        }
    }

    #[test]
    fn chips_fit_and_keep_selected_and_plus_with_overflow_at_minimum_width() {
        let widths = vec![metrics::ROOT_CHIP_MAX_WIDTH; 16];
        let available = 155.; // max project name, 680px window, native + right controls + drag
        let slots = root_chip_slots(&widths, Some(15), available);
        assert!(slots.iter().any(|&(index, _)| index == 15));
        assert!(slots.len() < widths.len());
        let occupied = slots
            .iter()
            .map(|&(_, width)| width + metrics::ROOT_CHIP_GAP)
            .sum::<f32>()
            + 2. * metrics::ROOT_CHIP_BUTTON_SIZE
            + metrics::ROOT_CHIP_GAP;
        assert!(occupied <= available);
        assert_eq!(
            root_chip_slots(&[48., 60.], Some(1), 160.),
            vec![(0, 48.), (1, 60.)]
        );
        assert!(root_chip_slots(&[], None, 155.).is_empty());
    }
}
