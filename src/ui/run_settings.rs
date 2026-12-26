//! Нативный диалог параметров запуска: три вкладки и независимый черновик.
use super::{
    Studio,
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
    self, Align, Frame, Id, Layout, Modal, Rect, ScrollArea, Sense, TextEdit, Ui, pos2, vec2,
};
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
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 560.));
                ui.spacing_mut().item_spacing = vec2(8., 8.);
                ui.spacing_mut().interact_size.y = metrics::DIALOG_CONTROL_HEIGHT;
                ui.spacing_mut().button_padding = vec2(10., 4.);
                ui.visuals_mut().widgets.inactive.bg_stroke =
                    egui::Stroke::new(1., color(self.palette.toolbar_border));
                // In a short effective viewport (large UI scale) the
                // entire upper section must be scrollable, not just the tab body.
                let viewport_height = ui.ctx().content_rect().height();
                let compact = viewport_height < 420.;
                let content_width = ui.available_width();
                let mut draw_contents = |ui: &mut Ui| {
                    ui.label(egui::RichText::new(t.text(Key::RunSettingsTitle)).font(
                        egui::FontId::new(
                            15.,
                            egui::FontFamily::Name("inter-reference-bold".into()),
                        ),
                    ));
                    ui.weak(model.name);
                    if let Some(key) = model.notice {
                        ui.colored_label(color(self.palette.danger), t.text(key));
                    }
                    if let Some(key) = model.busy {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(t.text(key));
                        });
                    }
                    ui.add_enabled_ui(editable, |ui| {
                    // Завершить ввод текущей вкладки до перехода на Java:
                    // её async discovery блокирует следующие действия.
                    let mut tab_action = None;
                    ui.horizontal_wrapped(|ui| {
                        for (tab, key) in [(RunSettingsTab::Jvm, Key::RunSettingsJvm), (RunSettingsTab::Program, Key::RunSettingsProgram), (RunSettingsTab::Java, Key::RunSettingsJava)] {
                            if ui.selectable_label(model.tab == tab, t.text(key)).clicked() && model.tab != tab { tab_action = Some(RunSettingsAction::Tab(tab)); }
                        }
                    });
                    ui.separator();
                    let max_body = (ui.ctx().content_rect().height() - 210.).max(100.);
                    let mut draw_tab = |ui: &mut Ui| match model.tab {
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
                            let combo_response = egui::ComboBox::from_id_salt("run-settings-java")
                                .width(ui.available_width())
                                .truncate()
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
                                }).response;
                            #[cfg(test)]
                            super::test_support::ui_lab::observe::scroll_response(ui, "run.java.combo", &combo_response);
                            let _ = combo_response;
                            if let JavaRuntime::Local(path) = &model.draft.java {
                                ui.add(egui::Label::new(crate::presentation::display_native_path(path)).truncate()).on_hover_text(crate::presentation::display_native_path(path));
                            }
                            let add = t.text(Key::RunSettingsAddJava);
                            let browse = t.text(Key::RunSettingsBrowseJava);
                            let button_width = |text: &str| {
                                let font = egui::TextStyle::Button.resolve(ui.style());
                                let text_width = ui.painter().layout_no_wrap(
                                    text.to_owned(), font, egui::Color32::WHITE,
                                ).size().x;
                                (text_width + 2. * ui.spacing().button_padding.x + 4.)
                                    .ceil().max(metrics::DIALOG_BUTTON_WIDTH)
                            };
                            let add_width = button_width(add);
                            let browse_width = button_width(browse);
                            let width = ui.available_width();
                            let rects = java_path_rects(pos2(0., 0.), width, add_width, browse_width);
                            let (row, _) = ui.allocate_exact_size(
                                vec2(width, rects[2].bottom()), Sense::hover(),
                            );
                            let [path_rect, add_rect, browse_rect] =
                                rects.map(|rect| rect.translate(row.min.to_vec2()));
                            let mut path = model.java_path.to_owned();
                            let response = section(ui, "java-path", path_rect, Layout::left_to_right(Align::Center))
                                .add(TextEdit::singleline(&mut path)
                                    .desired_width(path_rect.width())
                                    .margin(egui::Margin::symmetric(8, 4))
                                    .min_size(path_rect.size())
                                    .hint_text(t.text(Key::RunSettingsJavaPath)).char_limit(MAX_RUN_ROW_BYTES));
                            #[cfg(test)]
                            super::test_support::ui_lab::observe::scroll_response(ui, "run.java.path", &response);
                            if response.changed() { actions.push(RunSettingsAction::JavaPath(path.clone())); }
                            let add_response = section(ui, "java-add", add_rect, Layout::left_to_right(Align::Center))
                                .add_enabled(std::path::Path::new(&path).is_absolute(),
                                    egui::Button::new(add).min_size(add_rect.size()).truncate());
                            #[cfg(test)]
                            super::test_support::ui_lab::observe::scroll_response(ui, "run.java.add", &add_response);
                            if add_response.clicked() {
                                actions.push(RunSettingsAction::AddJavaPath);
                            }
                            let browse_response = section(ui, "java-browse", browse_rect, Layout::left_to_right(Align::Center))
                                .add(egui::Button::new(browse).min_size(browse_rect.size()).truncate());
                            #[cfg(test)]
                            super::test_support::ui_lab::observe::scroll_response(ui, "run.java.browse", &browse_response);
                            if browse_response.clicked() {
                                actions.push(RunSettingsAction::Browse(t.text(Key::RunSettingsChoosingJava)));
                            }
                        }
                    };
                    if compact {
                        draw_tab(ui);
                    } else {
                        ScrollArea::vertical().id_salt("run-settings-body")
                            .max_height(max_body).auto_shrink([false, true])
                            .show_island(ui, draw_tab);
                    }
                    if let Some(action) = tab_action { actions.push(action); }
                });
                    ui.weak(t.text(Key::RunSettingsHint));
                };
                if compact {
                    // Reserve the entire footer and frame padding. The scrollbar
                    // has its own right gutter so it cannot cover combo arrows.
                    let max_height = (viewport_height - 90.).max(40.);
                    let scroll = ScrollArea::vertical()
                        .id_salt("run-settings-compact")
                        .max_height(max_height)
                        .auto_shrink([false, true])
                        .show_island(ui, |ui| {
                            ui.set_width((content_width - 12.).max(100.));
                            draw_contents(ui);
                        });
                    #[cfg(test)]
                    super::test_support::ui_lab::observe::region(
                        ui,
                        "run.scroll.viewport",
                        scroll.inner_rect,
                    );
                    let _ = scroll;
                } else {
                    draw_contents(ui);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(editable, run_button(t.text(Key::RunSettingsReset)))
                        .clicked()
                    {
                        actions.push(RunSettingsAction::Reset);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let cancel_response =
                            ui.add_enabled(!saving, run_button(t.text(Key::RunSettingsCancel)));
                        #[cfg(test)]
                        super::test_support::ui_lab::observe::response(
                            ui,
                            "run.footer.cancel",
                            &cancel_response,
                        );
                        if cancel_response.clicked() {
                            actions.push(RunSettingsAction::Cancel);
                        }
                        if primary.footer_button(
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
                    if ui
                        .add_enabled(
                            heap.mb > MIN_MEMORY_MB,
                            egui::Button::new("−").min_size(step_size),
                        )
                        .clicked()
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
                    if ui
                        .add_enabled(
                            heap.mb < MAX_MEMORY_MB,
                            egui::Button::new("+").min_size(step_size),
                        )
                        .clicked()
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
        actions: &mut Vec<RunSettingsAction>,
    ) {
        let (id, rows, selected) = match table {
            ArgumentTable::Jvm => ("jvm", &model.draft.jvm, model.selected[0]),
            ArgumentTable::Program => ("program", &model.draft.program, model.selected[1]),
        };
        ui.push_id(id, |ui| {
            Frame::new()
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
                            if ui
                                .add_enabled(
                                    enabled,
                                    egui::Button::new(label).min_size(vec2(28., 28.)),
                                )
                                .on_hover_text(self.localization.text(key))
                                .clicked()
                            {
                                structural = Some(action);
                            }
                        }
                    });
                    ui.separator();
                    let row_height = metrics::DIALOG_CONTROL_HEIGHT;
                    let height =
                        argument_table_height(rows.len(), ui.ctx().content_rect().height());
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

fn run_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(label).min_size(vec2(
        metrics::DIALOG_BUTTON_WIDTH,
        metrics::DIALOG_CONTROL_HEIGHT,
    ))
}

fn argument_table_height(rows: usize, window_height: f32) -> f32 {
    let row = metrics::DIALOG_CONTROL_HEIGHT;
    let desired = rows.clamp(2, 6) as f32 * row;
    desired.min((window_height - 280.).max(2. * row))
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
        assert!(argument_table_height(32, 420.) < 6. * row);
    }
}
