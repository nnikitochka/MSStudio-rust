//! Нативный справочник: рисует только видимые строки модели.
use super::{
    Studio,
    dialog_geometry::{DialogResult, Geometry, Preferences, chrome, dialog_id},
    modal_action,
    scroll::IslandScrollArea,
    widgets::section,
};
use crate::{
    localization::Key,
    presentation::{MaterialAction, MaterialDialogModel, MaterialDialogState},
    theme::metrics,
};
use eframe::egui::{
    Align, Button, Frame, Label, Layout, Modal, ScrollArea, Sense, TextEdit, Ui, vec2,
};
use msstudio::session::DialogWindowKind;

const ROW_HEIGHT: f32 = metrics::DIALOG_CONTROL_HEIGHT;

fn list_viewport_height(body_height: f32, header_extent: f32, spacing: f32) -> f32 {
    // При тесном окне тело прокручивается до списка, в котором остаётся
    // место минимум для двух строк. Иначе список занимает доступную высоту.
    (body_height - header_extent).max(2. * ROW_HEIGHT + spacing)
}

impl Studio {
    pub(super) fn material_modal(
        &self,
        ui: &mut Ui,
        model: MaterialDialogModel<'_>,
    ) -> DialogResult<MaterialAction> {
        let kind = DialogWindowKind::Materials;
        let state = self.presentation.dialog_window_geometry(kind);
        let id = dialog_id(kind);
        let ctx = ui.ctx();
        let frame = Frame::popup(ui.style()).inner_margin(0);
        let geometry = Geometry::prepare(
            ctx,
            id,
            Preferences {
                size: state.size,
                position: state.position,
                sidebar: None,
            },
            None,
            frame.total_margin().sum(),
        );
        geometry.suppress_confirmation(ctx);
        let t = self.localization;
        let mut actions = Vec::new();
        let response = modal_action::show(
            Modal::new(id).area(geometry.area(id)).frame(frame),
            ctx,
            None,
            modal_action::Fields::Preserve,
            |ui, primary| {
                let (rect, _) = ui.allocate_exact_size(geometry.size, Sense::hover());
                let outer = frame.outer_rect(rect);
                ui.set_clip_rect(ui.clip_rect().intersect(outer));
                #[cfg(test)]
                super::test_support::ui_lab::observe::region(ui, "workbench.materials", rect);
                modal_action::dialog_style(ui);
                let layout = chrome(
                    ui,
                    rect,
                    metrics::DIALOG_CONTROL_HEIGHT + 20.,
                    &self.palette,
                );
                let mut header = section(
                    ui,
                    "header",
                    layout.header.shrink2(vec2(16., 0.)),
                    Layout::left_to_right(Align::Center),
                );
                modal_action::title(&mut header, t.text(Key::MaterialsTitle));

                let body_rect = layout
                    .body
                    .shrink2(vec2(16., 12.).min(layout.body.size() / 4.));
                let mut body_ui = section(ui, "body", body_rect, Layout::top_down(Align::Min));
                let content_width = (body_rect.width() - metrics::SCROLLBAR_WIDTH - 5.).max(0.);
                let _body = ScrollArea::vertical()
                    .id_salt("materials-body")
                    .max_height(body_rect.height())
                    .min_scrolled_height(0.)
                    .auto_shrink([false, false])
                    .show_island(&mut body_ui, |ui| {
                        ui.set_width(content_width);
                        self.material_body(ui, &model, primary, &mut actions, body_rect.height());
                    });
                #[cfg(test)]
                super::test_support::ui_lab::observe::scroll(&body_ui, "materials.body", &_body);

                let mut footer = section(
                    ui,
                    "footer",
                    layout.footer.shrink2(vec2(16., 0.)),
                    Layout::right_to_left(Align::Center),
                );
                let label = t.text(Key::ProjectsClose);
                let (_button, activated) =
                    primary.secondary(&mut footer, label, true, modal_action::dialog_button(label));
                #[cfg(test)]
                super::test_support::ui_lab::observe::response(
                    &footer,
                    "materials.close",
                    &_button,
                );
                let _ = geometry.handles(ui, id, outer, layout.header, None);
                activated
            },
        );
        if response.inner || (!geometry.dragging && response.should_close()) {
            actions.clear();
            actions.push(MaterialAction::Close);
        }
        DialogResult {
            actions,
            geometry: geometry.window_commit(),
        }
    }

    fn material_body(
        &self,
        ui: &mut Ui,
        model: &MaterialDialogModel<'_>,
        primary: &mut modal_action::Primary,
        actions: &mut Vec<MaterialAction>,
        body_height: f32,
    ) {
        let t = self.localization;
        let start = ui.cursor().top();
        ui.weak(
            t.text(Key::MaterialsRoot)
                .replace("{root}", model.root_name),
        );
        match &model.state {
            MaterialDialogState::Loading => {
                ui.label(t.text(Key::MaterialsLoading));
            }
            MaterialDialogState::Unavailable(error) => {
                ui.label(t.text(*error));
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
                let source_label = t.text(*source);
                ui.weak(if let Some(version) = &catalog.source.api_version {
                    format!("{source_label} · {version}")
                } else {
                    source_label.to_owned()
                })
                .on_hover_text(*source_path);
                let mut query = model.query.to_owned();
                let response = ui.add(
                    TextEdit::singleline(&mut query)
                        .id_salt("materials-query")
                        .desired_width(ui.available_width())
                        .margin(eframe::egui::Margin::symmetric(8, 4))
                        .min_size(vec2(0., metrics::DIALOG_CONTROL_HEIGHT))
                        .hint_text(t.text(Key::MaterialsSearch))
                        .char_limit(128),
                );
                let query_changed = response.changed();
                if query_changed {
                    actions.push(MaterialAction::Filter(query));
                }
                let mut legacy_changed = false;
                ui.horizontal_wrapped(|ui| {
                    for (legacy, key) in
                        [(false, Key::MaterialsRegular), (true, Key::MaterialsLegacy)]
                    {
                        if ui
                            .selectable_label(model.legacy == legacy, t.text(key))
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
                let height = list_viewport_height(
                    body_height,
                    ui.cursor().top() - start,
                    ui.spacing().item_spacing.y,
                );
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
                    let _list =
                        scroll.show_island_rows(ui, ROW_HEIGHT, rows.len(), |ui, visible| {
                            // Смена фильтра в этом кадре не разрешает копирование из старых строк.
                            ui.add_enabled_ui(!query_changed && !legacy_changed, |ui| {
                                let row_width =
                                    (ui.available_width() - metrics::SCROLLBAR_WIDTH - 5.).max(0.);
                                for row in visible {
                                    let index = rows[row];
                                    ui.push_id(index, |ui| {
                                        // Высота реального ряда совпадает с виртуальной,
                                        // кнопка не перекрывает имя и плавающий scrollbar.
                                        ui.allocate_ui_with_layout(
                                            vec2(row_width, ROW_HEIGHT),
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                let name = &catalog.names[index];
                                                let label = t.text(if *copied == Some(index) {
                                                    Key::MaterialsCopied
                                                } else {
                                                    Key::MaterialsCopy
                                                });
                                                if ui
                                                    .push_id(name, |ui| {
                                                        primary.secondary(
                                                            ui,
                                                            label,
                                                            true,
                                                            Button::new(label),
                                                        )
                                                    })
                                                    .inner
                                                    .1
                                                {
                                                    actions.push(MaterialAction::Copy(index));
                                                }
                                                ui.with_layout(
                                                    Layout::left_to_right(Align::Center),
                                                    |ui| {
                                                        ui.add(Label::new(name).truncate())
                                                            .on_hover_text(name);
                                                    },
                                                );
                                            },
                                        );
                                    });
                                }
                            });
                        });
                    #[cfg(test)]
                    super::test_support::ui_lab::observe::scroll(ui, "materials.list", &_list);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_grows_with_dialog_and_stays_scrollable_in_compact_body() {
        let spacing = 8.;
        let minimum = 2. * ROW_HEIGHT + spacing;
        for body in [40., 100., 160.] {
            assert_eq!(list_viewport_height(body, 155., spacing), minimum);
        }
        assert_eq!(list_viewport_height(420., 160., spacing), 260.);
        assert_eq!(list_viewport_height(680., 160., spacing), 520.);
        assert_eq!(list_viewport_height(680., 190., spacing), 490.);
    }
}
