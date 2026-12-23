use eframe::egui::{Context, Key as KeyboardKey, Modifiers, Ui, ViewportCommand};

use crate::{
    localization::{Key, Localization},
    presentation::{Action, Effect, PanelId, Presentation},
    theme::{ISLAND_DARK, Palette},
};

mod chrome;
mod editor;
mod icons;
mod layout;
mod project;
mod tool_windows;
mod widgets;
mod window;

use layout::WorkbenchLayout;
use widgets::{color, configure_theme, island};

pub(crate) struct Studio {
    localization: Localization,
    presentation: Presentation,
    palette: &'static Palette,
    smoke: bool,
    empty_window: bool,
    diagnostics: bool,
}

impl Studio {
    pub(crate) fn new(
        context: &Context,
        localization: Localization,
        smoke: bool,
        empty_window: bool,
        diagnostics: bool,
    ) -> Self {
        configure_theme(context, &ISLAND_DARK);
        Self {
            localization,
            presentation: Presentation::default(),
            palette: &ISLAND_DARK,
            smoke,
            empty_window,
            diagnostics,
        }
    }

    fn shortcuts(&self, context: &Context, actions: &mut Vec<Action>) {
        context.input_mut(|input| {
            for (modifier, key, action) in [
                (
                    Modifiers::ALT,
                    KeyboardKey::Num1,
                    Action::TogglePanel(PanelId::Project),
                ),
                (
                    Modifiers::ALT,
                    KeyboardKey::F12,
                    Action::TogglePanel(PanelId::Terminal),
                ),
                (Modifiers::CTRL, KeyboardKey::W, Action::CloseActiveFile),
                (Modifiers::CTRL, KeyboardKey::Tab, Action::NextFile),
                (Modifiers::NONE, KeyboardKey::Escape, Action::CloseMenu),
            ] {
                if input.consume_key(modifier, key) {
                    actions.push(action);
                }
            }
        });
    }

    fn apply_actions(&mut self, context: &Context, actions: Vec<Action>) {
        let mut changed = false;
        for action in actions {
            match self.presentation.dispatch(action) {
                Effect::None => {}
                Effect::Changed => changed = true,
                Effect::Window(action) => window::apply_window_action(context, action),
            }
        }
        if changed {
            context.request_repaint();
        }
    }

    fn workbench(&mut self, ui: &mut Ui) {
        let model = self.presentation.model();
        let layout = WorkbenchLayout::new(ui.max_rect(), &model);
        let mut actions = Vec::new();
        self.shortcuts(ui.ctx(), &mut actions);

        self.toolbar(ui, layout.toolbar, &model.toolbar, &mut actions);
        self.rails(
            ui,
            layout.left_rail,
            layout.right_rail,
            &model.rails,
            &mut actions,
        );
        if let (Some(rect), Some(panel)) = (layout.project, &model.project) {
            island(ui, rect, self.palette);
            self.project_panel(ui, rect, panel, &mut actions);
        }
        island(ui, layout.editor, self.palette);
        self.editor(ui, layout.editor, &model.editor, &mut actions);
        if let (Some(rect), Some(panel)) = (layout.details, &model.details) {
            island(ui, rect, self.palette);
            self.details_panel(ui, rect, panel);
        }
        if let (Some(rect), Some(panel)) = (layout.terminal, &model.terminal) {
            island(ui, rect, self.palette);
            self.console(ui, rect, panel, &mut actions);
        }
        self.status_bar(ui, layout.status, &model.status);
        if let Some(menu) = &model.menu {
            self.main_menu(ui, layout.toolbar.left_bottom(), menu, &mut actions);
        }
        self.resize_window(ui, layout.window);
        self.apply_actions(ui.ctx(), actions);
    }
}

impl eframe::App for Studio {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        ui.painter()
            .rect_filled(ui.max_rect(), 0, color(self.palette.window));
        if !self.empty_window {
            self.workbench(ui);
        }

        // Только диагностические режимы запрашивают дополнительные кадры.
        if ui.ctx().current_pass_index() == 0 {
            let frame = ui.ctx().cumulative_frame_nr() + 1;
            if self.diagnostics && frame <= 8 {
                let rect = ui.max_rect();
                eprintln!(
                    "FRAME {} {}x{} scale={}",
                    frame,
                    rect.width(),
                    rect.height(),
                    ui.ctx().pixels_per_point()
                );
            }
            if self.smoke {
                if frame >= 2 {
                    println!("{}", self.localization.text(Key::FrameRendered));
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                } else {
                    ui.ctx().request_repaint();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, FullOutput, PointerButton, RawInput, Rect, pos2, vec2};

    use crate::{presentation::TreeItem, workspace::FileId};

    use super::*;

    fn frame(context: &Context, studio: &mut Studio, events: Vec<Event>) -> FullOutput {
        context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1180., 760.))),
                events,
                ..Default::default()
            },
            |ui| studio.workbench(ui),
        )
    }

    fn click(context: &Context, studio: &mut Studio, position: eframe::egui::Pos2) {
        frame(context, studio, vec![Event::PointerMoved(position)]).drop_without_applying_deltas();
        for pressed in [true, false] {
            frame(
                context,
                studio,
                vec![Event::PointerButton {
                    pos: position,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            )
            .drop_without_applying_deltas();
        }
        frame(context, studio, Vec::new()).drop_without_applying_deltas();
    }

    fn press(context: &Context, studio: &mut Studio, key: KeyboardKey, modifiers: Modifiers) {
        for pressed in [true, false] {
            frame(
                context,
                studio,
                vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                }],
            )
            .drop_without_applying_deltas();
        }
        frame(context, studio, Vec::new()).drop_without_applying_deltas();
    }

    #[test]
    fn egui_input_routes_to_presentation_actions() {
        let context = Context::default();
        let mut studio = Studio::new(&context, Localization::russian(), false, false, false);
        frame(&context, &mut studio, Vec::new()).drop_without_applying_deltas();

        // Кнопка дерева и меню используют те же состояния панелей, что и горячие клавиши.
        click(&context, &mut studio, pos2(21.5, 60.));
        assert!(!studio.presentation.model().project.is_some());
        click(&context, &mut studio, pos2(21.5, 60.));
        assert!(studio.presentation.model().project.is_some());
        click(&context, &mut studio, pos2(21., 20.));
        assert!(studio.presentation.model().menu.is_some());
        click(&context, &mut studio, pos2(90., 56.));
        assert!(!studio.presentation.model().menu.is_some());
        assert!(!studio.presentation.model().project.is_some());
        click(&context, &mut studio, pos2(21.5, 60.));
        assert!(studio.presentation.model().project.is_some());

        click(&context, &mut studio, pos2(130., 241.));
        assert_eq!(
            studio
                .presentation
                .model()
                .editor
                .document
                .as_ref()
                .map(|doc| doc.id),
            Some(FileId::Commands)
        );
        assert_eq!(studio.presentation.model().editor.tabs.len(), 4);
        click(&context, &mut studio, pos2(125., 97.));
        assert!(matches!(
            studio.presentation.model().project.unwrap().rows[0].item,
            TreeItem::Folder { expanded: false }
        ));
        assert_eq!(
            studio
                .presentation
                .model()
                .editor
                .document
                .as_ref()
                .map(|doc| doc.id),
            Some(FileId::Commands)
        );
    }

    #[test]
    fn egui_keyboard_shortcuts_route_to_tab_and_panel_actions() {
        let context = Context::default();
        let mut studio = Studio::new(&context, Localization::russian(), false, false, false);
        frame(&context, &mut studio, Vec::new()).drop_without_applying_deltas();
        press(&context, &mut studio, KeyboardKey::Tab, Modifiers::CTRL);
        assert_eq!(
            studio
                .presentation
                .model()
                .editor
                .document
                .as_ref()
                .map(|doc| doc.id),
            Some(FileId::PluginDescriptor)
        );
        press(&context, &mut studio, KeyboardKey::W, Modifiers::CTRL);
        assert_eq!(studio.presentation.model().editor.tabs.len(), 2);
        press(&context, &mut studio, KeyboardKey::F12, Modifiers::ALT);
        assert!(studio.presentation.model().terminal.is_none());
        press(&context, &mut studio, KeyboardKey::Num1, Modifiers::ALT);
        assert!(studio.presentation.model().project.is_none());
    }
}
