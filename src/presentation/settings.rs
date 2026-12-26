//! Настройки приложения: черновик, поиск и подтверждение отделены от UI.
use super::{Effect, Presentation};
use crate::localization::{Key, Localization};
use msstudio::appearance::{AppearanceScale, AppearanceSettings, InterfaceFont, MonoFont};

#[derive(Default)]
pub(super) struct SettingsState {
    pub(super) current: AppearanceSettings,
    dialog: Option<Dialog>,
}

struct Dialog {
    draft: AppearanceSettings,
    query: String,
    focus_search: bool,
}

pub(crate) struct SettingsModel<'a> {
    pub query: &'a str,
    pub draft: AppearanceSettings,
    pub dirty: bool,
    pub matches_appearance: bool,
    pub focus_search: bool,
}

pub(crate) enum SettingsAction {
    Search(String),
    SearchFocused,
    ResetSearch,
    InterfaceFont(InterfaceFont),
    MonoFont(MonoFont),
    Scale(AppearanceScale),
    EditorScale(AppearanceScale),
    Apply,
    Ok,
    Cancel,
}

fn matches(query: &str, localization: Localization) -> bool {
    let query = query.trim().to_lowercase();
    [
        Key::SettingsAppearance,
        Key::SettingsTheme,
        Key::SettingsLanguage,
        Key::SettingsInterfaceFont,
        Key::SettingsMonoFont,
        Key::SettingsScale,
        Key::SettingsEditorScale,
        Key::SettingsThemeValue,
        Key::SettingsLanguageValue,
        Key::SettingsInter,
        Key::SettingsUbuntu,
        Key::SettingsJetBrains,
        Key::SettingsHack,
    ]
    .into_iter()
    .any(|key| localization.text(key).to_lowercase().contains(&query))
}

impl Presentation {
    pub(crate) fn appearance(&self) -> AppearanceSettings {
        self.settings.current
    }

    pub(super) fn settings_open(&self) -> bool {
        self.settings.dialog.is_some()
    }

    pub(crate) fn can_open_settings(&self) -> bool {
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
            query: String::new(),
            focus_search: true,
        });
        Effect::Changed
    }

    pub(crate) fn settings_model(&self) -> Option<SettingsModel<'_>> {
        let dialog = self.settings.dialog.as_ref()?;
        Some(SettingsModel {
            query: &dialog.query,
            draft: dialog.draft,
            dirty: dialog.draft != self.settings.current,
            matches_appearance: matches(&dialog.query, self.localization),
            focus_search: dialog.focus_search,
        })
    }

    /// Global keyboard zoom commits only scale. Keep unrelated pending
    /// settings edits and the currently selected modal/search state intact.
    pub(crate) fn change_interface_scale(&mut self, scale: AppearanceScale) -> Effect {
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

    pub(crate) fn dispatch_settings(&mut self, action: SettingsAction) -> Effect {
        let Some(dialog) = &mut self.settings.dialog else {
            return Effect::None;
        };
        match action {
            SettingsAction::Cancel => {
                self.settings.dialog = None;
                Effect::Changed
            }
            SettingsAction::Apply | SettingsAction::Ok => {
                let close = matches!(action, SettingsAction::Ok);
                let changed = self.settings.current != dialog.draft;
                if changed {
                    self.settings.current = dialog.draft;
                    self.session_changed();
                }
                if close {
                    self.settings.dialog = None;
                }
                if changed {
                    Effect::AppearanceChanged
                } else if close {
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
        assert_eq!(
            state.dispatch_settings(SettingsAction::Apply),
            Effect::AppearanceChanged
        );
        assert!(!state.settings_model().unwrap().dirty);
        assert_eq!(state.appearance().mono_font, MonoFont::Hack);
        assert_eq!(state.appearance().editor_scale, AppearanceScale::Percent150);
        let snapshot = state.session_snapshot(Default::default());
        let encoded = serde_json::to_string(&snapshot).unwrap();
        let decoded: msstudio::session::SessionState = serde_json::from_str(&encoded).unwrap();
        let mut restored = Presentation::new(Localization::russian());
        restored.load_session(decoded);
        assert_eq!(restored.appearance(), state.appearance());
        state.dispatch_settings(SettingsAction::Scale(AppearanceScale::Percent90));
        state.dispatch_settings(SettingsAction::Cancel);
        assert_eq!(state.appearance().scale, AppearanceScale::Percent125);
    }
}
