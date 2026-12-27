//! Общие метрики и строка меню действий Islands Dark.
use eframe::egui::{
    Align2, Color32, CursorIcon, FontFamily, FontId, Margin, Rect, Response, Role, Sense, Shadow,
    Stroke, Style, Ui, WidgetInfo,
    containers::menu::{MenuState, SubMenu},
    pos2, vec2,
};

use super::{icons::glyph, widgets::color};

mod editor_icons;

pub(super) const EDITOR_MENU_FONT: &str = "inter-reference-editor-popup";
use crate::{
    presentation::Icon,
    theme::{EDITOR_MENU_ARROW_COLOR, ISLAND_DARK, Palette, metrics},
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
    style.visuals.menu_corner_radius = metrics::EDITOR_MENU_CORNER_RADIUS.into();
    style.visuals.popup_shadow = Shadow {
        offset: [0, 0],
        blur: metrics::EDITOR_MENU_SHADOW_BLUR,
        spread: 0,
        color: Color32::from_black_alpha(metrics::EDITOR_MENU_SHADOW_ALPHA),
    };
}

#[derive(Clone, Copy)]
pub(super) struct RowStyle {
    start: f32,
    end: f32,
    icon_gutter: f32,
    editor: bool,
}

impl RowStyle {
    const PROJECT: Self = Self {
        start: metrics::PROJECT_MENU_INNER_X,
        end: metrics::PROJECT_MENU_INNER_X,
        icon_gutter: metrics::PROJECT_MENU_ICON_GUTTER,
        editor: false,
    };

    pub const fn editor(icons: bool) -> Self {
        Self {
            start: metrics::EDITOR_MENU_TEXT_INSET,
            end: metrics::EDITOR_MENU_END_INSET,
            editor: true,
            icon_gutter: if icons {
                metrics::PROJECT_MENU_ICON_GUTTER
            } else {
                0.
            },
        }
    }

    fn font_id(self) -> FontId {
        if self.editor {
            FontId::new(
                metrics::BODY_SIZE,
                FontFamily::Name(EDITOR_MENU_FONT.into()),
            )
        } else {
            FontId::proportional(metrics::BODY_SIZE)
        }
    }

    fn text_width(self, ui: &Ui, value: &str) -> f32 {
        ui.painter()
            .layout_no_wrap(value.to_owned(), self.font_id(), color(ISLAND_DARK.primary))
            .size()
            .x
    }

    pub fn width(self, ui: &Ui, label: &str, shortcut: Option<&str>, submenu: bool) -> f32 {
        if self.editor {
            // В IDEA preferredSize — по самому широкому реальному пункту,
            // с отдельными правилами для accelerator и стрелки каскада.
            let gap = metrics::EDITOR_MENU_ITEM_GAP;
            let label = self.text_width(ui, label).ceil();
            let base = label + self.icon_gutter + 2. * metrics::EDITOR_MENU_ITEM_INNER_X + 4. * gap;
            let width = base
                + if submenu {
                    16.
                } else {
                    shortcut.map_or(0., |text| self.text_width(ui, text).ceil() + 7. * gap)
                };
            // Внешние поля симметричны и чётны в сумме. Swing округляет
            // preferred width каждого пункта до нечётного числа.
            return width
                + if (width as u32).is_multiple_of(2) {
                    1.
                } else {
                    0.
                };
        }
        let trailing = if submenu {
            16.
        } else {
            shortcut.map_or(0., |text| self.text_width(ui, text))
        };
        self.start
            + self.end
            + self.icon_gutter
            + self.text_width(ui, label)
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
        let offset = if style.editor {
            metrics::EDITOR_MENU_ICON_X
        } else {
            metrics::PROJECT_MENU_INNER_X
        };
        let center = pos2(rect.left() + offset + 8., rect.center().y);
        let rgb = if row.enabled {
            palette.icon
        } else {
            palette.menu_disabled
        };
        if !style.editor || !editor_icons::paint(&painter, icon, center, color(rgb)) {
            glyph(&painter, icon, center, 16., rgb);
        }
    }
    let font = style.font_id();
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
            let center = pos2(right - 8., y);
            let rgb = if !row.enabled {
                palette.menu_disabled
            } else if style.editor {
                EDITOR_MENU_ARROW_COLOR
            } else {
                palette.icon
            };
            if !style.editor
                || !editor_icons::paint(&painter, Icon::ChevronRight, center, color(rgb))
            {
                glyph(&painter, Icon::ChevronRight, center, 16., rgb);
            }
        }
        Trailing::Preview { text, shortcut } => {
            let label_w = style.text_width(ui, row.label);
            let mut preview_left = left + label_w + gap;
            if let Some(shortcut) = shortcut {
                let shortcut_w = style.text_width(ui, shortcut);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;

    #[test]
    fn editor_popup_native_round_frame_preserves_row_geometry() {
        use eframe::egui::{CornerRadius, Frame, Shape, StrokeKind};

        let mut style = Style::default();
        editor_menu_style(&mut style);
        let frame = Frame::popup(&style);
        let content = Rect::from_min_size(pos2(20., 30.), vec2(200., 100.));
        let outer = content.expand2(vec2(8., 6.));
        assert_eq!(frame.outer_rect(content), outer);
        let Shape::Vec(parts) = frame.paint(content) else {
            panic!("ожидалась отдельная тень и закруглённая рамка меню");
        };
        let [Shape::Rect(shadow), Shape::Rect(body)] = parts.as_slice() else {
            panic!("неверные слои рамки меню редактора");
        };
        assert_eq!(body.rect, outer);
        assert_eq!(body.corner_radius, CornerRadius::same(8));
        assert_eq!(body.fill, color(ISLAND_DARK.popup));
        assert_eq!(body.stroke, Stroke::new(1., color(ISLAND_DARK.outline)));
        assert_eq!(body.stroke_kind, StrokeKind::Inside);
        assert_eq!(shadow.rect, outer);
        assert_eq!(shadow.blur_width, 10.);
        let margin = frame.shadow.margin();
        assert_eq!(
            [margin.left, margin.top, margin.right, margin.bottom],
            [5.; 4]
        );
        assert_eq!(metrics::EDITOR_MENU_SUBMENU_OVERLAP, -1.);
    }

    #[test]
    fn editor_popup_width_reserves_reference_columns_without_changing_tree_style() {
        let context = eframe::egui::Context::default();
        super::super::widgets::configure_theme(&context, &ISLAND_DARK);
        context
            .run_headless_ui(eframe::egui::RawInput::default(), |ui| {
                let editor = RowStyle::editor(true);
                let label = "Вставить";
                let base = editor.width(ui, label, None, false);
                assert_eq!(
                    base - RowStyle::editor(false).width(ui, label, None, false),
                    18.
                );
                assert_eq!(editor.width(ui, label, None, true) - base, 16.);
                let shortcut = "Ctrl+V";
                let accelerator = editor.width(ui, label, Some(shortcut), false)
                    - base
                    - editor.text_width(ui, shortcut).ceil();
                // Суммарный зазор accelerator — 28px (7×4); нечётная ширина
                // Swing может добавить или убрать в сравнении один пиксель.
                assert!((27. ..=29.).contains(&accelerator));
                assert!(editor.font_id().family != RowStyle::PROJECT.font_id().family);
            })
            .drop_without_applying_deltas();
    }
}
