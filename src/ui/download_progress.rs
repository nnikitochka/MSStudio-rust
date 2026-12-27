//! Компактный индикатор фоновой операции и её подробности. Размер полосы,
//! палитра и размещение взяты из ProgressComponent/DarculaProgressBarUI IDEA.
mod model;
use super::{
    Studio, modal_action,
    widgets::{color, control_response, text, text_width},
};
use crate::{
    localization::{Key, Localization},
    theme::{Palette, metrics},
};
use eframe::egui::{self, Align2, Color32, Frame, Id, Modal, Painter, Rect, Sense, Ui, pos2, vec2};
pub(super) use model::Tracker;
use model::{Outcome, Snapshot};
use msstudio::minecraft_fonts::{DownloadStage, FontError};
use std::time::Duration;

// ManyIslandsDark: ProgressBar.progressColor, trackColor, indeterminateStartColor.
const TRACK: u32 = 0x40434A;
const BLUE: u32 = 0x3871E1;
const LIGHT_BLUE: u32 = 0x92B7FF;
const SUCCESS: u32 = 0x338555;
const FAILURE: u32 = 0xC54E58;
const STRIPE: f32 = 4.;

fn stage_key(stage: DownloadStage) -> Key {
    match stage {
        DownloadStage::Cache => Key::FontProgressCache,
        DownloadStage::Manifest => Key::FontProgressManifest,
        DownloadStage::Version => Key::FontProgressVersion,
        DownloadStage::AssetIndex => Key::FontProgressIndex,
        DownloadStage::Client => Key::FontProgressClient,
        DownloadStage::Resources => Key::FontProgressResources,
        DownloadStage::Save => Key::FontProgressSave,
    }
}
fn status_key(outcome: Outcome) -> Key {
    match outcome {
        Outcome::Running => Key::FontProgressTitle,
        Outcome::Cancelling => Key::FontProgressCancelling,
        Outcome::Ready { partial: false } => Key::FontProgressReady,
        Outcome::Ready { partial: true } => Key::SettingsColorFontReadyPartial,
        Outcome::Failed(FontError::Cancelled) => Key::FontProgressCancelled,
        Outcome::Failed(_) => Key::FontProgressFailed,
    }
}
fn fraction(s: Snapshot) -> Option<f32> {
    match s.outcome {
        Outcome::Ready { .. } => Some(1.),
        Outcome::Failed(FontError::Cancelled) => Some(0.),
        Outcome::Failed(_) => Some(
            s.progress
                .total
                .filter(|&n| n != 0)
                .map_or(0., |n| s.progress.bytes as f32 / n as f32)
                .clamp(0., 1.),
        ),
        _ => s
            .progress
            .total
            .filter(|&n| n != 0)
            .map(|n| (s.progress.bytes as f32 / n as f32).clamp(0., 1.)),
    }
}
fn paint_bar(ui: &Ui, painter: &Painter, rect: Rect, s: Snapshot) {
    if !rect.is_positive() {
        return;
    }
    painter.rect_filled(rect, STRIPE / 2., color(TRACK));
    if let Some(value) = fraction(s) {
        let width = value * rect.width();
        if width > 0. {
            let fill = rect.with_max_x(rect.min.x + width);
            let rgb = match s.outcome {
                Outcome::Ready { .. } => SUCCESS,
                Outcome::Failed(_) => FAILURE,
                _ => BLUE,
            };
            painter.rect_filled(fill, (STRIPE / 2.).min(width / 2.), color(rgb));
        }
    } else {
        // Циклический градиент IDEA. Перерисовка только при видимой полосе
        // и неизвестном размере ответа; без непрерывного рендера в простое.
        // DarculaProgressBarUI: cycle=800ms, interval=50ms, step=6px,
        // 16 кадров; циклический градиент имеет полупериод 96px.
        let phase = (ui.input(|i| i.time) * 20.).floor().rem_euclid(16.) as f32 * 12.;
        let tint = |x: f32| {
            let t = (((x - phase) / 96.).rem_euclid(2.) - 1.).abs();
            let a = color(BLUE);
            let b = color(LIGHT_BLUE);
            let lerp = |v: u8, w: u8| (v as f32 + (w as f32 - v as f32) * t).round() as u8;
            Color32::from_rgb(lerp(a.r(), b.r()), lerp(a.g(), b.g()), lerp(a.b(), b.b()))
        };
        let cap = (STRIPE / 2.).min(rect.width() / 2.);
        painter.rect_filled(rect.with_max_x(rect.left() + cap * 2.), cap, tint(0.));
        painter.rect_filled(
            rect.with_min_x(rect.right() - cap * 2.),
            cap,
            tint(rect.width()),
        );
        let mut mesh = egui::epaint::Mesh::default();
        let mut x = rect.left() + cap;
        let end = rect.right() - cap;
        while x < end {
            let next = (x + 4.).min(end);
            let idx = mesh.vertices.len() as u32;
            let left = tint(x - rect.left());
            let right = tint(next - rect.left());
            mesh.colored_vertex(pos2(x, rect.top()), left);
            mesh.colored_vertex(pos2(next, rect.top()), right);
            mesh.colored_vertex(pos2(next, rect.bottom()), right);
            mesh.colored_vertex(pos2(x, rect.bottom()), left);
            mesh.add_triangle(idx, idx + 1, idx + 2);
            mesh.add_triangle(idx, idx + 2, idx + 3);
            x = next;
        }
        painter.add(egui::Shape::mesh(mesh));
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    }
}

impl Studio {
    /// Резервируем место слева от координат каретки, остальная строка не меняется.
    pub(super) fn font_progress_inline(&self, ui: &mut Ui, region: Rect) -> f32 {
        let Some((version, s)) = self.color_preview.progress.inline() else {
            return 0.;
        };
        let caption = self.localization.text(if s.outcome == Outcome::Running {
            stage_key(s.progress.stage)
        } else {
            status_key(s.outcome)
        });
        let cancel_size = if s.outcome == Outcome::Running {
            20.
        } else {
            0.
        };
        let requested_width =
            text_width(ui.painter(), caption, metrics::SMALL_SIZE) + 104. + 8. + 12. + cancel_size;
        let width = region.width().min(requested_width);
        if width < 70. {
            return 0.;
        }
        let rect = region.with_min_x(region.right() - width);
        let p = ui.painter().with_clip_rect(rect);
        let body = rect.with_max_x(rect.right() - cancel_size);
        let info = format!(
            "{} · {version}\n{caption}",
            self.localization.text(Key::FontProgressTitle)
        );
        let response = control_response(ui, "font-progress-open", body, caption, true);
        if !self.color_preview.progress.docked() && !ui.input(|input| input.pointer.any_down()) {
            response.clone().on_hover_text(info);
        }
        // InfoAndProgressPanel.handle открывает popup при MOUSE_PRESSED.
        // Подсветка целого виджета и текста соответствует StatusBar.Widget.
        let hovered = ui.is_enabled() && ui.rect_contains_pointer(rect);
        if hovered {
            let hit = Rect::from_min_max(rect.min + vec2(4., 3.), rect.max - vec2(4., 1.));
            p.rect_filled(hit, 2., color(self.palette.toolbar_hover));
        }
        let pressed = ui.is_enabled()
            && (response.hovered() || response.is_pointer_button_down_on())
            && ui.input(|input| input.pointer.button_pressed(egui::PointerButton::Primary));
        // Клавиатурная активация остаётся доступной через штатный Response.
        if pressed || (response.clicked() && !response.clicked_by(egui::PointerButton::Primary)) {
            self.color_preview.progress.toggle_docked();
            ui.ctx().request_repaint();
        }
        let bar_width = (body.width() - 12.).clamp(1., 104.);
        let stripe = Rect::from_center_size(
            pos2(body.right() - 4. - bar_width / 2., body.center().y),
            vec2(bar_width, STRIPE),
        );
        let label_rect = body.with_max_x(stripe.left() - 8.);
        if label_rect.width() > 0. {
            let tint = color(if hovered {
                self.palette.primary
            } else {
                self.palette.muted
            });
            let mut job = egui::text::LayoutJob::simple(
                caption.to_owned(),
                egui::FontId::proportional(metrics::SMALL_SIZE),
                tint,
                label_rect.width(),
            );
            job.wrap.max_rows = 1;
            let galley = p.layout_job(job);
            p.with_clip_rect(label_rect).galley(
                pos2(
                    label_rect.right() - galley.size().x,
                    label_rect.center().y - galley.size().y / 2.,
                ),
                galley,
                tint,
            );
        }
        paint_bar(ui, &p, stripe, s);
        if cancel_size > 0. {
            let stop = Rect::from_center_size(
                pos2(rect.right() - cancel_size / 2., rect.center().y),
                vec2(cancel_size, rect.height()),
            );
            let response = control_response(
                ui,
                "font-progress-stop",
                stop,
                self.localization.text(Key::FontProgressCancel),
                true,
            );
            // expui/progress/stop_dark.svg и stopHovered_dark.svg:
            // 16px полупрозрачный круг с нейтральным крестиком.
            let response = response.on_hover_text(self.localization.text(Key::FontProgressCancel));
            let center = stop.center();
            p.circle_filled(
                center,
                8.,
                Color32::from_rgba_unmultiplied(
                    240,
                    241,
                    242,
                    if response.hovered() { 48 } else { 33 },
                ),
            );
            let stroke = egui::Stroke::new(1., color(0x868A91));
            p.line_segment([center + vec2(-3.5, -3.5), center + vec2(3.5, 3.5)], stroke);
            p.line_segment([center + vec2(-3.5, 3.5), center + vec2(3.5, -3.5)], stroke);
            if response.clicked() {
                self.color_preview.progress.cancel();
                ui.ctx().request_repaint();
            }
        }
        width + 8.
    }

    pub(super) fn font_progress_dialog(&self, ui: &mut Ui) {
        let Some((version, s)) = self.color_preview.progress.snapshot() else {
            return;
        };
        let response = Modal::new(Id::unique("font-download-progress"))
            .frame(Frame::popup(ui.style()).inner_margin(16))
            .show(ui.ctx(), |ui| {
                ui.set_width((ui.ctx().content_rect().width().min(460.) - 32.).max(180.));
                modal_action::title(ui, self.localization.text(Key::FontProgressTitle));
                self.font_progress_contents(ui, version, s);
            });
        if response.should_close() {
            self.color_preview.progress.hide();
        }
    }

    /// ProcessPopup IDEA: обычное перемещаемое окно над правым краем статус-бара.
    /// Щелчок снаружи не закрывает его, повторное нажатие на индикатор скрывает.
    pub(super) fn font_progress_docked(&self, ui: &mut Ui) {
        if !self.color_preview.progress.docked() {
            return;
        }
        let Some((version, s)) = self.color_preview.progress.snapshot() else {
            return;
        };
        let area = ui.ctx().content_rect();
        let width = area.width().clamp(300., 460.);
        let mut open = true;
        // В IDEA Popup.Header активный и неактивный заголовок имеют
        // одинаковый popup-bg. Window использует глобальный цвет open;
        // ограничиваем замену областью отрисовки этого окна, затем возвращаем стиль.
        let ctx = ui.ctx();
        let original = ctx.global_style();
        let mut popup_style = (*original).clone();
        popup_style.visuals.widgets.open.weak_bg_fill = color(self.palette.popup);
        ctx.set_global_style(popup_style);
        egui::Window::new(self.localization.text(Key::FontProgressTitle))
            .id(Id::unique("font-download-docked"))
            .default_pos(pos2(
                (area.right() - width - 20.).max(area.left()),
                (area.bottom() - metrics::STATUS_HEIGHT - 330. - 10.).max(area.top()),
            ))
            .default_size(vec2(width, 300.))
            .min_width(300.)
            .collapsible(false)
            .resizable(true)
            .scroll([false, true])
            .open(&mut open)
            .show(ctx, |ui| self.font_progress_contents(ui, version, s));
        ctx.set_global_style(original);
        if !open {
            self.color_preview.progress.hide();
        }
    }

    fn font_progress_contents(&self, ui: &mut Ui, version: &str, s: Snapshot) {
        let t = self.localization;
        let palette = self.palette;
        ui.weak(
            t.text(Key::SettingsColorFontVersion)
                .replace("{version}", version),
        );
        ui.add_space(6.);
        ui.separator();
        ui.add_space(4.);
        for stage in DownloadStage::ALL {
            stage_row(ui, t, palette, stage, s);
        }
        ui.add_space(6.);
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), STRIPE), Sense::hover());
        paint_bar(ui, ui.painter(), bar, s);
        if let Some(total) = s.progress.total {
            ui.weak(format!(
                "{:.2} / {:.2} МБ",
                s.progress.bytes as f64 / 1_000_000.,
                total as f64 / 1_000_000.
            ));
        } else if s.progress.bytes > 0 {
            ui.weak(format!("{:.2} МБ", s.progress.bytes as f64 / 1_000_000.));
        }
        match s.outcome {
            Outcome::Failed(error) => {
                ui.colored_label(
                    color(if error == FontError::Cancelled {
                        palette.muted
                    } else {
                        FAILURE
                    }),
                    error.to_string(),
                );
            }
            _ => {
                ui.label(t.text(status_key(s.outcome)));
            }
        }
        ui.add_space(6.);
        ui.separator();
        ui.add_space(4.);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let hide = if s.outcome.active() {
                Key::FontProgressHide
            } else {
                Key::FontProgressClose
            };
            if ui.add(modal_action::dialog_button(t.text(hide))).clicked() {
                self.color_preview.progress.hide();
            }
            ui.add_space(8.);
            if s.outcome == Outcome::Running
                && ui
                    .add(modal_action::dialog_button(t.text(Key::FontProgressCancel)))
                    .clicked()
            {
                self.color_preview.progress.cancel();
            }
        });
    }
}

fn stage_row(ui: &mut Ui, t: Localization, palette: &Palette, stage: DownloadStage, s: Snapshot) {
    let (mark, rgb) = if s.completed(stage) {
        ("✓", SUCCESS)
    } else if stage == s.progress.stage {
        match s.outcome {
            Outcome::Failed(FontError::Cancelled) => ("–", palette.muted),
            Outcome::Failed(_) => ("×", FAILURE),
            _ => ("●", BLUE),
        }
    } else {
        ("–", palette.muted)
    };
    ui.horizontal(|ui| {
        let (icon, _) = ui.allocate_exact_size(vec2(16., 20.), Sense::hover());
        text(
            ui.painter(),
            icon.center(),
            Align2::CENTER_CENTER,
            mark,
            metrics::SMALL_SIZE,
            rgb,
        );
        ui.add_space(6.);
        ui.label(t.text(stage_key(stage)));
        let status = if s.completed(stage) {
            Some(Key::FontProgressStageDone)
        } else if stage == s.progress.stage && s.outcome.active() {
            Some(Key::FontProgressStageActive)
        } else if matches!(s.outcome, Outcome::Ready { .. }) {
            Some(Key::FontProgressStageSkipped)
        } else {
            None
        };
        if let Some(key) = status {
            ui.add_space(8.);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak(t.text(key));
            });
        }
    });
}
