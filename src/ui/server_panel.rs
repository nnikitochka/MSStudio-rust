//! Отдельная нижняя панель сервера. Консоль использует существующую VT-сетку;
//! справа только опубликованный снимок метрик выбранного процесса Java.
use eframe::egui::{
    Align, Align2, CursorIcon, Layout, Margin, Rect, ScrollArea, Sense, Ui, pos2, vec2,
};
use msstudio::{session::ServerConsoleRatio, terminal::ServerMetrics};

use crate::{
    localization::{Key, Localization},
    presentation::{Action, TerminalModel},
    theme::{Palette, metrics},
};

use super::{
    Studio,
    layout::horizontal_drag,
    scroll::IslandScrollArea,
    tool_windows::Heading,
    widgets::{color, header_divider, section, text, text_width},
};

const METRIC_ROW_HEIGHT: f32 = 28.;
const METRIC_STACKED_ROW_HEIGHT: f32 = 33.;
const METRIC_INSET_Y: f32 = 7.;
// Минимум видимой области для первых трёх строк; четвёртая доступна прокруткой.
pub(super) const MIN_HEIGHT: f32 =
    metrics::PANE_HEADER_HEIGHT + 3. * METRIC_STACKED_ROW_HEIGHT + 2. * METRIC_INSET_Y;

/// Полоса разделителя не входит в зоны ввода PTY или метрик. Доля
/// относится к оставшейся полезной ширине, а не к фиксированному зазору.
struct Split {
    console: Rect,
    divider: Rect,
    metrics: Rect,
    extent: f32,
    min: f32,
    max: f32,
}

fn split(rect: Rect, ratio: ServerConsoleRatio) -> Split {
    let width = rect.width().max(0.);
    let gap = metrics::SPLITTER_MOUSE_ZONE.min(width * 0.1);
    let extent = width - gap;
    let min = extent * f32::from(ServerConsoleRatio::MIN) / 10_000.;
    let max = extent * f32::from(ServerConsoleRatio::MAX) / 10_000.;
    let (min, max) = if extent >= 360. {
        (min.max(220.), max.min(extent - 140.))
    } else {
        (min, max)
    };
    let left = (extent * f32::from(ratio.basis_points()) / 10_000.).clamp(min, max);
    let boundary = rect.left() + left;
    Split {
        console: rect.with_max_x(boundary),
        divider: rect.with_min_x(boundary).with_max_x(boundary + gap),
        metrics: rect.with_min_x(boundary + gap),
        extent,
        min,
        max,
    }
}

impl Split {
    fn resize(&self, start: f32, delta: f32, ratio: ServerConsoleRatio) -> Option<Action> {
        if self.extent < 1. || !delta.is_finite() || delta == 0. {
            return None;
        }
        let target = (start + delta).clamp(self.min, self.max);
        // Временно сжатую границу нельзя превратить в новое предпочтение
        // одним кликом или перетаскиванием за неподвижный предел.
        if target.round() == self.console.width().round() {
            return None;
        }
        let value = (target / self.extent * 10_000.).round().clamp(
            f32::from(ServerConsoleRatio::MIN),
            f32::from(ServerConsoleRatio::MAX),
        ) as u16;
        (value != ratio.basis_points()).then_some(Action::ResizeServerConsole(value))
    }

    fn interact(&self, ui: &Ui, ratio: ServerConsoleRatio) -> Option<Action> {
        if !self.divider.is_positive() || self.extent < 1. {
            return None;
        }
        let id = ui.make_persistent_id("server-console-split");
        let response = ui
            .interact(self.divider, id, Sense::drag())
            .on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
        horizontal_drag(ui, id, &response, self.console.width(), self.extent)
            .and_then(|(start, delta)| self.resize(start, delta.x, ratio))
    }

    fn line(&self, ppp: f32) -> Rect {
        let x = (self.divider.center().x * ppp).floor();
        let top = (self.divider.top() * ppp).ceil();
        let bottom = (self.divider.bottom() * ppp).floor();
        Rect::from_min_max(pos2(x / ppp, top / ppp), pos2((x + 1.) / ppp, bottom / ppp))
    }
}

fn values(metrics: Option<ServerMetrics>, language: Localization) -> [String; 4] {
    let missing = || language.text(Key::ServerMetricsUnavailable).to_owned();
    let ram = metrics.map_or_else(missing, |sample| {
        let values = [sample.resident_bytes, sample.heap_max_bytes];
        if values.iter().all(Option::is_none) {
            return missing();
        }
        let display = |bytes: Option<u64>| {
            bytes.map_or_else(missing, |bytes| format!("{:.1}", bytes as f64 / 1_000_000.))
        };
        language
            .text(Key::ServerMetricsRamValue)
            .replace("{used}", &display(sample.resident_bytes))
            .replace("{max}", &display(sample.heap_max_bytes))
    });
    let cpu = metrics
        .and_then(|sample| sample.cpu_percent)
        .filter(|value| value.is_finite() && *value >= 0.)
        .map_or_else(missing, |percent| {
            language
                .text(Key::ServerMetricsCpuValue)
                .replace("{value}", &format!("{percent:.1}"))
        });
    let uptime = metrics.map_or_else(missing, |sample| {
        let seconds = sample.uptime.as_secs();
        format!(
            "{:02}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    });
    let port = metrics
        .and_then(|sample| sample.port)
        .map_or_else(missing, |port| port.to_string());
    [ram, cpu, uptime, port]
}

fn draw_metrics(
    ui: &mut Ui,
    rect: Rect,
    sample: Option<ServerMetrics>,
    language: Localization,
    palette: &Palette,
    model: &TerminalModel,
    actions: &mut Vec<Action>,
) {
    if !rect.is_positive() {
        return;
    }
    let mut child = section(ui, "server-metrics", rect, Layout::top_down(Align::Min));
    let response = child.interact(
        rect,
        child.make_persistent_id("metrics-focus"),
        Sense::click(),
    );
    if response.clicked() && !model.active {
        actions.push(model.focus_action);
    }
    let labels = [
        Key::ServerMetricsRam,
        Key::ServerMetricsCpu,
        Key::ServerMetricsUptime,
        Key::ServerMetricsPort,
    ];
    let hints = [
        Key::ServerMetricsRamHint,
        Key::ServerMetricsCpuHint,
        Key::ServerMetricsUptimeHint,
        Key::ServerMetricsPortHint,
    ];
    let values = values(sample, language);
    let inset = (rect.width() * 0.12).min(12.).round();
    let mut width = (rect.width() - 2. * inset).max(0.);
    let fits = |width: f32| {
        labels.iter().zip(values.iter()).all(|(label, value)| {
            text_width(child.painter(), language.text(*label), metrics::BODY_SIZE)
                + text_width(child.painter(), value, metrics::BODY_SIZE)
                + 12.
                <= width
        })
    };
    let mut stacked = !fits(width);
    // Четыре строки не всегда помещаются в низкой панели. Используем общий
    // островной scrollbar, без фиктивных строк или обрезания последней метрики.
    let overflow = labels.len() as f32
        * if stacked {
            METRIC_STACKED_ROW_HEIGHT
        } else {
            METRIC_ROW_HEIGHT
        }
        + 2. * METRIC_INSET_Y
        > rect.height();
    let right_inset = if overflow {
        inset + metrics::SCROLLBAR_WIDTH
    } else {
        inset
    };
    if overflow {
        width = (width - metrics::SCROLLBAR_WIDTH).max(0.);
        stacked = !fits(width);
    }
    let row_height = if stacked {
        METRIC_STACKED_ROW_HEIGHT
    } else {
        METRIC_ROW_HEIGHT
    };
    ScrollArea::vertical()
        .id_salt("metrics-scroll")
        .max_height(rect.height())
        .min_scrolled_height(rect.height().clamp(0., 64.))
        .auto_shrink([false, false])
        .content_margin(Margin {
            top: METRIC_INSET_Y as i8,
            bottom: METRIC_INSET_Y as i8,
            left: inset as i8,
            right: right_inset.round() as i8,
        })
        .show_island(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            for ((label, hint), value) in labels.into_iter().zip(hints).zip(values) {
                let (row, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), row_height), Sense::hover());
                response.on_hover_ui(|ui| {
                    ui.label(&value);
                    ui.label(language.text(hint));
                });
                let painter = ui.painter().with_clip_rect(row.intersect(ui.clip_rect()));
                if stacked {
                    text(
                        &painter,
                        pos2(row.left(), row.top() + 8.),
                        Align2::LEFT_CENTER,
                        language.text(label),
                        metrics::BODY_SIZE - 1.,
                        palette.muted,
                    );
                    text(
                        &painter,
                        pos2(row.left(), row.top() + 23.),
                        Align2::LEFT_CENTER,
                        &value,
                        metrics::BODY_SIZE,
                        palette.primary,
                    );
                } else {
                    text(
                        &painter,
                        row.left_center(),
                        Align2::LEFT_CENTER,
                        language.text(label),
                        metrics::BODY_SIZE,
                        palette.muted,
                    );
                    text(
                        &painter,
                        row.right_center(),
                        Align2::RIGHT_CENTER,
                        &value,
                        metrics::BODY_SIZE,
                        palette.primary,
                    );
                }
            }
        });
}

impl Studio {
    pub(super) fn server_panel(
        &self,
        ui: &mut Ui,
        rect: Rect,
        model: &TerminalModel,
        ratio: ServerConsoleRatio,
        actions: &mut Vec<Action>,
    ) {
        let mut ui = section(ui, "server-pane", rect, Layout::top_down(Align::Min));
        let heading = self.tool_window_heading(
            &mut ui,
            rect,
            Heading {
                title: self.localization.text(model.title),
                hide: model.hide,
                focus: model.focus_action,
                maximize: model.maximize_action,
                active: model.active,
                title_width: Some(
                    self.terminal
                        .header_caption_width(split(rect, ratio).console.width()),
                ),
            },
            actions,
        );
        let heading_split = split(heading, ratio);
        let console_heading = heading_split.console;
        let metrics_heading = heading_split.metrics;
        self.terminal.header(
            &mut ui,
            console_heading,
            model.active,
            self.localization,
            self.palette,
        );
        let heading_clip =
            metrics_heading.with_max_x((metrics_heading.right() - 42.).max(metrics_heading.left()));
        let painter = ui.painter().with_clip_rect(heading_clip);
        text(
            &painter,
            metrics_heading.left_center() + eframe::egui::vec2(12., 0.),
            Align2::LEFT_CENTER,
            self.localization.text(Key::ServerMetricsTitle),
            metrics::BODY_SIZE,
            self.palette.muted,
        );
        header_divider(&ui, heading, self.palette);
        let split = split(rect.with_min_y(heading.bottom()), ratio);
        actions.extend(split.interact(&ui, ratio));
        let console = split.console;
        let metrics_rect = split.metrics;
        #[cfg(test)]
        {
            use super::test_support::ui_lab::observe::region;
            region(&ui, "server.console", console);
            region(&ui, "server.divider", split.divider);
            region(&ui, "server.metrics", metrics_rect);
        }
        self.terminal.draw(
            &mut ui,
            console,
            model,
            self.localization,
            self.palette,
            actions,
        );
        let line = split.line(ui.pixels_per_point());
        if line.is_positive() && split.divider.contains_rect(line) {
            ui.painter()
                .rect_filled(line, 0., color(self.palette.header_divider));
        }
        draw_metrics(
            &mut ui,
            metrics_rect,
            self.terminal.metrics(),
            self.localization,
            self.palette,
            model,
            actions,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_split_keeps_sixty_five_percent_and_clips_narrow_pane() {
        let ratio = ServerConsoleRatio::default();
        for width in [0., 1., 95., 350., 1000.] {
            let rect = Rect::from_min_size(pos2(10., 20.), eframe::egui::vec2(width, 70.));
            let split = split(rect, ratio);
            assert_eq!(split.console.right(), split.divider.left());
            assert_eq!(split.divider.right(), split.metrics.left());
            assert_eq!(
                split.console.union(split.divider).union(split.metrics),
                rect
            );
            assert!(split.console.width() >= 0. && split.metrics.width() >= 0.);
        }
        let rect = Rect::from_min_size(pos2(0., 0.), eframe::egui::vec2(1006., 200.));
        let split = split(rect, ratio);
        assert_eq!(split.console.width(), 650.);
        assert_eq!(split.divider.width(), metrics::SPLITTER_MOUSE_ZONE);
        assert_eq!(split.metrics.width(), 350.);
        for ppp in [1., 1.25, 1.5, 2.] {
            let line = split.line(ppp);
            assert!(split.divider.contains_rect(line));
            assert!((line.width() * ppp - 1.).abs() < 0.0001);
        }
    }

    #[test]
    fn server_split_drag_does_not_replace_preference_at_clamped_edge() {
        let prefer = ServerConsoleRatio::from_basis_points(9000).unwrap();
        let narrow = Rect::from_min_size(pos2(0., 0.), eframe::egui::vec2(406., 100.));
        let split = split(narrow, prefer);
        assert_eq!(split.console.width(), 260.);
        assert_eq!(split.resize(260., 20., prefer), None);
        assert_eq!(split.resize(260., 0., prefer), None);
        assert_eq!(
            split.resize(260., -20., prefer),
            Some(Action::ResizeServerConsole(6000))
        );
        let wide = Rect::from_min_size(pos2(0., 0.), eframe::egui::vec2(2006., 100.));
        assert_eq!(super::split(wide, prefer).console.width(), 1800.);
    }

    #[test]
    fn actual_horizontal_drag_uses_total_delta_and_keeps_adjacent_input_zones() {
        use crate::{
            presentation::{PanelId, Presentation},
            ui::test_support::HeadlessContextExt,
        };
        use eframe::egui::{Context, Event, Modifiers, PointerButton, RawInput, vec2};
        let ctx = Context::default();
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(1006., 400.));
        let mut state = Presentation::default();
        state.dispatch(Action::ActivatePanel(PanelId::Server));
        let start = split(rect, state.model().server_console_ratio)
            .divider
            .center();
        let mut time = 0.;
        let mut frame = |state: &mut Presentation, events: Vec<Event>| {
            time += 0.05;
            let mut raw = RawInput {
                screen_rect: Some(rect),
                time: Some(time),
                events,
                ..Default::default()
            };
            raw.viewports
                .get_mut(&eframe::egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(1.25);
            let output = ctx.run_headless_ui(raw, |ui| {
                let ratio = state.model().server_console_ratio;
                if let Some(action) = split(rect, ratio).interact(ui, ratio) {
                    state.dispatch(action);
                }
            });
            let cursor = output.platform_output.cursor_icon;
            output.drop_without_applying_deltas();
            cursor
        };
        let button = |at, pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(&mut state, vec![]);
        assert_eq!(
            frame(&mut state, vec![Event::PointerMoved(start)]),
            CursorIcon::ResizeHorizontal
        );
        frame(&mut state, vec![button(start, true)]);
        for step in 1..=10 {
            frame(
                &mut state,
                vec![Event::PointerMoved(start + vec2(step as f32 * 0.8, 0.))],
            );
        }
        assert_eq!(state.model().server_console_ratio.basis_points(), 6580);
        frame(&mut state, vec![Event::PointerMoved(start - vec2(40., 0.))]);
        assert_eq!(state.model().server_console_ratio.basis_points(), 6100);
        frame(&mut state, vec![button(start - vec2(40., 0.), false)]);
        let new = split(rect, state.model().server_console_ratio);
        let console = new.console.center();
        let metrics = new.metrics.center();
        for at in [console, metrics] {
            assert_ne!(
                frame(&mut state, vec![Event::PointerMoved(at)]),
                CursorIcon::ResizeHorizontal
            );
            frame(&mut state, vec![button(at, true)]);
            frame(&mut state, vec![Event::PointerMoved(at + vec2(70., 0.))]);
            frame(&mut state, vec![button(at + vec2(70., 0.), false)]);
        }
        assert_eq!(state.model().server_console_ratio.basis_points(), 6100);
    }

    #[test]
    fn server_metrics_do_not_invent_zero_or_cap_cpu_at_one_core() {
        let language = Localization::russian();
        assert_eq!(values(None, language), ["—", "—", "—", "—"]);
        let sample = ServerMetrics {
            cpu_percent: Some(215.5),
            resident_bytes: Some(54_500_000),
            heap_max_bytes: Some(234_881_024),
            port: Some(25571),
            uptime: std::time::Duration::from_secs(90_061),
        };
        assert_eq!(
            values(Some(sample), language),
            ["54.5 / 234.9 МБ", "215.5 %", "25:01:01", "25571"]
        );
        assert_eq!(
            values(
                Some(ServerMetrics {
                    heap_max_bytes: None,
                    ..sample
                }),
                language
            )[0],
            "54.5 / — МБ"
        );
        assert_eq!(
            values(
                Some(ServerMetrics {
                    resident_bytes: None,
                    ..sample
                }),
                language
            )[0],
            "— / 234.9 МБ"
        );
        // RSS может быть больше Xmx: не урезаем реальное системное потребление.
        assert_eq!(
            values(
                Some(ServerMetrics {
                    resident_bytes: Some(5 * 1024 * 1024 * 1024),
                    heap_max_bytes: Some(4 * 1024 * 1024 * 1024),
                    ..sample
                }),
                language
            )[0],
            "5368.7 / 4295.0 МБ"
        );
        assert_eq!(
            values(
                Some(ServerMetrics {
                    cpu_percent: None,
                    resident_bytes: None,
                    heap_max_bytes: None,
                    port: None,
                    ..sample
                }),
                language
            ),
            ["—", "—", "25:01:01", "—"]
        );
    }
}
