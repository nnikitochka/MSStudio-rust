//! Компактный индикатор фоновой операции и её подробности. Размер полосы,
//! палитра и размещение взяты из ProgressComponent/DarculaProgressBarUI IDEA.
mod inline;
mod model;
mod popup;
mod view;
use super::{
    Action, Studio, modal_action,
    widgets::{action_focus, color, control_response, text, text_width},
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
pub(super) use view::Status;
use view::{Bar, Cancel, Task, TaskDetail, Tone, font_bar, storage_task};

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
fn paint_bar(ui: &Ui, painter: &Painter, rect: Rect, bar: Bar) {
    if !rect.is_positive() {
        return;
    }
    painter.rect_filled(rect, STRIPE / 2., color(TRACK));
    if let Some(value) = bar
        .fraction
        .filter(|v| *v > 0. || bar.tone != Tone::Running)
    {
        let width = if bar.tone == Tone::Running {
            (1. + 99. * value).floor() / 100. * rect.width()
        } else {
            value * rect.width()
        };
        if width > 0. {
            let fill = rect.with_max_x(rect.min.x + width);
            let rgb = match bar.tone {
                Tone::Ready => SUCCESS,
                Tone::Failed => FAILURE,
                Tone::Paused => 0x868A91,
                Tone::Running => BLUE,
            };
            painter.rect_filled(fill, (STRIPE / 2.).min(width / 2.), color(rgb));
        }
    } else if bar.tone == Tone::Running {
        // Циклический градиент IDEA. Перерисовка только при видимой полосе
        // и неизвестном размере ответа; без непрерывного рендера в простое.
        // DarculaProgressBarUI: cycle=800ms, interval=50ms, step=12px,
        // 16 кадров; циклический градиент имеет полупериод 96px.
        let phase = (ui.input(|i| i.time) * 20.).floor().rem_euclid(16.) as f32 * 12.;
        let tint = |x: f32| {
            let t = (((x - phase) / 96.).rem_euclid(2.) - 1.).abs();
            let a = color(0x376BCE);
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
            // Между соседними вершинами градиента цвет строго линейный.
            // Один квад на 96px вместо тесселяции каждых нескольких пикселей.
            let stop = ((x - rect.left() - phase) / 96.).floor() + 1.;
            let next = (rect.left() + phase + 96. * stop).min(end);
            if next <= x {
                break;
            }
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

fn font_task(version: &str, snapshot: Snapshot) -> Task<'_> {
    Task {
        version,
        title: Key::FontProgressTitle,
        caption: if snapshot.outcome == Outcome::Running {
            stage_key(snapshot.progress.stage)
        } else {
            status_key(snapshot.outcome)
        },
        bar: font_bar(snapshot),
        detail: TaskDetail::Font(snapshot),
    }
}

impl Studio {
    fn download_progress_tasks(&self) -> [Option<Task<'_>>; 5] {
        let font = self
            .color_preview
            .progress
            .snapshot()
            .filter(|(_, s)| s.outcome.active())
            .map(|(version, snapshot)| font_task(version, snapshot));
        let [catalog, cache, preload] = self
            .download_status
            .resources(self.presentation.resource_progress_model());
        let storage = self.presentation.storage_progress_model().map(storage_task);
        self.download_status
            .ordered([font, catalog, cache, preload, storage])
    }

    pub(super) fn hide_download_progress(&self, ctx: &egui::Context) {
        super::dialog_geometry::clear(ctx, popup::id());
        self.download_status.close();
    }

    fn cancel_download_task(&self, task: Task<'_>, actions: &mut Vec<Action>) {
        match task.cancel() {
            Some(Cancel::Font(operation)) => self.color_preview.progress.cancel(operation),
            Some(Cancel::Resource(action)) => actions.push(Action::Resource(action)),
            Some(Cancel::Storage(operation)) => {
                actions.push(Action::CancelStorageOperation(operation))
            }
            None => {}
        }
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
                let task = font_task(version, s);
                self.font_progress_body(ui, version, s);
                let mut actions = Vec::new();
                if self.progress_footer(
                    ui,
                    Some(task),
                    Some(if task.active() {
                        Key::DownloadProgressHide
                    } else {
                        Key::DownloadProgressClose
                    }),
                    &mut actions,
                ) {
                    self.color_preview.progress.hide();
                }
            });
        if response.should_close() {
            self.color_preview.progress.hide();
        }
    }

    /// Общая площадка Hide/Close и адресных Cancel/Resume для любого владельца.
    fn progress_footer(
        &self,
        ui: &mut Ui,
        task: Option<Task<'_>>,
        hide: Option<Key>,
        actions: &mut Vec<Action>,
    ) -> bool {
        let t = self.localization;
        if hide.is_none()
            && task.is_none_or(|task| task.cancel().is_none() && task.resume().is_none())
        {
            return false;
        }
        ui.add_space(6.);
        ui.separator();
        ui.add_space(4.);
        let mut close = false;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(hide) = hide {
                close = ui.add(modal_action::dialog_button(t.text(hide))).clicked();
                ui.add_space(8.);
            }
            if let Some(task) = task {
                if task.cancel().is_some()
                    && ui
                        .add(modal_action::dialog_button(
                            t.text(Key::DownloadProgressCancel),
                        ))
                        .clicked()
                {
                    self.cancel_download_task(task, actions);
                }
                if let Some((label, action)) = task.resume()
                    && ui.add(modal_action::dialog_button(t.text(label))).clicked()
                {
                    actions.push(Action::Resource(action));
                }
            }
        });
        close
    }

    fn font_progress_body(&self, ui: &mut Ui, version: &str, s: Snapshot) {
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
        paint_bar(ui, ui.painter(), bar, font_bar(s));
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
