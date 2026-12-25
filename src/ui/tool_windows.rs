use super::{
    Studio,
    widgets::{color, control_action, header_divider, section, text, toolbar_cell},
};
use crate::{
    presentation::{Action, Control, DetailsModel, TerminalModel},
    theme::{Palette, metrics},
};
use eframe::egui::{Align, Align2, FontId, Layout, Rect, Sense, Ui, pos2};

impl Studio {
    pub(super) fn console(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &TerminalModel,
        actions: &mut Vec<Action>,
    ) {
        let mut ui = section(ui, "terminal-pane", rect, Layout::top_down(Align::Min));
        let heading = self.tool_window_heading(
            &mut ui,
            rect,
            Heading {
                title: self.localization.text(model.title),
                hide: model.hide,
                focus: model.focus_action,
                maximize: model.maximize_action,
                active: model.active,
                title_width: Some(metrics::TERMINAL_CAPTION_WIDTH),
            },
            actions,
        );
        self.terminal.header(
            &mut ui,
            heading,
            model.active,
            self.localization,
            self.palette,
        );
        header_divider(&ui, heading, self.palette);
        let body = rect.with_min_y(heading.bottom());
        self.terminal.draw(
            &mut ui,
            body,
            model,
            self.localization,
            self.palette,
            actions,
        );
    }

    pub(super) fn details_panel(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &DetailsModel,
        actions: &mut Vec<Action>,
    ) {
        let mut ui = section(ui, "details-pane", rect, Layout::top_down(Align::Min));
        let painter = ui.painter().clone();
        let title = self.localization.text(model.title);
        let heading = self.tool_window_heading(
            &mut ui,
            rect,
            Heading {
                title,
                hide: model.hide,
                focus: model.focus_action,
                maximize: model.maximize_action,
                active: model.active,
                title_width: None,
            },
            actions,
        );
        let body = Rect::from_min_max(pos2(rect.left(), heading.bottom()), rect.max);
        if !model.active
            && body.is_positive()
            && ui
                .interact(body, ui.make_persistent_id("content-focus"), Sense::click())
                .clicked()
        {
            actions.push(model.focus_action);
        }
        let x = rect.left() + 12.;
        let y = rect.top() + metrics::PANE_HEADER_HEIGHT;
        text(
            &painter,
            pos2(x, y),
            Align2::LEFT_TOP,
            model
                .file_name
                .as_deref()
                .unwrap_or(self.localization.text(model.empty)),
            metrics::BODY_SIZE,
            self.palette.primary,
        );
        text(
            &painter,
            pos2(x, y + 23.),
            Align2::LEFT_TOP,
            model.language.unwrap_or(""),
            metrics::SMALL_SIZE,
            self.palette.muted,
        );
        let notice = painter.layout(
            self.localization.text(model.notice).to_owned(),
            FontId::proportional(metrics::SMALL_SIZE),
            color(self.palette.secondary),
            (rect.width() - 24.).max(1.),
        );
        painter.galley(pos2(x, y + 44.), notice, color(self.palette.secondary));
    }

    /// Заголовок tool window активирует её; двойной клик разворачивает
    /// именно панель, а не системное окно. Семантика действия в диспетчере.
    fn tool_window_heading(
        &self,
        ui: &mut Ui,
        rect: Rect,
        heading: Heading<'_>,
        actions: &mut Vec<Action>,
    ) -> Rect {
        let header = rect.with_max_y((rect.top() + metrics::PANE_HEADER_HEIGHT).min(rect.bottom()));
        let painter = ui.painter().clone();
        pane_heading(&painter, rect, heading.title, self.palette);
        let middle = rect.top() + metrics::PANE_HEADER_HEIGHT * 0.5;
        let hide_rect = toolbar_cell(rect.right() - 34., middle).intersect(header);
        let title_end = heading.title_width.map_or(hide_rect.left(), |width| {
            (header.left() + width).min(hide_rect.left())
        });
        let title_rect = header.with_max_x(title_end.max(header.left()));
        if title_rect.is_positive() {
            let response = ui.interact(
                title_rect,
                ui.make_persistent_id("pane-header"),
                Sense::click(),
            );
            if response.double_clicked() {
                actions.push(heading.maximize);
            } else if response.clicked() && !heading.active {
                actions.push(heading.focus);
            }
        }
        if hide_rect.is_positive() {
            actions.extend(control_action(
                ui,
                "hide-pane",
                hide_rect,
                heading.hide,
                self.localization,
                self.palette,
                18.,
            ));
        }
        header
    }
}

fn pane_heading(painter: &eframe::egui::Painter, rect: Rect, label: &str, palette: &Palette) {
    text(
        painter,
        pos2(
            rect.left() + 12.,
            rect.top() + metrics::PANE_HEADER_HEIGHT * 0.5,
        ),
        Align2::LEFT_CENTER,
        label,
        metrics::BODY_SIZE,
        palette.primary,
    );
}

struct Heading<'a> {
    title: &'a str,
    hide: Control,
    focus: Action,
    maximize: Action,
    active: bool,
    title_width: Option<f32>,
}
