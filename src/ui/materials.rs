//! Нативный справочник: рисует только видимые строки модели.
use super::{Studio, modal_action, scroll::IslandScrollArea};
use crate::{
    localization::Key,
    presentation::{MaterialAction, MaterialDialogModel, MaterialDialogState},
};
use eframe::egui::{Align, Frame, Id, Label, Layout, Modal, ScrollArea, TextEdit, Ui, vec2};

impl Studio {
    pub(super) fn material_modal(
        &self,
        ui: &mut Ui,
        model: MaterialDialogModel<'_>,
    ) -> Vec<MaterialAction> {
        let mut actions = Vec::new();
        let response = Modal::new(Id::unique("material-catalog"))
            .frame(Frame::popup(ui.style()).inner_margin(16))
            .show(ui.ctx(), |ui| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(280., 540.));
                modal_action::dialog_style(ui);
                let t = self.localization;
                let content_width = (ui.available_width() - 12.).max(0.);
                let content_height = (ui.ctx().content_rect().height() - 100.).max(90.);
                let body =
                    ScrollArea::vertical()
                        .id_salt("materials-body")
                        .max_height(content_height)
                        .auto_shrink([false, true])
                        .show_island(ui, |ui| {
                            ui.set_width(content_width);
                            modal_action::title(ui, t.text(Key::MaterialsTitle));
                            ui.weak(
                                t.text(Key::MaterialsRoot)
                                    .replace("{root}", model.root_name),
                            );
                            match model.state {
                                MaterialDialogState::Loading => {
                                    ui.label(t.text(Key::MaterialsLoading));
                                }
                                MaterialDialogState::Unavailable(error) => {
                                    ui.label(t.text(error));
                                }
                                MaterialDialogState::Ready {
                                    catalog,
                                    source,
                                    source_path,
                                    rows,
                                    copied,
                                } => {
                                    ui.label(
                                        t.text(Key::MaterialsVersion).replace(
                                            "{version}",
                                            catalog
                                                .minecraft_version
                                                .as_deref()
                                                .unwrap_or(t.text(Key::MaterialsUnknownVersion)),
                                        ),
                                    );
                                    let source_label = t.text(source);
                                    ui.weak(if let Some(version) = &catalog.source.api_version {
                                        format!("{source_label} · {version}")
                                    } else {
                                        source_label.to_owned()
                                    })
                                    .on_hover_text(source_path);
                                    let mut query = model.query.to_owned();
                                    let response = ui.add(
                                        TextEdit::singleline(&mut query)
                                            .id_salt("materials-query")
                                            .desired_width(ui.available_width())
                                            .margin(eframe::egui::Margin::symmetric(8, 4))
                                            .min_size(vec2(
                                                0.,
                                                crate::theme::metrics::DIALOG_CONTROL_HEIGHT,
                                            ))
                                            .hint_text(t.text(Key::MaterialsSearch))
                                            .char_limit(128),
                                    );
                                    let query_changed = response.changed();
                                    if query_changed {
                                        actions.push(MaterialAction::Filter(query));
                                    }
                                    let mut legacy_changed = false;
                                    ui.horizontal(|ui| {
                                        for (legacy, key) in [
                                            (false, Key::MaterialsRegular),
                                            (true, Key::MaterialsLegacy),
                                        ] {
                                            if ui
                                                .selectable_label(
                                                    model.legacy == legacy,
                                                    t.text(key),
                                                )
                                                .clicked()
                                                && model.legacy != legacy
                                            {
                                                actions.push(MaterialAction::Legacy(legacy));
                                                legacy_changed = true;
                                            }
                                        }
                                    });
                                    ui.weak(
                                        t.text(Key::MaterialsCount)
                                            .replace("{count}", &rows.len().to_string()),
                                    );
                                    let height =
                                        (ui.ctx().content_rect().height() - 300.).clamp(60., 390.);
                                    let mut scroll = ScrollArea::vertical()
                                        .content_margin(super::scroll::panel_bottom_margin())
                                        .id_salt("materials-list")
                                        .max_height(height)
                                        .min_scrolled_height(height)
                                        .auto_shrink([false, false]);
                                    if query_changed || legacy_changed {
                                        scroll = scroll.vertical_scroll_offset(0.);
                                    }
                                    if rows.is_empty() {
                                        scroll.show_island(ui, |ui| {
                                            ui.label(t.text(Key::MaterialsEmpty));
                                        });
                                    } else {
                                        const ROW_HEIGHT: f32 = 24.;
                                        scroll.show_island_rows(
                                            ui,
                                            ROW_HEIGHT,
                                            rows.len(),
                                            |ui, visible| {
                                                // Смена фильтра в этом кадре не разрешает копирование из старых строк.
                                                ui.add_enabled_ui(
                                                    !query_changed && !legacy_changed,
                                                    |ui| {
                                                        let row_width =
                                                            (ui.available_width() - 12.).max(0.);
                                                        for row in visible {
                                                            let index = rows[row];
                                                            ui.push_id(index, |ui| {
                                                                // Высота реального ряда совпадает с виртуальной,
                                                                // кнопка не перекрывает имя и плавающий scrollbar.
                                                                ui.allocate_ui_with_layout(
                                                                    vec2(row_width, ROW_HEIGHT),
                                                                    Layout::right_to_left(
                                                                        Align::Center,
                                                                    ),
                                                                    |ui| {
                                                                        if ui
                                                        .button(t.text(if copied == Some(index) {
                                                            Key::MaterialsCopied
                                                        } else {
                                                            Key::MaterialsCopy
                                                        }))
                                                        .clicked()
                                                    {
                                                        actions.push(MaterialAction::Copy(index));
                                                    }
                                                                        ui.with_layout(
                                                                            Layout::left_to_right(
                                                                                Align::Center,
                                                                            ),
                                                                            |ui| {
                                                                                ui.add(
                                                                                    Label::new(
                                                                                        &catalog
                                                                                            .names
                                                                                            [index],
                                                                                    )
                                                                                    .truncate(),
                                                                                )
                                                                                .on_hover_text(
                                                                                    &catalog.names
                                                                                        [index],
                                                                                );
                                                                            },
                                                                        );
                                                                    },
                                                                );
                                                            });
                                                        }
                                                    },
                                                );
                                            },
                                        );
                                    }
                                }
                            }
                        });
                #[cfg(test)]
                super::test_support::ui_lab::observe::region(ui, "materials.body", body.inner_rect);
                let _ = body;
                let mut close = false;
                modal_action::footer(ui, |ui| {
                    let button = ui.add(modal_action::dialog_button(t.text(Key::ProjectsClose)));
                    #[cfg(test)]
                    super::test_support::ui_lab::observe::response(ui, "materials.close", &button);
                    close = button.clicked();
                });
                close
            });
        if response.inner || response.should_close() {
            actions.clear();
            actions.push(MaterialAction::Close);
        }
        actions
    }
}
