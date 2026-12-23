use eframe::egui::{Context, Key as KeyboardKey, Modifiers, Ui, ViewportCommand};

use crate::{
    localization::{Key, Localization},
    presentation::{
        Action, Effect, FocusTarget, PanelId, Presentation, SwitchMovement, WorkbenchModel,
    },
    theme::{ISLAND_DARK, Palette},
    workspace::TreeMovement,
};

mod chrome;
mod editor;
mod icons;
mod layout;
mod project;
mod switcher;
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

    fn shortcuts(&self, context: &Context, model: &WorkbenchModel, actions: &mut Vec<Action>) {
        // Контекстные popup egui обрабатывают свой Escape и навигацию самостоятельно.
        if eframe::egui::Popup::is_any_open(context) {
            return;
        }
        context.input_mut(|input| {
            let mods = input.modifiers;
            if model.switcher.is_some() {
                if input.consume_key(mods, KeyboardKey::Escape) {
                    actions.push(Action::Escape);
                } else if !mods.ctrl || input.consume_key(mods, KeyboardKey::Enter) {
                    // Switcher подтверждает выбранный пункт на отпускании Ctrl, не на Tab.
                    actions.push(Action::ConfirmSwitcher);
                } else {
                    for (modifier, key, action) in [
                        (
                            Modifiers::CTRL | Modifiers::SHIFT,
                            KeyboardKey::Tab,
                            Action::MoveSwitcher(SwitchMovement::Previous),
                        ),
                        (
                            Modifiers::CTRL,
                            KeyboardKey::Tab,
                            Action::MoveSwitcher(SwitchMovement::Next),
                        ),
                        (
                            mods,
                            KeyboardKey::ArrowUp,
                            Action::MoveSwitcher(SwitchMovement::Up),
                        ),
                        (
                            mods,
                            KeyboardKey::ArrowDown,
                            Action::MoveSwitcher(SwitchMovement::Down),
                        ),
                        (
                            mods,
                            KeyboardKey::ArrowLeft,
                            Action::MoveSwitcher(SwitchMovement::Left),
                        ),
                        (
                            mods,
                            KeyboardKey::ArrowRight,
                            Action::MoveSwitcher(SwitchMovement::Right),
                        ),
                    ] {
                        if input.consume_key(modifier, key) {
                            actions.push(action);
                        }
                    }
                }
                return;
            }

            // Сначала специфичные комбинации: matches_logically игнорирует лишние Shift/Alt.
            for (modifier, key, action) in [
                (
                    Modifiers::CTRL | Modifiers::SHIFT,
                    KeyboardKey::F12,
                    Action::ToggleAllPanels,
                ),
                (
                    Modifiers::SHIFT,
                    KeyboardKey::Escape,
                    Action::HideActivePanel,
                ),
                (
                    Modifiers::CTRL | Modifiers::SHIFT,
                    KeyboardKey::Tab,
                    Action::ShowSwitcher(false),
                ),
                (
                    Modifiers::CTRL,
                    KeyboardKey::Tab,
                    Action::ShowSwitcher(true),
                ),
                (
                    Modifiers::ALT,
                    KeyboardKey::Num1,
                    Action::ActivatePanel(PanelId::Project),
                ),
                (
                    Modifiers::ALT,
                    KeyboardKey::F12,
                    Action::ActivatePanel(PanelId::Terminal),
                ),
                (
                    Modifiers::CTRL,
                    KeyboardKey::F4,
                    Action::CloseFocusedContent,
                ),
                (Modifiers::ALT, KeyboardKey::ArrowLeft, Action::PreviousFile),
                (Modifiers::ALT, KeyboardKey::ArrowRight, Action::NextFile),
                (Modifiers::NONE, KeyboardKey::Escape, Action::Escape),
            ] {
                if input.consume_key(modifier, key) {
                    actions.push(action);
                }
            }

            if model.focus == FocusTarget::Panel(PanelId::Project)
                && mods == Modifiers::NONE
                && model.menu.is_none()
            {
                for (key, action) in [
                    (KeyboardKey::Enter, Action::ActivateSelectedTreeNode),
                    (
                        KeyboardKey::ArrowUp,
                        Action::MoveTreeSelection(TreeMovement::Previous),
                    ),
                    (
                        KeyboardKey::ArrowDown,
                        Action::MoveTreeSelection(TreeMovement::Next),
                    ),
                    (
                        KeyboardKey::ArrowLeft,
                        Action::MoveTreeSelection(TreeMovement::Left),
                    ),
                    (
                        KeyboardKey::ArrowRight,
                        Action::MoveTreeSelection(TreeMovement::Right),
                    ),
                    (
                        KeyboardKey::Home,
                        Action::MoveTreeSelection(TreeMovement::First),
                    ),
                    (
                        KeyboardKey::End,
                        Action::MoveTreeSelection(TreeMovement::Last),
                    ),
                ] {
                    if input.consume_key(Modifiers::NONE, key) {
                        actions.push(action);
                    }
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
        self.shortcuts(ui.ctx(), &model, &mut actions);
        let shortcut_count = actions.len();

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
            self.details_panel(ui, rect, panel, &mut actions);
        }
        if let (Some(rect), Some(panel)) = (layout.terminal, &model.terminal) {
            island(ui, rect, self.palette);
            self.console(ui, rect, panel, &mut actions);
        }
        self.status_bar(ui, layout.status, &model.status, &mut actions);
        if let Some(menu) = &model.menu {
            self.main_menu(ui, layout.toolbar.left_bottom(), menu, &mut actions);
        }
        if let Some(switcher) = &model.switcher {
            // В модальном Switcher фон виден, но не отправляет действия.
            actions.truncate(shortcut_count);
            self.switcher_popup(ui, layout.window, switcher, &mut actions);
        } else {
            self.panel_dividers(ui, &layout, &mut actions);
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
    use eframe::egui::{Event, FullOutput, PointerButton, RawInput, Rect, pos2};

    use crate::{
        presentation::{SwitchTarget, TreeItem},
        theme::metrics,
        workspace::{FileId, TreeId},
    };

    use super::*;

    const SCREEN: eframe::egui::Vec2 = eframe::egui::vec2(1180., 760.);

    fn frame(
        context: &Context,
        studio: &mut Studio,
        mut events: Vec<Event>,
        modifiers: Modifiers,
    ) -> FullOutput {
        events.insert(0, Event::ModifiersChanged(modifiers));
        context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), SCREEN)),
                events,
                ..Default::default()
            },
            |ui| studio.workbench(ui),
        )
    }

    fn flush(context: &Context, studio: &mut Studio) {
        frame(context, studio, Vec::new(), Modifiers::NONE).drop_without_applying_deltas();
    }

    fn pointer(
        context: &Context,
        studio: &mut Studio,
        position: eframe::egui::Pos2,
        button: PointerButton,
        modifiers: Modifiers,
    ) {
        frame(
            context,
            studio,
            vec![Event::PointerMoved(position)],
            modifiers,
        )
        .drop_without_applying_deltas();
        for pressed in [true, false] {
            frame(
                context,
                studio,
                vec![Event::PointerButton {
                    pos: position,
                    button,
                    pressed,
                    modifiers,
                }],
                modifiers,
            )
            .drop_without_applying_deltas();
        }
        frame(context, studio, Vec::new(), modifiers).drop_without_applying_deltas();
    }

    fn click(context: &Context, studio: &mut Studio, position: eframe::egui::Pos2) {
        pointer(
            context,
            studio,
            position,
            PointerButton::Primary,
            Modifiers::NONE,
        );
    }

    fn key(context: &Context, studio: &mut Studio, key: KeyboardKey, modifiers: Modifiers) {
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
                modifiers,
            )
            .drop_without_applying_deltas();
        }
    }

    fn press(context: &Context, studio: &mut Studio, key_value: KeyboardKey, modifiers: Modifiers) {
        key(context, studio, key_value, modifiers);
        flush(context, studio);
    }

    fn document(studio: &Studio) -> Option<FileId> {
        studio
            .presentation
            .model()
            .editor
            .document
            .map(|doc| doc.id)
    }

    fn layout(studio: &Studio) -> WorkbenchLayout {
        WorkbenchLayout::new(
            Rect::from_min_size(pos2(0., 0.), SCREEN),
            &studio.presentation.model(),
        )
    }

    #[test]
    fn egui_tree_click_selects_double_click_opens_and_disclosure_only_folds() {
        let context = Context::default();
        let mut studio = Studio::new(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        let project = layout(&studio).project.unwrap();
        let selected = pos2(
            project.left() + 130.,
            project.top() + metrics::PANE_HEADER_HEIGHT + 4. + metrics::TREE_ROW_HEIGHT * 6.5,
        );
        // В начальном дереве командный файл — седьмая видимая строка.
        click(&context, &mut studio, selected);
        assert_eq!(document(&studio), Some(FileId::Plugin));
        assert!(
            studio
                .presentation
                .model()
                .project
                .unwrap()
                .rows
                .iter()
                .any(|row| row.id == TreeId::File(FileId::Commands) && row.selected)
        );
        click(&context, &mut studio, selected);
        assert_eq!(document(&studio), Some(FileId::Commands));
        let root_disclosure = pos2(
            project.left() + 16.,
            project.top() + metrics::PANE_HEADER_HEIGHT + 4. + metrics::TREE_ROW_HEIGHT * 0.5,
        );
        click(&context, &mut studio, root_disclosure);
        assert!(matches!(
            studio.presentation.model().project.unwrap().rows[0].item,
            TreeItem::Folder {
                expanded: false,
                ..
            }
        ));
        assert_eq!(document(&studio), Some(FileId::Commands));
    }

    #[test]
    fn egui_shortcuts_focus_hide_restore_and_confirm_switcher() {
        let context = Context::default();
        let mut studio = Studio::new(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        // Видимая панель без фокуса сначала активируется клавиатурой.
        press(&context, &mut studio, KeyboardKey::Num1, Modifiers::ALT);
        assert_eq!(
            studio.presentation.model().focus,
            FocusTarget::Panel(PanelId::Project)
        );
        press(
            &context,
            &mut studio,
            KeyboardKey::ArrowDown,
            Modifiers::NONE,
        );
        assert_eq!(document(&studio), Some(FileId::Plugin));
        press(&context, &mut studio, KeyboardKey::Enter, Modifiers::NONE);
        assert_eq!(document(&studio), Some(FileId::Commands));
        assert_eq!(studio.presentation.model().focus, FocusTarget::Editor);

        key(&context, &mut studio, KeyboardKey::Tab, Modifiers::CTRL);
        let model = studio.presentation.model();
        assert_eq!(model.editor.document.unwrap().id, FileId::Commands);
        assert!(
            model
                .switcher
                .unwrap()
                .files
                .iter()
                .any(|entry| entry.selected && entry.target == SwitchTarget::File(FileId::Plugin))
        );
        key(&context, &mut studio, KeyboardKey::Escape, Modifiers::CTRL);
        flush(&context, &mut studio);
        assert_eq!(document(&studio), Some(FileId::Commands));
        key(&context, &mut studio, KeyboardKey::Tab, Modifiers::CTRL);
        flush(&context, &mut studio);
        assert_eq!(document(&studio), Some(FileId::Plugin));
        // Ctrl+W is not a close-tab shortcut; Ctrl+F4 is.
        let tabs = studio.presentation.model().editor.tabs.len();
        press(&context, &mut studio, KeyboardKey::W, Modifiers::CTRL);
        assert_eq!(studio.presentation.model().editor.tabs.len(), tabs);
        press(&context, &mut studio, KeyboardKey::F4, Modifiers::CTRL);
        assert_eq!(studio.presentation.model().editor.tabs.len(), tabs - 1);

        press(
            &context,
            &mut studio,
            KeyboardKey::F12,
            Modifiers::CTRL | Modifiers::SHIFT,
        );
        assert!(studio.presentation.model().project.is_none());
        assert!(studio.presentation.model().terminal.is_none());
        press(
            &context,
            &mut studio,
            KeyboardKey::F12,
            Modifiers::CTRL | Modifiers::SHIFT,
        );
        assert!(studio.presentation.model().project.is_some());
        assert!(studio.presentation.model().terminal.is_some());
    }

    #[test]
    fn egui_close_focused_panel_preserves_open_editor_tabs() {
        let context = Context::default();
        let mut studio = Studio::new(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        press(&context, &mut studio, KeyboardKey::Num1, Modifiers::ALT);
        let count = studio.presentation.model().editor.tabs.len();
        press(&context, &mut studio, KeyboardKey::F4, Modifiers::CTRL);
        assert!(studio.presentation.model().project.is_none());
        assert_eq!(studio.presentation.model().editor.tabs.len(), count);
    }

    #[test]
    fn egui_middle_click_closes_inactive_tab_without_selecting_it() {
        let context = Context::default();
        let mut studio = Studio::new(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        press(
            &context,
            &mut studio,
            KeyboardKey::ArrowRight,
            Modifiers::ALT,
        );
        assert_eq!(document(&studio), Some(FileId::PluginDescriptor));
        let editor = layout(&studio).editor;
        let pos = pos2(
            editor.left() + 30.,
            editor.top() + metrics::PANE_HEADER_HEIGHT * 0.5,
        );
        pointer(
            &context,
            &mut studio,
            pos,
            PointerButton::Middle,
            Modifiers::NONE,
        );
        assert_eq!(document(&studio), Some(FileId::PluginDescriptor));
        assert!(
            !studio
                .presentation
                .model()
                .editor
                .tabs
                .iter()
                .any(|tab| tab.id == FileId::Plugin)
        );
    }

    #[test]
    fn egui_mouse_rail_toggles_unfocused_panel_and_header_actions_use_dispatcher() {
        let context = Context::default();
        let mut studio = Studio::new(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        let stripe = layout(&studio).left_rail;
        let pos = pos2(stripe.center().x, stripe.top() + 20.);
        click(&context, &mut studio, pos);
        assert!(studio.presentation.model().project.is_none());
        click(&context, &mut studio, pos);
        assert!(studio.presentation.model().project.is_some());
        assert_eq!(
            studio.presentation.model().focus,
            FocusTarget::Panel(PanelId::Project)
        );
        press(&context, &mut studio, KeyboardKey::Escape, Modifiers::NONE);
        assert_eq!(studio.presentation.model().focus, FocusTarget::Editor);
        press(&context, &mut studio, KeyboardKey::Escape, Modifiers::SHIFT);
        assert!(studio.presentation.model().project.is_none());
    }
}
