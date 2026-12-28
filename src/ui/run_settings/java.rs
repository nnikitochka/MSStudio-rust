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
        let single_line = label.replace(['\r', '\n', '\t'], " ");
        const COMBO: &str = "run-settings-java";
        let cursor = ui.make_persistent_id((COMBO, "popup-cursor"));
        let combo_rect = java_choice_rect(ui);
        let mut combo_ui = section(
            ui,
            "java-selection",
            combo_rect,
            Layout::left_to_right(Align::Center),
        );
        let prior_actions = actions.len();
        let salt = (COMBO, model.target.serial);
        if !ComboBox::is_open(
            ui.ctx(),
            combo_ui.make_persistent_id(egui::IdSalt::new(salt)),
        ) {
            close_tracked_java_choices(ui.ctx(), cursor, model.target.serial, actions);
        }
        let response = ComboBox::from_id_salt(salt)
            .width(combo_rect.width())
            .height(238.)
            .truncate()
            .selected_text(&single_line)
            .show_ui(&mut combo_ui, |ui| {
                self.java_popup(ui, model, detected, cursor, actions);
            });
        if response.inner.is_none() {
            close_tracked_java_choices(ui.ctx(), cursor, model.target.serial, actions);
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
        let rows = JavaRows {
            detected,
            manual: &manual,
        };
        let saved = ui
            .ctx()
            .data(|data| data.get_temp::<JavaPopupCursor>(cursor_id))
            .filter(|cursor| cursor.dialog == model.target.serial);
        let opening = saved.is_none();
        if opening {
            actions.push(RunSettingsAction::OpenJavaChoices);
        }
        let mut cursor = saved.unwrap_or_else(|| JavaPopupCursor {
            dialog: model.target.serial,
            selection: Some(model.draft.java.clone()),
            index: None,
        });
        let mut reveal = cursor.synchronize(&rows);
        let enter = ui.input_mut(|input| {
            for key in [
                egui::Key::ArrowUp,
                egui::Key::ArrowDown,
                egui::Key::Home,
                egui::Key::End,
            ] {
                if input.consume_key(egui::Modifiers::NONE, key) {
                    cursor.move_to(key, &rows);
                    reveal = true;
                }
            }
            // Enter/Space, открывшие ComboBox, не выбирают строку.
            // Обе клавиши активируют только логический курсор, даже если
            // старая строка уже исчезла и egui перевёл физический фокус.
            let enter = input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            let space = input.consume_key(egui::Modifiers::NONE, egui::Key::Space);
            !opening && (enter || space)
        });
        let index = cursor.index;
        let path = ui
            .add(Button::selectable(index == Some(0), t.text(Key::RunSettingsJavaNone)).truncate());
        if index == Some(0) && reveal {
            reveal_java_row(&path);
        }
        let mut choice = path.clicked().then_some(JavaRuntime::Path);
        let style = JavaRowStyle {
            icon_color: self.palette.icon,
            alias_hint: t.text(Key::RunSettingsJavaAlias),
        };
        ui.separator();
        ui.weak(t.text(Key::RunSettingsJavaDetected));
        if model.candidates.is_none() {
            // До первого результата не объявляем систему пустой. После
            // ошибки не оставляем фиктивный бесконечный статус поиска.
            let key =
                if !opening && model.busy.is_none() && model.notice == Some(Key::ProjectIoError) {
                    Key::ProjectIoError
                } else {
                    Key::RunSettingsDiscovering
                };
            ui.add(egui::Label::new(t.text(key)).truncate());
        } else if detected.is_empty() {
            ui.add(egui::Label::new(t.text(Key::RunSettingsJavaNotFound)).truncate());
        } else if let Some(selection) = show_java_rows(ui, detected.iter(), 1, index, reveal, style)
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
                index,
                reveal,
                style,
            ) {
                choice = Some(selection);
            }
        }
        if enter && choice.is_none() {
            choice = cursor.index.and_then(|index| rows.selection(index));
        }
        ui.ctx()
            .data_mut(|data| data.insert_temp(cursor_id, cursor));
        if let Some(selection) = choice {
            actions.push(RunSettingsAction::SelectJava(selection));
            actions.push(RunSettingsAction::CloseJavaChoices);
            ui.ctx()
                .data_mut(|data| data.remove::<JavaPopupCursor>(cursor_id));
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
            path_is_absolute && model.busy.is_none(),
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
            model.busy.is_none(),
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

fn close_tracked_java_choices(
    context: &egui::Context,
    cursor: egui::Id,
    dialog: u64,
    actions: &mut Vec<RunSettingsAction>,
) {
    let closed = context.data_mut(|data| {
        let closed = data
            .get_temp::<JavaPopupCursor>(cursor)
            .is_some_and(|previous| previous.dialog == dialog);
        data.remove::<JavaPopupCursor>(cursor);
        closed
    });
    if closed {
        actions.push(RunSettingsAction::CloseJavaChoices);
    }
}

fn java_choice_rect(ui: &mut Ui) -> egui::Rect {
    let width = ui.available_width().max(0.);
    let height = ui.spacing().interact_size.y;
    ui.allocate_exact_size(vec2(width, height), Sense::hover())
        .0
}

struct JavaRows<'a> {
    detected: &'a [JavaCandidate],
    manual: &'a [&'a JavaCandidate],
}

impl JavaRows<'_> {
    fn installations(&self) -> impl Iterator<Item = &JavaCandidate> {
        self.detected.iter().chain(self.manual.iter().copied())
    }

    fn last(&self) -> usize {
        self.detected.len() + self.manual.len()
    }

    fn index(&self, selection: &JavaRuntime) -> Option<usize> {
        match selection {
            JavaRuntime::Path => Some(0),
            selection => self
                .installations()
                .position(|candidate| selection.matches_candidate(candidate))
                .map(|index| index + 1),
        }
    }

    fn selection(&self, index: usize) -> Option<JavaRuntime> {
        if let Some(index) = index.checked_sub(1) {
            self.installations()
                .nth(index)
                .map(JavaRuntime::for_candidate)
        } else {
            Some(JavaRuntime::Path)
        }
    }
}

#[derive(Clone)]
struct JavaPopupCursor {
    dialog: u64,
    selection: Option<JavaRuntime>,
    index: Option<usize>,
}

impl JavaPopupCursor {
    fn synchronize(&mut self, rows: &JavaRows<'_>) -> bool {
        let index = self
            .selection
            .as_ref()
            .and_then(|selection| rows.index(selection));
        // Если строка исчезла, Enter не должен выбирать соседа или PATH.
        // Храним её идентичность, пока пользователь сам не перемещает курсор.
        let moved = self.index != index;
        self.index = index;
        moved
    }

    fn move_to(&mut self, key: egui::Key, rows: &JavaRows<'_>) {
        let last = rows.last();
        let index = match key {
            egui::Key::ArrowUp => self.index.map_or(last, |index| index.saturating_sub(1)),
            egui::Key::ArrowDown => self.index.map_or(0, |index| (index + 1).min(last)),
            egui::Key::Home => 0,
            egui::Key::End => last,
            _ => return,
        };
        self.selection = rows.selection(index);
        self.index = Some(index);
    }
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
    cursor: Option<usize>,
    reveal: bool,
    style: JavaRowStyle<'_>,
) -> Option<JavaRuntime> {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.;
        ui.spacing_mut().button_padding.y = 2.;
        let mut chosen = None;
        for (index, candidate) in candidates.enumerate() {
            let selected = Some(first + index) == cursor;
            let response = ui
                .push_id((candidate.alias, &candidate.path), |ui| {
                    java_row(ui, candidate, selected, style)
                })
                .inner;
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
    fn selector_keeps_full_width_when_java_label_is_long() {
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
                    let combo = java_choice_rect(ui);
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
                    assert!((right - combo.right()).abs() < 1.);
                    assert!((combo.width() - width).abs() < 1.);
                    assert!(response.rect.right() <= combo.right() + 0.1);
                    assert!((response.rect.top() - combo.top()).abs() < 0.1);
                    assert!((response.rect.bottom() - combo.bottom()).abs() < 0.1);
                    assert!(before.rect.bottom() <= combo.top());
                    assert!(combo.bottom() <= after.rect.top());
                    assert!(
                        after.rect.top() - before.rect.bottom()
                            < 2. * metrics::DIALOG_CONTROL_HEIGHT
                    );
                },
            );
        }
    }

    #[test]
    fn popup_cursor_follows_typed_identity_and_does_not_choose_new_neighbor_after_removal() {
        let candidate = |path: &str, alias| JavaCandidate {
            path: path.into(),
            alias,
            label: String::new(),
            release: None,
        };
        let local = candidate("/jdk/bin/java", false);
        let alias = candidate("/jdk/current/bin/java", true);
        let newer = candidate("/new/bin/java", false);
        let selection = JavaRuntime::for_candidate(&alias);
        let original = [local.clone(), alias.clone()];
        let mut cursor = JavaPopupCursor {
            dialog: 1,
            selection: Some(selection.clone()),
            index: None,
        };
        assert!(cursor.synchronize(&JavaRows {
            detected: &original,
            manual: &[]
        }));
        assert_eq!(cursor.index, Some(2));

        let refreshed = [newer, alias.clone(), local.clone()];
        let rows = JavaRows {
            detected: &refreshed,
            manual: &[],
        };
        assert!(!cursor.synchronize(&rows));
        assert_eq!(
            cursor.index.and_then(|index| rows.selection(index)),
            Some(selection.clone())
        );
        let moved = [alias.clone(), local.clone()];
        let rows = JavaRows {
            detected: &moved,
            manual: &[],
        };
        assert!(cursor.synchronize(&rows));
        assert_eq!(
            cursor.index.and_then(|index| rows.selection(index)),
            Some(selection.clone())
        );

        // То же имя больше не является alias: это другая логическая строка.
        let replaced = [candidate("/jdk/current/bin/java", false), local];
        let rows = JavaRows {
            detected: &replaced,
            manual: &[],
        };
        assert!(cursor.synchronize(&rows));
        assert_eq!(cursor.index.and_then(|index| rows.selection(index)), None);
        assert_eq!(cursor.selection, Some(selection));
        cursor.move_to(egui::Key::Home, &rows);
        assert_eq!(cursor.selection, Some(JavaRuntime::Path));

        cursor.move_to(egui::Key::End, &rows);
        assert_eq!(cursor.index, Some(2));
    }
}
