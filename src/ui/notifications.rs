//! Отрисовка журнала уведомлений. UI только формирует типизированные действия.
use eframe::egui::{
    Align, Align2, Button, Frame, Layout, Margin, Popup, Rect, RichText, ScrollArea, Sense, Ui,
    pos2, vec2,
};

use super::{
    Studio,
    icons::{Icon, glyph},
    scroll::{IslandScrollArea, panel_bottom_margin},
    widgets::{IconButton, color, control_action, header_divider, section, text, toolbar_cell},
};
use crate::{
    localization::Key,
    presentation::{
        Action, Control, Notification, NotificationAction, NotificationSeverity,
        NotificationsModel, PanelId,
    },
    theme::{Palette, metrics},
};

pub(super) fn severity_color(palette: &Palette, severity: NotificationSeverity) -> u32 {
    match severity {
        NotificationSeverity::Error => palette.editor.error,
        NotificationSeverity::Warning => palette.warning,
        NotificationSeverity::Info => palette.editor.link,
    }
}

fn action(label: Key, icon: Icon, intent: NotificationAction, enabled: bool) -> Control {
    Control {
        label,
        icon,
        action: Action::Notification(intent),
        enabled,
        selected: false,
        active: false,
    }
}

impl Studio {
    pub(super) fn notifications_panel(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &NotificationsModel,
        actions: &mut Vec<Action>,
    ) {
        let mut pane = section(ui, "notifications-pane", rect, Layout::top_down(Align::Min));
        let header = self.notifications_heading(&mut pane, rect, model, actions);
        header_divider(&pane, header, self.palette);

        let body = rect.with_min_y(header.bottom());
        if !body.is_positive() {
            return;
        }
        let mut content = section(
            &mut pane,
            "notifications-list",
            body,
            Layout::top_down(Align::Min),
        );
        if model.is_empty() {
            content.centered_and_justified(|ui| {
                ui.weak(self.localization.text(Key::NotificationsEmpty))
            });
            return;
        }
        let inset = metrics::NOTIFICATION_LIST_INSET;
        ScrollArea::vertical()
            .id_salt("notifications-timeline")
            .auto_shrink([false, false])
            .content_margin(Margin {
                left: inset,
                right: inset + metrics::SCROLLBAR_WIDTH as i8,
                top: inset,
                ..panel_bottom_margin()
            })
            .show_island(&mut content, |ui| {
                ui.spacing_mut().item_spacing.y = metrics::NOTIFICATION_CARD_GAP;
                for entry in model.entries().rev() {
                    ui.push_id(entry.id, |ui| self.notification_card(ui, entry, actions));
                }
            });
    }

    fn notifications_heading(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &NotificationsModel,
        actions: &mut Vec<Action>,
    ) -> Rect {
        let header = HeaderLayout::new(rect);
        let loc = self.localization;
        let palette = self.palette;
        if header.title.is_positive() {
            text(
                &ui.painter().with_clip_rect(header.title),
                pos2(header.title.left() + 12., header.title.center().y),
                Align2::LEFT_CENTER,
                loc.text(Key::NotificationsTitle),
                metrics::BODY_SIZE,
                palette.primary,
            );
            let title = ui.interact(
                header.title,
                ui.make_persistent_id("notifications-heading"),
                Sense::click(),
            );
            if title.double_clicked() {
                actions.push(Action::TogglePanelMaximized(PanelId::Notifications));
            } else if title.clicked() && !model.active {
                actions.push(Action::FocusPanel(PanelId::Notifications));
            }
        }
        let hide = Control {
            label: Key::NotificationsHide,
            icon: Icon::HideToolWindow,
            action: Action::HidePanel(PanelId::Notifications),
            enabled: true,
            selected: false,
            active: false,
        };
        let read = action(
            Key::NotificationsReadAll,
            Icon::Check,
            NotificationAction::ReadAll,
            model.unread.is_some(),
        );
        let clear = action(
            Key::NotificationsClear,
            Icon::Trash,
            NotificationAction::Clear,
            !model.is_empty(),
        );
        if let Some(hit) = header.hide.filter(|hit| hit.is_positive()) {
            actions.extend(control_action(ui, "hide", hit, hide, loc, palette, 18.));
        }
        match header.tools {
            HeaderTools::Inline { read_at, clear_at } => {
                actions.extend(control_action(
                    ui, "read-all", read_at, read, loc, palette, 16.,
                ));
                actions.extend(control_action(
                    ui, "clear", clear_at, clear, loc, palette, 16.,
                ));
            }
            HeaderTools::Overflow(hit) if hit.is_positive() => {
                let response = IconButton::new(Icon::More).show(
                    ui,
                    "notification-actions",
                    hit,
                    loc.text(Key::NotificationsActions),
                    palette,
                );
                Popup::menu(&response).show(|ui| {
                    for control in [
                        Some(read),
                        Some(clear),
                        header.hide.is_none().then_some(hide),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if ui
                            .add_enabled(control.enabled, Button::new(loc.text(control.label)))
                            .clicked()
                        {
                            actions.push(control.action);
                            ui.close();
                        }
                    }
                });
            }
            HeaderTools::Overflow(_) => {}
        }
        header.rect
    }

    fn notification_card(&self, ui: &mut Ui, entry: &Notification, actions: &mut Vec<Action>) {
        let palette = self.palette;
        let tint = color(severity_color(palette, entry.severity));
        let source = self.localization.text(entry.source.label());
        let severity = self.localization.text(entry.severity.label());
        let detail = self.localization.text(entry.detail);
        Frame::new()
            .inner_margin(Margin::same(metrics::NOTIFICATION_CARD_PADDING))
            .fill(color(if entry.unread {
                palette.alternate
            } else {
                palette.island
            }))
            .corner_radius(metrics::CONTROL_RADIUS)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                let title = ui.horizontal_top(|ui| {
                    let side = 14.;
                    let (icon, response) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
                    let painter = ui.painter();
                    let at = icon.center();
                    painter.circle_stroke(at, side * 0.43, (1.1, tint));
                    if entry.severity != NotificationSeverity::Info {
                        painter.line_segment([at - vec2(0., 3.), at + vec2(0., 0.5)], (1.4, tint));
                        painter.circle_filled(at + vec2(0., 2.8), 0.8, tint);
                    } else {
                        painter.circle_filled(at - vec2(0., 2.8), 0.8, tint);
                        painter.line_segment([at - vec2(0., 0.5), at + vec2(0., 3.)], (1.4, tint));
                    }
                    response.on_hover_text(severity);
                    ui.label(RichText::new(source).strong());
                });
                if title.response.interact(Sense::click()).clicked() {
                    actions.push(Action::FocusPanel(PanelId::Notifications));
                    actions.push(Action::Notification(NotificationAction::Read(entry.id)));
                }
                ui.label(detail);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(entry.timestamp.as_ref())
                            .small()
                            .color(color(palette.muted)),
                    );
                    if entry.count > 1 {
                        let count = self
                            .localization
                            .text(Key::NotificationsRepeated)
                            .replace("{count}", &entry.count.to_string());
                        ui.label(RichText::new(count).small().color(color(palette.muted)));
                    }
                    for (id, button) in [
                        (
                            "read",
                            action(
                                Key::NotificationsRead,
                                Icon::Check,
                                NotificationAction::Read(entry.id),
                                entry.unread,
                            ),
                        ),
                        (
                            "copy",
                            action(
                                Key::NotificationsCopy,
                                Icon::Copy,
                                NotificationAction::Copy(entry.id),
                                true,
                            ),
                        ),
                        (
                            "dismiss",
                            action(
                                Key::NotificationsDismiss,
                                Icon::X,
                                NotificationAction::Dismiss(entry.id),
                                true,
                            ),
                        ),
                    ] {
                        let side = metrics::NOTIFICATION_ACTION_SIZE;
                        let (_, hit) = ui.allocate_space(vec2(side, side));
                        actions.extend(control_action(
                            ui,
                            id,
                            hit,
                            button,
                            self.localization,
                            palette,
                            15.,
                        ));
                    }
                });
            });
    }
}

enum HeaderTools {
    Inline { read_at: Rect, clear_at: Rect },
    Overflow(Rect),
}

struct HeaderLayout {
    rect: Rect,
    title: Rect,
    hide: Option<Rect>,
    tools: HeaderTools,
}

impl HeaderLayout {
    fn new(pane: Rect) -> Self {
        let rect = pane.with_max_y((pane.top() + metrics::PANE_HEADER_HEIGHT).min(pane.bottom()));
        let cell = |offset| toolbar_cell(rect.right() - offset, rect.center().y).intersect(rect);
        let (hide, tools, title_right) = if rect.width() >= 210. {
            let read_at = cell(94.);
            (
                Some(cell(34.)),
                HeaderTools::Inline {
                    read_at,
                    clear_at: cell(64.),
                },
                read_at.left(),
            )
        } else {
            let hide = (rect.width() >= 64.).then(|| cell(34.));
            let hit = cell(if hide.is_some() { 64. } else { 34. });
            (hide, HeaderTools::Overflow(hit), hit.left())
        };
        Self {
            rect,
            title: rect.with_max_x(title_right),
            hide,
            tools,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_clips_title_before_action_buttons_at_narrow_widths() {
        for width in [30., 64., 170., 185., 205., 210., 280.] {
            let rect = Rect::from_min_size(pos2(40., 20.), vec2(width, 420.));
            let header = HeaderLayout::new(rect);
            match header.tools {
                HeaderTools::Inline { read_at, clear_at } => {
                    let hide = header.hide.unwrap();
                    assert!(width >= 210.);
                    assert!(header.title.right() <= read_at.left());
                    assert!(read_at.right() <= clear_at.left());
                    assert!(clear_at.right() <= hide.left());
                }
                HeaderTools::Overflow(hit) => {
                    assert!(width < 210.);
                    assert!(hit.is_positive(), "меню доступно при {width} px");
                    assert!(header.title.right() <= hit.left());
                    if let Some(hide) = header.hide {
                        assert!(hit.right() <= hide.left());
                    } else {
                        assert!(width < 64., "скрытие панели находится в меню");
                    }
                }
            }
        }
    }
}
