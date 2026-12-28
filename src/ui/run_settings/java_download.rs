//! Форма загрузки Java по эталону IDEA: версия, поставщик и путь.
use super::{
    DialogResult, Geometry, Preferences, Studio, color, dialog_geometry,
    modal_action::{self, Fields},
    section,
};
use crate::ui::scroll::IslandScrollArea;
use crate::{
    localization::Key,
    presentation::{JavaDownloadAction, JavaDownloadModel, RunSettingsAction},
    theme::metrics,
};
use eframe::egui::{
    self, Align, Button, ComboBox, Frame, Layout, Modal, ProgressBar, ScrollArea, Sense, TextEdit,
    TextFormat, Ui, WidgetText, vec2,
};
use msstudio::{
    java_download::{JavaKind, JavaPackage, JavaProgressStage},
    projects::MAX_RUN_ROW_BYTES,
    session::DialogWindowKind,
};

impl Studio {
    pub(super) fn java_download_modal(
        &self,
        parent: &mut Ui,
        model: &JavaDownloadModel<'_>,
    ) -> DialogResult<RunSettingsAction> {
        let t = self.localization;
        let ctx = parent.ctx();
        let kind = DialogWindowKind::JavaDownload;
        let id = dialog_geometry::dialog_id(kind);
        let frame = Frame::popup(parent.style()).inner_margin(0);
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
        let mut actions = Vec::new();
        let busy = model.installing || model.browsing;
        let pending = model.loading || model.refreshing;
        let response = modal_action::show(
            Modal::new(id).area(geometry.area(id)).frame(frame),
            ctx,
            Some(id.with((
                model.kind as u8,
                model.loading,
                model.installing,
                model.catalog_ready,
                model.catalog_stale,
                model.refreshing,
            ))),
            Fields::Preserve,
            |ui, primary| {
                let (rect, _) = ui.allocate_exact_size(geometry.size, Sense::hover());
                let outer = frame.outer_rect(rect);
                ui.set_clip_rect(ui.clip_rect().intersect(outer));
                #[cfg(test)]
                crate::ui::test_support::ui_lab::observe::region(ui, "java-download.window", rect);
                let stacked = rect.width() - 32. < 2. * metrics::DIALOG_BUTTON_WIDTH + 8.;
                let footer_height = 20.
                    + metrics::DIALOG_CONTROL_HEIGHT
                    + if stacked {
                        metrics::DIALOG_CONTROL_HEIGHT + 8.
                    } else {
                        0.
                    };
                let layout = dialog_geometry::chrome(ui, rect, footer_height, &self.palette);
                let mut header = section(
                    ui,
                    id.with("header"),
                    layout
                        .header
                        .shrink2(vec2(16., 0.).min(layout.header.size() / 4.)),
                    Layout::left_to_right(Align::Center),
                );
                modal_action::title(&mut header, t.text(Key::JavaDownloadTitle));
                let body_rect = layout
                    .body
                    .shrink2(vec2(16., 8.).min(layout.body.size() / 4.));
                let mut body =
                    section(ui, id.with("body"), body_rect, Layout::top_down(Align::Min));
                modal_action::dialog_style(&mut body);
                let content_width = (body_rect.width() - metrics::SCROLLBAR_WIDTH - 5.).max(1.);
                ScrollArea::vertical()
                    .id_salt(id.with("form"))
                    .max_height(body_rect.height())
                    .min_scrolled_height(0.)
                    .auto_shrink([false, false])
                    .show_island(&mut body, |ui| {
                        ui.set_width(content_width);
                        if model.catalog_stale {
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(
                                    color(self.palette.warning),
                                    t.text(if model.catalog_expired {
                                        Key::JavaDownloadCachedExpired
                                    } else {
                                        Key::JavaDownloadCachedStale
                                    }),
                                );
                                let refresh = t.text(Key::JavaDownloadRefresh);
                                if primary
                                    .secondary(
                                        ui,
                                        refresh,
                                        !busy,
                                        modal_action::dialog_button(refresh).truncate(),
                                    )
                                    .1
                                {
                                    actions.push(RunSettingsAction::Download(
                                        JavaDownloadAction::Retry,
                                    ));
                                }
                            });
                        }
                        if let Some(key) = model.notice
                            && key != Key::JavaDownloadCachedStale
                            && key != Key::JavaDownloadCachedExpired
                        {
                            ui.colored_label(color(self.palette.danger), t.text(key));
                        }
                        ui.add_enabled_ui(!busy, |ui| {
                            self.java_download_fields(ui, model, &mut actions)
                        });
                        if pending || model.browsing {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(t.text(if model.cancelled {
                                    Key::JavaDownloadCancelling
                                } else if model.refreshing {
                                    Key::JavaDownloadCatalogUpdating
                                } else if model.loading {
                                    Key::JavaDownloadCatalogLoading
                                } else {
                                    Key::JavaDownloadChoosingLocation
                                }));
                            });
                        }
                        if model.installing {
                            self.java_download_progress(ui, model);
                        }
                    });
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
                let cancel = t.text(if model.cancelled {
                    Key::JavaDownloadCancelling
                } else {
                    Key::RunSettingsCancel
                });
                // Обе кнопки занимают фиксированное место независимо от
                // состояния worker; на тесном экране размещаем их столбцом.
                let retry = !pending
                    && !model.catalog_ready
                    && model.notice.is_some()
                    && !model.catalog_stale;
                let key = if retry {
                    Key::JavaDownloadRetry
                } else {
                    Key::JavaDownloadButton
                };
                let footer_layout = if stacked {
                    Layout::top_down(Align::Max)
                } else {
                    Layout::right_to_left(Align::Center)
                };
                footer.with_layout(footer_layout, |ui| {
                    if primary
                        .secondary(
                            ui,
                            cancel,
                            !model.cancelled && !model.browsing,
                            modal_action::dialog_button(cancel).truncate(),
                        )
                        .1
                    {
                        actions.push(RunSettingsAction::Download(JavaDownloadAction::Cancel));
                    }
                    if primary.footer_button(ui, t.text(key), !busy && (retry || model.can_start)) {
                        actions.push(RunSettingsAction::Download(if retry {
                            JavaDownloadAction::Retry
                        } else {
                            JavaDownloadAction::Start
                        }));
                    }
                });
                geometry.handles(ui, id, outer, layout.header, None);
            },
        );
        if response.is_top_modal
            && !response.any_popup_open
            && !model.cancelled
            && !model.browsing
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            actions.clear();
            actions.push(RunSettingsAction::Download(JavaDownloadAction::Cancel));
        }
        DialogResult {
            actions,
            geometry: geometry.window_commit(),
        }
    }

    fn java_download_fields(
        &self,
        ui: &mut Ui,
        model: &JavaDownloadModel<'_>,
        actions: &mut Vec<RunSettingsAction>,
    ) {
        let t = self.localization;
        let labels = [
            Key::JavaDownloadKind,
            Key::JavaDownloadVersion,
            Key::JavaDownloadVendor,
            Key::JavaDownloadLocation,
        ];
        let font = egui::TextStyle::Body.resolve(ui.style());
        let label_width = labels
            .into_iter()
            .map(|key| {
                ui.painter()
                    .layout_no_wrap(t.text(key).to_owned(), font.clone(), egui::Color32::WHITE)
                    .size()
                    .x
            })
            .fold(0., f32::max)
            .ceil()
            + 8.;
        let label_width = label_width.min(ui.available_width() / 3.);
        form_row(ui, label_width, t.text(Key::JavaDownloadKind), |ui| {
            let kinds = [JavaKind::Jdk, JavaKind::Jre];
            let name = |kind| {
                t.text(if kind == JavaKind::Jdk {
                    Key::JavaDownloadJdk
                } else {
                    Key::JavaDownloadJre
                })
            };
            if let Some(kind) = choice(
                ui,
                ("download-kind", 72., 0),
                Some(model.kind),
                name(model.kind).into(),
                &kinds,
                None,
                |_, kind| name(kind).into(),
            ) {
                actions.push(RunSettingsAction::Download(JavaDownloadAction::Kind(kind)));
            }
        });
        form_row(ui, label_width, t.text(Key::JavaDownloadVersion), |ui| {
            let features = model
                .catalog
                .map_or(&[][..], |catalog| catalog.features.as_slice());
            let label = model.feature.map_or_else(
                || t.text(Key::JavaDownloadNoSelection).to_owned(),
                feature_label,
            );
            if let Some(feature) = choice(
                ui,
                ("download-version", 210., model.catalog_revision),
                model.feature,
                label.into(),
                features,
                None,
                |_, feature| feature_label(feature).into(),
            ) {
                actions.push(RunSettingsAction::Download(JavaDownloadAction::Feature(
                    feature,
                )));
            }
        });
        form_row(ui, label_width, t.text(Key::JavaDownloadVendor), |ui| {
            let Some(catalog) = model.catalog.filter(|_| model.catalog_ready) else {
                ui.add_enabled(
                    false,
                    Button::new(t.text(Key::JavaDownloadNoSelection))
                        .min_size(vec2(ui.available_width(), metrics::DIALOG_CONTROL_HEIGHT)),
                );
                return;
            };
            let Some(group) = model.feature.and_then(|feature| catalog.group(feature)) else {
                ui.add_enabled(
                    false,
                    Button::new(t.text(Key::JavaDownloadNoSelection))
                        .min_size(vec2(ui.available_width(), metrics::DIALOG_CONTROL_HEIGHT)),
                );
                return;
            };
            let selected = model.selected.and_then(|index| catalog.packages.get(index));
            let label = selected.map_or_else(
                || WidgetText::from(t.text(Key::JavaDownloadNoSelection)),
                |package| vendor_text(ui, package),
            );
            // Список датируется снимком каталога. Соседние версии уже вычислены
            // на worker, а строки рисуются только при открытом popup.
            let rows: Vec<_> = group.current.iter().chain(&group.other).copied().collect();
            let separator = (!group.other.is_empty())
                .then_some((group.current.len(), t.text(Key::JavaDownloadOtherVersions)));
            if let Some(index) = choice(
                ui,
                ("download-vendor", 315., model.catalog_revision),
                model.selected,
                label,
                &rows,
                separator,
                |ui, index| vendor_text(ui, &catalog.packages[index]),
            ) {
                actions.push(RunSettingsAction::Download(JavaDownloadAction::Package {
                    index,
                    revision: model.catalog_revision,
                }));
            }
        });
        form_row(ui, label_width, t.text(Key::JavaDownloadLocation), |ui| {
            let width = ui.available_width();
            let mut location = model.location.to_owned();
            let browse = metrics::DIALOG_CONTROL_HEIGHT;
            let gap = ui.spacing().item_spacing.x;
            let edit_width = (width - browse - gap).max(1.);
            let edit = ui.add(
                TextEdit::singleline(&mut location)
                    .desired_width(edit_width)
                    .min_size(vec2(edit_width, metrics::DIALOG_CONTROL_HEIGHT))
                    .char_limit(MAX_RUN_ROW_BYTES),
            );
            #[cfg(test)]
            crate::ui::test_support::ui_lab::observe::response(ui, "java-download.path", &edit);
            if edit.changed() {
                actions.push(RunSettingsAction::Download(JavaDownloadAction::Location(
                    location,
                )));
            }
            let folder = ui
                .add_enabled(
                    model.selected.is_some(),
                    Button::new("…").min_size(vec2(browse, browse)),
                )
                .on_hover_text(t.text(Key::JavaDownloadChooseLocation));
            if folder.clicked() {
                actions.push(RunSettingsAction::Download(JavaDownloadAction::Browse(
                    t.text(Key::JavaDownloadChooseLocation),
                )));
            }
        });
        if let Some(package) = model
            .catalog
            .and_then(|catalog| model.selected.and_then(|index| catalog.packages.get(index)))
        {
            ui.horizontal(|ui| {
                ui.add_space(label_width);
                ui.weak(format!(
                    "{} {:.1} {}",
                    t.text(Key::JavaDownloadArchiveSize),
                    package.archive_size as f64 / 1_000_000.,
                    t.text(Key::JavaDownloadMb)
                ));
            });
            if package.preview {
                ui.colored_label(
                    color(self.palette.warning),
                    t.text(Key::JavaDownloadPreview),
                );
            }
        }
    }

    fn java_download_progress(&self, ui: &mut Ui, model: &JavaDownloadModel<'_>) {
        let t = self.localization;
        let Some(progress) = model.progress else {
            return;
        };
        let key = match progress.stage {
            JavaProgressStage::Catalog => Key::JavaDownloadCatalogLoading,
            JavaProgressStage::Download => Key::JavaDownloadTransfer,
            JavaProgressStage::Verify => Key::JavaDownloadVerify,
            JavaProgressStage::Extract => Key::JavaDownloadExtract,
            JavaProgressStage::Publish => Key::JavaDownloadPublish,
        };
        ui.label(t.text(if model.cancelled {
            Key::JavaDownloadCancelling
        } else {
            key
        }));
        if let Some(total) = progress.total.filter(|&total| total > 0) {
            let progress_text = format!(
                "{:.1} / {:.1} {}",
                progress.bytes as f64 / 1_000_000.,
                total as f64 / 1_000_000.,
                t.text(Key::JavaDownloadMb)
            );
            ui.add(
                ProgressBar::new((progress.bytes as f64 / total as f64).min(1.) as f32)
                    .desired_width(ui.available_width())
                    .text(progress_text),
            );
        } else {
            ui.horizontal(|ui| {
                ui.spinner();
                if progress.bytes > 0 {
                    ui.label(format!(
                        "{:.1} {}",
                        progress.bytes as f64 / 1_000_000.,
                        t.text(Key::JavaDownloadMb)
                    ));
                }
            });
        }
    }
}

fn form_row(ui: &mut Ui, label_width: f32, label: &str, content: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), metrics::DIALOG_CONTROL_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.add_sized(
                vec2(label_width, metrics::DIALOG_CONTROL_HEIGHT),
                egui::Label::new(label).truncate(),
            );
            content(ui);
        },
    );
}

fn feature_label(feature: u32) -> String {
    if feature <= 8 {
        format!("1.{feature}")
    } else {
        feature.to_string()
    }
}

fn vendor_text(ui: &Ui, package: &JavaPackage) -> WidgetText {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &package.vendor,
        0.,
        TextFormat::simple(font.clone(), ui.visuals().text_color()),
    );
    job.append(
        &package.version,
        6.,
        TextFormat::simple(font, ui.visuals().weak_text_color()),
    );
    job.into()
}

#[derive(Clone, Copy)]
struct ChoiceCursor {
    revision: u64,
    index: usize,
}

/// Однотипная навигация выпадающих полей как у выбора установленной Java:
/// стрелки и Home/End перемещают курсор, Enter подтверждает отдельную строку.
fn choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    menu: (&str, f32, u64),
    current: Option<T>,
    label: WidgetText,
    items: &[T],
    separator: Option<(usize, &str)>,
    render: impl Fn(&Ui, T) -> WidgetText,
) -> Option<T> {
    if items.is_empty() {
        ui.add_enabled(
            false,
            Button::new(label)
                .min_size(vec2(ui.available_width(), metrics::DIALOG_CONTROL_HEIGHT))
                .truncate(),
        );
        return None;
    }
    let (id, height, revision) = menu;
    let cursor_id = ui.make_persistent_id((id, "cursor"));
    let last = items.len() - 1;
    let owner = ui.layer_id();
    let response = ComboBox::from_id_salt(id)
        .width(ui.available_width())
        .height(height)
        .selected_text(label)
        .truncate()
        .show_ui(ui, |ui| {
            ui.ctx().set_sublayer(owner, ui.layer_id());
            let previous = ui
                .ctx()
                .data(|data| data.get_temp::<ChoiceCursor>(cursor_id));
            // Событие мыши из кадра старого порядка не выбирает новую строку.
            let invalidated = previous.is_some_and(|cursor| cursor.revision != revision);
            let saved = previous
                .filter(|cursor| cursor.revision == revision)
                .map(|cursor| cursor.index);
            let mut cursor = saved
                .or_else(|| current.and_then(|value| items.iter().position(|row| *row == value)))
                .unwrap_or(0)
                .min(last);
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
                let enter = input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
                let space = input.consume_key(egui::Modifiers::NONE, egui::Key::Space);
                saved.is_some() && (enter || space)
            });
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    cursor_id,
                    ChoiceCursor {
                        revision,
                        index: cursor,
                    },
                )
            });
            let mut selection = None;
            for (index, &item) in items.iter().enumerate() {
                if let Some((at, text)) = separator
                    && index == at
                {
                    ui.separator();
                    ui.weak(text);
                }
                let text = render(ui, item);
                let response = ui.add_sized(
                    vec2(ui.available_width(), metrics::TREE_ROW_HEIGHT),
                    Button::selectable(cursor == index, (text, egui::Atom::grow())).truncate(),
                );
                if reveal && cursor == index {
                    response.request_focus();
                    response.scroll_to_me(None);
                }
                if response.clicked() && !invalidated {
                    selection = Some(item);
                }
            }
            if enter && selection.is_none() {
                selection = Some(items[cursor]);
            }
            if selection.is_some() {
                ui.close();
            }
            selection
        });
    if response.inner.is_none() {
        ui.ctx()
            .data_mut(|data| data.remove::<ChoiceCursor>(cursor_id));
    }
    let selected = response.inner.flatten();
    if selected.is_some() {
        response.response.request_focus();
    }
    selected.filter(|item| Some(*item) != current)
}
