//! Правая группа заголовка по RedesignedRunWidget: только доступные возможности.
use eframe::egui::{FontId, Popup, Rect, Response, ScrollArea, Ui, text::LayoutJob, vec2};

use super::{
    Studio,
    icons::{Icon, glyph},
    scroll::IslandScrollArea,
    terminal::RunSlot,
    widgets::{color, control_response, text_width, toolbar_cell},
};
use crate::{
    localization::Key,
    presentation::{Action, RunModel, ToolbarModel},
    theme::{Palette, metrics},
};

pub(super) const fn minimum_width() -> f32 {
    metrics::RUN_WIDGET_TRAILING
        + 2. * metrics::TOOLBAR_BUTTON_SIZE
        + metrics::RUN_WIDGET_SELECTOR_MIN
}

impl Studio {
    pub(super) fn server_run_widget(
        &self,
        ui: &mut Ui,
        bounds: Rect,
        run: &RunModel,
        slot: RunSlot,
        toolbar: &ToolbarModel,
        actions: &mut Vec<Action>,
    ) -> f32 {
        let middle = bounds.center().y;
        let width = metrics::TOOLBAR_BUTTON_SIZE;
        let mut right = bounds.right() - metrics::RUN_WIDGET_TRAILING;
        let (stop, running) = match slot {
            RunSlot::Running(id) => (Some(id), true),
            RunSlot::Stopping(_) => (None, true),
            _ => (None, false),
        };
        if right - 2. * width < bounds.left() {
            return bounds.right();
        }
        // InactiveStopActionPlaceholder в IDEA: пустая, некликабельная
        // ячейка. Повторный клик по Run никогда не попадает на новый Stop.
        right -= width;
        if running {
            let response = run_button(
                ui,
                "stop-server",
                toolbar_cell(right, middle),
                Icon::Stop,
                stop.is_some().then_some(self.palette.run_stop),
                self.localization.text(if stop.is_some() {
                    Key::ToolbarStop
                } else {
                    Key::ToolbarRunStopping
                }),
                stop.is_some(),
                self.palette,
            );
            if let Some(id) = stop.filter(|_| response.clicked()) {
                actions.push(Action::StopServer(id));
            }
        }

        let (action, label) = match slot {
            RunSlot::Ready | RunSlot::Previous => match run.core.as_ref() {
                Ok(_) => (
                    Some(Action::RunServer(run.binding.id())),
                    if matches!(slot, RunSlot::Previous) {
                        Key::ToolbarRunAgain
                    } else {
                        Key::ToolbarRun
                    },
                ),
                Err(&key) => (None, key),
            },
            RunSlot::Starting(id) => (Some(Action::ShowServerConsole(id)), Key::ToolbarRunStarting),
            RunSlot::Running(id) => (Some(Action::ShowServerConsole(id)), Key::ToolbarRunConsole),
            RunSlot::Stopping(id) => (Some(Action::ShowServerConsole(id)), Key::ToolbarRunStopping),
            RunSlot::Unavailable => (None, Key::TerminalSessionLimit),
            RunSlot::Finishing => (None, Key::TerminalClosing),
        };
        let message = self.localization.text(label);
        let description = match run.core.as_ref() {
            Ok(core) => format!(
                "{} · {}\n{}",
                run.name,
                run.binding.path().join(&core.jar).display(),
                message
            ),
            Err(_) => format!("{}\n{}", run.name, message),
        };
        right -= width;
        let response = run_button(
            ui,
            "run-server",
            toolbar_cell(right, middle),
            Icon::Run,
            running.then_some(self.palette.run_active),
            &description,
            action.is_some(),
            self.palette,
        );
        if let Some(action) = action.filter(|_| response.clicked()) {
            actions.push(action);
        }

        let label_left = 32.;
        let label_right = 24.;
        let width = (text_width(ui.painter(), &run.name, metrics::BODY_SIZE)
            + label_left
            + label_right
            + 2.)
            .min(metrics::RUN_WIDGET_SELECTOR_MAX)
            .min(right - bounds.left());
        if width >= metrics::RUN_WIDGET_SELECTOR_MIN {
            right -= width;
            let rect = bounds.with_min_x(right).with_max_x(right + width);
            let label = self.localization.text(Key::ToolbarRunConfiguration);
            let response =
                control_response(ui, "run-configuration", rect, label, toolbar.roots_enabled);
            chrome_background(
                ui,
                rect,
                &response,
                toolbar.roots_enabled,
                None,
                self.palette,
            );
            glyph(
                ui.painter(),
                Icon::Cube,
                rect.left_center() + vec2(18., 0.),
                16.,
                self.palette.icon,
            );
            glyph(
                ui.painter(),
                Icon::ChevronDown,
                rect.right_center() - vec2(13., 0.),
                16.,
                self.palette.icon,
            );
            let label_rect = rect
                .with_min_x(rect.left() + label_left)
                .with_max_x(rect.right() - label_right);
            if label_rect.is_positive() {
                let rgb = color(self.palette.primary);
                let mut job = LayoutJob::simple(
                    run.name.to_string(),
                    FontId::proportional(metrics::BODY_SIZE),
                    rgb,
                    label_rect.width(),
                );
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                let painter = ui.painter().with_clip_rect(label_rect);
                let galley = painter.layout_job(job);
                painter.galley(
                    label_rect.left_center() - vec2(0., galley.size().y / 2.),
                    galley,
                    rgb,
                );
            }
            let response = response.on_hover_text(description);
            if toolbar.roots_enabled {
                Popup::menu(&response).show(|ui| {
                    ui.set_min_width(180.);
                    ui.set_max_width(320.);
                    ScrollArea::vertical()
                        .max_height(280.)
                        .show_island(ui, |ui| {
                            for root in &toolbar.roots {
                                if ui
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
        }
        right
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "a toolbar control carries its geometry and state"
)]
fn run_button(
    ui: &mut Ui,
    id: &str,
    rect: Rect,
    icon: Icon,
    fill: Option<u32>,
    description: &str,
    enabled: bool,
    palette: &Palette,
) -> Response {
    let response = control_response(ui, id, rect, description, enabled);
    chrome_background(ui, rect, &response, enabled, fill, palette);
    let rgb = if !enabled {
        palette.secondary
    } else if fill.is_some() {
        palette.on_accent
    } else {
        palette.run_icon
    };
    glyph(ui.painter(), icon, rect.center(), 16., rgb);
    response.on_hover_text(description)
}

fn chrome_background(
    ui: &Ui,
    rect: Rect,
    response: &Response,
    enabled: bool,
    fill: Option<u32>,
    palette: &Palette,
) {
    let pressed = enabled && response.is_pointer_button_down_on();
    let hover = enabled && response.hovered();
    let background = match fill {
        Some(rgb) if pressed => Some(darken(rgb, 40)),
        Some(rgb) if hover => Some(darken(rgb, 25)),
        Some(rgb) => Some(rgb),
        None if pressed => Some(palette.toolbar_pressed),
        None if hover => Some(palette.toolbar_hover),
        _ => None,
    };
    if let Some(rgb) = background {
        ui.painter().rect_filled(
            rect.shrink2(vec2(metrics::RUN_WIDGET_BUTTON_INSET, 2.)),
            metrics::CONTROL_RADIUS,
            color(rgb),
        );
    }
}

fn darken(rgb: u32, alpha: u32) -> u32 {
    let scale = |shift| ((rgb >> shift) & 0xffu32) * (255u32 - alpha) / 255u32;
    (scale(16) << 16) | (scale(8) << 8) | scale(0)
}
