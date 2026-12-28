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
        self.java_choices(ui, model, actions);
        if let Some(path) = model.draft.java.path() {
            let path = display_native_path(path);
            ui.add(egui::Label::new(&path).truncate())
                .on_hover_text(&path);
        }
        let refresh = t.text(Key::RunSettingsRefreshJava);
        java_refresh_row(ui, |ui| {
            let (response, clicked) = primary.secondary(ui, refresh, true, Button::new(refresh));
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
        });
        self.java_path_input(ui, model, primary, actions);
    }

    fn java_choices(
        &self,
        ui: &mut Ui,
        model: &RunSettingsModel<'_>,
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
        const COMBO: &str = "run-settings-java";
        let cursor = ui.make_persistent_id((COMBO, "popup-cursor"));
        let prior_actions = actions.len();
        let response = ComboBox::from_id_salt(COMBO)
            .width(ui.available_width())
            .height(238.)
            .truncate()
            .selected_text(&label)
            .show_ui(ui, |ui| {
                self.java_popup(ui, model, detected, cursor, actions);
            });
        if response.inner.is_none() {
            ui.ctx().data_mut(|data| data.remove::<usize>(cursor));
        }
        if actions[prior_actions..]
            .iter()
            .any(|action| matches!(action, RunSettingsAction::SelectJava(_)))
        {
            response.response.request_focus();
        }
        #[cfg(test)]
        crate::ui::test_support::ui_lab::observe::scroll_response(
            ui,
            "run.java.combo",
            &response.response,
        );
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

fn java_refresh_row<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    // Правое выравнивание только внутри одной строки. Не отдаём
    // правому Layout всю свободную высоту вертикального viewport.
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), ui.spacing().interact_size.y),
        Layout::right_to_left(Align::Center),
        contents,
    )
    .inner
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
    fn refresh_row_does_not_consume_the_modal_viewport() {
        for size in [[560., 500.], [280., 250.]] {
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
                    let right = ui.available_rect_before_wrap().right();
                    let before = ui.label("Java");
                    let refresh = java_refresh_row(ui, |ui| ui.button("Обновить список"));
                    let after = ui.label("Абсолютный путь");
                    assert!((right - refresh.rect.right()).abs() < 1.);
                    assert!(before.rect.bottom() <= refresh.rect.top());
                    assert!(refresh.rect.bottom() <= after.rect.top());
                    assert!(
                        after.rect.top() - before.rect.bottom()
                            < 2. * metrics::DIALOG_CONTROL_HEIGHT
                    );
                },
            );
        }
    }
}
