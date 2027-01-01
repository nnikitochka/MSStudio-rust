//! Модальное окно Settings, построенное из модели приложения, не из файлов проекта.
use super::{
    Studio, dialog_geometry as geometry,
    icons::{Icon, glyph},
    modal_action::{self, Fields},
    scroll::IslandScrollArea,
    widgets::{color, section, text, text_width},
};
use crate::{
    localization::{Key, Localization},
    presentation::{SettingsAction, SettingsModel, SettingsPage, display_native_path},
    theme::{Palette, metrics},
};
use eframe::egui::{
    self, Align, Align2, ComboBox, Frame, Id, Layout, Modal, Rect, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, Ui, pos2, vec2,
};
use msstudio::appearance::{AppearanceScale, ColorPreviewFont, InterfaceFont, MonoFont};

mod keymap;
mod storage;
pub(super) use keymap::take_keymap_capture;

fn dialog_id() -> Id {
    geometry::dialog_id(msstudio::session::DialogWindowKind::Settings)
}

pub(super) fn clear_geometry(ctx: &egui::Context) {
    geometry::clear(ctx, dialog_id());
}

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

const FOOTER_BUTTON_WIDTH: f32 = 96.;
const FOOTER_GAP: f32 = 8.;
const FOOTER_MARGIN: f32 = 16.;
const HEADER_HEIGHT: f32 = 38.;
const NAV_ROW_MARGIN: f32 = 8.;
const NAV_LABEL_INSET: f32 = 8.;
const NAV_PAGES: [(SettingsPage, Key); 5] = [
    (SettingsPage::Appearance, Key::SettingsAppearance),
    (SettingsPage::Keymap, Key::SettingsKeymap),
    (SettingsPage::ColorPreview, Key::SettingsColorPreview),
    (SettingsPage::Extensions, Key::SettingsExtensions),
    (SettingsPage::Storage, Key::SettingsStorage),
];

fn preferred_side_width(ui: &Ui, t: Localization) -> f32 {
    // Ширина зависит от всех разделов, а не от результата фильтрации.
    let label_width = NAV_PAGES
        .iter()
        .map(|&(_, label)| text_width(ui.painter(), t.text(label), metrics::BODY_SIZE))
        .fold(0., f32::max);
    label_width.ceil() + 2. * (NAV_ROW_MARGIN + NAV_LABEL_INSET)
}

fn one_line_galley(
    ui: &Ui,
    text: &str,
    width: f32,
    size: f32,
    tint: egui::Color32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(),
        egui::FontId::proportional(size),
        tint,
        width.max(0.),
    );
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}

fn nav_label(ui: &Ui, text: &str, width: f32, tint: egui::Color32) -> std::sync::Arc<egui::Galley> {
    one_line_galley(ui, text, width, metrics::BODY_SIZE, tint)
}

/// Заголовок использует тот же локализованный список разделов, что и
/// навигация, и именно текущую видимую страницу после фильтрации поиска.
fn settings_caption(t: Localization, page: Option<SettingsPage>) -> String {
    let title = t.text(Key::SettingsTitle);
    page.and_then(|selected| NAV_PAGES.iter().find(|(page, _)| *page == selected))
        .map_or_else(
            || title.to_owned(),
            |&(_, label)| {
                t.text(Key::SettingsSectionTitle)
                    .replace("{title}", title)
                    .replace("{section}", t.text(label))
            },
        )
}

fn paint_settings_caption(ui: &Ui, header: Rect, caption: &str, palette: &Palette) -> (Rect, bool) {
    // Тот же отступ, размер и вертикальное выравнивание общего заголовка.
    let area = header.shrink2(vec2(16.0_f32.min(header.width() * 0.5), 0.));
    if !area.is_positive() {
        return (area, true);
    }
    let tint = color(palette.primary);
    let galley = one_line_galley(ui, caption, area.width(), 15., tint);
    let elided = galley.elided;
    ui.painter()
        .with_clip_rect(area.intersect(ui.clip_rect()))
        .galley(
            area.left_center() - vec2(0., galley.size().y / 2.),
            galley,
            tint,
        );
    (area, elided)
}

struct SettingsLayout {
    header: Rect,
    footer: Rect,
    side: Rect,
    divider: Rect,
    main: Rect,
    buttons: [Rect; 3],
}

fn settings_layout(rect: Rect, sidebar: geometry::Sidebar, package_review: bool) -> SettingsLayout {
    let button_count: usize = if package_review { 2 } else { 3 };
    let h = metrics::DIALOG_CONTROL_HEIGHT;
    let available = (rect.width() - 2. * FOOTER_MARGIN).max(1.);
    let button_width = FOOTER_BUTTON_WIDTH.min(available);
    let columns = ((available + FOOTER_GAP) / (button_width + FOOTER_GAP))
        .floor()
        .clamp(1., button_count as f32) as usize;
    let rows = button_count.div_ceil(columns);
    let footer_height = 20. + rows as f32 * h + (rows - 1) as f32 * FOOTER_GAP;
    let header = rect.with_max_y(rect.top() + HEADER_HEIGHT);
    let footer = rect.with_min_y(rect.bottom() - footer_height);
    let body = rect
        .with_min_y(header.bottom() + 1.)
        .with_max_y(footer.top());
    let side = body.with_max_x(body.left() + sidebar.width);
    let divider = body
        .with_min_x(side.right())
        .with_max_x(side.right() + sidebar.gap);
    let main = body.with_min_x(divider.right());
    let buttons = std::array::from_fn(|index| {
        if index >= button_count {
            return Rect::NOTHING;
        }
        let row = index / columns;
        let column = index % columns;
        let count = (button_count - row * columns).min(columns);
        let x = footer.right()
            - FOOTER_MARGIN
            - (count - column) as f32 * button_width
            - (count - column - 1) as f32 * FOOTER_GAP;
        let y = footer.top() + 10. + row as f32 * (h + FOOTER_GAP);
        Rect::from_min_size(pos2(x, y), vec2(button_width, h))
    });
    SettingsLayout {
        header,
        footer,
        side,
        divider,
        main,
        buttons,
    }
}

/// Left-aligned labels, common control column; stack only if the page is narrow.
fn field(ui: &mut Ui, label: &str, body: impl FnOnce(&mut Ui, f32)) {
    const LABEL_WIDTH: f32 = 176.;
    const CONTROL_WIDTH: f32 = 260.;
    const GAP: f32 = 12.;
    let width = ui.available_width();
    let height = metrics::DIALOG_CONTROL_HEIGHT;
    let control = if width >= 360. {
        let (row, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let label_rect = row.with_max_x(row.left() + LABEL_WIDTH);
        let mut label_ui = section(
            ui,
            ("label", label),
            label_rect,
            Layout::left_to_right(Align::Center),
        );
        label_ui.add(egui::Label::new(label).wrap());
        Rect::from_min_size(
            pos2(label_rect.right() + GAP, row.top()),
            vec2((width - LABEL_WIDTH - GAP).min(CONTROL_WIDTH), height),
        )
    } else {
        ui.label(label);
        ui.allocate_exact_size(vec2(width.min(CONTROL_WIDTH), height), Sense::hover())
            .0
    };
    let mut field = section(
        ui,
        ("control", label),
        control,
        Layout::left_to_right(Align::Center),
    );
    body(&mut field, control.width());
}

fn settings_combo(id: &'static str, width: f32) -> ComboBox<'static> {
    ComboBox::from_id_salt(id).width(width).truncate()
}

fn preview_font_key(font: &ColorPreviewFont) -> Key {
    match font {
        ColorPreviewFont::Ide => Key::SettingsColorFontIde,
        ColorPreviewFont::Minecraft => Key::SettingsColorFontMinecraft,
        ColorPreviewFont::Custom(_) => Key::SettingsColorFontCustom,
    }
}

fn extensions_page(
    ui: &mut Ui,
    t: Localization,
    model: &SettingsModel<'_>,
    actions: &mut Vec<SettingsAction>,
    viewport_height: f32,
) {
    use crate::presentation::PackageChange;
    let packages = &model.extension_packages;
    let reviewing = packages.review.is_some() || packages.remove.is_some();
    if !reviewing {
        let choose = ui.add_enabled(
            !packages.busy,
            egui::Button::new(t.text(Key::SettingsExtensionsInstallFile)),
        );
        #[cfg(test)]
        super::test_support::ui_lab::observe::scroll_response(
            ui,
            "settings.extensions.install-file",
            &choose,
        );
        if choose.clicked() {
            actions.push(SettingsAction::ChooseExtensionPackage);
        }
    }
    if packages.busy {
        ui.weak(t.text(Key::SettingsExtensionsPackageBusy));
    }
    if let Some(key) = packages.notice {
        ui.label(t.text(key));
    }
    if let Some(review) = &packages.review {
        ui.separator();
        ui.label(format!("{} {}", review.name, review.version));
        ui.label(t.text(Key::SettingsExtensionsPackageNative));
        ui.weak(review.id);
        if let Some(version) = review.previous_version {
            ui.label(format!(
                "{}: {version}",
                t.text(Key::SettingsExtensionsPackagePrevious)
            ));
            ui.weak(t.text(Key::SettingsExtensionsPackageUpdatePolicy));
        }
        ui.weak(format!(
            "{}: {} / {}",
            t.text(Key::SettingsExtensionsPackageTarget),
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        ui.weak(format!(
            "{}: {:.1} MB",
            t.text(Key::SettingsExtensionsPackageSize),
            review.unpacked_bytes as f64 / 1_000_000.
        ));
        ui.weak(format!(
            "{}: {}",
            t.text(Key::SettingsExtensionsPackagePublisher),
            review.publisher
        ));
        if review.already_installed {
            ui.weak(t.text(Key::SettingsExtensionsPackageAlreadyInstalled));
        }
        return;
    }
    if let Some(row) = packages.remove {
        ui.separator();
        if let Some(managed) = &row.managed {
            ui.label(format!("{} {}", managed.name, managed.version));
        }
        ui.label(t.text(Key::SettingsExtensionsPackageRemoveConfirm));
        return;
    }
    let restart = t.text(Key::SettingsExtensionsRestart);
    let restart_height = ui
        .painter()
        .layout(
            restart.to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            ui.visuals().text_color(),
            ui.available_width(),
        )
        .size()
        .y;
    let notice_first = model.extensions.is_empty()
        || viewport_height
            >= restart_height
                + 2. * ui.spacing().item_spacing.y
                + 8.
                + 2. * metrics::DIALOG_CONTROL_HEIGHT;
    let notice = |ui: &mut Ui| {
        if model.extensions_restart_required {
            ui.label(restart);
        } else {
            ui.weak(restart);
        }
        ui.weak(t.text(Key::SettingsExtensionsPackageHint));
    };
    // В компактном окне подсказка не вытесняет кнопки первого пакета.
    if notice_first {
        notice(ui);
        ui.add_space(8.);
    }
    if model.extensions.is_empty() {
        ui.weak(t.text(Key::SettingsExtensionsEmpty));
        return;
    }
    for extension in model.extensions {
        ui.push_id(&extension.id, |ui| {
            let mut enabled = model.extension_draft.is_enabled(&extension.id);
            if let Some(managed) = &extension.managed {
                ui.label(format!("{} {}", managed.name, managed.version));
                ui.weak(format!(
                    "{} · {}",
                    extension.target,
                    t.text(Key::SettingsExtensionsSignedType)
                ));
                if let Some(change) = managed.pending {
                    ui.label(t.text(match change {
                        PackageChange::Installed => Key::SettingsExtensionsPackagePendingInstall,
                        PackageChange::Updated => Key::SettingsExtensionsPackagePendingUpdate,
                        PackageChange::Removed => Key::SettingsExtensionsPackagePendingRemove,
                    }));
                }
                if let Some(version) = managed
                    .active_version
                    .as_ref()
                    .filter(|version| version.as_str() != managed.version.as_str())
                {
                    ui.weak(format!(
                        "{}: {version}",
                        t.text(Key::SettingsExtensionsPackageActiveVersion)
                    ));
                }
                let available = !packages.busy && managed.pending != Some(PackageChange::Removed);
                ui.horizontal_wrapped(|ui| {
                    let response = ui.add_enabled(
                        available,
                        egui::Button::new(t.text(if enabled {
                            Key::SettingsExtensionsDisable
                        } else {
                            Key::SettingsExtensionsEnable
                        })),
                    );
                    #[cfg(test)]
                    super::test_support::ui_lab::observe::scroll_response(
                        ui,
                        "settings.extensions.toggle",
                        &response,
                    );
                    if response.clicked() {
                        actions.push(SettingsAction::ExtensionEnabled {
                            id: extension.id.clone(),
                            enabled: !enabled,
                        });
                    }
                    let response = ui.add_enabled(
                        available,
                        egui::Button::new(t.text(Key::SettingsExtensionsRemove)),
                    );
                    #[cfg(test)]
                    super::test_support::ui_lab::observe::scroll_response(
                        ui,
                        "settings.extensions.remove",
                        &response,
                    );
                    if response.clicked() {
                        actions.push(SettingsAction::RemoveExtensionPackage(extension.id.clone()));
                    }
                });
            } else {
                let response = ui.add_enabled(
                    !packages.busy,
                    egui::Checkbox::new(&mut enabled, &extension.id),
                );
                #[cfg(test)]
                super::test_support::ui_lab::observe::scroll_response(
                    ui,
                    "settings.extensions.toggle",
                    &response,
                );
                if response.changed() {
                    actions.push(SettingsAction::ExtensionEnabled {
                        id: extension.id.clone(),
                        enabled,
                    });
                }
                ui.weak(format!(
                    "{} · {}",
                    extension.target,
                    t.text(Key::SettingsExtensionsDeclarativeType)
                ));
            }
            ui.weak(t.text(if extension.active {
                Key::SettingsExtensionsEnabled
            } else {
                Key::SettingsExtensionsDisabled
            }));
            ui.separator();
        });
    }
    if !notice_first {
        notice(ui);
    }
}

fn color_preview_page(
    ui: &mut Ui,
    t: Localization,
    palette: &Palette,
    model: &SettingsModel<'_>,
    actions: &mut Vec<SettingsAction>,
    progress: &super::download_progress::Tracker,
) {
    let mut enabled = model.color_draft.enabled;
    let toggle = ui.checkbox(&mut enabled, t.text(Key::SettingsColorPreviewEnable));
    #[cfg(test)]
    super::test_support::ui_lab::observe::scroll_response(
        ui,
        "settings.color-preview.toggle",
        &toggle,
    );
    if toggle.changed() {
        actions.push(SettingsAction::ColorPreviewEnabled(enabled));
    }
    ui.weak(t.text(Key::SettingsColorPreviewHint));
    ui.add_space(5.);
    field(ui, t.text(Key::SettingsColorPreviewFont), |ui, width| {
        settings_combo("color-preview-font", width)
            .selected_text(t.text(preview_font_key(&model.color_draft.font)))
            .show_ui(ui, |ui| {
                for font in [ColorPreviewFont::Ide, ColorPreviewFont::Minecraft] {
                    if ui
                        .selectable_label(
                            model.color_draft.font == font,
                            t.text(preview_font_key(&font)),
                        )
                        .clicked()
                    {
                        actions.push(SettingsAction::ColorPreviewFont(font));
                    }
                }
                if ui
                    .add_enabled(
                        !model.choosing_custom_font,
                        egui::Button::selectable(
                            matches!(model.color_draft.font, ColorPreviewFont::Custom(_)),
                            t.text(Key::SettingsColorFontCustom),
                        ),
                    )
                    .clicked()
                {
                    actions.push(SettingsAction::ChooseColorPreviewFont);
                }
            });
    });
    let mut plain_values = model.color_draft.plain_values;
    if ui
        .add_enabled(
            enabled && model.color_draft.font != ColorPreviewFont::Ide,
            egui::Checkbox::new(
                &mut plain_values,
                t.text(Key::SettingsColorPreviewPlainValues),
            ),
        )
        .changed()
    {
        actions.push(SettingsAction::ColorPreviewPlainValues(plain_values));
    }
    let mut group_list_rows = model.color_draft.group_list_rows;
    if ui
        .add_enabled(
            enabled,
            egui::Checkbox::new(
                &mut group_list_rows,
                t.text(Key::SettingsColorPreviewGroupListRows),
            ),
        )
        .changed()
    {
        actions.push(SettingsAction::ColorPreviewGroupListRows(group_list_rows));
    }
    let mut animate = model.color_draft.animate_obfuscated_text;
    if ui
        .checkbox(
            &mut animate,
            t.text(Key::SettingsColorPreviewAnimateObfuscatedText),
        )
        .changed()
    {
        actions.push(SettingsAction::ColorPreviewAnimateObfuscatedText(animate));
    }
    match &model.color_draft.font {
        ColorPreviewFont::Ide => {}
        ColorPreviewFont::Minecraft => {
            if let Some(version) = model.minecraft_version {
                ui.label(
                    t.text(Key::SettingsColorFontVersion)
                        .replace("{version}", version),
                );
                let download = ui.button(t.text(Key::ReadinessOpen));
                if download.clicked() {
                    actions.push(SettingsAction::OpenResourceReadiness);
                }
                if progress.has_version(version)
                    && ui
                        .add(modal_action::dialog_button(
                            t.text(Key::FontProgressDetails),
                        ))
                        .clicked()
                {
                    progress.show();
                    ui.ctx().request_repaint();
                }
            } else {
                ui.weak(t.text(Key::SettingsColorFontUnknownVersion));
                ui.add_enabled(
                    false,
                    modal_action::dialog_button(t.text(Key::SettingsColorFontDownload)),
                );
            }
        }
        ColorPreviewFont::Custom(path) => {
            if let Some(name) = path.file_name() {
                let response = ui.add(egui::Label::new(name.to_string_lossy()).truncate());
                if response.hovered() {
                    response.on_hover_text(display_native_path(path));
                }
            }
            if ui
                .add_enabled(
                    !model.choosing_custom_font,
                    modal_action::dialog_button(t.text(Key::SettingsColorFontChoose)),
                )
                .clicked()
            {
                actions.push(SettingsAction::ChooseColorPreviewFont);
            }
        }
    }
    if model.choosing_custom_font {
        ui.weak(t.text(Key::SettingsColorFontChoosing));
    } else if model.custom_font_error {
        ui.colored_label(color(palette.danger), t.text(Key::SettingsColorFontInvalid));
    }
}

impl Studio {
    pub(super) fn settings_modal(
        &self,
        ui: &mut Ui,
        model: SettingsModel<'_>,
    ) -> Vec<SettingsAction> {
        let t = self.localization;
        let palette = self.palette;
        let confirmation = model.storage.confirmation;
        let package_review = model.page == Some(SettingsPage::Extensions)
            && (model.extension_packages.review.is_some()
                || model.extension_packages.remove.is_some());
        let frozen = confirmation.is_some();
        let id = dialog_id();
        let ctx = ui.ctx();
        let frame = Frame::popup(ui.style()).inner_margin(0);
        let geometry = geometry::Geometry::prepare(
            ctx,
            id,
            geometry::Preferences {
                size: model.window_size,
                position: model.window_position,
                sidebar: model.sidebar_width,
            },
            Some(preferred_side_width(ui, t)),
            frame.total_margin().sum(),
        );
        let mut actions = Vec::new();
        if !frozen && let Some(commit) = geometry.commit {
            actions.push(match commit {
                geometry::Commit::Window { size, position } => {
                    SettingsAction::WindowGeometry { size, position }
                }
                geometry::Commit::Sidebar(width) => SettingsAction::ResizeSidebar(width),
            });
        }
        if !frozen {
            geometry.suppress_confirmation(ctx);
        }
        let modal = Modal::new(id).area(geometry.area(id)).frame(frame);
        let content = |ui: &mut Ui, primary: &mut modal_action::Primary| {
            let (rect, _) = ui.allocate_exact_size(geometry.size, Sense::hover());
            let handles = frame.outer_rect(rect);
            ui.set_clip_rect(ui.clip_rect().intersect(handles));
            #[cfg(test)]
            crate::ui::test_support::ui_lab::observe::region(ui, "workbench.settings", rect);
            let SettingsLayout {
                header,
                footer,
                side,
                divider,
                main,
                buttons,
            } = settings_layout(
                rect,
                geometry.sidebar.expect("В настройках есть категории"),
                package_review,
            );
            let caption = settings_caption(t, model.page);
            let (caption_area, caption_elided) =
                paint_settings_caption(ui, header, &caption, palette);
            #[cfg(test)]
            crate::ui::test_support::ui_lab::observe::region(
                ui,
                "settings.header.title",
                caption_area,
            );
            for y in [header.bottom(), footer.top()] {
                ui.painter().line_segment(
                    [pos2(rect.left(), y), pos2(rect.right(), y)],
                    Stroke::new(1., color(palette.outline)),
                );
            }
            ui.painter().rect_filled(side, 0., color(palette.island));
            super::widgets::vertical_splitter_line(ui, divider, &palette);
            let search = Rect::from_min_max(
                side.left_top() + vec2(10., 10.),
                pos2(
                    side.right() - 10.,
                    side.top() + 10. + metrics::DIALOG_CONTROL_HEIGHT,
                ),
            );
            let mut query = model.query.to_owned();
            let editing = search
                .with_min_x(search.left() + 27.)
                .with_max_x(search.right() - if query.is_empty() { 7. } else { 23. });
            ui.painter()
                .rect_filled(search, metrics::CONTROL_RADIUS, color(palette.alternate));
            glyph(
                ui.painter(),
                Icon::Search,
                search.left_center() + vec2(14., 0.),
                16.,
                palette.muted,
            );
            let mut search_ui = section(
                ui,
                id.with("search-field"),
                editing,
                Layout::top_down(Align::Min),
            );
            search_ui.visuals_mut().text_cursor.blink = false;
            let response = search_ui.put(
                editing,
                TextEdit::singleline(&mut query)
                    .id(id.with("search"))
                    .hint_text(t.text(Key::SettingsSearch))
                    .frame(Frame::NONE)
                    .margin(0)
                    .align(Align2::LEFT_CENTER)
                    .desired_width(editing.width())
                    .min_size(editing.size())
                    .char_limit(256),
            );
            #[cfg(test)]
            super::test_support::ui_lab::observe::response(
                &search_ui,
                "settings.search",
                &response,
            );
            let border = if response.has_focus() {
                palette.accent
            } else {
                palette.toolbar_border
            };
            ui.painter().rect_stroke(
                search,
                metrics::CONTROL_RADIUS,
                Stroke::new(1., color(border)),
                StrokeKind::Inside,
            );
            if !frozen && model.focus_search {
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
            let nav_height = NAV_PAGES.len() as f32 * metrics::TREE_ROW_HEIGHT;
            let nav_gap = (side.bottom() - search.bottom() - nav_height).clamp(0., 10.);
            let nav_rect = side.with_min_y((search.bottom() + nav_gap).min(side.bottom()));
            let mut navigation = section(
                ui,
                id.with("navigation"),
                nav_rect,
                Layout::top_down(Align::Min),
            );
            ScrollArea::vertical()
                .id_salt(id.with("navigation-scroll"))
                .max_height(nav_rect.height())
                .min_scrolled_height(0.)
                .auto_shrink([false, false])
                .show_island(&mut navigation, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.;
                    for ((page, label), visible) in NAV_PAGES.into_iter().zip([
                        model.matches_appearance,
                        model.matches_keymap,
                        model.matches_color_preview,
                        model.matches_extensions,
                        model.matches_storage,
                    ]) {
                        if !visible {
                            continue;
                        }
                        let (slot, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), metrics::TREE_ROW_HEIGHT),
                            Sense::hover(),
                        );
                        let row = slot.shrink2(vec2(NAV_ROW_MARGIN.min(slot.width() / 4.), 0.));
                        let response = ui.interact(row, id.with(("page", page)), Sense::click());
                        #[cfg(test)]
                        if page == SettingsPage::ColorPreview {
                            super::test_support::ui_lab::observe::response(
                                ui,
                                "settings.color-preview.page",
                                &response,
                            );
                        }
                        #[cfg(test)]
                        if page == SettingsPage::Keymap {
                            super::test_support::ui_lab::observe::response(
                                ui,
                                "settings.keymap.page",
                                &response,
                            );
                        }
                        #[cfg(test)]
                        if page == SettingsPage::Extensions {
                            super::test_support::ui_lab::observe::response(
                                ui,
                                "settings.extensions.page",
                                &response,
                            );
                        }
                        #[cfg(test)]
                        if page == SettingsPage::Storage {
                            super::test_support::ui_lab::observe::response(
                                ui,
                                "settings.storage.page",
                                &response,
                            );
                        }
                        if model.page == Some(page) || response.hovered() {
                            ui.painter().rect_filled(
                                row,
                                metrics::CONTROL_RADIUS,
                                color(if model.page == Some(page) {
                                    palette.selection
                                } else {
                                    palette.row_hover
                                }),
                            );
                        }
                        let label = t.text(label);
                        let label_rect = row.shrink2(vec2(NAV_LABEL_INSET, 0.));
                        let tint = color(palette.primary);
                        let galley = nav_label(ui, label, label_rect.width(), tint);
                        ui.painter().with_clip_rect(label_rect).galley(
                            label_rect.left_center() - vec2(0., galley.size().y / 2.),
                            galley,
                            tint,
                        );
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::Role::Tab,
                                ui.is_enabled(),
                                model.page == Some(page),
                                label,
                            )
                        });
                        if response.on_hover_text(label).clicked() {
                            actions.push(SettingsAction::Page(page));
                        }
                    }
                });
            let page_rect = main.shrink2(vec2(20., 16.).min(main.size() / 4.));
            if model.page == Some(SettingsPage::Appearance) {
                let mut page = section(
                    ui,
                    id.with("appearance"),
                    page_rect,
                    Layout::top_down(Align::Min),
                );
                modal_action::dialog_style(&mut page);
                ScrollArea::vertical()
                    .id_salt(id.with("appearance-scroll"))
                    .max_height(page.available_height())
                    .min_scrolled_height(0.)
                    .auto_shrink([false, true])
                    .show_island(&mut page, |ui| {
                        field(ui, t.text(Key::SettingsTheme), |ui, width| {
                            ui.add_enabled_ui(false, |ui| {
                                settings_combo("theme", width)
                                    .selected_text(t.text(Key::SettingsThemeValue))
                                    .show_ui(ui, |_| {});
                            })
                            .response
                            .on_hover_text(t.text(Key::SettingsOnlyTheme));
                        });
                        field(ui, t.text(Key::SettingsLanguage), |ui, width| {
                            ui.add_enabled_ui(false, |ui| {
                                settings_combo("language", width)
                                    .selected_text(t.text(Key::SettingsLanguageValue))
                                    .show_ui(ui, |_| {});
                            })
                            .response
                            .on_hover_text(t.text(Key::SettingsOnlyLanguage));
                        });
                        field(ui, t.text(Key::SettingsInterfaceFont), |ui, width| {
                            settings_combo("interface-font", width)
                                .selected_text(t.text(interface_key(model.draft.interface_font)))
                                .show_ui(ui, |ui| {
                                    for font in [InterfaceFont::Inter, InterfaceFont::UbuntuLight] {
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
                        field(ui, t.text(Key::SettingsMonoFont), |ui, width| {
                            settings_combo("mono-font", width)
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
                        field(ui, t.text(Key::SettingsScale), |ui, width| {
                            settings_combo("scale", width)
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
                        field(ui, t.text(Key::SettingsEditorScale), |ui, width| {
                            settings_combo("editor-scale", width)
                                .selected_text(format!("{}%", model.draft.editor_scale.percent()))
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
                        let mut highlight = model.draft.highlight_selection_occurrences;
                        if ui
                            .checkbox(
                                &mut highlight,
                                t.text(Key::SettingsHighlightSelectionOccurrences),
                            )
                            .changed()
                        {
                            actions.push(SettingsAction::HighlightSelectionOccurrences(highlight));
                        }
                        let mut hints = model.draft.code_vision;
                        if ui
                            .checkbox(&mut hints, t.text(Key::CodeVisionGlobalToggle))
                            .changed()
                        {
                            actions.push(SettingsAction::CodeVision(hints));
                        }
                        let mut lenses = model.draft.hocon_usage_lenses;
                        if ui
                            .checkbox(&mut lenses, t.text(Key::CodeVisionSettingsToggle))
                            .changed()
                        {
                            actions.push(SettingsAction::HoconUsageLenses(lenses));
                        }
                        let mut group = model.draft.group_numeric_literals;
                        if ui
                            .checkbox(&mut group, t.text(Key::SettingsGroupNumericLiterals))
                            .changed()
                        {
                            actions.push(SettingsAction::GroupNumericLiterals(group));
                        }
                    });
            } else if model.page == Some(SettingsPage::ColorPreview) {
                let mut page = section(
                    ui,
                    id.with("color-preview"),
                    page_rect,
                    Layout::top_down(Align::Min),
                );
                modal_action::dialog_style(&mut page);
                ScrollArea::vertical()
                    .id_salt(id.with("color-preview-scroll"))
                    .max_height(page.available_height())
                    .min_scrolled_height(0.)
                    .auto_shrink([false, true])
                    .show_island(&mut page, |ui| {
                        color_preview_page(
                            ui,
                            t,
                            palette,
                            &model,
                            &mut actions,
                            &self.color_preview.progress,
                        )
                    });
            } else if model.page == Some(SettingsPage::Keymap) {
                let mut page = section(
                    ui,
                    id.with("keymap"),
                    page_rect,
                    Layout::top_down(Align::Min),
                );
                modal_action::dialog_style(&mut page);
                keymap::page(&mut page, t, palette, &model, &mut actions);
            } else if model.page == Some(SettingsPage::Extensions) {
                let mut page = section(
                    ui,
                    id.with("extensions"),
                    page_rect,
                    Layout::top_down(Align::Min),
                );
                modal_action::dialog_style(&mut page);
                let viewport_height = page.available_height();
                ScrollArea::vertical()
                    .id_salt(id.with("extensions-scroll"))
                    .max_height(viewport_height)
                    .min_scrolled_height(0.)
                    .auto_shrink([false, true])
                    .show_island(&mut page, |ui| {
                        extensions_page(ui, t, &model, &mut actions, viewport_height);
                    });
            } else if model.page == Some(SettingsPage::Storage) {
                let mut page = section(
                    ui,
                    id.with("storage"),
                    page_rect,
                    Layout::top_down(Align::Min),
                );
                modal_action::dialog_style(&mut page);
                storage::page(&mut page, t, palette, &model.storage, &mut actions);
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
            let mut controls = section(ui, id.with("footer"), footer, Layout::top_down(Align::Min));
            modal_action::dialog_style(&mut controls);
            // Обычные настройки и подтверждение пакета имеют отдельный
            // состав видимых кнопок в одном закреплённом футере.
            let [ok, cancel, apply] = buttons;
            let mut ok_ui = section(
                &mut controls,
                "ok",
                ok,
                Layout::left_to_right(Align::Center),
            );
            if package_review {
                let (label, action, enabled, destructive, observation) =
                    if let Some(review) = &model.extension_packages.review {
                        (
                            if review.previous_version.is_some() {
                                Key::SettingsExtensionsUpdate
                            } else {
                                Key::SettingsExtensionsInstall
                            },
                            SettingsAction::ConfirmExtensionPackage,
                            !review.already_installed,
                            false,
                            "settings.extensions.confirm-install",
                        )
                    } else {
                        (
                            Key::SettingsExtensionsRemove,
                            SettingsAction::ConfirmRemoveExtensionPackage,
                            true,
                            true,
                            "settings.extensions.confirm-remove",
                        )
                    };
                let (_response, clicked) = primary.explicit_sized_button(
                    &mut ok_ui,
                    t.text(label),
                    enabled && !model.extension_packages.busy,
                    ok.size(),
                    destructive,
                );
                #[cfg(test)]
                super::test_support::ui_lab::observe::response(&ok_ui, observation, &_response);
                #[cfg(not(test))]
                let _ = observation;
                if clicked {
                    actions.push(action);
                }
            } else if primary.sized_button(
                &mut ok_ui,
                t.text(Key::SettingsOk),
                !model.extension_packages.busy,
                ok.size(),
            ) {
                actions.push(SettingsAction::Ok);
            }
            let mut cancel_ui = section(
                &mut controls,
                "cancel",
                cancel,
                Layout::left_to_right(Align::Center),
            );
            let cancel_label = t.text(Key::SettingsCancel);
            let (_cancel_response, cancel_clicked) = primary.secondary(
                &mut cancel_ui,
                cancel_label,
                !model.extension_packages.busy,
                egui::Button::new(cancel_label)
                    .min_size(cancel.size())
                    .truncate(),
            );
            #[cfg(test)]
            super::test_support::ui_lab::observe::response(
                &cancel_ui,
                "settings.footer.cancel",
                &_cancel_response,
            );
            if cancel_clicked {
                actions.push(if package_review {
                    SettingsAction::CancelExtensionPackage
                } else {
                    SettingsAction::Cancel
                });
            }
            if !package_review {
                let mut apply_ui = section(
                    &mut controls,
                    "apply",
                    apply,
                    Layout::left_to_right(Align::Center),
                );
                let apply_label = t.text(Key::SettingsApply);
                let (_apply_response, apply_clicked) = primary.secondary(
                    &mut apply_ui,
                    apply_label,
                    model.dirty && !model.extension_packages.busy,
                    egui::Button::new(apply_label)
                        .min_size(apply.size())
                        .truncate(),
                );
                #[cfg(test)]
                super::test_support::ui_lab::observe::response(
                    &apply_ui,
                    "settings.footer.apply",
                    &_apply_response,
                );
                if apply_clicked {
                    actions.push(SettingsAction::Apply);
                }
            }
            if !frozen && let Some(grip) = geometry.handles(ui, id, handles, header, Some(divider))
            {
                // Полное имя и подсказка принадлежат существующему захвату
                // заголовка. Не создаём второй hit-target поверх перетаскивания.
                grip.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &caption)
                });
                if caption_elided
                    && grip.hovered()
                    && ui
                        .ctx()
                        .pointer_hover_pos()
                        .is_some_and(|point| caption_area.contains(point))
                {
                    grip.on_hover_text_at_pointer(&caption);
                }
            }
        };
        if let Some(confirmation) = confirmation {
            modal_action::show_frozen(modal, ctx, content);
            keymap::close_capture(ui.ctx());
            return storage::confirmation(ui, t, palette, confirmation);
        }
        let stage = if package_review {
            id.with("package-confirmation")
        } else {
            id
        };
        let result = modal_action::show(modal, ctx, Some(stage), Fields::Preserve, content);
        if model.page == Some(SettingsPage::Keymap) && actions.is_empty() {
            keymap::capture_dialog(ui.ctx(), t, &model, &mut actions);
        } else if model.page != Some(SettingsPage::Keymap)
            || actions.iter().any(|action| {
                matches!(
                    action,
                    SettingsAction::Page(_) | SettingsAction::Cancel | SettingsAction::Ok
                )
            })
        {
            keymap::close_capture(ui.ctx());
        }
        if result.is_top_modal
            && !result.any_popup_open
            && ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            actions.retain(|action| {
                matches!(
                    action,
                    SettingsAction::WindowGeometry { .. } | SettingsAction::ResizeSidebar(_)
                )
            });
            actions.push(if package_review {
                SettingsAction::CancelExtensionPackage
            } else {
                SettingsAction::Cancel
            });
        }
        if actions
            .iter()
            .any(|action| matches!(action, SettingsAction::Cancel | SettingsAction::Ok))
        {
            clear_geometry(ctx);
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        localization::Localization, theme::ISLAND_DARK, ui::test_support::HeadlessContextExt,
    };

    fn default_size(viewport: egui::Vec2) -> egui::Vec2 {
        let ctx = egui::Context::default();
        let mut size = egui::Vec2::ZERO;
        let _ = ctx.run_headless_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, viewport)),
                ..Default::default()
            },
            |ui| {
                size = geometry::Geometry::prepare(
                    ui.ctx(),
                    dialog_id(),
                    Default::default(),
                    Some(193.),
                    vec2(2., 2.),
                )
                .size;
            },
        );
        size
    }

    #[test]
    fn settings_caption_follows_all_selected_and_filtered_pages() {
        use crate::presentation::{Action, Presentation};
        let t = Localization::russian();
        let mut state = Presentation::demo(t);
        state.dispatch(Action::OpenSettings);
        for (page, label) in NAV_PAGES {
            state.dispatch_settings(SettingsAction::Page(page));
            let visible = state.settings_model().unwrap().page;
            assert_eq!(visible, Some(page));
            assert_eq!(
                settings_caption(t, visible),
                format!("{}: {}", t.text(Key::SettingsTitle), t.text(label))
            );
        }
        state.dispatch_settings(SettingsAction::Search("парсер цветов".into()));
        let visible = state.settings_model().unwrap().page;
        assert_eq!(visible, Some(SettingsPage::ColorPreview));
        assert_eq!(
            settings_caption(t, visible),
            "Настройки: Парсер цветов в конфигах"
        );
        state.dispatch_settings(SettingsAction::Search("нет такого раздела 789234".into()));
        let visible = state.settings_model().unwrap().page;
        assert_eq!(visible, None);
        assert_eq!(settings_caption(t, visible), t.text(Key::SettingsTitle));
    }

    #[test]
    fn settings_header_caption_is_single_line_and_elides_without_changing_geometry() {
        let t = Localization::russian();
        let ctx = egui::Context::default();
        crate::ui::widgets::configure_theme(&ctx, &ISLAND_DARK);
        let _ = ctx.run_headless_ui(egui::RawInput::default(), |ui| {
            for page in NAV_PAGES
                .into_iter()
                .map(|(page, _)| Some(page))
                .chain([None])
            {
                let caption = settings_caption(t, page);
                for width in [140., 320., 700.] {
                    let header = Rect::from_min_size(pos2(0., 0.), vec2(width, HEADER_HEIGHT));
                    let (area, elided) = paint_settings_caption(ui, header, &caption, &ISLAND_DARK);
                    assert!(header.contains_rect(area));
                    assert_eq!(area.height(), HEADER_HEIGHT);
                    let galley = one_line_galley(
                        ui,
                        &caption,
                        area.width(),
                        15.,
                        color(ISLAND_DARK.primary),
                    );
                    assert_eq!(galley.rows.len(), 1);
                    assert_eq!(galley.job.text, caption);
                    assert!(galley.size().x <= area.width() + 1.);
                    assert_eq!(elided, galley.elided);
                    if width == 700. {
                        assert!(!elided);
                    }
                    if width == 140. && page == Some(SettingsPage::ColorPreview) {
                        assert!(elided);
                        assert!(galley.rows[0].row.text().ends_with('…'));
                    }
                }
            }
        });
    }

    #[test]
    fn settings_footer_reserves_equal_buttons_at_normal_and_narrow_widths() {
        for viewport in [
            vec2(1440., 900.),
            vec2(800., 550.),
            vec2(450., 350.),
            vec2(320., 280.),
        ] {
            let rect = Rect::from_min_size(pos2(10., 10.), default_size(viewport));
            let layout = settings_layout(
                rect,
                geometry::Sidebar::new(rect.width(), 193., None),
                false,
            );
            assert!(layout.side.right() < layout.main.left());
            assert_eq!(layout.divider.left(), layout.side.right());
            assert_eq!(layout.divider.right(), layout.main.left());
            assert_eq!(layout.divider.top(), layout.main.top());
            assert_eq!(layout.divider.bottom(), layout.main.bottom());
            assert!(layout.main.bottom() <= layout.footer.top());
            assert!(layout.header.bottom() < layout.main.top());
            for (i, button) in layout.buttons.iter().enumerate() {
                assert!(layout.footer.contains_rect(*button));
                assert_eq!(button.height(), metrics::DIALOG_CONTROL_HEIGHT);
                assert_eq!(button.width(), FOOTER_BUTTON_WIDTH);
                for other in &layout.buttons[i + 1..] {
                    assert!(!button.intersects(*other));
                }
            }
            assert_eq!(
                layout.buttons[2].right(),
                layout.footer.right() - FOOTER_MARGIN
            );
            if rect.width() >= 336. {
                assert_eq!(layout.buttons[0].top(), layout.buttons[2].top());
            } else {
                assert!(layout.buttons[0].top() < layout.buttons[2].top());
            }
        }
    }

    #[test]
    fn package_confirmation_keeps_both_controls_in_footer_at_compact_sizes() {
        for viewport in [
            vec2(1180., 760.),
            vec2(786., 506.),
            vec2(450., 350.),
            vec2(320., 280.),
        ] {
            let rect = Rect::from_min_size(pos2(10., 10.), default_size(viewport));
            let layout =
                settings_layout(rect, geometry::Sidebar::new(rect.width(), 193., None), true);
            let [confirm, cancel, unused] = layout.buttons;
            assert_eq!(unused, Rect::NOTHING);
            assert!(layout.footer.contains_rect(confirm) && layout.footer.contains_rect(cancel));
            assert!(!confirm.intersects(cancel));
            assert_eq!(confirm.size(), cancel.size());
            assert_eq!(cancel.right(), layout.footer.right() - FOOTER_MARGIN);
            assert!(layout.main.bottom() <= layout.footer.top());
        }
    }

    #[test]
    fn navigation_measures_russian_labels_and_elides_instead_of_clipping() {
        let t = Localization::russian();
        let ctx = egui::Context::default();
        crate::ui::widgets::configure_theme(&ctx, &ISLAND_DARK);
        let _ = ctx.run_headless_ui(Default::default(), |ui| {
            for (viewport, narrow) in [(vec2(1180., 760.), false), (vec2(453., 280.), true)] {
                let size = default_size(viewport);
                let rect = Rect::from_min_size(pos2(0., 0.), size);
                let layout = settings_layout(
                    rect,
                    geometry::Sidebar::new(rect.width(), preferred_side_width(ui, t), None),
                    false,
                );
                let tint = color(ISLAND_DARK.primary);
                let width = layout.side.width() - 2. * (NAV_ROW_MARGIN + NAV_LABEL_INSET);
                let label = t.text(Key::SettingsColorPreview);
                let galley = nav_label(ui, label, width, tint);
                assert_eq!(galley.rows.len(), 1);
                assert_eq!(galley.elided, narrow, "{width}: {galley:?}");
                assert_eq!(galley.job.text, label);
                assert!(galley.size().x <= width + 1.);
                if narrow {
                    assert!(galley.rows[0].row.text().ends_with('…'));
                }
            }
        });
    }

    #[test]
    fn appearance_combos_keep_the_same_width_and_left_edge_with_real_fonts() {
        let t = Localization::russian();
        for width in [520., 380., 240., 140.] {
            let ctx = egui::Context::default();
            crate::ui::widgets::configure_theme(&ctx, &ISLAND_DARK);
            let _ = ctx.run_headless_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(900., 620.))),
                    ..Default::default()
                },
                |ui| {
                    let rect = Rect::from_min_size(pos2(20., 20.), vec2(width, 560.));
                    let mut page = section(ui, "fixture", rect, Layout::top_down(Align::Min));
                    modal_action::dialog_style(&mut page);
                    let mut fields = Vec::new();
                    for (id, label, value) in [
                        ("theme", Key::SettingsTheme, Key::SettingsThemeValue),
                        (
                            "language",
                            Key::SettingsLanguage,
                            Key::SettingsLanguageValue,
                        ),
                        ("font", Key::SettingsInterfaceFont, Key::SettingsInter),
                        ("mono", Key::SettingsMonoFont, Key::SettingsJetBrains),
                        ("scale", Key::SettingsScale, Key::SettingsScale),
                    ] {
                        field(&mut page, t.text(label), |ui, width| {
                            let response = settings_combo(id, width)
                                .selected_text(t.text(value))
                                .show_ui(ui, |_| {})
                                .response;
                            assert!(
                                rect.contains_rect(response.rect),
                                "{:?} outside {:?}",
                                response.rect,
                                rect
                            );
                            assert!((response.rect.width() - width).abs() <= 1.);
                            assert!(response.rect.height() >= metrics::DIALOG_CONTROL_HEIGHT - 1.);
                            fields.push(response.rect);
                        });
                    }
                    for pair in fields.windows(2) {
                        assert!(
                            (pair[0].left() - pair[1].left()).abs() < 1.,
                            "width {width}: {pair:?}"
                        );
                        assert!((pair[0].right() - pair[1].right()).abs() < 1.);
                        assert!(pair[0].bottom() < pair[1].top());
                    }
                },
            );
        }
    }
}
