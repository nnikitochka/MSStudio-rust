//! Нативный диалог параметров запуска: три вкладки и независимый черновик.
use super::{
    Studio,
    dialog_geometry::{self, DialogResult, Geometry, Preferences},
    modal_action::{self, Fields},
    scroll::IslandScrollArea,
    widgets::{color, section, text_width},
};
use crate::{
    localization::Key,
    presentation::{ArgumentTable, HeapKind, RunSettingsAction, RunSettingsModel, RunSettingsTab},
    theme::metrics,
};
use eframe::egui::{
    self, Align, Frame, Layout, Modal, Rect, ScrollArea, Sense, TextEdit, Ui, pos2, vec2,
};
use msstudio::projects::{
    HeapSize, MAX_MEMORY_MB, MAX_RUN_ROW_BYTES, MAX_RUN_ROWS, MEMORY_STEP_MB, MIN_MEMORY_MB,
    MemoryUnit,
};

use msstudio::session::DialogWindowKind;

mod header;
mod java;
mod java_download;

impl Studio {
    pub(super) fn run_settings_modal(
        &self,
        ui: &mut Ui,
        model: RunSettingsModel<'_>,
    ) -> DialogResult<RunSettingsAction> {
        if let Some(download) = &model.download {
            return self.java_download_modal(ui, download);
        }
        let mut actions = Vec::new();
        let t = self.localization;
        let saving = matches!(model.busy, Some(Key::RunSettingsSaving));
        let discovering = model.busy == Some(Key::RunSettingsDiscovering);
        let editable = model.loaded && (model.busy.is_none() || discovering);
        let kind = DialogWindowKind::RunSettings;
        let id = dialog_geometry::dialog_id(kind);
        let target = model.target;
        let stage = id.with((
            target.project,
            target.binding.id(),
            target.binding.revision(),
            target.epoch,
            target.serial,
            model.tab as u8,
        ));
        let ctx = ui.ctx();
        let frame = Frame::popup(ui.style()).inner_margin(0);
        let preferred = self.presentation.dialog_window_geometry(kind);
        let geometry = Geometry::prepare(
            ctx,
            id,
            Preferences {
                size: preferred.size,
                position: preferred.position,
                sidebar: None,
            },
            None,
            frame.total_margin().sum(),
        );
        geometry.suppress_confirmation(ctx);
        let response = modal_action::show(
            Modal::new(id).area(geometry.area(id)).frame(frame),
            ctx,
            Some(stage),
            Fields::Preserve,
            |ui, primary| {
                let (rect, _) = ui.allocate_exact_size(geometry.size, Sense::hover());
                let outer = frame.outer_rect(rect);
                ui.set_clip_rect(ui.clip_rect().intersect(outer));
                #[cfg(test)]
                super::test_support::ui_lab::observe::region(ui, "run.window", rect);
                let stacked = rect.width() - 32. < 3. * metrics::DIALOG_BUTTON_WIDTH + 16.;
                let footer_height = 20.
                    + metrics::DIALOG_CONTROL_HEIGHT
                    + if stacked {
                        metrics::DIALOG_CONTROL_HEIGHT + 8.
                    } else {
                        0.
                    };
                let layout = dialog_geometry::chrome(ui, rect, footer_height, &self.palette);
                let mut header_ui = section(
                    ui,
                    id.with("header"),
                    layout
                        .header
                        .shrink2(vec2(16., 0.).min(layout.header.size() / 4.)),
                    Layout::left_to_right(Align::Center),
                );
                let badge = header::title_with_build(
                    &mut header_ui,
                    t.text(Key::RunSettingsTitle),
                    model.name,
                    &self.palette,
                );

                let body_rect = layout
                    .body
                    .shrink2(vec2(16., 8.).min(layout.body.size() / 4.));
                let mut body =
                    section(ui, id.with("body"), body_rect, Layout::top_down(Align::Min));
                modal_action::dialog_style(&mut body);
                let content_width = (body_rect.width() - metrics::SCROLLBAR_WIDTH - 5.).max(1.);
                let scroll = ScrollArea::vertical()
                    .id_salt(id.with(("body-scroll", model.tab as u8)))
                    .max_height(body_rect.height())
                    .min_scrolled_height(0.)
                    .auto_shrink([false, false])
                    .show_island(&mut body, |ui| {
                        ui.set_width(content_width);
                        if let Some(key) = model.notice {
                            ui.colored_label(color(self.palette.danger), t.text(key));
                        }
                        if let Some(key) = model.busy.filter(|_| !discovering) {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(t.text(key));
                            });
                        }
                        ui.add_enabled_ui(editable, |ui| {
                            // Завершить ввод текущей вкладки до перехода на другую.
                            let mut tab_action = None;
                            ui.horizontal_wrapped(|ui| {
                                for (tab, key) in [
                                    (RunSettingsTab::Jvm, Key::RunSettingsJvm),
                                    (RunSettingsTab::Program, Key::RunSettingsProgram),
                                    (RunSettingsTab::Java, Key::RunSettingsJava),
                                ] {
                                    if ui.selectable_label(model.tab == tab, t.text(key)).clicked()
                                        && model.tab != tab
                                    {
                                        tab_action = Some(RunSettingsAction::Tab(tab));
                                    }
                                }
                            });
                            ui.separator();
                            match model.tab {
                                RunSettingsTab::Jvm => {
                                    ui.weak(t.text(Key::RunSettingsMemory));
                                    self.heap_adjuster(
                                        ui,
                                        HeapKind::Initial,
                                        model.draft.initial,
                                        Key::RunSettingsInitial,
                                        primary,
                                        &mut actions,
                                    );
                                    self.heap_adjuster(
                                        ui,
                                        HeapKind::Maximum,
                                        model.draft.maximum,
                                        Key::RunSettingsMaximum,
                                        primary,
                                        &mut actions,
                                    );
                                    self.arguments_table(
                                        ui,
                                        ArgumentTable::Jvm,
                                        &model,
                                        body_rect.height(),
                                        primary,
                                        &mut actions,
                                    );
                                }
                                RunSettingsTab::Program => self.arguments_table(
                                    ui,
                                    ArgumentTable::Program,
                                    &model,
                                    body_rect.height(),
                                    primary,
                                    &mut actions,
                                ),
                                RunSettingsTab::Java => {
                                    self.run_java_settings(ui, &model, primary, &mut actions)
                                }
                            }
                            if let Some(action) = tab_action {
                                actions.push(action);
                            }
                        });
                        ui.weak(t.text(Key::RunSettingsHint));
                    });
                #[cfg(test)]
                super::test_support::ui_lab::observe::scroll(&body, "run.scroll.viewport", &scroll);
                let _ = scroll;

                let footer_rect = layout
                    .footer
                    .shrink2(vec2(16., 10.).min(layout.footer.size() / 4.));
                let mut footer = section(
                    ui,
                    id.with("footer"),
                    footer_rect,
                    Layout::top_down(Align::Min),
                );
                modal_action::dialog_style(&mut footer);
                let reset = t.text(Key::RunSettingsReset);
                let cancel = t.text(Key::RunSettingsCancel);
                let draw_end =
                    |ui: &mut Ui,
                     primary: &mut modal_action::Primary,
                     actions: &mut Vec<RunSettingsAction>| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (_cancel_response, cancel_clicked) =
                                primary.secondary(ui, cancel, !saving, run_button(cancel));
                            #[cfg(test)]
                            super::test_support::ui_lab::observe::response(
                                ui,
                                "run.footer.cancel",
                                &_cancel_response,
                            );
                            if cancel_clicked {
                                actions.push(RunSettingsAction::Cancel);
                            }
                            if primary.footer_button(
                                ui,
                                t.text(Key::RunSettingsOk),
                                editable && !discovering && model.can_save,
                            ) {
                                actions.push(RunSettingsAction::Save);
                            }
                        });
                    };
                if stacked {
                    if primary
                        .secondary(&mut footer, reset, editable, run_button(reset))
                        .1
                    {
                        actions.push(RunSettingsAction::Reset);
                    }
                    draw_end(&mut footer, primary, &mut actions);
                } else {
                    footer.horizontal(|ui| {
                        if primary.secondary(ui, reset, editable, run_button(reset)).1 {
                            actions.push(RunSettingsAction::Reset);
                        }
                        draw_end(ui, primary, &mut actions);
                    });
                }
                // Заголовок целиком владеет перетаскиванием, поэтому
                // подсказка плашки привязана к этому же владельцу ввода.
                if let (Some(badge), Some(grip)) =
                    (badge, geometry.handles(ui, id, outer, layout.header, None))
                    && grip.hovered()
                    && ui
                        .ctx()
                        .pointer_hover_pos()
                        .is_some_and(|pointer| badge.contains(pointer))
                {
                    grip.on_hover_text_at_pointer(model.name);
                }
            },
        );
        if !saving
            && response.is_top_modal
            && !response.any_popup_open
            && ui
                .ctx()
                .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            actions.clear();
            actions.push(RunSettingsAction::Cancel);
        }
        DialogResult {
            actions,
            geometry: geometry.window_commit(),
        }
    }

    fn heap_adjuster(
        &self,
        ui: &mut Ui,
        kind: HeapKind,
        heap: HeapSize,
        key: Key,
        primary: &mut modal_action::Primary,
        actions: &mut Vec<RunSettingsAction>,
    ) {
        ui.push_id(
            match kind {
                HeapKind::Initial => "xms",
                HeapKind::Maximum => "xmx",
            },
            |ui| {
                let height = metrics::DIALOG_CONTROL_HEIGHT;
                let label_min = [Key::RunSettingsInitial, Key::RunSettingsMaximum]
                    .into_iter()
                    .map(|key| {
                        text_width(
                            ui.painter(),
                            self.localization.text(key),
                            metrics::BODY_SIZE,
                        )
                    })
                    .fold(0., f32::max)
                    + 32.;
                let width = ui.available_width();
                let stacked = width < label_min + HEAP_CONTROL_WIDTH + 8.;
                let row_height = if stacked { 2. * height + 4. } else { height };
                let (row, _) = ui.allocate_exact_size(vec2(width, row_height), Sense::hover());
                let (label_rect, controls_rect) = heap_row_rects(row, stacked);
                let mut label = section(
                    ui,
                    "heap-label",
                    label_rect,
                    Layout::left_to_right(Align::Center),
                );
                label.spacing_mut().icon_width = 16.;
                label.spacing_mut().icon_width_inner = 10.;
                label.spacing_mut().icon_spacing = 7.;
                let mut enabled = heap.enabled;
                let checkbox = label.add(egui::Checkbox::new(
                    &mut enabled,
                    self.localization.text(key),
                ));
                #[cfg(test)]
                super::test_support::ui_lab::observe::scroll_response(
                    &label,
                    match kind {
                        HeapKind::Initial => "run.jvm.initial",
                        HeapKind::Maximum => "run.jvm.maximum",
                    },
                    &checkbox,
                );
                if checkbox.changed() {
                    actions.push(RunSettingsAction::ToggleHeap(kind, enabled));
                }
                let mut controls = section(
                    ui,
                    "heap-controls",
                    controls_rect,
                    Layout::left_to_right(Align::Center),
                );
                controls.spacing_mut().item_spacing = vec2(4., 0.);
                controls.spacing_mut().interact_size.y = height;
                controls.spacing_mut().button_padding = vec2(6., 4.);
                controls.add_enabled_ui(enabled, |ui| {
                    let step_size = vec2(HEAP_STEP_WIDTH, height);
                    if primary
                        .secondary(
                            ui,
                            "−",
                            heap.mb > MIN_MEMORY_MB,
                            egui::Button::new("−").min_size(step_size),
                        )
                        .1
                    {
                        actions.push(RunSettingsAction::Memory(
                            kind,
                            heap.mb.saturating_sub(MEMORY_STEP_MB).max(MIN_MEMORY_MB),
                        ));
                    }
                    match heap.unit {
                        MemoryUnit::Mb => {
                            let mut value = heap.mb;
                            if ui
                                .add_sized(
                                    vec2(HEAP_VALUE_WIDTH, height),
                                    egui::DragValue::new(&mut value)
                                        .range(MIN_MEMORY_MB..=MAX_MEMORY_MB)
                                        .speed(f64::from(MEMORY_STEP_MB)),
                                )
                                .changed()
                            {
                                actions.push(RunSettingsAction::Memory(kind, value));
                            }
                        }
                        MemoryUnit::Gb => {
                            let mut value = f64::from(heap.mb) / 1024.;
                            if ui
                                .add_sized(
                                    vec2(HEAP_VALUE_WIDTH, height),
                                    egui::DragValue::new(&mut value)
                                        .range(0.125..=64.)
                                        .speed(0.125)
                                        .max_decimals(3),
                                )
                                .changed()
                            {
                                actions.push(RunSettingsAction::Memory(
                                    kind,
                                    (value * 1024.).round() as u32,
                                ));
                            }
                        }
                    }
                    if primary
                        .secondary(
                            ui,
                            "+",
                            heap.mb < MAX_MEMORY_MB,
                            egui::Button::new("+").min_size(step_size),
                        )
                        .1
                    {
                        actions.push(RunSettingsAction::Memory(
                            kind,
                            heap.mb.saturating_add(MEMORY_STEP_MB).min(MAX_MEMORY_MB),
                        ));
                    }
                    egui::ComboBox::from_id_salt("unit")
                        .width(HEAP_UNIT_WIDTH)
                        .truncate()
                        .selected_text(match heap.unit {
                            MemoryUnit::Mb => "MB",
                            MemoryUnit::Gb => "GB",
                        })
                        .show_ui(ui, |ui| {
                            for (unit, label) in [(MemoryUnit::Mb, "MB"), (MemoryUnit::Gb, "GB")] {
                                if ui.selectable_label(heap.unit == unit, label).clicked()
                                    && heap.unit != unit
                                {
                                    actions.push(RunSettingsAction::Unit(kind, unit));
                                }
                            }
                        });
                });
            },
        );
    }

    fn arguments_table(
        &self,
        ui: &mut Ui,
        table: ArgumentTable,
        model: &RunSettingsModel<'_>,
        body_height: f32,
        primary: &mut modal_action::Primary,
        actions: &mut Vec<RunSettingsAction>,
    ) {
        let (id, rows, selected) = match table {
            ArgumentTable::Jvm => ("jvm", &model.draft.jvm, model.selected[0]),
            ArgumentTable::Program => ("program", &model.draft.program, model.selected[1]),
        };
        ui.push_id(id, |ui| {
            let _frame = Frame::new()
                .stroke(egui::Stroke::new(1., color(self.palette.outline)))
                .corner_radius(metrics::CONTROL_RADIUS)
                .inner_margin(6.)
                .show(ui, |ui| {
                    let mut structural = None;
                    ui.horizontal(|ui| {
                        for (label, key, enabled, action) in [
                            (
                                "+",
                                Key::RunSettingsAdd,
                                rows.len() < MAX_RUN_ROWS,
                                RunSettingsAction::Add(table),
                            ),
                            (
                                "−",
                                Key::RunSettingsRemove,
                                selected.is_some(),
                                RunSettingsAction::Remove(table),
                            ),
                            (
                                "↑",
                                Key::RunSettingsUp,
                                selected.is_some_and(|r| r > 0),
                                RunSettingsAction::Move(table, -1),
                            ),
                            (
                                "↓",
                                Key::RunSettingsDown,
                                selected.is_some_and(|r| r + 1 < rows.len()),
                                RunSettingsAction::Move(table, 1),
                            ),
                        ] {
                            let (response, clicked) = primary.secondary(
                                ui,
                                label,
                                enabled,
                                egui::Button::new(label).min_size(vec2(28., 28.)),
                            );
                            response.on_hover_text(self.localization.text(key));
                            if clicked {
                                structural = Some(action);
                            }
                        }
                    });
                    ui.separator();
                    let row_height = metrics::DIALOG_CONTROL_HEIGHT;
                    let height = argument_table_height(rows.len(), body_height);
                    ScrollArea::vertical()
                        .content_margin(super::scroll::panel_bottom_margin())
                        .id_salt("args-scroll")
                        .max_height(height)
                        .min_scrolled_height(height)
                        .auto_shrink([false, false])
                        .show_island(ui, |ui| {
                            if rows.is_empty() {
                                ui.add_space(((height - row_height) * 0.5).max(0.));
                                ui.vertical_centered(|ui| {
                                    ui.weak(self.localization.text(Key::RunSettingsEmpty));
                                });
                            }
                            for (index, row) in rows.iter().enumerate() {
                                ui.push_id(index, |ui| {
                                    let mut value = row.clone();
                                    let fill = if selected == Some(index) {
                                        color(self.palette.selection)
                                    } else {
                                        egui::Color32::TRANSPARENT
                                    };
                                    Frame::new()
                                        .fill(fill)
                                        .inner_margin(egui::Margin::symmetric(3, 0))
                                        .show(ui, |ui| {
                                            let response = ui.add_sized(
                                                vec2(
                                                    (ui.available_width() - 12.).max(24.),
                                                    row_height,
                                                ),
                                                TextEdit::singleline(&mut value)
                                                    .id_salt("row")
                                                    .char_limit(MAX_RUN_ROW_BYTES)
                                                    .frame(Frame::NONE),
                                            );
                                            if response.changed() {
                                                actions.push(RunSettingsAction::Edit(
                                                    table, index, value,
                                                ));
                                            }
                                            if response.clicked()
                                                || response.has_focus() && selected != Some(index)
                                            {
                                                actions
                                                    .push(RunSettingsAction::Select(table, index));
                                            }
                                            if model.focus_row == Some((table, index)) {
                                                response.request_focus();
                                                response.scroll_to_me(Some(egui::Align::Center));
                                                actions.push(RunSettingsAction::FocusDone);
                                            }
                                        });
                                });
                            }
                        });
                    if let Some(action) = structural {
                        actions.push(action);
                    }
                });
            #[cfg(test)]
            if table == ArgumentTable::Program {
                crate::ui::test_support::ui_lab::observe::scroll_response(
                    ui,
                    "run.program.arguments",
                    &_frame.response,
                );
            }
        });
    }
}

const HEAP_VALUE_WIDTH: f32 = 70.;
const HEAP_STEP_WIDTH: f32 = 26.;
const HEAP_UNIT_WIDTH: f32 = 52.;
const HEAP_CONTROL_WIDTH: f32 = HEAP_VALUE_WIDTH + 2. * HEAP_STEP_WIDTH + HEAP_UNIT_WIDTH + 3. * 4.;

fn heap_row_rects(row: Rect, stacked: bool) -> (Rect, Rect) {
    let height = metrics::DIALOG_CONTROL_HEIGHT;
    let group = Rect::from_min_size(
        pos2(
            (row.right() - HEAP_CONTROL_WIDTH).max(row.left()),
            if stacked {
                row.top() + height + 4.
            } else {
                row.top()
            },
        ),
        vec2(HEAP_CONTROL_WIDTH.min(row.width()), height),
    );
    let label = row.with_max_y(row.top() + height).with_max_x(if stacked {
        row.right()
    } else {
        (group.left() - 8.).max(row.left())
    });
    (label, group)
}

// Keep both Java rows on the same left/right edges. Stack only when the
// localized buttons would leave too little useful room for a path editor.
fn java_path_rects(origin: egui::Pos2, width: f32, add: f32, browse: f32) -> [Rect; 3] {
    let h = metrics::DIALOG_CONTROL_HEIGHT;
    let gap = 8.;
    let right = origin.x + width;
    let at = |x, y, w| Rect::from_min_size(pos2(x, y), vec2(w, h));
    if width >= 96. + add + browse + 2. * gap {
        [
            at(origin.x, origin.y, width - add - browse - 2. * gap),
            at(right - browse - gap - add, origin.y, add),
            at(right - browse, origin.y, browse),
        ]
    } else if width >= add + browse + gap {
        [
            at(origin.x, origin.y, width),
            at(right - browse - gap - add, origin.y + h + gap, add),
            at(right - browse, origin.y + h + gap, browse),
        ]
    } else {
        [
            at(origin.x, origin.y, width),
            at(origin.x, origin.y + h + gap, width),
            at(origin.x, origin.y + 2. * (h + gap), width),
        ]
    }
}

fn run_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(label).min_size(vec2(
        metrics::DIALOG_BUTTON_WIDTH,
        metrics::DIALOG_CONTROL_HEIGHT,
    ))
}

fn argument_table_height(rows: usize, body_height: f32) -> f32 {
    let row = metrics::DIALOG_CONTROL_HEIGHT;
    let desired = rows.clamp(2, 6) as f32 * row;
    desired.min(body_height.max(2. * row))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    #[test]
    fn heap_controls_align_and_stack_without_overlap() {
        let h = metrics::DIALOG_CONTROL_HEIGHT;
        let row = Rect::from_min_size(pos2(10., 20.), vec2(560., h));
        let (label, controls) = heap_row_rects(row, false);
        assert_eq!(label.center().y, controls.center().y);
        assert_eq!(controls.right(), row.right());
        assert!(label.right() < controls.left());
        let narrow = Rect::from_min_size(pos2(10., 20.), vec2(260., 2. * h + 4.));
        let (label, controls) = heap_row_rects(narrow, true);
        assert!(label.bottom() < controls.top());
        assert!(narrow.contains_rect(controls));
    }

    #[test]
    fn java_controls_use_full_width_and_reflow_at_narrow_sizes() {
        let start = pos2(11., 23.);
        for width in [560., 360., 280., 160.] {
            let [path, add, browse] = java_path_rects(start, width, 108., 88.);
            let row = Rect::from_min_max(start, pos2(start.x + width, browse.bottom()));
            for rect in [path, add, browse] {
                assert!(row.contains_rect(rect));
                assert_eq!(rect.height(), metrics::DIALOG_CONTROL_HEIGHT);
            }
            assert_eq!(path.left(), row.left());
            assert_eq!(browse.right(), row.right());
            assert!(!path.intersects(add) && !path.intersects(browse) && !add.intersects(browse));
            if width >= 320. {
                assert_eq!(path.top(), add.top());
                assert_eq!(add.top(), browse.top());
            } else {
                assert_eq!(path.right(), row.right());
                assert!(path.bottom() < add.top());
            }
        }
    }

    #[test]
    fn checkbox_and_long_java_combo_align_in_headless_egui() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(pos2(0., 0.), vec2(640., 320.));
        let _ = ctx.run_headless_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let mut first = true;
                let mut second = false;
                let h = metrics::DIALOG_CONTROL_HEIGHT;
                let a = Rect::from_min_size(pos2(20., 20.), vec2(360., h));
                let b = a.translate(vec2(0., h + 8.));
                let first = section(ui, "test-xms", a, Layout::left_to_right(Align::Center))
                    .add(egui::Checkbox::new(&mut first, "Initial heap size (-Xms)"));
                let second = section(ui, "test-xmx", b, Layout::left_to_right(Align::Center))
                    .add(egui::Checkbox::new(&mut second, "Maximum heap (-Xmx)"));
                assert!((first.rect.left() - second.rect.left()).abs() < 0.1);
                assert!((first.rect.left() - a.left()).abs() < 0.1);

                let combo = b.translate(vec2(0., h + 8.));
                let mut child =
                    section(ui, "test-java", combo, Layout::left_to_right(Align::Center));
                let response = egui::ComboBox::from_id_salt("long-sdk")
                    .width(combo.width())
                    .truncate()
                    .selected_text("Very long JDK installation path ".repeat(20))
                    .show_ui(&mut child, |_| ())
                    .response;
                assert!((response.rect.left() - combo.left()).abs() < 0.1);
                assert!((response.rect.right() - combo.right()).abs() < 1.);
            },
        );
    }

    #[test]
    fn argument_table_compact_when_empty_and_bounded_with_many_rows() {
        let row = metrics::DIALOG_CONTROL_HEIGHT;
        assert_eq!(argument_table_height(0, 760.), 2. * row);
        assert_eq!(argument_table_height(3, 760.), 3. * row);
        assert_eq!(argument_table_height(32, 760.), 6. * row);
        assert!(argument_table_height(32, 120.) < 6. * row);
    }
}
