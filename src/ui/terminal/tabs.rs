//! Проекция вкладок одной группы в заголовок панели по референсу IDEA.
use super::{Pane, Request, TerminalTab};
use crate::{
    localization::{Key, Localization},
    presentation::Icon,
    theme::{Palette, metrics},
    ui::{
        icons::glyph,
        widgets::{IconButton, color, control_response, text, text_width},
    },
};
use eframe::egui::{
    Align2, Button, Color32, FontId, Painter, Popup, Rect, Role, Sense, Stroke, StrokeKind, Ui,
    WidgetInfo, pos2, text::LayoutJob, vec2,
};
use msstudio::terminal::{SessionGroup, Tab};

const CLOSE_WIDTH: f32 = 24.;
const COMPACT_CLOSE_WIDTH: f32 = 20.;
const COMPACT_INSET: f32 = 2.;
const FULL_NAME_PADDING: f32 = 52.;

fn trailing(width: f32, group: SessionGroup) -> f32 {
    if group == SessionGroup::Shell {
        metrics::TERMINAL_HEADER_TRAILING
    } else {
        // В серверной панели кнопка скрытия находится над метриками, а не
        // в заголовке консоли. На узком разделителе уступаем этот зазор вкладкам.
        metrics::TERMINAL_HEADER_TRAILING
            .min((width - metrics::TERMINAL_CAPTION_WIDTH - metrics::TOOLBAR_BUTTON_SIZE).max(0.))
    }
}

pub(super) fn caption_width(width: f32, group: SessionGroup) -> f32 {
    metrics::TERMINAL_CAPTION_WIDTH
        .min((width - trailing(width, group) - metrics::TOOLBAR_BUTTON_SIZE).max(0.))
}

fn compact_width(painter: &Painter, tab: &Tab<TerminalTab>) -> f32 {
    2. * (metrics::TAB_CARD_INSET + COMPACT_INSET)
        + text_width(painter, &tab.id.number().to_string(), metrics::BODY_SIZE)
        + COMPACT_CLOSE_WIDTH
}

pub(super) fn draw(
    pane: &Pane,
    ui: &mut Ui,
    header: Rect,
    active: bool,
    localization: Localization,
    palette: &Palette,
) {
    let group = pane.group();
    let area = header
        .with_min_x(header.left() + caption_width(header.width(), group))
        .with_max_x(header.right() - trailing(header.width(), group));
    if !area.is_positive() {
        return;
    }
    let shell = group == SessionGroup::Shell;
    let count = pane.sessions.tabs_in(group).count();
    let add_width = if shell {
        metrics::TOOLBAR_BUTTON_SIZE
    } else {
        0.
    };
    let width_limit = (area.width() - add_width).max(0.) / count.max(1) as f32;
    let overflow = pane
        .sessions
        .tabs_in(group)
        .any(|tab| width_limit < compact_width(ui.painter(), tab));
    let y = (header.center().y - metrics::TAB_HEIGHT * 0.5).floor();
    let mut x = area.left();

    if overflow {
        let list = Rect::from_min_size(
            pos2(x, y),
            vec2(metrics::TOOLBAR_BUTTON_SIZE, metrics::TAB_HEIGHT),
        )
        .intersect(area);
        let add_separately = shell && area.right() - list.right() >= add_width;
        draw_overflow(
            pane,
            ui,
            list,
            shell && !add_separately,
            localization,
            palette,
        );
        x = list.right();
        if add_separately {
            x = draw_add(pane, ui, area, pos2(x, y), localization, palette);
        }
    } else {
        for tab in pane.sessions.tabs_in(group) {
            let label = Pane::tab_name(localization, tab);
            let preferred =
                text_width(ui.painter(), &label, metrics::BODY_SIZE) + FULL_NAME_PADDING;
            // У длинного названия сборки в достаточно широком слоте
            // сохраняем читаемый префикс. У тесных вкладок номер всегда целиком.
            let compact_min = compact_width(ui.painter(), tab);
            let compact =
                preferred > width_limit && (shell || width_limit < compact_min + CLOSE_WIDTH);
            let width = if compact {
                compact_min
            } else {
                preferred.min(width_limit)
            };
            let slot = Rect::from_min_size(pos2(x, y), vec2(width, metrics::TAB_HEIGHT));
            x += width;
            draw_tab(
                pane,
                ui,
                tab,
                slot,
                &label,
                compact,
                active,
                localization,
                palette,
            );
        }
        if shell {
            x = draw_add(pane, ui, area, pos2(x, y), localization, palette);
        }
    }

    let status_rect = area.with_min_x(x + 10.);
    if status_rect.is_positive()
        && let Some(status) = pane.header_status(localization)
    {
        text(
            &ui.painter().with_clip_rect(status_rect),
            status_rect.left_center(),
            Align2::LEFT_CENTER,
            &status,
            metrics::SMALL_SIZE,
            palette.muted,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_tab(
    pane: &Pane,
    ui: &mut Ui,
    tab: &Tab<TerminalTab>,
    slot: Rect,
    label: &str,
    compact: bool,
    active: bool,
    localization: Localization,
    palette: &Palette,
) {
    let card = slot.shrink2(vec2(metrics::TAB_CARD_INSET, 0.));
    let selected = pane.sessions.active_id(tab.group) == Some(tab.id);
    let close_width = if compact {
        COMPACT_CLOSE_WIDTH
    } else {
        CLOSE_WIDTH
    };
    let close_rect = card.with_min_x(card.right() - close_width);
    let select_rect = card.with_max_x(close_rect.left());
    let enabled = ui.is_enabled() && !tab.retiring;
    let select = ui.interact(
        select_rect,
        ui.make_persistent_id(("terminal-tab", tab.id)),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    select.widget_info(|| WidgetInfo::selected(Role::Tab, enabled, selected, label));
    let close_label = localization
        .text(Key::TerminalCloseTab)
        .replace("{tab}", label);
    let close = control_response(
        ui,
        ("terminal-close-tab", tab.id),
        close_rect,
        &close_label,
        enabled,
    );
    let hover = select.hovered() || close.hovered();
    let fill = match (selected, active, hover) {
        (true, true, _) => Some(palette.tab),
        (_, _, true) if enabled => Some(palette.tab_hover),
        (true, false, _) => Some(palette.inactive_tab),
        _ => None,
    };
    if let Some(fill) = fill {
        ui.painter()
            .rect_filled(card, metrics::TAB_CARD_RADIUS, color(fill));
    }
    if selected {
        ui.painter().rect_stroke(
            card,
            metrics::TAB_CARD_RADIUS,
            Stroke::new(
                1.,
                color(if active {
                    palette.tab_border
                } else {
                    palette.inactive_tab_border
                }),
            ),
            StrokeKind::Inside,
        );
    }
    let status_color = match tab.value.session.status() {
        msstudio::terminal::Status::Failed(_) => Some(palette.warning),
        msstudio::terminal::Status::Exited(_) => Some(palette.secondary),
        msstudio::terminal::Status::Closing if tab.retiring => Some(palette.secondary),
        _ => None,
    };
    let ink = if tab.retiring || !selected && !hover {
        palette.tab_dimmed_text
    } else {
        palette.primary
    };
    if compact {
        if let Some(rgb) = status_color {
            ui.painter()
                .circle_filled(card.left_top() + vec2(4., 4.), 2., color(rgb));
        }
        text(
            &ui.painter().with_clip_rect(select_rect),
            select_rect.center(),
            Align2::CENTER_CENTER,
            &tab.id.number().to_string(),
            metrics::BODY_SIZE,
            ink,
        );
    } else {
        let inset = if let Some(rgb) = status_color {
            ui.painter()
                .circle_filled(select_rect.left_center() + vec2(7., 0.), 2.5, color(rgb));
            14.
        } else {
            8.
        };
        let name_clip = select_rect.with_min_x(select_rect.left() + inset);
        if name_clip.is_positive() {
            let ink = color(ink);
            let mut job = LayoutJob::simple(
                label.into(),
                FontId::proportional(metrics::BODY_SIZE),
                ink,
                name_clip.width(),
            );
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            let painter = ui.painter().with_clip_rect(name_clip);
            let galley = painter.layout_job(job);
            painter.galley(
                name_clip.left_center() - vec2(0., galley.size().y * 0.5),
                galley,
                ink,
            );
        }
    }
    let center = close_rect.center();
    let color = if close.hovered() && enabled {
        let [r, g, b, a] = palette.tab_close_hover_background.to_be_bytes();
        ui.painter().circle_filled(
            center,
            metrics::TAB_ICON_SIZE * 0.5,
            Color32::from_rgba_unmultiplied(r, g, b, a),
        );
        palette.tab_close_icon_hover
    } else {
        palette.tab_close_icon
    };
    glyph(ui.painter(), Icon::X, center, 16., color);
    let select = select.on_hover_ui(|ui| {
        ui.label(label);
        ui.weak(Pane::tab_status(tab, localization));
    });
    // Щелчок по крестику не выбирает вкладку: зоны действий раздельны.
    if close.on_hover_text(close_label).clicked() && enabled {
        pane.request.set(Some(Request::Close(tab.id)));
    } else if select.clicked() && enabled {
        pane.request.set(Some(Request::Select(tab.id)));
    }
}

fn draw_add(
    pane: &Pane,
    ui: &mut Ui,
    area: Rect,
    position: eframe::egui::Pos2,
    localization: Localization,
    palette: &Palette,
) -> f32 {
    let add = Rect::from_min_size(
        position,
        vec2(metrics::TOOLBAR_BUTTON_SIZE, metrics::TAB_HEIGHT),
    )
    .intersect(area);
    if add.is_positive() {
        if pane.sessions.can_open() {
            let hint = crate::ui::keymap::hint(
                ui.ctx(),
                msstudio::keymap::ActionId::TerminalNewTab,
                localization.text(Key::TerminalNewTab),
            );
            if IconButton::new(Icon::Plus)
                .side(16.)
                .show(ui, "terminal-add-tab", add, &hint, palette)
                .clicked()
            {
                pane.request.set(Some(Request::NewTab));
            }
        } else {
            let tooltip = localization.text(Key::TerminalSessionLimit);
            control_response(ui, "terminal-add-tab", add, tooltip, false).on_hover_text(tooltip);
            glyph(
                &ui.painter().with_clip_rect(add),
                Icon::Plus,
                add.center(),
                16.,
                palette.secondary,
            );
        }
    }
    add.right()
}

fn draw_overflow(
    pane: &Pane,
    ui: &mut Ui,
    button: Rect,
    new_session_in_menu: bool,
    localization: Localization,
    palette: &Palette,
) {
    if !button.is_positive() {
        return;
    }
    let title = localization.text(Key::TerminalSessionList);
    let hint = pane.sessions.active(pane.group()).map_or_else(
        || title.into(),
        |tab| format!("{title} · {}", Pane::tab_name(localization, tab)),
    );
    let anchor = IconButton::new(Icon::ChevronDown)
        .side(button.width().min(16.))
        .show(ui, "terminal-tab-list", button, &hint, palette);
    // Как в TabListAction IntelliJ: если ряд не вмещает вкладки, список
    // предоставляет доступ к каждой. Закрытие остаётся отдельным действием.
    let width = (ui.ctx().content_rect().width() - 16.).clamp(0., 240.);
    Popup::menu(&anchor).show(|ui| {
        ui.set_width(width);
        let group = pane.group();
        for tab in pane.sessions.tabs_in(group) {
            let label = Pane::tab_name(localization, tab);
            let selected = pane.sessions.active_id(group) == Some(tab.id);
            let enabled = !tab.retiring;
            let name_width =
                (ui.available_width() - CLOSE_WIDTH - ui.spacing().item_spacing.x).max(0.);
            let row = ui.horizontal(|ui| {
                let select = ui
                    .add_enabled_ui(enabled, |ui| {
                        ui.add_sized(
                            vec2(name_width, 24.),
                            Button::selectable(selected, label.as_str()).truncate(),
                        )
                    })
                    .inner;
                let close = ui
                    .add_enabled_ui(enabled, |ui| {
                        ui.add_sized(vec2(CLOSE_WIDTH, 24.), Button::new("×"))
                    })
                    .inner;
                let close_label = localization
                    .text(Key::TerminalCloseTab)
                    .replace("{tab}", &label);
                close.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, &close_label));
                if close.on_hover_text(close_label).clicked() {
                    Some(Request::Close(tab.id))
                } else if select.on_hover_text(label).clicked() {
                    Some(Request::Select(tab.id))
                } else {
                    None
                }
            });
            if let Some(request) = row.inner {
                pane.request.set(Some(request));
                ui.close();
            }
        }
        if new_session_in_menu {
            ui.separator();
            let available = pane.sessions.can_open();
            if ui
                .add_enabled(
                    available,
                    Button::new(localization.text(Key::TerminalNewTab)).shortcut_text(
                        crate::ui::keymap::label(
                            ui.ctx(),
                            msstudio::keymap::ActionId::TerminalNewTab,
                        ),
                    ),
                )
                .on_disabled_hover_text(localization.text(Key::TerminalSessionLimit))
                .clicked()
            {
                pane.request.set(Some(Request::NewTab));
                ui.close();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_reserves_room_for_session_list_under_high_zoom() {
        for (group, width) in [
            (SessionGroup::Shell, 144.),
            (SessionGroup::Server, 85.),
            (SessionGroup::Shell, 680.),
            (SessionGroup::Server, 680.),
        ] {
            let caption = caption_width(width, group);
            assert!(width - caption - trailing(width, group) >= metrics::TOOLBAR_BUTTON_SIZE);
            assert_eq!(caption == metrics::TERMINAL_CAPTION_WIDTH, width == 680.,);
        }
    }

    #[test]
    fn empty_server_guidance_and_notices_live_in_body_only() {
        let l = Localization::russian();
        let pane = Pane {
            group: SessionGroup::Server,
            ..Pane::default()
        };
        assert_eq!(pane.header_status(l), None);
        assert_eq!(pane.status_text(l), l.text(Key::ServerConsoleIdle));
        pane.set_group_notice(SessionGroup::Server, Key::TerminalSessionLimit);
        assert_eq!(pane.header_status(l), None);
        assert_eq!(pane.status_text(l), l.text(Key::TerminalSessionLimit));
    }
}
