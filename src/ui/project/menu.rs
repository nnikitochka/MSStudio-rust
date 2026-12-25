//! Стиль меню Project View локален: остальным popup редактора не передаётся.
use eframe::egui::{
    Align, Align2, Context, CursorIcon, FontId, Id, Layout, Margin, Popup, PopupCloseBehavior,
    PopupKind, Pos2, Rect, Response, Role, Sense, Stroke, Style, Ui, WidgetInfo,
    containers::menu::{MenuConfig, MenuState, SubMenu},
    pos2, vec2,
};

use super::super::{Studio, icons::glyph, widgets::color};
use crate::{
    localization::Key,
    presentation::{
        Action, ContextCommand, FilePathKind, Icon, ProjectMenuEntry, ProjectRow, TreePathPicker,
        project_row_menu,
    },
    theme::{ISLAND_DARK, metrics},
};

const PICKER_ANCHOR: &str = "project-copy-path-anchor";
const PICKER_FOCUSED: &str = "project-copy-path-initial-focus";

pub(in crate::ui) fn clear_picker_anchor(ctx: &Context) {
    ctx.data_mut(|data| {
        data.remove::<Pos2>(Id::unique(PICKER_ANCHOR));
        data.remove::<bool>(Id::unique(PICKER_FOCUSED));
    });
}

fn idea_menu_style(style: &mut Style) {
    style.spacing.item_spacing = vec2(0., 0.);
    style.spacing.menu_margin =
        Margin::symmetric(metrics::PROJECT_MENU_OUTER_X, metrics::PROJECT_MENU_OUTER_Y);
    style.visuals.window_fill = color(ISLAND_DARK.popup);
    style.visuals.window_stroke = Stroke::new(1., color(ISLAND_DARK.outline));
    style.visuals.menu_corner_radius = metrics::PROJECT_MENU_CORNER_RADIUS.into();
}

fn path_picker_style(style: &mut Style) {
    idea_menu_style(style);
    style.spacing.menu_margin = Margin::symmetric(
        metrics::PROJECT_MENU_OUTER_X,
        metrics::PROJECT_PATH_PICKER_OUTER_Y,
    );
}

fn text_width(ui: &Ui, value: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(
            value.to_owned(),
            FontId::proportional(metrics::BODY_SIZE),
            color(ISLAND_DARK.primary),
        )
        .size()
        .x
}

fn limit_width(ui: &Ui, width: f32) -> f32 {
    let margin = 2. * f32::from(metrics::PROJECT_MENU_OUTER_X) + 2.;
    width.min((ui.ctx().content_rect().width() - margin).max(1.))
}

fn command_width(ui: &Ui, label: &str, shortcut: Option<&str>, submenu: bool) -> f32 {
    let right = if submenu {
        16.
    } else {
        shortcut.map_or(0., |text| text_width(ui, text))
    };
    2. * metrics::PROJECT_MENU_INNER_X
        + metrics::PROJECT_MENU_ICON_GUTTER
        + text_width(ui, label)
        + if right > 0. {
            metrics::PROJECT_MENU_COLUMN_GAP + right
        } else {
            0.
        }
}

fn separator(ui: &mut Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(
        vec2(width, metrics::PROJECT_MENU_SEPARATOR_HEIGHT),
        Sense::hover(),
    );
    ui.painter().line_segment(
        [
            rect.left_center() - vec2(f32::from(metrics::PROJECT_MENU_OUTER_X) - 1., 0.),
            rect.right_center() + vec2(f32::from(metrics::PROJECT_MENU_OUTER_X) - 1., 0.),
        ],
        Stroke::new(1., color(ISLAND_DARK.outline)),
    );
}

#[derive(Clone, Copy)]
enum Trailing<'a> {
    None,
    Shortcut(&'a str),
    Arrow,
    Preview {
        text: &'a str,
        shortcut: Option<&'a str>,
    },
}

struct MenuRow<'a> {
    label: &'a str,
    icon: Option<Icon>,
    enabled: bool,
    trailing: Trailing<'a>,
}

impl Studio {
    fn idea_menu_row(&self, ui: &mut Ui, width: f32, row: MenuRow<'_>) -> Response {
        let response = ui
            .add_enabled_ui(row.enabled, |ui| {
                let (_, response) = ui.allocate_exact_size(
                    vec2(width, metrics::PROJECT_MENU_ROW_HEIGHT),
                    Sense::click(),
                );
                response.widget_info(|| WidgetInfo::labeled(Role::Button, row.enabled, row.label));
                response
            })
            .inner;
        // Одна выбранная строка: мышь возвращает фокус только при движении,
        // оставшийся под курсором пункт не перебивает клавиатурные стрелки.
        if row.enabled
            && response.hovered()
            && ui.input(|input| input.pointer.delta() != eframe::egui::Vec2::ZERO)
        {
            response.request_focus();
        }
        let submenu_open = matches!(row.trailing, Trailing::Arrow)
            && MenuState::from_ui(ui, |state, _| {
                state.open_item == Some(SubMenu::id_from_widget_id(response.id))
            });
        let selected = row.enabled
            && (response.has_focus()
                || submenu_open
                || (response.hovered()
                    && ui.input(|input| input.pointer.delta() != eframe::egui::Vec2::ZERO)));
        let rect = response.rect;
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        if selected {
            painter.rect_filled(
                rect.shrink2(vec2(0., 1.)),
                metrics::PROJECT_MENU_SELECTION_RADIUS,
                color(self.palette.selection),
            );
        }
        if let Some(icon) = row.icon {
            glyph(
                &painter,
                icon,
                pos2(
                    rect.left() + metrics::PROJECT_MENU_INNER_X + 8.,
                    rect.center().y,
                ),
                16.,
                if row.enabled {
                    self.palette.icon
                } else {
                    self.palette.menu_disabled
                },
            );
        }
        let font = FontId::proportional(metrics::BODY_SIZE);
        let fg = color(if row.enabled {
            self.palette.primary
        } else {
            self.palette.menu_disabled
        });
        let secondary = color(if !row.enabled {
            self.palette.menu_disabled
        } else if selected {
            self.palette.primary
        } else {
            self.palette.secondary
        });
        let left = rect.left() + metrics::PROJECT_MENU_INNER_X + metrics::PROJECT_MENU_ICON_GUTTER;
        let right = rect.right() - metrics::PROJECT_MENU_INNER_X;
        let y = rect.center().y;
        let gap = metrics::PROJECT_MENU_COLUMN_GAP;
        let mut label_right = right;
        match row.trailing {
            Trailing::None => {}
            Trailing::Shortcut(shortcut) => {
                let galley = painter.layout_no_wrap(shortcut.to_owned(), font.clone(), secondary);
                label_right = right - galley.size().x - gap;
                painter.galley(
                    pos2(right - galley.size().x, y - galley.size().y / 2.),
                    galley,
                    secondary,
                );
            }
            Trailing::Arrow => {
                label_right = right - 16. - gap;
                glyph(
                    &painter,
                    Icon::ChevronRight,
                    pos2(right - 8., y),
                    16.,
                    if row.enabled {
                        self.palette.icon
                    } else {
                        self.palette.menu_disabled
                    },
                );
            }
            Trailing::Preview { text, shortcut } => {
                let label_w = text_width(ui, row.label);
                let mut preview_left = left + label_w + gap;
                if let Some(shortcut) = shortcut {
                    let shortcut_w = text_width(ui, shortcut);
                    painter.text(
                        pos2(preview_left, y),
                        Align2::LEFT_CENTER,
                        shortcut,
                        font.clone(),
                        secondary,
                    );
                    preview_left += shortcut_w + gap;
                }
                let preview_left = preview_left.min(right);
                let preview_rect =
                    Rect::from_min_max(pos2(preview_left, rect.top()), pos2(right, rect.bottom()));
                let preview_painter = painter.with_clip_rect(preview_rect);
                let galley =
                    preview_painter.layout_no_wrap(text.to_owned(), font.clone(), secondary);
                let x = right - galley.size().x;
                preview_painter.galley(pos2(x, y - galley.size().y / 2.), galley, secondary);
                if x < preview_left {
                    let ellipsis =
                        preview_painter.layout_no_wrap("…".to_owned(), font.clone(), secondary);
                    let cover = Rect::from_min_size(
                        pos2(preview_left, rect.top() + 1.),
                        vec2(ellipsis.size().x, rect.height() - 2.),
                    );
                    preview_painter.rect_filled(
                        cover,
                        0.,
                        color(if selected {
                            self.palette.selection
                        } else {
                            self.palette.popup
                        }),
                    );
                    preview_painter.galley(
                        pos2(preview_left, y - ellipsis.size().y / 2.),
                        ellipsis,
                        secondary,
                    );
                }
                label_right = (left + label_w).min(right);
            }
        }
        let clip = Rect::from_min_max(
            pos2(left, rect.top()),
            pos2(label_right.max(left), rect.bottom()),
        );
        painter
            .with_clip_rect(clip)
            .text(pos2(left, y), Align2::LEFT_CENTER, row.label, font, fg);
        response.on_hover_cursor(CursorIcon::Default)
    }

    fn idea_command(
        &self,
        ui: &mut Ui,
        width: f32,
        command: ContextCommand,
        actions: &mut Vec<Action>,
    ) -> bool {
        let response = self.idea_menu_row(
            ui,
            width,
            MenuRow {
                label: self.localization.text(command.label),
                icon: command.icon,
                enabled: command.enabled,
                trailing: command.shortcut.map_or(Trailing::None, Trailing::Shortcut),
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
                let entries = project_row_menu(&self.presentation, model);
                let width = limit_width(
                    ui,
                    entries.iter().fold(0.0_f32, |width, entry| {
                        width.max(match entry {
                            ProjectMenuEntry::Command(c) => command_width(
                                ui,
                                self.localization.text(c.label),
                                c.shortcut,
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
                            let response = self.idea_menu_row(
                                ui,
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
                                    .config(
                                        MenuConfig::new().style(idea_menu_style).submenu_gap(0.),
                                    )
                                    .show(ui, &response, |ui| {
                                        let child_width = limit_width(
                                            ui,
                                            children.iter().fold(0.0_f32, |width, c| {
                                                width.max(command_width(
                                                    ui,
                                                    self.localization.text(c.label),
                                                    c.shortcut,
                                                    false,
                                                ))
                                            }),
                                        );
                                        ui.set_width(child_width);
                                        for command in children {
                                            if self.idea_command(ui, child_width, command, actions)
                                            {
                                                break;
                                            }
                                        }
                                    });
                            }
                        }
                    }
                }
            });
    }

    pub(super) fn project_blank_menu(
        &self,
        response: &Response,
        command: ContextCommand,
        actions: &mut Vec<Action>,
    ) {
        if response.secondary_clicked() {
            response.request_focus();
        }
        Popup::context_menu(response)
            .style(idea_menu_style)
            .show(|ui| {
                let width = limit_width(
                    ui,
                    command_width(
                        ui,
                        self.localization.text(command.label),
                        command.shortcut,
                        false,
                    ),
                );
                ui.set_width(width);
                self.idea_command(ui, width, command, actions);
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
                let response = self
                    .idea_menu_row(
                        ui,
                        width,
                        MenuRow {
                            label: self.localization.text(choice.label),
                            icon: None,
                            enabled: choice.enabled,
                            trailing: Trailing::Preview {
                                text: &choice.preview,
                                shortcut: choice.shortcut,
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
