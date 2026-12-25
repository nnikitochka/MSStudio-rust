//! Terminal-only projection of independent sessions into the IDEA-style header.
use super::{Pane, Request};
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
    Align2, Color32, Rect, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};

pub(super) fn draw(
    pane: &Pane,
    ui: &mut Ui,
    header: Rect,
    active: bool,
    localization: Localization,
    palette: &Palette,
) {
    let area = header
        .with_min_x(header.left() + metrics::TERMINAL_CAPTION_WIDTH)
        .with_max_x(header.right() - metrics::TERMINAL_HEADER_TRAILING);
    if !area.is_positive() {
        return;
    }
    let count = pane.sessions.tabs().len();
    // Keep every real tab and its close target in the row at minimum window
    // width. Wide labels are clipped to their own card, not to the next tab.
    let width_limit = (area.width() - metrics::TOOLBAR_BUTTON_SIZE).max(0.) / count.max(1) as f32;
    let mut x = area.left();
    let y = (header.center().y - metrics::TAB_HEIGHT * 0.5).floor();
    for tab in pane.sessions.tabs() {
        let label = Pane::tab_name(localization, tab.id);
        let width = (text_width(ui.painter(), &label, metrics::BODY_SIZE) + 52.)
            .min(width_limit)
            .max(0.);
        let slot = Rect::from_min_size(pos2(x, y), vec2(width, metrics::TAB_HEIGHT));
        x += width;
        let card = slot.shrink2(vec2(metrics::TAB_CARD_INSET.min(width * 0.2), 0.));
        if !card.is_positive() {
            continue;
        }
        let selected = pane.sessions.active_id() == Some(tab.id);
        let close_rect = card.with_min_x((card.right() - 24.).max(card.left()));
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
        select.widget_info(|| WidgetInfo::selected(Role::Tab, enabled, selected, &label));
        let close_label = localization
            .text(Key::TerminalCloseTab)
            .replace("{tab}", &label);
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
        let inset = if let Some(rgb) = status_color {
            ui.painter()
                .circle_filled(select_rect.left_center() + vec2(7., 0.), 2.5, color(rgb));
            14.
        } else {
            8.
        };
        let name_clip = select_rect.with_min_x(select_rect.left() + inset);
        if name_clip.is_positive() {
            text(
                &ui.painter().with_clip_rect(name_clip),
                name_clip.left_center(),
                Align2::LEFT_CENTER,
                &label,
                metrics::BODY_SIZE,
                if tab.retiring || !selected && !hover {
                    palette.tab_dimmed_text
                } else {
                    palette.primary
                },
            );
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
        let select = select.on_hover_text(Pane::tab_status(tab, localization));
        // Disjoint hit areas prevent a close click from changing selection.
        if close.on_hover_text(close_label).clicked() && enabled {
            pane.request.set(Some(Request::Close(tab.id)));
        } else if select.clicked() && enabled {
            pane.request.set(Some(Request::Select(tab.id)));
        }
    }

    let add = Rect::from_min_size(
        pos2(x, y),
        vec2(metrics::TOOLBAR_BUTTON_SIZE, metrics::TAB_HEIGHT),
    )
    .intersect(area);
    if add.is_positive() {
        if pane.sessions.can_open() {
            if IconButton::new(Icon::Plus)
                .side(16.)
                .show(
                    ui,
                    "terminal-add-tab",
                    add,
                    localization.text(Key::TerminalNewTab),
                    palette,
                )
                .clicked()
            {
                pane.request.set(Some(Request::NewTab));
            }
        } else {
            control_response(
                ui,
                "terminal-add-tab",
                add,
                localization.text(Key::TerminalSessionLimit),
                false,
            )
            .on_hover_text(localization.text(Key::TerminalSessionLimit));
            glyph(
                ui.painter(),
                Icon::Plus,
                add.center(),
                16.,
                palette.secondary,
            );
        }
    }
    let status_rect = area.with_min_x(add.right() + 10.);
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
