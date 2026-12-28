//! Хранилище: только модель, размеры и адресные команды. Сканирование и
//! очистка выполняются приложением; UI никогда не обходит файловую систему.
use eframe::egui::{self, Button, Frame, Id, Label, Modal, RichText, ScrollArea, Ui, Vec2, vec2};

use super::super::{
    modal_action::{self, Fields},
    scroll::IslandScrollArea,
    widgets::color,
};
use crate::{
    localization::{Key, Localization},
    presentation::{
        SettingsAction, StorageConfirmation, StoragePhase, StorageRow, StorageSettingsModel,
        display_native_path,
    },
    theme::{Palette, metrics},
};

fn size(t: Localization, bytes: Option<u64>) -> String {
    bytes.map_or_else(
        || t.text(Key::SettingsStorageUnknown).to_owned(),
        |bytes| {
            format!(
                "{:.2} {}",
                bytes as f64 / 1_000_000.,
                t.text(Key::SettingsStorageMegabytes)
            )
        },
    )
}

fn count(t: Localization, files: Option<u32>) -> String {
    files.map_or_else(
        || t.text(Key::SettingsStorageUnknown).to_owned(),
        |files| files.to_string(),
    )
}

fn summary(t: Localization, key: Key, bytes: u64, files: u32) -> String {
    t.text(key)
        .replace("{count}", &count(t, Some(files)))
        .replace("{size}", &size(t, Some(bytes)))
}

fn path(ui: &mut Ui, row: &StorageRow) {
    let path = display_native_path(&row.path);
    // Полный путь остаётся доступным в компактной панели и копируется
    // обычным выделением текста, не создавая редактируемое поле.
    ui.add(
        Label::new(RichText::new(&path).weak())
            .wrap()
            .selectable(true),
    )
    .on_hover_text(&path);
}

fn row_facts(ui: &mut Ui, row: &StorageRow, t: Localization, show_limit: bool) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = ui.spacing().item_spacing.x.max(8.);
        ui.label(
            t.text(Key::SettingsStorageSize)
                .replace("{size}", &size(t, row.bytes)),
        );
        ui.label(
            t.text(Key::SettingsStorageFiles)
                .replace("{count}", &count(t, row.files)),
        );
        if show_limit && let Some(limit) = row.limit_bytes {
            ui.weak(
                t.text(Key::SettingsStorageLimit)
                    .replace("{size}", &size(t, Some(limit))),
            );
        }
    });
}

fn row(
    ui: &mut Ui,
    row: &StorageRow,
    t: Localization,
    available: bool,
    actions: &mut Vec<SettingsAction>,
) {
    ui.push_id((&row.path, t.text(row.label)), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(t.text(row.label)).strong());
            // Справочные каталоги и недоступные кэши вообще не создают
            // действие удаления; активная операция блокирует повтор.
            if let Some(cache) = row.cache.filter(|_| row.clearable) {
                let clear = t.text(Key::SettingsStorageClear);
                let response = ui.add_enabled(available, Button::new(clear).wrap());
                #[cfg(test)]
                crate::ui::test_support::ui_lab::observe::scroll_response(
                    ui,
                    "settings.storage.clear",
                    &response,
                );
                if response.clicked() {
                    actions.push(SettingsAction::StorageClear(cache));
                }
            }
        });
        ui.label(t.text(row.description));
        path(ui, row);
        row_facts(ui, row, t, true);
        if let Some(status) = row.status {
            ui.weak(t.text(status));
        }
        ui.separator();
    });
}

fn body(
    ui: &mut Ui,
    t: Localization,
    palette: &Palette,
    model: &StorageSettingsModel<'_>,
    actions: &mut Vec<SettingsAction>,
) {
    let busy = matches!(model.phase, StoragePhase::Scanning | StoragePhase::Clearing);
    let available = !busy && model.confirmation.is_none();
    let total = if model.cache_total_complete {
        Key::SettingsStorageCacheTotal
    } else {
        Key::SettingsStorageCacheTotalPartial
    };
    if model.cache_total_complete
        || model.cache_bytes > 0
        || model
            .rows
            .iter()
            .any(|row| row.cache.is_some() && row.bytes.is_some())
    {
        ui.label(
            RichText::new(
                t.text(total)
                    .replace("{size}", &size(t, Some(model.cache_bytes))),
            )
            .strong(),
        );
    }
    ui.horizontal_wrapped(|ui| {
        let refresh = t.text(Key::SettingsStorageRefresh);
        let response = ui.add_enabled(available, Button::new(refresh).wrap());
        #[cfg(test)]
        crate::ui::test_support::ui_lab::observe::scroll_response(
            ui,
            "settings.storage.refresh",
            &response,
        );
        if response.clicked() {
            actions.push(SettingsAction::StorageRefresh);
        }
        let clear_all = t.text(Key::SettingsStorageClearAll);
        let response = ui.add_enabled(available && model.clear_all, Button::new(clear_all).wrap());
        #[cfg(test)]
        crate::ui::test_support::ui_lab::observe::scroll_response(
            ui,
            "settings.storage.clear-all",
            &response,
        );
        if response.clicked() {
            actions.push(SettingsAction::StorageClearAll);
        }
        if busy {
            let cancel = t.text(if model.cancelling {
                Key::SettingsStorageCancelling
            } else {
                Key::SettingsCancel
            });
            if ui
                .add_enabled(!model.cancelling, Button::new(cancel).wrap())
                .clicked()
            {
                actions.push(SettingsAction::StorageCancelOperation);
            }
        }
    });
    let phase = if model.cancelling && busy {
        Some(Key::SettingsStorageCancelling)
    } else {
        match model.phase {
            StoragePhase::Idle => Some(Key::SettingsStorageIdle),
            StoragePhase::Scanning => Some(Key::SettingsStorageScanning),
            StoragePhase::Clearing => Some(Key::SettingsStorageClearing),
            StoragePhase::Failed => Some(Key::SettingsStorageFailed),
            StoragePhase::Ready => None,
        }
    };
    // Здесь только обычное состояние страницы. Общий статус отвечает
    // за прогресс и анимацию длительных операций.
    if let Some(phase) = phase.filter(|phase| model.notice.is_none_or(|notice| notice != *phase)) {
        ui.weak(t.text(phase));
    }
    if let Some(notice) = model.notice {
        ui.colored_label(
            color(if matches!(model.phase, StoragePhase::Failed) {
                palette.danger
            } else {
                palette.muted
            }),
            t.text(notice),
        );
    }
    if let Some(result) = model.result {
        ui.label(summary(
            t,
            Key::SettingsStorageResult,
            result.removed_bytes,
            result.removed_files,
        ));
        if result.remaining_files > 0 || result.remaining_bytes > 0 || result.error.is_some() {
            ui.label(summary(
                t,
                Key::SettingsStorageRemaining,
                result.remaining_bytes,
                result.remaining_files,
            ));
        }
        if let Some(error) = result.error.filter(|error| Some(*error) != model.notice) {
            ui.colored_label(color(palette.danger), t.text(error));
        }
    }
    ui.separator();
    for cache in model.rows.iter().filter(|row| row.cache.is_some()) {
        row(ui, cache, t, available, actions);
    }
    if model.rows.iter().any(|row| row.cache.is_none()) {
        ui.label(RichText::new(t.text(Key::SettingsStorageReadOnly)).strong());
        for data in model.rows.iter().filter(|row| row.cache.is_none()) {
            row(ui, data, t, false, actions);
        }
    }
}

pub(super) fn page(
    ui: &mut Ui,
    t: Localization,
    palette: &Palette,
    model: &StorageSettingsModel<'_>,
    actions: &mut Vec<SettingsAction>,
) {
    modal_action::title(ui, t.text(Key::SettingsStorage));
    ui.separator();
    ScrollArea::vertical()
        .id_salt("storage-scroll")
        .max_height(ui.available_height())
        .min_scrolled_height(0.)
        .auto_shrink([false, true])
        .show_island(ui, |ui| {
            // Плавающая полоса прокрутки не накрывает длинные пути.
            let width =
                (ui.available_width() - metrics::SCROLLBAR_WIDTH - metrics::SCROLLBAR_EDGE_INSET)
                    .max(1.);
            ui.set_width(width);
            body(ui, t, palette, model, actions);
        });
}

fn confirmation_body(ui: &mut Ui, t: Localization, confirmation: &StorageConfirmation) {
    ui.label(t.text(Key::SettingsStorageConfirmBody));
    ui.label(
        RichText::new(summary(
            t,
            Key::SettingsStorageConfirmSummary,
            confirmation.bytes,
            confirmation.files,
        ))
        .strong(),
    );
    ui.separator();
    for row in &confirmation.rows {
        ui.label(RichText::new(t.text(row.label)).strong());
        path(ui, row);
        row_facts(ui, row, t, false);
        ui.separator();
    }
}

fn button_width(ui: &Ui, label: &str, max: f32) -> f32 {
    let text_width = ui
        .painter()
        .layout_no_wrap(
            label.to_owned(),
            egui::TextStyle::Button.resolve(ui.style()),
            egui::Color32::PLACEHOLDER,
        )
        .size()
        .x;
    (text_width + 2. * ui.spacing().button_padding.x)
        .ceil()
        .max(metrics::DIALOG_BUTTON_WIDTH)
        .min(max)
}

pub(super) fn confirmation(
    parent: &mut Ui,
    t: Localization,
    palette: &Palette,
    confirmation: &StorageConfirmation,
) -> Vec<SettingsAction> {
    const VIEWPORT_INSET: f32 = 12.;
    const MAX_WIDTH: f32 = 520.;
    let ctx = parent.ctx();
    let id = Id::unique("storage-clear-confirmation");
    let stage = confirmation.rows.iter().fold(
        id.with((confirmation.all, confirmation.bytes, confirmation.files)),
        |id, row| id.with((&row.path, row.bytes, row.files)),
    );
    let frame = Frame::popup(parent.style()).inner_margin(16);
    let size =
        (ctx.content_rect().size() - frame.total_margin().sum() - Vec2::splat(2. * VIEWPORT_INSET))
            .max(Vec2::splat(1.));
    let response = modal_action::show(
        Modal::new(id).frame(frame),
        ctx,
        Some(stage),
        Fields::Preserve,
        |ui, primary| {
            let width = MAX_WIDTH.min(size.x);
            ui.set_width(width);
            modal_action::dialog_style(ui);
            let origin = ui.cursor().top();
            modal_action::title(ui, t.text(Key::SettingsStorageConfirmTitle));
            let cancel = t.text(Key::SettingsCancel);
            let clear = t.text(if confirmation.all {
                Key::SettingsStorageClearAll
            } else {
                Key::SettingsStorageClear
            });
            let clear_width = button_width(ui, clear, width);
            let cancel_width = button_width(ui, cancel, width);
            let gap = ui.spacing().item_spacing;
            let stacked = clear_width + cancel_width + gap.x > width;
            let footer_height = (if stacked { 2. } else { 1. }) * metrics::DIALOG_CONTROL_HEIGHT
                + if stacked { gap.y } else { 0. };
            let body_height =
                (size.y - (ui.cursor().top() - origin) - footer_height - 4. - 1. - 4. * gap.y)
                    .max(1.);
            let body_width =
                (width - metrics::SCROLLBAR_WIDTH - metrics::SCROLLBAR_EDGE_INSET).max(1.);
            ScrollArea::vertical()
                .id_salt(id.with("body"))
                .max_height(body_height)
                .min_scrolled_height(0.)
                .auto_shrink([false, true])
                .show_island(ui, |ui| {
                    ui.set_width(body_width);
                    confirmation_body(ui, t, confirmation);
                });
            let mut action = None;
            modal_action::footer(ui, |ui| {
                // Enter по умолчанию безопасно отменяет очистку. Красная
                // кнопка является вторичным, явно выбранным действием.
                if primary.neutral_default_button(ui, cancel, true) {
                    action = Some(SettingsAction::StorageCancelClear);
                }
                let enabled = !confirmation.rows.is_empty();
                let button = Button::new(RichText::new(clear).color(color(palette.on_accent)))
                    .fill(color(palette.danger))
                    .min_size(vec2(clear_width, metrics::DIALOG_CONTROL_HEIGHT))
                    .truncate();
                let (response, clicked) = primary.secondary(ui, clear, enabled, button);
                #[cfg(test)]
                crate::ui::test_support::ui_lab::observe::response(
                    ui,
                    "settings.storage.confirm-clear",
                    &response,
                );
                response.on_hover_text(clear);
                if clicked {
                    action = Some(SettingsAction::StorageConfirmClear);
                }
            });
            action
        },
    );
    let should_close = response.should_close();
    response
        .inner
        .or_else(|| should_close.then_some(SettingsAction::StorageCancelClear))
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{theme::ISLAND_DARK, ui::test_support::HeadlessContextExt};
    use eframe::egui::{
        Align, Context, Event, Key as KeyboardKey, Layout, Modifiers, RawInput, Rect, pos2,
    };
    use msstudio_projects::cache_storage::CacheKind;
    use std::path::PathBuf;

    fn rows() -> Vec<StorageRow> {
        vec![
            StorageRow {
                cache: Some(CacheKind::MinecraftSounds),
                label: Key::SettingsStorage,
                description: Key::SettingsStorageConfirmBody,
                path: PathBuf::from(
                    "/synthetic/profile/very-long-unbroken-cache-directory-name-for-layout-testing/minecraft-sounds",
                ),
                bytes: Some(12_345_678),
                files: Some(39),
                limit_bytes: Some(512_000_000),
                status: None,
                clearable: true,
            },
            StorageRow {
                cache: None,
                label: Key::SettingsStorageReadOnly,
                description: Key::SettingsStorageConfirmBody,
                path: PathBuf::from("/synthetic/profile/configuration-data/read-only-files"),
                bytes: Some(91_235),
                files: Some(2),
                limit_bytes: None,
                status: None,
                clearable: false,
            },
        ]
    }

    #[test]
    fn storage_rows_wrap_long_paths_and_do_not_start_operations_on_draw() {
        let rows = rows();
        let model = StorageSettingsModel {
            phase: StoragePhase::Ready,
            rows: &rows,
            cache_bytes: 12_345_678,
            cache_total_complete: true,
            clear_all: true,
            notice: None,
            confirmation: None,
            cancelling: false,
            result: None,
        };
        let ctx = Context::default();
        for width in [190., 320., 460.] {
            let _output = ctx.run_headless_ui(RawInput::default(), |root| {
                let bounds = Rect::from_min_size(pos2(0., 0.), vec2(width, 1200.));
                let mut panel = super::super::super::widgets::section(
                    root,
                    ("storage-fixture", width as u32),
                    bounds,
                    Layout::top_down(Align::Min),
                );
                modal_action::dialog_style(&mut panel);
                let mut actions = Vec::new();
                body(
                    &mut panel,
                    Localization::russian(),
                    &ISLAND_DARK,
                    &model,
                    &mut actions,
                );
                assert!(actions.is_empty());
                assert!(
                    panel.min_rect().right() <= bounds.right() + 0.1,
                    "storage contents {:?} exceed {:?}",
                    panel.min_rect(),
                    bounds
                );
                assert!(panel.cursor().min.y > bounds.top());
            });
        }
        assert_eq!(size(Localization::russian(), Some(12_345_678)), "12.35 МБ");
    }

    #[test]
    fn storage_confirmation_enter_and_escape_cancel_with_no_implicit_clear() {
        let mut rows = rows();
        rows.truncate(1);
        let model = StorageConfirmation {
            rows,
            bytes: 12_345_678,
            files: 39,
            all: false,
        };
        for key in [KeyboardKey::Enter, KeyboardKey::Escape] {
            let ctx = Context::default();
            let frame = |events: Vec<Event>| {
                let mut actions = Vec::new();
                let _output = ctx.run_headless_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(680., 420.))),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        actions = confirmation(ui, Localization::russian(), &ISLAND_DARK, &model);
                    },
                );
                actions
            };
            for _ in 0..4 {
                assert!(frame(Vec::new()).is_empty());
            }
            let actions = frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
            assert_eq!(actions.len(), 1);
            assert!(matches!(actions[0], SettingsAction::StorageCancelClear));
        }
    }
}
