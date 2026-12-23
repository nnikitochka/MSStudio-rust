use super::{
    Studio,
    widgets::{color, control_action, text, text_width, toolbar_cell},
};
use crate::{
    presentation::{Action, DetailsModel, TerminalModel},
    theme::{Palette, metrics},
};
use eframe::egui::{Align2, FontId, Rect, Ui, pos2, vec2};

impl Studio {
    pub(super) fn console(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &TerminalModel,
        actions: &mut Vec<Action>,
    ) {
        let palette = self.palette;
        let painter = ui.painter().with_clip_rect(rect);
        let title = self.localization.text(model.title);
        pane_heading(&painter, rect, title, palette);
        let middle = rect.top() + metrics::PANE_HEADER_HEIGHT * 0.5;
        let tab = self.localization.text(model.tab);
        let left = rect.left() + 20. + text_width(&painter, title, metrics::BODY_SIZE);
        let tab_rect = Rect::from_min_size(
            pos2(left, middle - 12.5),
            vec2(text_width(&painter, tab, metrics::SMALL_SIZE) + 16., 25.),
        );
        painter.rect_filled(tab_rect, metrics::CONTROL_RADIUS, color(palette.alternate));
        text(
            &painter,
            tab_rect.left_center() + vec2(8., 0.),
            Align2::LEFT_CENTER,
            tab,
            metrics::SMALL_SIZE,
            palette.muted,
        );
        actions.extend(control_action(
            ui,
            "hide-console",
            toolbar_cell(rect.right() - 34., middle),
            model.hide,
            self.localization,
            palette,
            18.,
        ));
        let mut y = rect.top() + metrics::PANE_HEADER_HEIGHT + 5.;
        for (line, rgb) in [
            (
                self.localization
                    .text(model.heading)
                    .replace("{project}", model.project),
                palette.success,
            ),
            (self.localization.text(model.body).to_owned(), palette.muted),
        ] {
            painter.text(
                pos2(rect.left() + 12., y),
                Align2::LEFT_TOP,
                line,
                FontId::monospace(metrics::SMALL_SIZE),
                color(rgb),
            );
            y += metrics::EDITOR_LINE_HEIGHT;
        }
    }

    pub(super) fn details_panel(&self, ui: &Ui, rect: Rect, model: &DetailsModel) {
        let painter = ui.painter().with_clip_rect(rect);
        pane_heading(
            &painter,
            rect,
            self.localization.text(model.title),
            self.palette,
        );
        let x = rect.left() + 12.;
        let y = rect.top() + metrics::PANE_HEADER_HEIGHT;
        text(
            &painter,
            pos2(x, y),
            Align2::LEFT_TOP,
            model
                .file_name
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
            rect.width() - 24.,
        );
        painter.galley(pos2(x, y + 44.), notice, color(self.palette.secondary));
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
