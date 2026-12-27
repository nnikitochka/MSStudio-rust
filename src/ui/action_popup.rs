//! Общие метрики и строка меню действий Islands Dark.
use eframe::egui::{
    Align2, CursorIcon, FontId, Margin, Rect, Response, Role, Sense, Stroke, Style, Ui, WidgetInfo,
    containers::menu::{MenuState, SubMenu},
    pos2, vec2,
};

use super::{icons::glyph, widgets::color};
use crate::{
    presentation::Icon,
    theme::{ISLAND_DARK, Palette, metrics},
};

pub(super) fn idea_menu_style(style: &mut Style) {
    style.spacing.item_spacing = vec2(0., 0.);
    style.spacing.menu_margin =
        Margin::symmetric(metrics::PROJECT_MENU_OUTER_X, metrics::PROJECT_MENU_OUTER_Y);
    style.visuals.window_fill = color(ISLAND_DARK.popup);
    style.visuals.window_stroke = Stroke::new(1., color(ISLAND_DARK.outline));
    style.visuals.menu_corner_radius = metrics::PROJECT_MENU_CORNER_RADIUS.into();
}

pub(super) fn editor_menu_style(style: &mut Style) {
    idea_menu_style(style);
    style.spacing.menu_margin =
        Margin::symmetric(metrics::EDITOR_MENU_OUTER_X, metrics::EDITOR_MENU_OUTER_Y);
    style.visuals.menu_corner_radius = 0.into();
    style.visuals.popup_shadow = eframe::egui::Shadow::NONE;
}

#[derive(Clone, Copy)]
pub(super) struct RowStyle {
    start: f32,
    end: f32,
    icon_gutter: f32,
}

impl RowStyle {
    const PROJECT: Self = Self {
        start: metrics::PROJECT_MENU_INNER_X,
        end: metrics::PROJECT_MENU_INNER_X,
        icon_gutter: metrics::PROJECT_MENU_ICON_GUTTER,
    };

    pub const fn editor(icons: bool) -> Self {
        Self {
            start: metrics::EDITOR_MENU_TEXT_INSET,
            end: metrics::EDITOR_MENU_END_INSET,
            icon_gutter: if icons {
                metrics::PROJECT_MENU_ICON_GUTTER
            } else {
                0.
            },
        }
    }

    pub fn width(self, ui: &Ui, label: &str, shortcut: Option<&str>, submenu: bool) -> f32 {
        let trailing = if submenu {
            16.
        } else {
            shortcut.map_or(0., |text| text_width(ui, text))
        };
        self.start
            + self.end
            + self.icon_gutter
            + text_width(ui, label)
            + if trailing > 0. {
                metrics::PROJECT_MENU_COLUMN_GAP + trailing
            } else {
                0.
            }
    }

    pub fn row(self, ui: &mut Ui, palette: &Palette, width: f32, row: MenuRow<'_>) -> Response {
        menu_row(ui, palette, width, row, self)
    }
}

pub(super) fn text_width(ui: &Ui, value: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(
            value.to_owned(),
            FontId::proportional(metrics::BODY_SIZE),
            color(ISLAND_DARK.primary),
        )
        .size()
        .x
}

pub(super) fn limit_width(ui: &Ui, width: f32) -> f32 {
    let margin = 2. * f32::from(metrics::PROJECT_MENU_OUTER_X) + 2.;
    width.min((ui.ctx().content_rect().width() - margin).max(1.))
}

pub(super) fn command_width(ui: &Ui, label: &str, shortcut: Option<&str>, submenu: bool) -> f32 {
    RowStyle::PROJECT.width(ui, label, shortcut, submenu)
}

pub(super) fn separator(ui: &mut Ui, width: f32) {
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

pub(super) fn editor_separator(ui: &mut Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(
        vec2(width, metrics::EDITOR_MENU_SEPARATOR_HEIGHT),
        Sense::hover(),
    );
    let inset = vec2(metrics::EDITOR_MENU_SEPARATOR_INSET, 0.);
    ui.painter().line_segment(
        [rect.left_center() + inset, rect.right_center() - inset],
        Stroke::new(1., color(ISLAND_DARK.outline)),
    );
}

#[derive(Clone, Copy)]
pub(super) enum Trailing<'a> {
    None,
    Shortcut(&'a str),
    Arrow,
    Preview {
        text: &'a str,
        shortcut: Option<&'a str>,
    },
}

pub(super) struct MenuRow<'a> {
    pub label: &'a str,
    pub icon: Option<Icon>,
    pub enabled: bool,
    pub trailing: Trailing<'a>,
}

pub(super) fn row(ui: &mut Ui, palette: &Palette, width: f32, row: MenuRow<'_>) -> Response {
    RowStyle::PROJECT.row(ui, palette, width, row)
}

fn menu_row(
    ui: &mut Ui,
    palette: &Palette,
    width: f32,
    row: MenuRow<'_>,
    style: RowStyle,
) -> Response {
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
            color(palette.selection),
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
                palette.icon
            } else {
                palette.menu_disabled
            },
        );
    }
    let font = FontId::proportional(metrics::BODY_SIZE);
    let fg = color(if row.enabled {
        palette.primary
    } else {
        palette.menu_disabled
    });
    let secondary = color(if !row.enabled {
        palette.menu_disabled
    } else if selected {
        palette.primary
    } else {
        palette.secondary
    });
    let left = rect.left() + style.start + style.icon_gutter;
    let right = rect.right() - style.end;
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
                    palette.icon
                } else {
                    palette.menu_disabled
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
            let galley = preview_painter.layout_no_wrap(text.to_owned(), font.clone(), secondary);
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
                        palette.selection
                    } else {
                        palette.popup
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
