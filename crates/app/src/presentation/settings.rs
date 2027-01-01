//! Настройки приложения: черновик, поиск и подтверждение отделены от UI.
use std::path::PathBuf;

use super::{
    Effect, NotificationSource, Presentation,
    settings_storage::{StorageSettingsModel, StorageState},
};
use crate::domain::appearance::{
    AppearanceScale, AppearanceSettings, ColorPreviewFont, ColorPreviewSettings, InterfaceFont,
    MonoFont,
};
use crate::extensions::InstalledExtension;
use crate::localization::{Key, Localization};
use msstudio_extensions::DisabledExtensions;
use msstudio_projects::cache_storage::CacheKind;
use msstudio_projects::{
    keymap::{ActionId, Binding, Keymap, KeymapIssue, Platform},
    session::{SettingsSidebarWidth, SettingsWindowPosition, SettingsWindowSize},
};

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub enum SettingsPage {
    #[default]
    Appearance,
    ColorPreview,
    Extensions,
    Keymap,
    Storage,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorPreviewResourceStatus {
    #[default]
    Missing,
    Loading,
    Cached,
    NeedsUpgrade,
    Ready,
    Partial,
    Failed,
}

#[derive(Default)]
struct ColorPreviewResource {
    version: Option<String>,
    status: ColorPreviewResourceStatus,
}

#[derive(Default)]
pub(super) struct SettingsState {
    pub(super) current: AppearanceSettings,
    pub(super) color_preview: ColorPreviewSettings,
    pub(super) extensions: Vec<InstalledExtension>,
    pub(super) packages: super::settings_extensions::PackageState,
    pub(super) disabled_extensions: DisabledExtensions,
    pub(super) keymap: Keymap,
    pub(super) window_size: SettingsWindowSize,
    pub(super) window_position: SettingsWindowPosition,
    pub(super) sidebar_width: Option<SettingsSidebarWidth>,
    pub(super) storage: StorageState,
    resource: ColorPreviewResource,
    next_picker: u64,
    dialog: Option<Dialog>,
}

struct Dialog {
    draft: AppearanceSettings,
    color_draft: ColorPreviewSettings,
    extension_draft: DisabledExtensions,
    keymap_draft: Keymap,
    keymap_issue: Option<KeymapIssue>,
    page: SettingsPage,
    pending_picker: Option<u64>,
    custom_font_error: bool,
    query: String,
    focus_search: bool,
}

pub struct SettingsModel<'a> {
    pub window_size: SettingsWindowSize,
    pub window_position: SettingsWindowPosition,
    pub sidebar_width: Option<SettingsSidebarWidth>,
    pub query: &'a str,
    pub draft: AppearanceSettings,
    pub color_draft: &'a ColorPreviewSettings,
    pub dirty: bool,
    pub page: Option<SettingsPage>,
    pub matches_appearance: bool,
    pub matches_color_preview: bool,
    pub matches_extensions: bool,
    pub extensions: &'a [InstalledExtension],
    pub extension_draft: &'a DisabledExtensions,
    pub extension_packages: super::PackageSettingsModel<'a>,
    pub keymap_draft: &'a Keymap,
    pub keymap_issue: Option<KeymapIssue>,
    pub matches_keymap: bool,
    pub matches_storage: bool,
    pub storage: StorageSettingsModel<'a>,
    pub extensions_restart_required: bool,
    pub minecraft_version: Option<&'a str>,
    pub minecraft_font_status: ColorPreviewResourceStatus,
    pub choosing_custom_font: bool,
    pub custom_font_error: bool,
    pub focus_search: bool,
}

pub enum SettingsAction {
    OpenResourceReadiness,
    WindowGeometry {
        size: SettingsWindowSize,
        position: SettingsWindowPosition,
    },
    ResizeSidebar(SettingsSidebarWidth),
    Search(String),
    SearchFocused,
    ResetSearch,
    InterfaceFont(InterfaceFont),
    MonoFont(MonoFont),
    Scale(AppearanceScale),
    EditorScale(AppearanceScale),
    HighlightSelectionOccurrences(bool),
    GroupNumericLiterals(bool),
    HoconUsageLenses(bool),
    CodeVision(bool),
    Page(SettingsPage),
    ColorPreviewEnabled(bool),
    ColorPreviewPlainValues(bool),
    ColorPreviewGroupListRows(bool),
    ColorPreviewAnimateObfuscatedText(bool),
    ChooseExtensionPackage,
    ConfirmExtensionPackage,
    CancelExtensionPackage,
    RemoveExtensionPackage(String),
    ConfirmRemoveExtensionPackage,
    ExtensionEnabled {
        id: String,
        enabled: bool,
    },
    KeymapAssign {
        action: ActionId,
        binding: Binding,
        platform: Platform,
    },
    KeymapUnbind {
        action: ActionId,
        platform: Platform,
    },
    KeymapReset {
        action: ActionId,
        platform: Platform,
    },
    KeymapResetAll,
    ColorPreviewFont(ColorPreviewFont),
    ChooseColorPreviewFont,
    DownloadMinecraftFonts,
    StorageRefresh,
    StorageClear(CacheKind),
    StorageClearAll,
    StorageConfirmClear,
    StorageCancelClear,
    StorageCancelOperation,
    Apply,
    Ok,
    Cancel,
}

const APPEARANCE_KEYS: &[Key] = &[
    Key::SettingsAppearance,
    Key::SettingsTheme,
    Key::SettingsLanguage,
    Key::SettingsInterfaceFont,
    Key::SettingsMonoFont,
    Key::SettingsScale,
    Key::SettingsEditorScale,
    Key::SettingsHighlightSelectionOccurrences,
    Key::SettingsGroupNumericLiterals,
    Key::CodeVisionSettingsToggle,
    Key::CodeVisionGlobalToggle,
    Key::SettingsThemeValue,
    Key::SettingsLanguageValue,
    Key::SettingsInter,
    Key::SettingsUbuntu,
    Key::SettingsJetBrains,
    Key::SettingsHack,
];

const COLOR_PREVIEW_KEYS: &[Key] = &[
    Key::SettingsColorPreview,
    Key::SettingsColorPreviewEnable,
    Key::SettingsColorPreviewPlainValues,
    Key::SettingsColorPreviewGroupListRows,
    Key::SettingsColorPreviewAnimateObfuscatedText,
    Key::SettingsColorPreviewFont,
    Key::SettingsColorFontIde,
    Key::SettingsColorFontMinecraft,
    Key::SettingsColorFontCustom,
    Key::SettingsColorFontDownload,
    Key::SettingsColorFontChoose,
];

const STORAGE_KEYS: &[Key] = &[
    Key::SettingsStorage,
    Key::SettingsStorageSounds,
    Key::SettingsStorageMetadata,
    Key::SettingsStorageFonts,
    Key::SettingsStorageJavaCatalog,
    Key::SettingsStorageLogDurations,
    Key::SettingsStorageSession,
    Key::SettingsStorageProjects,
    Key::SettingsStorageExtensions,
    Key::SettingsStorageRecovery,
    Key::SettingsStorageDiagnostics,
    Key::SettingsStorageManagedJava,
    Key::SettingsStorageClear,
    Key::SettingsStorageCacheTotal,
];

const EXTENSION_KEYS: &[Key] = &[
    Key::SettingsExtensions,
    Key::SettingsExtensionsEnabled,
    Key::SettingsExtensionsDisabled,
    Key::SettingsExtensionsRestart,
    Key::SettingsExtensionsInstallFile,
    Key::SettingsExtensionsRemove,
];

fn matches(query: &str, localization: Localization, keys: &[Key]) -> bool {
    query.is_empty()
        || keys
            .iter()
            .any(|key| localization.text(*key).to_lowercase().contains(query))
}

fn keymap_result(dialog: &mut Dialog, result: Result<bool, KeymapIssue>) -> Effect {
    let (changed, issue) = match result {
        Ok(changed) => (changed, None),
        Err(issue) => (false, Some(issue)),
    };
    if changed || dialog.keymap_issue != issue {
        dialog.keymap_issue = issue;
        Effect::Changed
    } else {
        Effect::None
    }
}

impl Presentation {
    pub(super) fn font_resource_status(&self, version: &str) -> Option<ColorPreviewResourceStatus> {
        (self.settings.resource.version.as_deref() == Some(version))
            .then_some(self.settings.resource.status)
    }

    pub fn keymap(&self) -> &Keymap {
        &self.settings.keymap
    }

    pub fn appearance(&self) -> AppearanceSettings {
        self.settings.current
    }

    pub fn color_preview_settings(&self) -> &ColorPreviewSettings {
        &self.settings.color_preview
    }

    /// Публикация состояния из источника ресурсов после выбора сборки или
    /// ответа worker. При отсутствии версии результат прошлого корня не виден.
    pub fn set_color_preview_resource(
        &mut self,
        version: Option<&str>,
        status: ColorPreviewResourceStatus,
    ) -> bool {
        let status = if version.is_some() {
            status
        } else {
            ColorPreviewResourceStatus::Missing
        };
        let resource = &mut self.settings.resource;
        if resource.version.as_deref() == version && resource.status == status {
            return false;
        }
        *resource = ColorPreviewResource {
            version: version.map(ToOwned::to_owned),
            status,
        };
        true
    }

    /// Worker уже проверил содержимое TTF/OTF. Сохраняем путь лишь в черновике
    /// того диалога, где начат выбор; закрытие/отмена инвалидируют ответ.
    pub fn complete_color_preview_font(
        &mut self,
        request: u64,
        result: Result<Option<PathBuf>, ()>,
    ) -> bool {
        let Some(dialog) = &mut self.settings.dialog else {
            return false;
        };
        if dialog.pending_picker != Some(request) {
            return false;
        }
        dialog.pending_picker = None;
        dialog.custom_font_error = false;
        match result {
            Ok(Some(path)) if ColorPreviewFont::accepts_custom_path(&path) => {
                dialog.color_draft.font = ColorPreviewFont::Custom(path);
            }
            Ok(None) => {}
            Ok(Some(_)) | Err(()) => dialog.custom_font_error = true,
        }
        true
    }

    pub(super) fn settings_open(&self) -> bool {
        self.settings.dialog.is_some()
    }

    pub fn can_open_settings(&self) -> bool {
        !self.project_is_modal()
            && !self.project_busy()
            && self.search.is_none()
            && self.switcher.is_none()
    }

    pub(super) fn open_settings(&mut self) -> Effect {
        if !self.can_open_settings() {
            return Effect::None;
        }
        self.show_menu = false;
        self.settings.dialog = Some(Dialog {
            draft: self.settings.current,
            color_draft: self.settings.color_preview.clone(),
            extension_draft: self.settings.disabled_extensions.clone(),
            keymap_draft: self.settings.keymap.clone(),
            keymap_issue: None,
            page: SettingsPage::Appearance,
            pending_picker: None,
            custom_font_error: false,
            query: String::new(),
            focus_search: true,
        });
        Effect::Changed
    }

    pub fn settings_model(&self) -> Option<SettingsModel<'_>> {
        let dialog = self.settings.dialog.as_ref()?;
        let query = dialog.query.trim().to_lowercase();
        let matches_appearance = matches(&query, self.localization, APPEARANCE_KEYS);
        let matches_color_preview = matches(&query, self.localization, COLOR_PREVIEW_KEYS);
        let matches_extensions = matches(&query, self.localization, EXTENSION_KEYS)
            || self.settings.extensions.iter().any(|entry| {
                entry.id.to_lowercase().contains(&query)
                    || entry.target.to_lowercase().contains(&query)
            });
        let matches_keymap = matches(&query, self.localization, &[Key::SettingsKeymap])
            || (!query.is_empty() && "keymap".contains(&query));
        let matches_storage = matches(&query, self.localization, STORAGE_KEYS);
        let pages = [
            (SettingsPage::Appearance, matches_appearance),
            (SettingsPage::ColorPreview, matches_color_preview),
            (SettingsPage::Extensions, matches_extensions),
            (SettingsPage::Keymap, matches_keymap),
            (SettingsPage::Storage, matches_storage),
        ];
        let page = pages
            .iter()
            .find(|(page, visible)| *visible && *page == dialog.page)
            .or_else(|| pages.iter().find(|(_, visible)| *visible))
            .map(|(page, _)| *page);
        Some(SettingsModel {
            window_size: self.settings.window_size,
            window_position: self.settings.window_position,
            sidebar_width: self.settings.sidebar_width,
            query: &dialog.query,
            draft: dialog.draft,
            color_draft: &dialog.color_draft,
            dirty: dialog.draft != self.settings.current
                || dialog.color_draft != self.settings.color_preview
                || dialog.extension_draft != self.settings.disabled_extensions
                || dialog.keymap_draft != self.settings.keymap,
            page,
            matches_appearance,
            matches_color_preview,
            matches_extensions,
            extensions: &self.settings.extensions,
            extension_draft: &dialog.extension_draft,
            extension_packages: self.settings.packages.model(&self.settings.extensions),
            keymap_draft: &dialog.keymap_draft,
            keymap_issue: dialog.keymap_issue,
            matches_keymap,
            matches_storage,
            storage: self.settings.storage.model(),
            extensions_restart_required: self.settings.extensions.iter().any(|entry| {
                entry
                    .managed
                    .as_ref()
                    .is_some_and(|managed| managed.pending.is_some())
                    || entry.active != dialog.extension_draft.is_enabled(&entry.id)
            }),
            minecraft_version: self.settings.resource.version.as_deref(),
            minecraft_font_status: self.settings.resource.status,
            choosing_custom_font: dialog.pending_picker.is_some(),
            custom_font_error: dialog.custom_font_error,
            focus_search: dialog.focus_search,
        })
    }

    /// Global keyboard zoom commits only scale. Keep unrelated pending
    /// settings edits and the currently selected modal/search state intact.
    pub fn change_interface_scale(&mut self, scale: AppearanceScale) -> Effect {
        let changed = self.settings.current.scale != scale;
        let draft_changed = self.settings.dialog.as_mut().is_some_and(|dialog| {
            let previous = dialog.draft.scale;
            dialog.draft.scale = scale;
            previous != scale
        });
        if changed {
            self.settings.current.scale = scale;
            self.session_changed();
            Effect::AppearanceChanged
        } else if draft_changed {
            Effect::Changed
        } else {
            Effect::None
        }
    }

    pub fn dispatch_settings(&mut self, action: SettingsAction) -> Effect {
        if self.settings.dialog.is_none() {
            return Effect::None;
        }
        if matches!(action, SettingsAction::OpenResourceReadiness) {
            return self.dispatch_resource(super::ResourceAction::OpenReadiness);
        }
        if let Some(effect) = self.dispatch_packages(&action) {
            return effect;
        }
        if self.settings.packages.busy()
            && matches!(
                action,
                SettingsAction::Cancel | SettingsAction::Apply | SettingsAction::Ok
            )
        {
            return Effect::None;
        }
        if let Some(effect) = self.dispatch_storage(&action) {
            return effect;
        }
        let download_version = if matches!(action, SettingsAction::DownloadMinecraftFonts) {
            self.settings_minecraft_version().map(ToOwned::to_owned)
        } else {
            None
        };
        let Some(dialog) = &mut self.settings.dialog else {
            return Effect::None;
        };
        match action {
            SettingsAction::ChooseExtensionPackage
            | SettingsAction::ConfirmExtensionPackage
            | SettingsAction::CancelExtensionPackage
            | SettingsAction::RemoveExtensionPackage(_)
            | SettingsAction::ConfirmRemoveExtensionPackage => unreachable!("handled by packages"),
            SettingsAction::StorageRefresh
            | SettingsAction::StorageClear(_)
            | SettingsAction::StorageClearAll
            | SettingsAction::StorageConfirmClear
            | SettingsAction::StorageCancelClear
            | SettingsAction::StorageCancelOperation => unreachable!("handled by storage"),
            SettingsAction::WindowGeometry { size, position } => {
                if self.settings.window_size == size && self.settings.window_position == position {
                    return Effect::None;
                }
                self.settings.window_size = size;
                self.settings.window_position = position;
                self.session_changed();
                Effect::Changed
            }
            SettingsAction::ResizeSidebar(width) => {
                if self.settings.sidebar_width == Some(width) {
                    return Effect::None;
                }
                self.settings.sidebar_width = Some(width);
                self.session_changed();
                Effect::Changed
            }
            SettingsAction::Cancel => {
                self.settings.packages.clear_review();
                self.settings.dialog = None;
                Effect::Changed
            }
            SettingsAction::Apply | SettingsAction::Ok => {
                let close = matches!(action, SettingsAction::Ok);
                let appearance_changed = self.settings.current != dialog.draft
                    || self.settings.color_preview != dialog.color_draft;
                let extensions_changed =
                    self.settings.disabled_extensions != dialog.extension_draft;
                let keymap_changed = self.settings.keymap != dialog.keymap_draft;
                let changed = appearance_changed || extensions_changed || keymap_changed;
                if changed {
                    self.settings.current = dialog.draft;
                    self.settings.color_preview.clone_from(&dialog.color_draft);
                    self.settings
                        .disabled_extensions
                        .clone_from(&dialog.extension_draft);
                    self.settings.keymap.clone_from(&dialog.keymap_draft);
                    self.session_changed();
                }
                if close {
                    self.settings.packages.clear_review();
                    self.settings.dialog = None;
                }
                if appearance_changed {
                    Effect::AppearanceChanged
                } else if changed || close {
                    Effect::Changed
                } else {
                    Effect::None
                }
            }
            SettingsAction::Search(query) => {
                let query: String = query.chars().take(256).collect();
                if dialog.query == query {
                    return Effect::None;
                }
                dialog.query = query;
                Effect::Changed
            }
            SettingsAction::ResetSearch => {
                dialog.query.clear();
                Effect::Changed
            }
            SettingsAction::SearchFocused => {
                dialog.focus_search = false;
                Effect::None
            }
            SettingsAction::InterfaceFont(font) => {
                if dialog.draft.interface_font == font {
                    return Effect::None;
                }
                dialog.draft.interface_font = font;
                Effect::Changed
            }
            SettingsAction::MonoFont(font) => {
                if dialog.draft.mono_font == font {
                    return Effect::None;
                }
                dialog.draft.mono_font = font;
                Effect::Changed
            }
            SettingsAction::EditorScale(scale) => {
                if dialog.draft.editor_scale == scale {
                    return Effect::None;
                }
                dialog.draft.editor_scale = scale;
                Effect::Changed
            }
            SettingsAction::HighlightSelectionOccurrences(enabled) => {
                if dialog.draft.highlight_selection_occurrences == enabled {
                    return Effect::None;
                }
                dialog.draft.highlight_selection_occurrences = enabled;
                Effect::Changed
            }
            SettingsAction::CodeVision(enabled) => {
                if dialog.draft.code_vision == enabled {
                    return Effect::None;
                }
                dialog.draft.code_vision = enabled;
                Effect::Changed
            }
            SettingsAction::HoconUsageLenses(enabled) => {
                if dialog.draft.hocon_usage_lenses == enabled {
                    return Effect::None;
                }
                dialog.draft.hocon_usage_lenses = enabled;
                Effect::Changed
            }
            SettingsAction::GroupNumericLiterals(enabled) => {
                if dialog.draft.group_numeric_literals == enabled {
                    return Effect::None;
                }
                dialog.draft.group_numeric_literals = enabled;
                Effect::Changed
            }
            SettingsAction::Page(page) => {
                if dialog.page == page {
                    return Effect::None;
                }
                dialog.page = page;
                Effect::Changed
            }
            SettingsAction::KeymapAssign {
                action,
                binding,
                platform,
            } => {
                let result = dialog.keymap_draft.assign(action, platform, binding);
                keymap_result(dialog, result)
            }
            SettingsAction::KeymapUnbind { action, platform } => {
                let changed = dialog.keymap_draft.unbind(action, platform);
                keymap_result(dialog, Ok(changed))
            }
            SettingsAction::KeymapReset { action, platform } => {
                let result = dialog.keymap_draft.reset(action, platform);
                keymap_result(dialog, result)
            }
            SettingsAction::KeymapResetAll => {
                let changed = !dialog.keymap_draft.is_default();
                if changed {
                    dialog.keymap_draft = Keymap::default();
                }
                keymap_result(dialog, Ok(changed))
            }
            SettingsAction::ExtensionEnabled { id, enabled } => {
                if !self.settings.extensions.iter().any(|entry| {
                    entry.id == id
                        && entry.managed.as_ref().is_none_or(|managed| {
                            managed.pending != Some(super::PackageChange::Removed)
                        })
                }) {
                    return Effect::None;
                }
                match dialog.extension_draft.set_enabled(&id, enabled) {
                    Ok(true) => Effect::Changed,
                    Ok(false) => Effect::None,
                    Err(_) => {
                        self.notify_error(
                            NotificationSource::Extensions,
                            Key::SettingsExtensionsLimit,
                        );
                        Effect::Changed
                    }
                }
            }
            SettingsAction::ColorPreviewEnabled(enabled) => {
                if dialog.color_draft.enabled == enabled {
                    return Effect::None;
                }
                dialog.color_draft.enabled = enabled;
                Effect::Changed
            }
            SettingsAction::ColorPreviewPlainValues(enabled) => {
                if dialog.color_draft.plain_values == enabled {
                    return Effect::None;
                }
                dialog.color_draft.plain_values = enabled;
                Effect::Changed
            }
            SettingsAction::ColorPreviewGroupListRows(enabled) => {
                if dialog.color_draft.group_list_rows == enabled {
                    return Effect::None;
                }
                dialog.color_draft.group_list_rows = enabled;
                Effect::Changed
            }
            SettingsAction::ColorPreviewAnimateObfuscatedText(enabled) => {
                if dialog.color_draft.animate_obfuscated_text == enabled {
                    return Effect::None;
                }
                dialog.color_draft.animate_obfuscated_text = enabled;
                Effect::Changed
            }
            SettingsAction::ColorPreviewFont(font) => {
                // Свой файл появляется только после ответа worker на выбор.
                if matches!(font, ColorPreviewFont::Custom(_))
                    || (dialog.color_draft.font == font
                        && dialog.pending_picker.is_none()
                        && !dialog.custom_font_error)
                {
                    return Effect::None;
                }
                dialog.pending_picker = None;
                dialog.custom_font_error = false;
                dialog.color_draft.font = font;
                Effect::Changed
            }
            SettingsAction::ChooseColorPreviewFont => {
                if dialog.pending_picker.is_some() {
                    return Effect::None;
                }
                let Some(request) = self.settings.next_picker.checked_add(1) else {
                    return Effect::None;
                };
                self.settings.next_picker = request;
                dialog.pending_picker = Some(request);
                dialog.custom_font_error = false;
                Effect::ChooseColorPreviewFont(request)
            }
            SettingsAction::OpenResourceReadiness => Effect::None,
            SettingsAction::DownloadMinecraftFonts => {
                let resource = &mut self.settings.resource;
                if dialog.color_draft.font != ColorPreviewFont::Minecraft
                    || !matches!(
                        resource.status,
                        ColorPreviewResourceStatus::Missing
                            | ColorPreviewResourceStatus::Cached
                            | ColorPreviewResourceStatus::NeedsUpgrade
                            | ColorPreviewResourceStatus::Failed
                    )
                {
                    return Effect::None;
                }
                let Some(version) =
                    download_version.filter(|v| resource.version.as_ref() == Some(v))
                else {
                    return Effect::None;
                };
                resource.status = ColorPreviewResourceStatus::Loading;
                Effect::DownloadMinecraftFonts(version)
            }
            SettingsAction::Scale(scale) => {
                if dialog.draft.scale == scale {
                    return Effect::None;
                }
                dialog.draft.scale = scale;
                Effect::Changed
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::Action;

    #[test]
    fn hiding_usage_lenses_is_persistent_and_can_be_reversed_in_appearance() {
        let mut state = Presentation::new(Localization::russian());
        assert!(state.appearance().hocon_usage_lenses);
        assert_eq!(
            state.dispatch(Action::HideHoconUsageLenses),
            Effect::AppearanceChanged
        );
        assert!(!state.appearance().hocon_usage_lenses);
        assert_eq!(state.dispatch(Action::HideHoconUsageLenses), Effect::None);
        state.dispatch(Action::OpenSettings);
        state.dispatch_settings(SettingsAction::HoconUsageLenses(true));
        assert!(!state.appearance().hocon_usage_lenses);
        assert_eq!(
            state.dispatch_settings(SettingsAction::Ok),
            Effect::AppearanceChanged
        );
        assert!(state.appearance().hocon_usage_lenses);
    }

    #[test]
    fn extension_settings_cancel_apply_and_show_pending_restart() {
        let mut state = Presentation::default();
        state.settings.extensions = vec![InstalledExtension {
            id: "org.example.demo".to_owned(),
            target: "plugins/ExamplePlugin/config.yml".to_owned(),
            active: true,
            managed: None,
        }];
        state.open_settings();
        state.dispatch_settings(SettingsAction::Search("exampleplugin".to_owned()));
        let model = state.settings_model().unwrap();
        assert_eq!(model.page, Some(SettingsPage::Extensions));
        assert!(model.extensions[0].active);
        assert!(model.extension_draft.is_enabled("org.example.demo"));
        state.dispatch_settings(SettingsAction::ExtensionEnabled {
            id: "org.example.demo".to_owned(),
            enabled: false,
        });
        assert!(state.settings_model().unwrap().dirty);
        assert!(state.settings_model().unwrap().extensions_restart_required);
        assert!(
            state
                .settings
                .disabled_extensions
                .is_enabled("org.example.demo")
        );
        state.dispatch_settings(SettingsAction::Cancel);
        assert!(
            state
                .settings
                .disabled_extensions
                .is_enabled("org.example.demo")
        );
        state.open_settings();
        state.dispatch_settings(SettingsAction::Page(SettingsPage::Extensions));
        state.dispatch_settings(SettingsAction::ExtensionEnabled {
            id: "org.example.demo".to_owned(),
            enabled: false,
        });
        assert!(matches!(
            state.dispatch_settings(SettingsAction::Apply),
            Effect::Changed
        ));
        let model = state.settings_model().unwrap();
        assert!(!model.dirty);
        assert!(model.extensions[0].active);
        assert!(model.extensions_restart_required);
        let snapshot = state.session_snapshot(Default::default());
        assert!(!snapshot.disabled_extensions.is_enabled("org.example.demo"));
        state.dispatch_settings(SettingsAction::ExtensionEnabled {
            id: "org.example.demo".to_owned(),
            enabled: true,
        });
        state.dispatch_settings(SettingsAction::Cancel);
        assert!(
            !state
                .settings
                .disabled_extensions
                .is_enabled("org.example.demo")
        );
    }

    #[test]
    fn settings_geometry_is_saved_independently_of_the_cancelled_draft() {
        let mut state = Presentation::demo(Localization::russian());
        let size = SettingsWindowSize::from_points([1024, 600]).unwrap();
        let position = SettingsWindowPosition::from_basis_points([Some(7000), Some(2000)]).unwrap();
        let sidebar = SettingsSidebarWidth::from_points(262).unwrap();
        state.dispatch(Action::OpenSettings);
        let revision = state.session_revision();
        assert_eq!(
            state.dispatch_settings(SettingsAction::WindowGeometry { size, position }),
            Effect::Changed
        );
        assert_ne!(state.session_revision(), revision);
        let revision = state.session_revision();
        assert_eq!(
            state.dispatch_settings(SettingsAction::WindowGeometry { size, position }),
            Effect::None
        );
        assert_eq!(state.session_revision(), revision);
        assert_eq!(
            state.dispatch_settings(SettingsAction::ResizeSidebar(sidebar)),
            Effect::Changed
        );
        assert_ne!(state.session_revision(), revision);
        let revision = state.session_revision();
        assert_eq!(
            state.dispatch_settings(SettingsAction::ResizeSidebar(sidebar)),
            Effect::None
        );
        let model = state.settings_model().unwrap();
        assert_eq!(model.window_size, size);
        assert_eq!(model.window_position, position);
        assert_eq!(model.sidebar_width, Some(sidebar));
        assert!(!model.dirty);
        state.dispatch_settings(SettingsAction::Page(SettingsPage::Keymap));
        assert_eq!(state.settings_model().unwrap().window_size, size);
        state.dispatch_settings(SettingsAction::InterfaceFont(InterfaceFont::UbuntuLight));
        state.dispatch_settings(SettingsAction::Cancel);
        assert_eq!(state.session_revision(), revision);
        assert_eq!(state.appearance().interface_font, InterfaceFont::Inter);

        let snapshot = state.session_snapshot(Default::default());
        let mut restored = Presentation::demo(Localization::russian());
        restored.load_session(snapshot);
        let snapshot = restored.session_snapshot(Default::default());
        assert_eq!(snapshot.settings_window_size, size);
        assert_eq!(snapshot.settings_window_position, position);
        assert_eq!(snapshot.settings_sidebar_width, Some(sidebar));
    }

    #[test]
    fn settings_draft_search_apply_cancel_and_session_roundtrip() {
        let mut state = Presentation::demo(Localization::russian());
        let initial = state.appearance();
        let revision = state.session_revision();
        assert_eq!(state.dispatch(Action::OpenSettings), Effect::Changed);
        assert!(state.settings_model().unwrap().matches_appearance);
        assert_eq!(state.dispatch(Action::FocusEditor), Effect::None);
        assert_eq!(
            state.dispatch_settings(SettingsAction::Search("яЗыК".into())),
            Effect::Changed
        );
        assert!(state.settings_model().unwrap().matches_appearance);
        state.dispatch_settings(SettingsAction::Search("no such page".into()));
        assert!(!state.settings_model().unwrap().matches_appearance);
        state.dispatch_settings(SettingsAction::InterfaceFont(InterfaceFont::UbuntuLight));
        assert_eq!(state.appearance(), initial);
        assert!(state.settings_model().unwrap().dirty);
        assert_eq!(state.dispatch(Action::Escape), Effect::Changed);
        assert!(state.settings_model().is_none());
        assert_eq!(state.appearance(), initial);
        assert_eq!(state.session_revision(), revision);
        state.dispatch(Action::OpenSettings);
        state.dispatch_settings(SettingsAction::Scale(AppearanceScale::Percent125));
        state.dispatch_settings(SettingsAction::MonoFont(MonoFont::Hack));
        state.dispatch_settings(SettingsAction::EditorScale(AppearanceScale::Percent150));
        assert!(initial.group_numeric_literals);
        state.dispatch_settings(SettingsAction::GroupNumericLiterals(false));
        assert!(state.appearance().group_numeric_literals);
        assert_eq!(
            state.dispatch_settings(SettingsAction::Apply),
            Effect::AppearanceChanged
        );
        assert!(!state.settings_model().unwrap().dirty);
        assert_eq!(state.appearance().mono_font, MonoFont::Hack);
        assert_eq!(state.appearance().editor_scale, AppearanceScale::Percent150);
        assert!(!state.appearance().group_numeric_literals);
        let snapshot = state.session_snapshot(Default::default());
        let encoded = serde_json::to_string(&snapshot).unwrap();
        let decoded: crate::domain::session::SessionState = serde_json::from_str(&encoded).unwrap();
        let mut restored = Presentation::new(Localization::russian());
        restored.load_session(decoded);
        assert_eq!(restored.appearance(), state.appearance());
        state.dispatch_settings(SettingsAction::Scale(AppearanceScale::Percent90));
        state.dispatch_settings(SettingsAction::Cancel);
        assert_eq!(state.appearance().scale, AppearanceScale::Percent125);
    }

    #[test]
    fn color_page_is_searchable_and_only_applied_preference_is_persisted() {
        let mut state = Presentation::demo(Localization::russian());
        let revision = state.session_revision();
        assert_eq!(
            *state.color_preview_settings(),
            ColorPreviewSettings::default()
        );
        assert_eq!(state.dispatch(Action::OpenSettings), Effect::Changed);
        assert_eq!(
            state.settings_model().unwrap().page,
            Some(SettingsPage::Appearance)
        );
        state.dispatch_settings(SettingsAction::Search("ПАРСЕР цветов".into()));
        let model = state.settings_model().unwrap();
        assert_eq!(model.page, Some(SettingsPage::ColorPreview));
        assert!(model.matches_color_preview && !model.matches_appearance);
        state.dispatch_settings(SettingsAction::Search("анимация обфускации".into()));
        let model = state.settings_model().unwrap();
        assert_eq!(model.page, Some(SettingsPage::ColorPreview));
        assert!(model.matches_color_preview && !model.matches_appearance);
        state.dispatch_settings(SettingsAction::Search("ПОДЛОЖКИ строк списка".into()));
        let model = state.settings_model().unwrap();
        assert_eq!(model.page, Some(SettingsPage::ColorPreview));
        assert!(model.matches_color_preview && !model.matches_appearance);
        state.dispatch_settings(SettingsAction::ColorPreviewEnabled(true));
        state.dispatch_settings(SettingsAction::ColorPreviewFont(
            ColorPreviewFont::Minecraft,
        ));
        state.dispatch_settings(SettingsAction::ColorPreviewPlainValues(true));
        state.dispatch_settings(SettingsAction::ColorPreviewGroupListRows(false));
        state.dispatch_settings(SettingsAction::ColorPreviewAnimateObfuscatedText(false));
        assert!(state.settings_model().unwrap().dirty);
        assert_eq!(
            *state.color_preview_settings(),
            ColorPreviewSettings::default()
        );
        assert_eq!(state.session_revision(), revision);
        assert_eq!(
            state.dispatch_settings(SettingsAction::Cancel),
            Effect::Changed
        );
        assert_eq!(state.session_revision(), revision);

        state.dispatch(Action::OpenSettings);
        state.dispatch_settings(SettingsAction::Page(SettingsPage::ColorPreview));
        state.dispatch_settings(SettingsAction::ColorPreviewEnabled(true));
        state.dispatch_settings(SettingsAction::ColorPreviewFont(
            ColorPreviewFont::Minecraft,
        ));
        state.dispatch_settings(SettingsAction::ColorPreviewPlainValues(true));
        state.dispatch_settings(SettingsAction::ColorPreviewGroupListRows(false));
        state.dispatch_settings(SettingsAction::ColorPreviewAnimateObfuscatedText(false));
        assert_eq!(
            state.dispatch_settings(SettingsAction::Apply),
            Effect::AppearanceChanged
        );
        assert_eq!(
            state.settings_model().unwrap().page,
            Some(SettingsPage::ColorPreview)
        );
        assert!(!state.settings_model().unwrap().dirty);
        let expected = ColorPreviewSettings {
            enabled: true,
            plain_values: true,
            group_list_rows: false,
            animate_obfuscated_text: false,
            font: ColorPreviewFont::Minecraft,
        };
        assert_eq!(state.color_preview_settings(), &expected);
        let snapshot = state.session_snapshot(Default::default());
        assert_eq!(snapshot.color_preview, expected);
        let mut restored = Presentation::new(Localization::russian());
        restored.load_session(snapshot);
        assert_eq!(restored.color_preview_settings(), &expected);
    }

    #[test]
    fn keymap_applies_only_the_settings_draft_and_survives_session_restore() {
        use msstudio_projects::keymap::{KeyCode, Modifiers, Stroke};

        let mut state = Presentation::demo(Localization::russian());
        let action = ActionId::ExpandSelection;
        let platform = Platform::Other;
        let binding = Binding::Stroke(Stroke {
            key: KeyCode::F8,
            modifiers: Modifiers::CTRL,
        });
        let initial = state.session_revision();
        state.dispatch(Action::OpenSettings);
        state.dispatch_settings(SettingsAction::Page(SettingsPage::Keymap));
        state.dispatch_settings(SettingsAction::KeymapAssign {
            action,
            platform,
            binding,
        });
        let draft = state.settings_model().unwrap();
        assert_eq!(draft.page, Some(SettingsPage::Keymap));
        assert!(draft.dirty);
        assert_eq!(draft.keymap_draft.bindings(action, platform), &[binding]);
        assert_eq!(
            state.keymap().bindings(action, platform),
            action.defaults(platform)
        );
        assert_eq!(state.session_revision(), initial);
        state.dispatch_settings(SettingsAction::Cancel);
        assert_eq!(
            state.keymap().bindings(action, platform),
            action.defaults(platform)
        );

        state.dispatch(Action::OpenSettings);
        state.dispatch_settings(SettingsAction::KeymapAssign {
            action,
            platform,
            binding,
        });
        assert_eq!(
            state.dispatch_settings(SettingsAction::Apply),
            Effect::Changed
        );
        assert!(!state.settings_model().unwrap().dirty);
        assert_eq!(state.keymap().bindings(action, platform), &[binding]);
        assert_ne!(state.session_revision(), initial);
        state.dispatch_settings(SettingsAction::KeymapUnbind { action, platform });
        state.dispatch_settings(SettingsAction::Cancel);
        assert_eq!(state.keymap().bindings(action, platform), &[binding]);

        let snapshot = state.session_snapshot(Default::default());
        let mut restored = Presentation::new(Localization::russian());
        restored.load_session(snapshot);
        assert_eq!(restored.keymap().bindings(action, platform), &[binding]);
    }

    #[test]
    fn opened_settings_cannot_download_a_font_for_stale_build_metadata() {
        let mut state = Presentation::demo(Localization::russian());
        state.dispatch(Action::OpenSettings);
        state.dispatch_settings(SettingsAction::ColorPreviewFont(
            ColorPreviewFont::Minecraft,
        ));
        assert!(
            state.set_color_preview_resource(Some("1.21.4"), ColorPreviewResourceStatus::Cached)
        );
        assert_eq!(
            state.dispatch_settings(SettingsAction::DownloadMinecraftFonts),
            Effect::None
        );
        assert_eq!(
            state.settings_model().unwrap().minecraft_font_status,
            ColorPreviewResourceStatus::Cached
        );
        assert!(!state.color_preview_settings().enabled);
    }

    #[test]
    fn custom_file_result_is_bound_to_dialog_and_changes_only_the_draft() {
        let mut state = Presentation::demo(Localization::russian());
        state.dispatch(Action::OpenSettings);
        let Effect::ChooseColorPreviewFont(first) =
            state.dispatch_settings(SettingsAction::ChooseColorPreviewFont)
        else {
            panic!("не запрошен выбор файла");
        };
        assert!(state.settings_model().unwrap().choosing_custom_font);
        assert_eq!(
            state.dispatch_settings(SettingsAction::ChooseColorPreviewFont),
            Effect::None
        );
        state.dispatch_settings(SettingsAction::Cancel);
        state.dispatch(Action::OpenSettings);
        let Effect::ChooseColorPreviewFont(second) =
            state.dispatch_settings(SettingsAction::ChooseColorPreviewFont)
        else {
            panic!("не запрошен выбор файла");
        };
        let font = std::env::temp_dir().join("Шрифт.OTF");
        assert!(!state.complete_color_preview_font(first, Ok(Some(font.clone()))));
        assert!(state.complete_color_preview_font(second, Ok(Some(PathBuf::from("relative.ttf")))));
        assert!(state.settings_model().unwrap().custom_font_error);
        assert!(!state.settings_model().unwrap().dirty);
        let Effect::ChooseColorPreviewFont(third) =
            state.dispatch_settings(SettingsAction::ChooseColorPreviewFont)
        else {
            panic!("не запрошен выбор файла");
        };
        assert!(state.complete_color_preview_font(third, Ok(Some(font.clone()))));
        assert_eq!(
            state.settings_model().unwrap().color_draft.font,
            ColorPreviewFont::Custom(font.clone())
        );
        assert_eq!(state.color_preview_settings().font, ColorPreviewFont::Ide);
        assert_eq!(
            state.dispatch_settings(SettingsAction::Ok),
            Effect::AppearanceChanged
        );
        assert!(state.settings_model().is_none());
        assert_eq!(
            state.color_preview_settings().font,
            ColorPreviewFont::Custom(font)
        );
    }
}
