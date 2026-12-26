//! Модальное окно Settings, построенное из модели приложения, не из файлов проекта.
use super::{
    Studio,
    icons::{Icon, glyph},
    modal_action::{self, Fields},
    widgets::{color, text},
};
use crate::{
    localization::Key,
    presentation::{SettingsAction, SettingsModel},
    theme::metrics,
};
use eframe::egui::{
    self, Align, Align2, ComboBox, Frame, Id, Layout, Modal, ScrollArea, Sense, Stroke, TextEdit,
    Ui, UiBuilder, pos2, vec2,
};
use msstudio::appearance::{AppearanceScale, InterfaceFont, MonoFont};

fn interface_key(font: InterfaceFont) -> Key {
    match font {
        InterfaceFont::Inter => Key::SettingsInter,
        InterfaceFont::UbuntuLight => Key::SettingsUbuntu,
    }
}
fn mono_key(font: MonoFont) -> Key {
    match font {
        MonoFont::JetBrainsMono => Key::SettingsJetBrains,
        MonoFont::Hack => Key::SettingsHack,
    }
}

/// На узком окне подписи над полями: сохраняем доступность при любом DPI.
fn field(ui: &mut Ui, label: &str, body: impl FnOnce(&mut Ui)) {
    if ui.available_width() >= 410. {
        ui.horizontal(|ui| {
            ui.add_sized([175., 28.], egui::Label::new(label).wrap());
            ui.add_space(12.);
            body(ui);
        });
    } else {
        ui.label(label);
        ui.add_space(4.);
        body(ui);
    }
    ui.add_space(10.);
}

impl Studio {
    pub(super) fn settings_modal(
        &self,
        ui: &mut Ui,
        model: SettingsModel<'_>,
    ) -> Vec<SettingsAction> {
        let t = self.localization;
        let palette = self.palette;
        let id = Id::unique("application-settings");
        let mut actions = Vec::new();
        let result = modal_action::show(
            Modal::new(id).frame(Frame::popup(ui.style()).inner_margin(0)),
            ui.ctx(),
            Some(id),
            Fields::Preserve,
            |ui, primary| {
                // IDEA: preferred editor 800×600, default sidebar split .2,
                // one-pixel splitter. Bound the total to the actual viewport.
                let available = ui.ctx().content_rect().size() - vec2(32., 40.);
                let size = vec2(
                    available.x.clamp(280., 1000.),
                    available.y.clamp(240., 650.),
                );
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                let header = rect.with_max_y(rect.top() + 36.);
                let footer = rect.with_min_y(rect.bottom() - 48.);
                text(
                    ui.painter(),
                    header.left_center() + vec2(16., 0.),
                    Align2::LEFT_CENTER,
                    t.text(Key::SettingsTitle),
                    15.,
                    palette.primary,
                );
                for y in [header.bottom(), footer.top()] {
                    ui.painter().line_segment(
                        [pos2(rect.left(), y), pos2(rect.right(), y)],
                        Stroke::new(1., color(palette.outline)),
                    );
                }
                let body = rect
                    .with_min_y(header.bottom() + 1.)
                    .with_max_y(footer.top());
                let side_width = (body.width() * 0.2).max(168.).min(body.width() * 0.49);
                let side = body.with_max_x(body.left() + side_width);
                let main = body.with_min_x(side.right() + 1.);
                ui.painter().rect_filled(side, 0., color(palette.island));
                ui.painter().line_segment(
                    [side.right_top(), side.right_bottom()],
                    Stroke::new(1., color(palette.outline)),
                );
                let search = side.shrink2(vec2(8., 7.)).with_max_y(side.top() + 35.);
                let mut query = model.query.to_owned();
                let editing =
                    search.with_max_x(search.right() - if query.is_empty() { 0. } else { 23. });
                let response = ui.put(
                    editing,
                    TextEdit::singleline(&mut query)
                        .id(id.with("search"))
                        .hint_text(t.text(Key::SettingsSearch))
                        .char_limit(256),
                );
                if model.focus_search {
                    response.request_focus();
                    actions.push(SettingsAction::SearchFocused);
                }
                if response.changed() {
                    actions.push(SettingsAction::Search(query));
                }
                if !model.query.is_empty() {
                    let clear = search.with_min_x(editing.right());
                    let response = ui.interact(clear, id.with("clear"), Sense::click());
                    glyph(
                        ui.painter(),
                        Icon::X,
                        clear.center(),
                        14.,
                        if response.hovered() {
                            palette.primary
                        } else {
                            palette.muted
                        },
                    );
                    if response
                        .on_hover_text(t.text(Key::SettingsClearSearch))
                        .clicked()
                    {
                        actions.push(SettingsAction::ResetSearch);
                    }
                }
                if model.matches_appearance {
                    let row = side
                        .shrink2(vec2(8., 0.))
                        .with_min_y(search.bottom() + 7.)
                        .with_max_y(search.bottom() + 7. + metrics::TREE_ROW_HEIGHT);
                    ui.painter().rect_filled(
                        row,
                        metrics::CONTROL_RADIUS,
                        color(palette.selection),
                    );
                    text(
                        &ui.painter().with_clip_rect(row),
                        row.left_center() + vec2(8., 0.),
                        Align2::LEFT_CENTER,
                        t.text(Key::SettingsAppearance),
                        metrics::BODY_SIZE,
                        palette.primary,
                    );
                    let mut page = ui.new_child(
                        UiBuilder::new()
                            .scope_id(id.with("appearance"))
                            .max_rect(main.shrink2(vec2(16., 12.)))
                            .layout(Layout::top_down(Align::Min)),
                    );
                    page.set_clip_rect(main.intersect(ui.clip_rect()));
                    page.heading(t.text(Key::SettingsAppearance));
                    page.add_space(16.);
                    ScrollArea::vertical()
                        .id_salt(id.with("appearance-scroll"))
                        .max_height((main.height() - 58.).max(60.))
                        .show(&mut page, |ui| {
                            field(ui, t.text(Key::SettingsTheme), |ui| {
                                ui.add_enabled_ui(false, |ui| {
                                    ComboBox::from_id_salt("theme")
                                        .width(150.)
                                        .selected_text(t.text(Key::SettingsThemeValue))
                                        .show_ui(ui, |_| {});
                                })
                                .response
                                .on_hover_text(t.text(Key::SettingsOnlyTheme));
                            });
                            field(ui, t.text(Key::SettingsLanguage), |ui| {
                                ui.add_enabled_ui(false, |ui| {
                                    ComboBox::from_id_salt("language")
                                        .width(150.)
                                        .selected_text(t.text(Key::SettingsLanguageValue))
                                        .show_ui(ui, |_| {});
                                })
                                .response
                                .on_hover_text(t.text(Key::SettingsOnlyLanguage));
                            });
                            field(ui, t.text(Key::SettingsInterfaceFont), |ui| {
                                ComboBox::from_id_salt("interface-font")
                                    .width(150.)
                                    .selected_text(
                                        t.text(interface_key(model.draft.interface_font)),
                                    )
                                    .show_ui(ui, |ui| {
                                        for font in
                                            [InterfaceFont::Inter, InterfaceFont::UbuntuLight]
                                        {
                                            if ui
                                                .selectable_label(
                                                    model.draft.interface_font == font,
                                                    t.text(interface_key(font)),
                                                )
                                                .clicked()
                                            {
                                                actions.push(SettingsAction::InterfaceFont(font));
                                            }
                                        }
                                    });
                            });
                            field(ui, t.text(Key::SettingsMonoFont), |ui| {
                                ComboBox::from_id_salt("mono-font")
                                    .width(150.)
                                    .selected_text(t.text(mono_key(model.draft.mono_font)))
                                    .show_ui(ui, |ui| {
                                        for font in [MonoFont::JetBrainsMono, MonoFont::Hack] {
                                            if ui
                                                .selectable_label(
                                                    model.draft.mono_font == font,
                                                    t.text(mono_key(font)),
                                                )
                                                .clicked()
                                            {
                                                actions.push(SettingsAction::MonoFont(font));
                                            }
                                        }
                                    })
                                    .response
                                    .on_hover_text(t.text(Key::SettingsMonoHint));
                            });
                            field(ui, t.text(Key::SettingsScale), |ui| {
                                ComboBox::from_id_salt("scale")
                                    .width(150.)
                                    .selected_text(format!("{}%", model.draft.scale.percent()))
                                    .show_ui(ui, |ui| {
                                        for scale in AppearanceScale::ALL {
                                            if ui
                                                .selectable_label(
                                                    model.draft.scale == scale,
                                                    format!("{}%", scale.percent()),
                                                )
                                                .clicked()
                                            {
                                                actions.push(SettingsAction::Scale(scale));
                                            }
                                        }
                                    });
                            });
                            field(ui, t.text(Key::SettingsEditorScale), |ui| {
                                ComboBox::from_id_salt("editor-scale")
                                    .width(150.)
                                    .selected_text(format!(
                                        "{}%",
                                        model.draft.editor_scale.percent()
                                    ))
                                    .show_ui(ui, |ui| {
                                        for scale in AppearanceScale::ALL {
                                            if ui
                                                .selectable_label(
                                                    model.draft.editor_scale == scale,
                                                    format!("{}%", scale.percent()),
                                                )
                                                .clicked()
                                            {
                                                actions.push(SettingsAction::EditorScale(scale));
                                            }
                                        }
                                    });
                            });
                        });
                } else {
                    text(
                        ui.painter(),
                        main.center(),
                        Align2::CENTER_CENTER,
                        t.text(Key::SettingsNoResults),
                        metrics::BODY_SIZE,
                        palette.muted,
                    );
                }
                let mut controls = ui.new_child(
                    UiBuilder::new()
                        .scope_id(id.with("footer"))
                        .max_rect(footer.shrink2(vec2(14., 7.)))
                        .layout(Layout::right_to_left(Align::Center)),
                );
                controls.spacing_mut().item_spacing.x = 8.;
                if controls
                    .add_enabled(
                        model.dirty,
                        egui::Button::new(t.text(Key::SettingsApply)).min_size(vec2(90., 28.)),
                    )
                    .clicked()
                {
                    actions.push(SettingsAction::Apply);
                }
                if controls
                    .add(egui::Button::new(t.text(Key::SettingsCancel)).min_size(vec2(90., 28.)))
                    .clicked()
                {
                    actions.push(SettingsAction::Cancel);
                }
                if primary.button(&mut controls, t.text(Key::SettingsOk), true) {
                    actions.push(SettingsAction::Ok);
                }
            },
        );
        if result.is_top_modal
            && !result.any_popup_open
            && ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            actions.clear();
            actions.push(SettingsAction::Cancel);
        }
        actions
    }
}
