//! Выбор локальной Java: PATH, найденные установки и явный путь.
use std::path::Path;

use eframe::egui::{
    self, Align, Button, ComboBox, Layout, Sense, TextEdit, TextFormat, Ui, pos2, vec2,
};
use msstudio::projects::{JavaCandidate, JavaRuntime, MAX_RUN_ROW_BYTES};

use super::{Studio, java_path_rects, modal_action, section};
use crate::ui::icons::{self, Icon};
use crate::{
    localization::Key,
    presentation::{RunSettingsAction, RunSettingsModel, display_native_path},
    theme::metrics,
};

impl Studio {
    pub(super) fn run_java_settings(
        &self,
        ui: &mut Ui,
        model: &RunSettingsModel<'_>,
        primary: &mut modal_action::Primary,
        actions: &mut Vec<RunSettingsAction>,
    ) {
        let t = self.localization;
        ui.label(t.text(Key::RunSettingsJavaHint));
        self.java_choices(ui, model, primary, actions);
        if let Some(path) = model.draft.java.path() {
            let path = display_native_path(path);
            ui.add(egui::Label::new(&path).truncate())
                .on_hover_text(&path);
        }
        self.java_path_input(ui, model, primary, actions);
    }

    fn java_choices(
        &self,
        ui: &mut Ui,
        model: &RunSettingsModel<'_>,
        primary: &mut modal_action::Primary,
        actions: &mut Vec<RunSettingsAction>,
    ) {
        let t = self.localization;
        let detected = model.candidates.unwrap_or_default();
        let label = match &model.draft.java {
            JavaRuntime::Path => t.text(Key::RunSettingsJavaNone).to_owned(),
            JavaRuntime::Local(path) | JavaRuntime::Alias(path) => detected
                .iter()
                .chain(model.manually_added)
                .find(|row| model.draft.java.matches_candidate(row))
                .map_or_else(|| display_native_path(path), |row| row.label.clone()),
        };
        let single_line = label.replace(['\r', '\n', '\t'], " ");
        const COMBO: &str = "run-settings-java";
        let cursor = ui.make_persistent_id((COMBO, "popup-cursor"));
        let [combo_rect, refresh_rect] = java_choice_rects(ui);
        let mut combo_ui = section(
            ui,
            "java-selection",
            combo_rect,
            Layout::left_to_right(Align::Center),
        );
        let prior_actions = actions.len();
        let response = ComboBox::from_id_salt(COMBO)
            .width(combo_rect.width())
            .height(238.)
            .truncate()
            .selected_text(&single_line)
            .show_ui(&mut combo_ui, |ui| {
                self.java_popup(ui, model, detected, cursor, actions);
            });
        if response.inner.is_none() {
            ui.ctx().data_mut(|data| data.remove::<usize>(cursor));
        }
        let response = response.response.on_hover_text(&label);
        if actions[prior_actions..]
            .iter()
            .any(|action| matches!(action, RunSettingsAction::SelectJava(_)))
        {
            response.request_focus();
        }
        #[cfg(test)]
        crate::ui::test_support::ui_lab::observe::scroll_response(ui, "run.java.combo", &response);

        let refresh = t.text(Key::RunSettingsRefreshJava);
        let mut refresh_ui = section(
            ui,
            "java-refresh",
            refresh_rect,
            Layout::left_to_right(Align::Center),
        );
        let palette = self.palette;
        let (response, clicked) = refresh_button(
            &mut refresh_ui,
            primary,
            refresh,
            palette,
            refresh_rect.size(),
        );
        #[cfg(test)]
        crate::ui::test_support::ui_lab::observe::scroll_response(
            ui,
            "run.java.refresh",
            &response,
        );
        let _ = response;
        if clicked {
            actions.push(RunSettingsAction::RefreshJava);
        }
    }

    fn java_popup(
        &self,
        ui: &mut Ui,
        model: &RunSettingsModel<'_>,
        detected: &[JavaCandidate],
        cursor_id: egui::Id,
        actions: &mut Vec<RunSettingsAction>,
    ) {
        let t = self.localization;
        let manual: Vec<_> = model
            .manually_added
            .iter()
            .filter(|candidate| {
                !detected
                    .iter()
                    .any(|row| row.path == candidate.path && row.alias == candidate.alias)
            })
            .collect();
        let installations = || detected.iter().chain(manual.iter().copied());
        let last = detected.len() + manual.len(); // Строка 0 — PATH.
        let saved = ui.ctx().data(|data| data.get_temp::<usize>(cursor_id));
        let current = match &model.draft.java {
            JavaRuntime::Path => 0,
            selection => installations()
                .position(|candidate| selection.matches_candidate(candidate))
                .map_or(0, |index| index + 1),
        };
        let mut cursor = saved.unwrap_or(current).min(last);
        let mut reveal = saved.is_none();
        let enter = ui.input_mut(|input| {
            for (key, next) in [
                (egui::Key::ArrowUp, cursor.saturating_sub(1)),
                (egui::Key::ArrowDown, (cursor + 1).min(last)),
                (egui::Key::Home, 0),
                (egui::Key::End, last),
            ] {
                if input.consume_key(egui::Modifiers::NONE, key) {
                    cursor = next;
                    reveal = true;
                }
            }
            // Enter, открывший ComboBox, не должен тут же выбрать строку.
            saved.is_some() && input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
        });
        ui.ctx()
            .data_mut(|data| data.insert_temp(cursor_id, cursor));
        let path =
            ui.add(Button::selectable(cursor == 0, t.text(Key::RunSettingsJavaNone)).truncate());
        if cursor == 0 && reveal {
            reveal_java_row(&path);
        }
        let mut choice = path.clicked().then_some(JavaRuntime::Path);
        let style = JavaRowStyle {
            icon_color: self.palette.icon,
            alias_hint: t.text(Key::RunSettingsJavaAlias),
        };
        ui.separator();
        ui.weak(t.text(Key::RunSettingsJavaDetected));
        if detected.is_empty() {
            ui.add(egui::Label::new(t.text(Key::RunSettingsJavaNotFound)).truncate());
        } else if let Some(selection) =
            show_java_rows(ui, detected.iter(), 1, cursor, reveal, style)
        {
            choice = Some(selection);
        }
        if !manual.is_empty() {
            ui.separator();
            ui.weak(t.text(Key::RunSettingsJavaManual));
            if let Some(selection) = show_java_rows(
                ui,
                manual.iter().copied(),
                detected.len() + 1,
                cursor,
                reveal,
                style,
            ) {
                choice = Some(selection);
            }
        }
        if enter && choice.is_none() {
            choice = if let Some(index) = cursor.checked_sub(1) {
                installations().nth(index).map(JavaRuntime::for_candidate)
            } else {
                Some(JavaRuntime::Path)
            };
        }
        if let Some(selection) = choice {
            actions.push(RunSettingsAction::SelectJava(selection));
            ui.close();
        }
    }

    fn java_path_input(
        &self,
        ui: &mut Ui,
        model: &RunSettingsModel<'_>,
        primary: &mut modal_action::Primary,
        actions: &mut Vec<RunSettingsAction>,
    ) {
        let t = self.localization;
        let add = t.text(Key::RunSettingsAddJava);
        let browse = t.text(Key::RunSettingsBrowseJava);
        let button_width = |text: &str| {
            let font = egui::TextStyle::Button.resolve(ui.style());
            let text_width = ui
                .painter()
                .layout_no_wrap(text.to_owned(), font, egui::Color32::WHITE)
                .size()
                .x;
            (text_width + 2. * ui.spacing().button_padding.x + 4.)
                .ceil()
                .max(metrics::DIALOG_BUTTON_WIDTH)
        };
        let width = ui.available_width();
        let rects = java_path_rects(pos2(0., 0.), width, button_width(add), button_width(browse));
        let (row, _) = ui.allocate_exact_size(vec2(width, rects[2].bottom()), Sense::hover());
        let [path_rect, add_rect, browse_rect] =
            rects.map(|rect| rect.translate(row.min.to_vec2()));
        let mut path = model.java_path.to_owned();
        let response = section(
            ui,
            "java-path",
            path_rect,
            Layout::left_to_right(Align::Center),
        )
        .add(
            TextEdit::singleline(&mut path)
                .desired_width(path_rect.width())
                .margin(egui::Margin::symmetric(8, 4))
                .min_size(path_rect.size())
                .hint_text(t.text(Key::RunSettingsJavaPath))
                .char_limit(MAX_RUN_ROW_BYTES),
        );
        #[cfg(test)]
        crate::ui::test_support::ui_lab::observe::scroll_response(ui, "run.java.path", &response);
        let path_is_absolute = Path::new(&path).is_absolute();
        if response.changed() {
            actions.push(RunSettingsAction::JavaPath(path));
        }
        let mut add_ui = section(
            ui,
            "java-add",
            add_rect,
            Layout::left_to_right(Align::Center),
        );
        let (_response, clicked) = primary.secondary(
            &mut add_ui,
            add,
            path_is_absolute,
            Button::new(add).min_size(add_rect.size()).truncate(),
        );
        #[cfg(test)]
        crate::ui::test_support::ui_lab::observe::scroll_response(ui, "run.java.add", &_response);
        if clicked {
            actions.push(RunSettingsAction::AddJavaPath);
        }
        let mut browse_ui = section(
            ui,
            "java-browse",
            browse_rect,
            Layout::left_to_right(Align::Center),
        );
        let (_response, clicked) = primary.secondary(
            &mut browse_ui,
            browse,
            true,
            Button::new(browse).min_size(browse_rect.size()).truncate(),
        );
        #[cfg(test)]
        crate::ui::test_support::ui_lab::observe::scroll_response(
            ui,
            "run.java.browse",
            &_response,
        );
        if clicked {
            actions.push(RunSettingsAction::Browse(
                t.text(Key::RunSettingsChoosingJava),
            ));
        }
    }
}

fn java_choice_rects(ui: &mut Ui) -> [egui::Rect; 2] {
    let width = ui.available_width().max(0.);
    let height = ui.spacing().interact_size.y;
    let (row, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    // Отдельная квадратная колонка защищает кнопку от ширины выбранного
    // пути, не меняет высоту ComboBox и не сдвигает следующие поля.
    let side = height.min(width);
    let gap = ui.spacing().item_spacing.x.min((width - side).max(0.));
    let refresh = row.with_min_x(row.right() - side);
    let combo = row.with_max_x(refresh.left() - gap);
    [combo, refresh]
}

fn refresh_button(
    ui: &mut Ui,
    primary: &mut modal_action::Primary,
    label: &str,
    palette: &crate::theme::Palette,
    size: egui::Vec2,
) -> (egui::Response, bool) {
    // Общий нативный значок круговой стрелки и обычная кнопка:
    // те же рамка, подсветка, фокус и disabled, что у ComboBox.
    let icon_color = if ui.is_enabled() {
        palette.icon
    } else {
        palette.muted
    };
    let icon = egui::Atom::paint(vec2(16., 16.), move |ui, args| {
        icons::glyph(
            ui.painter(),
            Icon::Rerun,
            args.rect.center(),
            16.,
            icon_color,
        );
    });
    ui.spacing_mut().button_padding = vec2(0., 0.);
    let (response, clicked) = primary.secondary(ui, label, true, Button::new(icon).min_size(size));
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), label));
    let response = response.on_hover_text(label).on_disabled_hover_text(label);
    (response, clicked)
}

fn reveal_java_row(response: &egui::Response) {
    response.request_focus();
    response.scroll_to_me(None);
}

#[derive(Clone, Copy)]
struct JavaRowStyle<'a> {
    icon_color: u32,
    alias_hint: &'a str,
}

fn show_java_rows<'a>(
    ui: &mut Ui,
    candidates: impl Iterator<Item = &'a JavaCandidate>,
    first: usize,
    cursor: usize,
    reveal: bool,
    style: JavaRowStyle<'_>,
) -> Option<JavaRuntime> {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.;
        ui.spacing_mut().button_padding.y = 2.;
        let mut chosen = None;
        for (index, candidate) in candidates.enumerate() {
            let selected = first + index == cursor;
            let response = java_row(ui, candidate, selected, style);
            if selected && reveal {
                reveal_java_row(&response);
            }
            if response.clicked() {
                chosen = Some(JavaRuntime::for_candidate(candidate));
            }
        }
        chosen
    })
    .inner
}

fn java_row(
    ui: &mut Ui,
    candidate: &JavaCandidate,
    selected: bool,
    style: JavaRowStyle<'_>,
) -> egui::Response {
    let mut tooltip = display_native_path(&candidate.path);
    let home = candidate
        .path
        .parent()
        .and_then(Path::parent)
        .unwrap_or(&candidate.path);
    let home = display_native_path(home);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let mut label = egui::text::LayoutJob::default();
    label.append(
        &candidate.label,
        0.,
        TextFormat::simple(font.clone(), ui.visuals().text_color()),
    );
    label.append(
        &home,
        6.,
        TextFormat::simple(font, ui.visuals().weak_text_color()),
    );
    if let Some(release) = &candidate.release {
        for value in [
            release
                .vendor
                .as_deref()
                .filter(|vendor| !candidate.label.contains(vendor)),
            Some(release.version.as_str()).filter(|version| !candidate.label.contains(version)),
            release.architecture.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            tooltip.push('\n');
            tooltip.push_str(value);
        }
    }
    let glyph = if candidate.alias {
        tooltip.push('\n');
        tooltip.push_str(style.alias_hint);
        Icon::Related
    } else {
        Icon::Folder
    };
    let color = style.icon_color;
    let icon = egui::Atom::paint(vec2(16., 16.), move |ui, args| {
        icons::glyph(ui.painter(), glyph, args.rect.center(), 16., color);
    });
    ui.add_sized(
        vec2(ui.available_width(), metrics::TREE_ROW_HEIGHT),
        // The trailing grow atom places short and long descriptions at
        // the same left edge without narrowing the row's click target.
        Button::selectable(
            selected,
            (icon, egui::WidgetText::from(label), egui::Atom::grow()),
        )
        .truncate(),
    )
    .on_hover_text(tooltip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;

    #[test]
    fn refresh_keeps_its_own_column_when_java_label_is_long() {
        for size in [[560., 500.], [280., 250.], [120., 250.]] {
            let context = egui::Context::default();
            let _ = context.run_headless_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        pos2(0., 0.),
                        vec2(size[0], size[1]),
                    )),
                    ..Default::default()
                },
                |ui| {
                    ui.spacing_mut().interact_size.y = metrics::DIALOG_CONTROL_HEIGHT;
                    ui.spacing_mut().button_padding = vec2(10., 4.);
                    let width = ui.available_width();
                    let right = ui.available_rect_before_wrap().right();
                    let before = ui.label("Java");
                    let [combo, refresh] = java_choice_rects(ui);
                    let mut combo_ui = section(
                        ui,
                        "test-combo",
                        combo,
                        Layout::left_to_right(Align::Center),
                    );
                    let response = ComboBox::from_id_salt("test-java")
                        .width(combo.width())
                        .truncate()
                        .selected_text("/a/очень/длинная/вложенная/папка/JDK/bin/java".repeat(12))
                        .show_ui(&mut combo_ui, |_| {})
                        .response;
                    let after = ui.label("Абсолютный путь");
                    assert!((right - refresh.right()).abs() < 1.);
                    assert!((combo.height() - refresh.height()).abs() < 1.);
                    assert!((refresh.width() - refresh.height()).abs() < 1.);
                    assert!(
                        (combo.width() + refresh.width() + ui.spacing().item_spacing.x - width)
                            .abs()
                            < 1.
                    );
                    assert!(response.rect.right() <= refresh.left() + 0.1);
                    assert!((response.rect.top() - refresh.top()).abs() < 0.1);
                    assert!((response.rect.bottom() - refresh.bottom()).abs() < 0.1);
                    assert!(before.rect.bottom() <= combo.top());
                    assert!(refresh.bottom() <= after.rect.top());
                    assert!(
                        after.rect.top() - before.rect.bottom()
                            < 2. * metrics::DIALOG_CONTROL_HEIGHT
                    );
                },
            );
        }
    }
}
