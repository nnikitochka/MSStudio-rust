//! Правая группа заголовка по RedesignedRunWidget: только доступные возможности.
use eframe::egui::{
    AsIdSalt, FontId, Popup, Rect, Response, ScrollArea, Ui, text::LayoutJob, vec2,
};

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
        + 3. * metrics::TOOLBAR_BUTTON_SIZE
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
        let (stop, running, cancel) = match slot {
            RunSlot::Running(id) => (Some(id), true, false),
            RunSlot::Restarting(id) => (Some(id), true, true),
            RunSlot::Stopping(id) => (Some(id), false, false),
            _ => (None, false, false),
        };
        if right - 3. * width < bounds.left() {
            return bounds.right();
        }
        // More располагается справа от Stop, как у старого ServerRunFlagsAction.
        right -= width;
        let more = toolbar_cell(right, middle);
        let more_label = self.localization.text(Key::ToolbarMore);
        let more_response = control_response(
            ui,
            (
                "run-more",
                run.project,
                run.binding.id(),
                run.binding.revision(),
                run.binding.path(),
            ),
            more,
            more_label,
            run.settings_available,
        );
        chrome_background(
            ui,
            more,
            &more_response,
            run.settings_available,
            None,
            self.palette,
        );
        glyph(
            ui.painter(),
            Icon::More,
            more.center(),
            16.,
            if run.settings_available {
                self.palette.run_more
            } else {
                self.palette.secondary
            },
        );
        if more_response.on_hover_text(more_label).clicked() && run.settings_available {
            actions.push(Action::OpenRunSettings(run.binding.id()));
        }

        // Stop виден во всех состояниях. Неактивная клетка не принимает клик.
        right -= width;
        let response = run_button(
            ui,
            (
                "stop-server",
                run.project,
                run.binding.id(),
                run.binding.revision(),
                run.binding.path(),
                stop,
                cancel,
            ),
            toolbar_cell(right, middle),
            Icon::Stop,
            stop.is_some().then_some(self.palette.run_stop),
            self.localization.text(if cancel {
                Key::ToolbarRerunCancel
            } else if matches!(slot, RunSlot::Stopping(_)) {
                Key::TerminalForceStopServer
            } else if stop.is_some() {
                Key::ToolbarStop
            } else if running {
                Key::ToolbarRunStopping
            } else {
                Key::ToolbarStopInactive
            }),
            stop.is_some(),
            self.palette,
        );
        if let Some(id) = stop.filter(|_| response.clicked()) {
            actions.push(Action::StopServer(id));
        }

        let (action, label, icon) = match slot {
            RunSlot::Ready | RunSlot::Previous if self.server_preflight.checking() => {
                (None, Key::ServerPreflightChecking, Icon::Run)
            }
            RunSlot::Ready | RunSlot::Previous => match run.core.as_ref() {
                Ok(_) => (
                    Some(Action::RunServer(run.binding.id())),
                    if matches!(slot, RunSlot::Previous) {
                        Key::ToolbarRunAgain
                    } else {
                        Key::ToolbarRun
                    },
                    Icon::Run,
                ),
                Err(&key) => (None, key, Icon::Run),
            },
            RunSlot::Running(id) => match run.core.as_ref() {
                Ok(_) => (
                    Some(Action::RerunServer(run.binding.id(), id)),
                    Key::ToolbarRerun,
                    Icon::Rerun,
                ),
                Err(&key) => (None, key, Icon::Rerun),
            },
            RunSlot::Restarting(_) => (None, Key::ToolbarRerunPending, Icon::Rerun),
            RunSlot::Starting => (None, Key::ToolbarRunStarting, Icon::Run),
            RunSlot::Stopping(_) => (None, Key::ToolbarRunStopping, Icon::Run),
            RunSlot::Unavailable => (None, Key::TerminalSessionLimit, Icon::Run),
            RunSlot::Finishing => (None, Key::TerminalClosing, Icon::Run),
        };
        let message = self.localization.text(label);
        let description = match run.core.as_ref() {
            Ok(core) => format!(
                "{} · {}\n{}",
                run.name,
                crate::presentation::display_native_path(&run.binding.path().join(&core.jar)),
                message
            ),
            Err(_) => format!("{}\n{}", run.name, message),
        };
        right -= width;
        let response = run_button(
            ui,
            (
                "run-server",
                run.project,
                run.binding.id(),
                run.binding.revision(),
                run.binding.path(),
                action,
            ),
            toolbar_cell(right, middle),
            icon,
            (running && action.is_some()).then_some(self.palette.run_active),
            &description,
            action.is_some(),
            self.palette,
        );
        if let Some(action) = action.filter(|action| {
            if matches!(action, Action::RerunServer(..)) {
                single_click(&response)
            } else {
                response.clicked()
            }
        }) {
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
    id: impl AsIdSalt,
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

// Первое действие Run уже исполнено; продолжение того же жеста
// не превращается в запрос перезапуска при быстром старте JVM.
fn single_click(response: &Response) -> bool {
    response.clicked() && !response.double_clicked() && !response.triple_clicked()
}

fn darken(rgb: u32, alpha: u32) -> u32 {
    let scale = |shift| ((rgb >> shift) & 0xffu32) * (255u32 - alpha) / 255u32;
    (scale(16) << 16) | (scale(8) << 8) | scale(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ISLAND_DARK;
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::{Context, Event, Modifiers, PointerButton, RawInput, pos2};

    fn frame(context: &Context, at: f64, id: (&str, u64), press: Option<bool>) -> (bool, bool) {
        let point = pos2(15., 15.);
        let mut events = vec![Event::PointerMoved(point)];
        if let Some(pressed) = press {
            events.push(Event::PointerButton {
                pos: point,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        let mut result = (false, false);
        context
            .run_headless_ui(
                RawInput {
                    time: Some(at),
                    events,
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(120., 60.))),
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    let response = run_button(
                        ui,
                        id,
                        Rect::from_min_size(pos2(0., 0.), vec2(30., 30.)),
                        Icon::Rerun,
                        None,
                        "test",
                        true,
                        &ISLAND_DARK,
                    );
                    result = (response.clicked(), single_click(&response));
                },
            )
            .drop_without_applying_deltas();
        result
    }

    #[test]
    fn rerun_ignores_continuation_of_run_click_but_accepts_deliberate_single_click() {
        let context = Context::default();
        let run = ("run", 1);
        let rerun = ("rerun", 1);
        frame(&context, 1., run, None);
        frame(&context, 1.1, run, Some(true));
        assert_eq!(frame(&context, 1.12, run, Some(false)), (true, true));
        frame(&context, 1.14, rerun, None);
        frame(&context, 1.19, rerun, Some(true));
        assert_eq!(frame(&context, 1.21, rerun, Some(false)), (true, false));
        frame(&context, 1.26, rerun, Some(true));
        assert_eq!(frame(&context, 1.28, rerun, Some(false)), (true, false));
        frame(&context, 2., rerun, Some(true));
        assert_eq!(frame(&context, 2.02, rerun, Some(false)), (true, true));
    }

    #[test]
    fn press_on_previous_server_cannot_be_released_on_new_target() {
        let context = Context::default();
        let a = ("rerun", 1);
        let b = ("rerun", 2);
        frame(&context, 1., a, None);
        frame(&context, 1.1, a, Some(true));
        frame(&context, 1.12, b, None);
        assert_eq!(frame(&context, 1.2, b, Some(false)), (false, false));
    }
}
