//! Нативный диалог параметров запуска: три вкладки и независимый черновик.
use super::{
    Studio,
    modal_action::{self, Fields},
    scroll::IslandScrollArea,
    widgets::color,
};
use crate::{
    localization::Key,
    presentation::{ArgumentTable, HeapKind, RunSettingsAction, RunSettingsModel, RunSettingsTab},
};
use eframe::egui::{self, Frame, Id, Modal, ScrollArea, TextEdit, Ui, vec2};
use msstudio::projects::{
    HeapSize, JavaRuntime, MAX_MEMORY_MB, MAX_RUN_ROW_BYTES, MAX_RUN_ROWS, MEMORY_STEP_MB,
    MIN_MEMORY_MB, MemoryUnit,
};

impl Studio {
    pub(super) fn run_settings_modal(
        &self,
        ui: &mut Ui,
        model: RunSettingsModel<'_>,
    ) -> Vec<RunSettingsAction> {
        let mut actions = Vec::new();
        let t = self.localization;
        let saving = matches!(model.busy, Some(Key::RunSettingsSaving));
        let editable = model.loaded && model.busy.is_none();
        let id = Id::unique("server-run-settings");
        let target = model.target;
        let stage = id.with((
            target.project,
            target.binding.id(),
            target.binding.revision(),
            target.epoch,
            model.tab as u8,
        ));
        let response = modal_action::show(
            Modal::new(id).frame(Frame::popup(ui.style()).inner_margin(16)),
            ui.ctx(),
            Some(stage),
            Fields::Preserve,
            |ui, primary| {
                ui.set_width((ui.ctx().content_rect().width() - 52.).clamp(280., 620.));
                ui.spacing_mut().item_spacing.y = 7.;
                ui.heading(t.text(Key::RunSettingsTitle));
                ui.weak(model.name);
                ui.add_enabled_ui(editable, |ui| {
                    // Завершить ввод текущей вкладки до перехода на Java:
                    // её async discovery блокирует следующие действия.
                    let mut tab_action = None;
                    ui.horizontal(|ui| {
                        for (tab, key) in [(RunSettingsTab::Jvm, Key::RunSettingsJvm), (RunSettingsTab::Program, Key::RunSettingsProgram), (RunSettingsTab::Java, Key::RunSettingsJava)] {
                            if ui.selectable_label(model.tab == tab, t.text(key)).clicked() && model.tab != tab { tab_action = Some(RunSettingsAction::Tab(tab)); }
                        }
                    });
                    ui.separator();
                    match model.tab {
                        RunSettingsTab::Jvm => {
                            ui.weak(t.text(Key::RunSettingsMemory));
                            self.heap_adjuster(ui, HeapKind::Initial, model.draft.initial, Key::RunSettingsInitial, &mut actions);
                            self.heap_adjuster(ui, HeapKind::Maximum, model.draft.maximum, Key::RunSettingsMaximum, &mut actions);
                            self.arguments_table(ui, ArgumentTable::Jvm, &model, &mut actions);
                        }
                        RunSettingsTab::Program => self.arguments_table(ui, ArgumentTable::Program, &model, &mut actions),
                        RunSettingsTab::Java => {
                            ui.label(t.text(Key::RunSettingsJavaHint));
                            let label = match &model.draft.java {
                                JavaRuntime::Path => t.text(Key::RunSettingsJavaNone).to_owned(),
                                JavaRuntime::Local(path) => model.candidates.and_then(|rows| rows.iter().find(|row| row.path == *path)).map_or_else(|| short_java_path(path), |row| format!("{} · {}", row.label, short_java_path(path))),
                            };
                            egui::ComboBox::from_id_salt("run-settings-java")
                                .width((ui.available_width() - 28.).max(60.))
                                .selected_text(&label)
                                .show_ui(ui, |ui| {
                                    if ui.selectable_label(matches!(model.draft.java, JavaRuntime::Path), t.text(Key::RunSettingsJavaNone)).clicked() { actions.push(RunSettingsAction::SelectJava(None)); }
                                    if let Some(candidates) = model.candidates {
                                        for (index, candidate) in candidates.iter().enumerate() {
                                            let selected = matches!(&model.draft.java, JavaRuntime::Local(path) if path == &candidate.path);
                                            if ui.selectable_label(selected, format!("{} · {}", candidate.label, short_java_path(&candidate.path))).on_hover_text(crate::presentation::display_native_path(&candidate.path)).clicked() {
                                                actions.push(RunSettingsAction::SelectJava(Some(index)));
                                            }
                                        }
                                    }
                                });
                            if let JavaRuntime::Local(path) = &model.draft.java {
                                ui.add(egui::Label::new(crate::presentation::display_native_path(path)).truncate()).on_hover_text(crate::presentation::display_native_path(path));
                            }
                            ui.horizontal(|ui| {
                                let mut path = model.java_path.to_owned();
                                let response = ui.add(TextEdit::singleline(&mut path)
                                    .desired_width((ui.available_width() - 230.).max(60.))
                                    .hint_text(t.text(Key::RunSettingsJavaPath)).char_limit(MAX_RUN_ROW_BYTES));
                                if response.changed() { actions.push(RunSettingsAction::JavaPath(path.clone())); }
                                if ui.add_enabled(std::path::Path::new(&path).is_absolute(), egui::Button::new(t.text(Key::RunSettingsAddJava))).clicked() { actions.push(RunSettingsAction::AddJavaPath); }
                                if ui.button(t.text(Key::RunSettingsBrowseJava)).clicked() { actions.push(RunSettingsAction::Browse(t.text(Key::RunSettingsChoosingJava))); }
                            });
                            ui.add_space(120.);
                        }
                    }
                    if let Some(action) = tab_action { actions.push(action); }
                });
                ui.weak(t.text(Key::RunSettingsHint));
                if let Some(key) = model.notice {
                    ui.colored_label(color(self.palette.danger), t.text(key));
                }
                if let Some(key) = model.busy {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(t.text(key));
                    });
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(editable, egui::Button::new(t.text(Key::RunSettingsReset)))
                        .clicked()
                    {
                        actions.push(RunSettingsAction::Reset);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(!saving, egui::Button::new(t.text(Key::RunSettingsCancel)))
                            .clicked()
                        {
                            actions.push(RunSettingsAction::Cancel);
                        }
                        if primary.button(
                            ui,
                            t.text(Key::RunSettingsOk),
                            editable && model.can_save,
                        ) {
                            actions.push(RunSettingsAction::Save);
                        }
                    });
                });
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
        actions
    }

    fn heap_adjuster(
        &self,
        ui: &mut Ui,
        kind: HeapKind,
        heap: HeapSize,
        key: Key,
        actions: &mut Vec<RunSettingsAction>,
    ) {
        ui.push_id(
            match kind {
                HeapKind::Initial => "xms",
                HeapKind::Maximum => "xmx",
            },
            |ui| {
                ui.horizontal(|ui| {
                    let mut enabled = heap.enabled;
                    if ui
                        .checkbox(&mut enabled, self.localization.text(key))
                        .changed()
                    {
                        actions.push(RunSettingsAction::ToggleHeap(kind, enabled));
                    }
                    // Reserve the right control group after the label; nested
                    // RTL scopes could reuse the label's rect in a sizing pass.
                    ui.add_space((ui.available_width() - 175.).max(0.));
                    ui.add_enabled_ui(enabled, |ui| {
                        ui.horizontal(|ui| {
                            match heap.unit {
                                MemoryUnit::Mb => {
                                    let mut value = heap.mb;
                                    if ui
                                        .add_sized(
                                            vec2(68., 20.),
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
                                            vec2(68., 20.),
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
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.;
                                if ui.small_button("▴").clicked() {
                                    actions.push(RunSettingsAction::Memory(
                                        kind,
                                        heap.mb.saturating_add(MEMORY_STEP_MB),
                                    ));
                                }
                                if ui.small_button("▾").clicked() {
                                    actions.push(RunSettingsAction::Memory(
                                        kind,
                                        heap.mb.saturating_sub(MEMORY_STEP_MB),
                                    ));
                                }
                            });
                            egui::ComboBox::from_id_salt("unit")
                                .width(44.)
                                .truncate()
                                .selected_text(match heap.unit {
                                    MemoryUnit::Mb => "MB",
                                    MemoryUnit::Gb => "GB",
                                })
                                .show_ui(ui, |ui| {
                                    for (unit, label) in
                                        [(MemoryUnit::Mb, "MB"), (MemoryUnit::Gb, "GB")]
                                    {
                                        if ui.selectable_label(heap.unit == unit, label).clicked()
                                            && heap.unit != unit
                                        {
                                            actions.push(RunSettingsAction::Unit(kind, unit));
                                        }
                                    }
                                });
                        });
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
        actions: &mut Vec<RunSettingsAction>,
    ) {
        let (id, rows, selected) = match table {
            ArgumentTable::Jvm => ("jvm", &model.draft.jvm, model.selected[0]),
            ArgumentTable::Program => ("program", &model.draft.program, model.selected[1]),
        };
        ui.push_id(id, |ui| {
            Frame::new()
                .stroke(egui::Stroke::new(1., color(self.palette.outline)))
                .inner_margin(4.)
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
                            if ui
                                .add_enabled(
                                    enabled,
                                    egui::Button::new(label).min_size(vec2(24., 24.)),
                                )
                                .on_hover_text(self.localization.text(key))
                                .clicked()
                            {
                                structural = Some(action);
                            }
                        }
                    });
                    ui.separator();
                    let row_height = 24.;
                    let height =
                        (ui.ctx().content_rect().height() - 280.).clamp(60., 8. * row_height);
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
                                                    row_height - 2.,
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
        });
    }
}

fn short_java_path(path: &std::path::Path) -> String {
    let path = crate::presentation::display_native_path(path);
    const MAX: usize = 48;
    if path.chars().count() <= MAX {
        return path;
    }
    let suffix: String = path
        .chars()
        .rev()
        .take(MAX - 1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("…{suffix}")
}
