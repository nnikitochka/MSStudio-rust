use crate::{
    color_workbench::{Action as ColorsAction, Model, Outcome, Workbench},
    localization::Key,
};

use super::{Action, Control, Effect, FocusTarget, Icon, PanelId, Presentation};

pub struct ColorsModel {
    pub active: bool,
    pub content: Model,
    pub focus: Action,
    pub maximize: Action,
    pub hide: Control,
}

impl Presentation {
    pub fn colors_visible(&self) -> bool {
        self.panel_visible(PanelId::Colors)
    }

    pub(super) fn refresh_colors(&mut self) {
        if self.panel_visible(PanelId::Colors) {
            self.colors
                .get_or_insert_with(|| Box::new(Workbench::new()))
                .ensure();
        } else if let Some(colors) = self.colors.as_mut() {
            colors.release_preview();
        }
    }

    pub(super) fn colors_model(&self) -> Option<ColorsModel> {
        if !self.panel_visible(PanelId::Colors) {
            return None;
        }
        Some(ColorsModel {
            active: self.focus == FocusTarget::Panel(PanelId::Colors),
            content: self.colors.as_ref()?.model(),
            focus: Action::FocusPanel(PanelId::Colors),
            maximize: Action::TogglePanelMaximized(PanelId::Colors),
            hide: Control::new(
                Key::ColorHide,
                Icon::HideToolWindow,
                Action::HidePanel(PanelId::Colors),
            ),
        })
    }

    pub fn dispatch_colors(&mut self, action: ColorsAction) -> Effect {
        if !self.panel_visible(PanelId::Colors) || self.project_busy() {
            return Effect::None;
        }
        let Some(colors) = self.colors.as_mut() else {
            return Effect::None;
        };
        match colors.dispatch(action) {
            Outcome::Unchanged => Effect::None,
            Outcome::Clipboard(text) => Effect::Clipboard(text),
            Outcome::Changed | Outcome::Error(_) => Effect::Changed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_bottom_tool_is_visible_and_color_draft_survives() {
        let mut state = Presentation::default();
        assert!(state.terminal_visible());
        assert!(state.colors.is_none());
        state.dispatch(Action::ActivatePanel(PanelId::Colors));
        assert!(!state.terminal_visible());
        let revision = state.colors_model().unwrap().content.revision;
        state.dispatch_colors(ColorsAction::Source {
            revision,
            text: "Ё-test".into(),
        });
        state.dispatch(Action::ActivatePanel(PanelId::Terminal));
        assert!(!state.panel_visible(PanelId::Colors));
        assert!(state.colors.as_ref().unwrap().model().result.is_none());
        state.dispatch(Action::ActivatePanel(PanelId::Colors));
        let content = state.colors_model().unwrap().content;
        assert_eq!(&*content.source, "Ё-test");
        assert!(content.result.is_some());
        assert!(!state.terminal_focus());
    }
    #[test]
    fn height_and_inert_legacy_data_restore_independently_of_terminal_size() {
        let mut state = Presentation::default();
        state.dispatch(Action::ResizePanel(PanelId::Terminal, 2700));
        state.dispatch(Action::ActivatePanel(PanelId::Colors));
        state.dispatch(Action::ResizePanel(PanelId::Colors, 6100));
        assert!(
            state
                .color_presets
                .insert(crate::domain::session::ColorPreset {
                    name: "Тест".into(),
                    payload: "старое содержимое".into()
                })
        );
        let snapshot = state.session_snapshot(Default::default());
        assert_eq!(snapshot.panels.colors.ratio, 6100);
        assert_eq!(snapshot.panels.terminal_size, 2700);
        assert_eq!(snapshot.color_presets.entries()[0].name, "Тест");

        let mut restored = Presentation::default();
        let _ = restored.load_session(snapshot);
        assert_eq!(restored.model().sizes.colors_ratio, 6100);
        assert_eq!(restored.color_presets.entries()[0].name, "Тест");
    }
}
