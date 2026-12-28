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
    context.run_headless_ui(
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

#[test]
fn interface_zoom_respects_both_console_input_owners() {
    use eframe::egui::os::OperatingSystem;
    use msstudio::appearance::AppearanceScale;
    let context = Context::default();
    context.set_os(OperatingSystem::Nix);
    let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
    flush(&context, &mut studio);
    let primary = Modifiers::CTRL | Modifiers::COMMAND;
    for panel in [PanelId::Terminal, PanelId::Server] {
        let effect = studio.presentation.dispatch(Action::ActivatePanel(panel));
        studio.apply_effect(&context, effect);
        flush(&context, &mut studio);
        assert!(studio.presentation.console_focus());
        assert_eq!(studio.presentation.console_panel(), Some(panel));
        press(&context, &mut studio, KeyboardKey::Equals, primary);
        assert_eq!(
            studio.presentation.appearance().scale,
            AppearanceScale::Percent100
        );
    }
    let effect = studio.presentation.dispatch(Action::FocusEditor);
    studio.apply_effect(&context, effect);
    flush(&context, &mut studio);
    press(&context, &mut studio, KeyboardKey::Equals, primary);
    assert_eq!(
        studio.presentation.appearance().scale,
        AppearanceScale::Percent110
    );
}

#[test]
fn interface_zoom_keys_update_settings_session_and_egui_together() {
    use crate::presentation::SettingsAction;
    use eframe::egui::os::OperatingSystem;
    use msstudio::appearance::{AppearanceScale, MonoFont};
    for os in [
        OperatingSystem::Windows,
        OperatingSystem::Nix,
        OperatingSystem::Mac,
    ] {
        let context = Context::default();
        context.set_os(os);
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let primary = if os == OperatingSystem::Mac {
            Modifiers::MAC_CMD | Modifiers::COMMAND
        } else {
            Modifiers::CTRL | Modifiers::COMMAND
        };
        let check = |studio: &Studio, scale: AppearanceScale| {
            assert_eq!(studio.presentation.appearance().scale, scale);
            assert!((context.zoom_factor() - f32::from(scale.percent()) / 100.).abs() < 0.001);
            if let Some(model) = studio.presentation.settings_model() {
                assert_eq!(model.draft.scale, scale);
            }
        };
        flush(&context, &mut studio);
        assert!(!context.options(|options| options.zoom_with_keyboard));
        press(&context, &mut studio, KeyboardKey::Equals, primary);
        check(&studio, AppearanceScale::Percent110);
        let effect = studio.presentation.dispatch(Action::OpenSettings);
        studio.apply_effect(&context, effect);
        flush(&context, &mut studio);
        check(&studio, AppearanceScale::Percent110);
        let effect = studio
            .presentation
            .dispatch_settings(SettingsAction::MonoFont(MonoFont::Hack));
        studio.apply_effect(&context, effect);
        press(
            &context,
            &mut studio,
            KeyboardKey::Plus,
            primary | Modifiers::SHIFT,
        );
        check(&studio, AppearanceScale::Percent125);
        assert!(studio.presentation.settings_model().unwrap().dirty);
        assert_eq!(
            studio
                .presentation
                .settings_model()
                .unwrap()
                .draft
                .mono_font,
            MonoFont::Hack
        );
        assert_ne!(studio.presentation.appearance().mono_font, MonoFont::Hack);
        // AltGr/Option or a non-primary key must not change GUI zoom.
        press(
            &context,
            &mut studio,
            KeyboardKey::Equals,
            primary | Modifiers::ALT,
        );
        check(&studio, AppearanceScale::Percent125);
        press(&context, &mut studio, KeyboardKey::Minus, primary);
        check(&studio, AppearanceScale::Percent110);
        let effect = studio
            .presentation
            .dispatch_settings(SettingsAction::Cancel);
        studio.apply_effect(&context, effect);
        flush(&context, &mut studio);
        assert!(studio.presentation.settings_model().is_none());
        check(&studio, AppearanceScale::Percent110);
        studio.presentation.dispatch(Action::OpenSettings);
        flush(&context, &mut studio);
        check(&studio, AppearanceScale::Percent110);
        assert!(!studio.presentation.settings_model().unwrap().dirty);
        let snapshot = studio.presentation.session_snapshot(Default::default());
        let json = serde_json::to_string(&snapshot).unwrap();
        let mut restored = Presentation::new(Localization::russian());
        restored.load_session(serde_json::from_str::<SessionState>(&json).unwrap());
        assert_eq!(restored.appearance().scale, AppearanceScale::Percent110);
        press(&context, &mut studio, KeyboardKey::Num0, primary);
        check(&studio, AppearanceScale::Percent100);
        press(&context, &mut studio, KeyboardKey::Minus, primary);
        check(&studio, AppearanceScale::Percent90);
        let revision = studio.presentation.session_revision();
        press(&context, &mut studio, KeyboardKey::Minus, primary);
        check(&studio, AppearanceScale::Percent90);
        assert_eq!(studio.presentation.session_revision(), revision);
        for _ in 0..5 {
            press(&context, &mut studio, KeyboardKey::Equals, primary);
        }
        check(&studio, AppearanceScale::Percent150);
    }
}

fn shift_key(key: KeyboardKey, pressed: bool) -> [Event; 2] {
    let modifiers = if pressed {
        Modifiers::SHIFT
    } else {
        Modifiers::NONE
    };
    [
        Event::ModifiersChanged(modifiers),
        Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        },
    ]
}

#[test]
fn egui_double_shift_is_modal_and_preserves_input_in_the_same_batch() {
    let context = Context::default();
    let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
    flush(&context, &mut studio);
    let gesture = || {
        [
            (KeyboardKey::ShiftLeft, true),
            (KeyboardKey::ShiftLeft, false),
            (KeyboardKey::ShiftRight, true),
            (KeyboardKey::ShiftRight, false),
        ]
        .into_iter()
        .flat_map(|(key, pressed)| shift_key(key, pressed))
    };
    frame(
        &context,
        &mut studio,
        gesture()
            .chain([
                Event::Key {
                    key: KeyboardKey::S,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
                Event::Text("server.properties".into()),
            ])
            .collect(),
        Modifiers::NONE,
    )
    .drop_without_applying_deltas();
    let search = studio
        .presentation
        .search_model()
        .expect("search opened on release");
    assert_eq!(search.query, "server.properties");
    assert_eq!(search.rows.len(), 1);
    assert_eq!(document(&studio), Some(FileId::Plugin));
    press(&context, &mut studio, KeyboardKey::Enter, Modifiers::NONE);
    assert!(studio.presentation.search_model().is_none());
    assert_eq!(document(&studio), Some(FileId::ServerProperties));

    frame(
        &context,
        &mut studio,
        [Event::Key {
            key: KeyboardKey::S,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
        .into_iter()
        .chain(gesture())
        .collect(),
        Modifiers::NONE,
    )
    .drop_without_applying_deltas();
    // Не открываем во время набора Shift+буква.
    assert!(studio.presentation.search_model().is_none());
}

#[test]
fn egui_double_shift_restarts_after_expired_tap_in_editor_and_tree_not_terminal() {
    let context = Context::default();
    let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
    flush(&context, &mut studio);
    let mut time_ms = 1_000u64;
    for (focus, enabled) in [
        (Action::FocusEditor, true),
        (Action::ActivatePanel(PanelId::Project), true),
        (Action::ActivatePanel(PanelId::Terminal), false),
        (Action::FocusEditor, true),
    ] {
        // Меняем владельца ввода без запуска PTY внутри модельного теста.
        let _ = studio.presentation.dispatch(focus);
        time_ms += 1_000;
        for (at, key, down) in [
            (0, KeyboardKey::ShiftLeft, true),
            (30, KeyboardKey::ShiftLeft, false),
            (430, KeyboardKey::ShiftRight, true),
            (460, KeyboardKey::ShiftRight, false),
            (530, KeyboardKey::ShiftLeft, true),
            (560, KeyboardKey::ShiftLeft, false),
        ] {
            context
                .run_headless_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), SCREEN)),
                        time: Some((time_ms + at) as f64 / 1000.),
                        events: shift_key(key, down).into(),
                        ..Default::default()
                    },
                    |ui| studio.workbench(ui),
                )
                .drop_without_applying_deltas();
            assert_eq!(
                studio.presentation.search_model().is_some(),
                enabled && at == 560,
            );
        }
        if enabled {
            let _ = studio.presentation.dispatch(Action::Escape);
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn egui_double_shift_recovers_after_editor_cancels_ime_without_native_commit() {
    fn timed_frame(context: &Context, studio: &mut Studio, ms: u64, events: Vec<Event>) {
        context
            .run_headless_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), SCREEN)),
                    time: Some(ms as f64 / 1000.),
                    events,
                    ..Default::default()
                },
                |ui| studio.workbench(ui),
            )
            .drop_without_applying_deltas();
    }

    for via_click in [false, true] {
        let context = Context::default();
        let mut studio = Studio::with_state(
            &context,
            Localization::russian(),
            false,
            false,
            false,
            Presentation::editable_demo(Localization::russian()),
            ProjectIo::new(Err(msstudio::projects::ProjectError::StorageUnavailable)),
        );
        flush(&context, &mut studio);
        let area = layout(&studio).editor;
        let position = pos2(
            area.left() + 120.,
            area.top() + metrics::PANE_HEADER_HEIGHT + 45.,
        );
        click(&context, &mut studio, position);
        let doc = studio.presentation.model().editor.document.unwrap();
        assert!(doc.editable && doc.editor_buffer.is_some());
        let owner = editor::surface::widget_id(doc.epoch, doc.id, doc.generation);
        timed_frame(
            &context,
            &mut studio,
            1_000,
            vec![Event::Ime(eframe::egui::ImeEvent::Preedit {
                text: "かな".into(),
                active_range_chars: None,
            })],
        );
        assert!(editor::surface::composition_active(&context, owner));
        // Активная реальная композиция блокирует поиск и после 100 мс.
        for (ms, down) in [(1_200, true), (1_230, false), (1_260, true), (1_290, false)] {
            timed_frame(
                &context,
                &mut studio,
                ms,
                shift_key(KeyboardKey::ShiftLeft, down).into(),
            );
            assert!(studio.presentation.search_model().is_none());
        }
        // Backend не присылает Preedit("") / Commit(""), когда сам UI
        // уже отменил композицию (например, Ime::Disabled в egui-winit).
        for (ms, pressed) in [(1_350, true), (1_370, false)] {
            let event = if via_click {
                Event::PointerButton {
                    pos: position,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }
            } else {
                Event::Key {
                    key: KeyboardKey::Escape,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }
            };
            timed_frame(&context, &mut studio, ms, vec![event]);
        }
        assert!(!editor::surface::composition_active(&context, owner));
        for (ms, down) in [(1_600, true), (1_630, false), (1_660, true), (1_690, false)] {
            timed_frame(
                &context,
                &mut studio,
                ms,
                shift_key(KeyboardKey::ShiftRight, down).into(),
            );
            assert_eq!(studio.presentation.search_model().is_some(), ms == 1_690);
        }
    }
}

#[test]
fn egui_search_tabs_escape_outside_click_and_result_click() {
    use crate::presentation::SearchTab;

    let context = Context::default();
    let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
    flush(&context, &mut studio);
    let search_button = pos2(SCREEN.x - 175., 20.);
    click(&context, &mut studio, search_button);
    assert!(studio.presentation.search_model().is_some());
    press(&context, &mut studio, KeyboardKey::Tab, Modifiers::NONE);
    assert_eq!(
        studio.presentation.search_model().unwrap().tab,
        SearchTab::Files
    );
    press(&context, &mut studio, KeyboardKey::Tab, Modifiers::SHIFT);
    assert_eq!(
        studio.presentation.search_model().unwrap().tab,
        SearchTab::All
    );

    // Закрытие по клику на полосу окна не закрывает само приложение.
    click(&context, &mut studio, pos2(SCREEN.x - 20., 20.));
    assert!(studio.presentation.search_model().is_none());
    assert_eq!(document(&studio), Some(FileId::Plugin));

    click(&context, &mut studio, search_button);
    press(&context, &mut studio, KeyboardKey::Escape, Modifiers::NONE);
    assert!(studio.presentation.search_model().is_none());

    click(&context, &mut studio, search_button);
    frame(
        &context,
        &mut studio,
        vec![Event::Text("build.gradle".into())],
        Modifiers::NONE,
    )
    .drop_without_applying_deltas();
    flush(&context, &mut studio);
    let rows = studio.presentation.search_model().unwrap().rows;
    assert_eq!(rows.len(), 1);
    // Верхняя четверть окна, сразу под заголовком и полем ввода.
    click(&context, &mut studio, pos2(SCREEN.x * 0.5, 245.));
    assert_eq!(document(&studio), Some(FileId::BuildScript));
    assert!(studio.presentation.search_model().is_none());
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
    let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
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
fn tree_selection_keyboard_uses_press_modifiers_after_same_frame_release() {
    use crate::workspace::{TreePanel, TreeSelectionMode};
    let root = serde_json::from_str("1").unwrap();
    let context = Context::default();
    let event = |key, pressed, modifiers| Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    };
    let output = context.run_headless_ui(
        RawInput {
            events: vec![
                event(KeyboardKey::A, true, Modifiers::CTRL | Modifiers::COMMAND),
                event(KeyboardKey::A, false, Modifiers::NONE),
                event(KeyboardKey::ArrowDown, true, Modifiers::NONE),
                event(KeyboardKey::End, true, Modifiers::SHIFT),
                event(KeyboardKey::End, false, Modifiers::NONE),
                event(
                    KeyboardKey::ArrowUp,
                    true,
                    Modifiers::COMMAND | Modifiers::SHIFT,
                ),
                event(KeyboardKey::A, true, Modifiers::ALT),
            ],
            ..Default::default()
        },
        |ui| {
            ui.input_mut(|input| {
                let mut actions = Vec::new();
                collect_tree_selection_keys(
                    input,
                    (TreePanel::Plugins, Some(root), 3),
                    &mut actions,
                    &crate::ui::keymap::Bindings::default(),
                );
                assert_eq!(
                    actions,
                    [
                        Action::SelectAllTree(TreePanel::Plugins, root, 3),
                        Action::MoveTreeRange(
                            TreePanel::Plugins,
                            root,
                            3,
                            TreeMovement::Next,
                            TreeSelectionMode::Replace
                        ),
                        Action::MoveTreeRange(
                            TreePanel::Plugins,
                            root,
                            3,
                            TreeMovement::Last,
                            TreeSelectionMode::Range
                        ),
                        Action::MoveTreeRange(
                            TreePanel::Plugins,
                            root,
                            3,
                            TreeMovement::Previous,
                            TreeSelectionMode::Extend
                        ),
                    ]
                );
            });
        },
    );
    output.drop_without_applying_deltas();
}

#[test]
fn alt_one_consumes_only_adjacent_text_for_focus_shortcut() {
    let press = |modifiers| Event::Key {
        key: KeyboardKey::Num1,
        physical_key: Some(KeyboardKey::Num1),
        pressed: true,
        repeat: false,
        modifiers,
    };
    let text = || Event::Text("1".into());
    let paste = Event::Paste("1".into());
    let ime = Event::Ime(eframe::egui::ImeEvent::Commit("1".into()));
    let context = Context::default();
    let studio = Studio::demo(&context, Localization::russian(), false, false, false);
    let alt_gr = press(Modifiers::CTRL | Modifiers::ALT);
    let alt_shift = press(Modifiers::SHIFT | Modifiers::ALT);
    let output = context.run_headless_ui(
        RawInput {
            events: vec![
                text(),
                press(Modifiers::ALT),
                text(),
                text(),
                alt_gr.clone(),
                text(),
                alt_shift.clone(),
                text(),
                press(Modifiers::ALT),
                paste.clone(),
                text(),
                ime.clone(),
            ],
            ..Default::default()
        },
        |ui| {
            let mut actions = Vec::new();
            studio.shortcuts(ui.ctx(), &studio.presentation.model(), &mut actions);
            assert!(matches!(
                actions.as_slice(),
                [Action::ActivatePanel(PanelId::Project)]
            ));
            let mut events = ui.input(|input| input.events.clone());
            // egui вычисляет repeat из предыдущих прижатий того же Key.
            for event in &mut events {
                if let Event::Key { repeat, .. } = event {
                    *repeat = false;
                }
            }
            assert_eq!(
                events,
                vec![
                    text(),
                    text(),
                    alt_gr.clone(),
                    text(),
                    alt_shift.clone(),
                    text(),
                    paste.clone(),
                    text(),
                    ime.clone(),
                ]
            );
        },
    );
    output.drop_without_applying_deltas();
}

#[test]
fn tab_arrows_do_not_steal_mac_word_navigation() {
    use eframe::egui::os::OperatingSystem;

    let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
    for os in [
        OperatingSystem::Nix,
        OperatingSystem::Windows,
        OperatingSystem::Mac,
    ] {
        let context = Context::default();
        context.set_os(os);
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        let model = studio.presentation.model();
        let mac = os == OperatingSystem::Mac;
        for (key, modifiers, switch) in [
            (KeyboardKey::ArrowLeft, Modifiers::ALT, !mac),
            (
                KeyboardKey::ArrowRight,
                Modifiers::ALT | Modifiers::SHIFT,
                !mac,
            ),
            (KeyboardKey::ArrowRight, ctrl_shift, mac),
            (KeyboardKey::ArrowLeft, ctrl_shift | Modifiers::ALT, false),
            (
                KeyboardKey::ArrowRight,
                ctrl_shift | Modifiers::MAC_CMD,
                false,
            ),
        ] {
            let event = Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers,
            };
            context
                .run_headless_ui(
                    RawInput {
                        events: vec![event],
                        ..Default::default()
                    },
                    |ui| {
                        let mut actions = Vec::new();
                        studio.shortcuts(ui.ctx(), &model, &mut actions);
                        if switch {
                            assert!(matches!(
                                actions.as_slice(),
                                [Action::PreviousFile | Action::NextFile]
                            ));
                            assert!(ui.input(|i| i.events.is_empty()));
                        } else {
                            assert!(actions.is_empty());
                            assert_eq!(ui.input(|i| i.events.len()), 1);
                        }
                    },
                )
                .drop_without_applying_deltas();
        }
    }
}

#[test]
fn egui_shortcuts_focus_hide_restore_and_confirm_switcher() {
    let context = Context::default();
    context.set_os(eframe::egui::os::OperatingSystem::Nix);
    let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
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
fn opening_server_console_twice_keeps_the_server_panel_without_starting_shell() {
    let context = Context::default();
    let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
    for _ in 0..2 {
        studio.activate_server_console(&context);
        assert_eq!(studio.presentation.console_panel(), Some(PanelId::Server));
        assert!(studio.presentation.console_focus());
        assert!(!studio.presentation.terminal_visible());
        assert!(
            !studio.terminal.has_session(SessionGroup::Shell)
                && !studio.terminal.has_session(SessionGroup::Server),
            "focus alone must not start a child"
        );
    }
}

#[test]
fn close_content_respects_focus_and_does_not_consume_structural_selection() {
    use eframe::egui::os::OperatingSystem;

    for os in [
        OperatingSystem::Nix,
        OperatingSystem::Windows,
        OperatingSystem::Mac,
    ] {
        let context = Context::default();
        context.set_os(os);
        let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
        flush(&context, &mut studio);
        let count = studio.presentation.model().editor.tabs.len();
        press(&context, &mut studio, KeyboardKey::W, Modifiers::CTRL);
        assert_eq!(studio.presentation.model().editor.tabs.len(), count);
        let (key, mods) = if os == OperatingSystem::Mac {
            let cmd = Modifiers::MAC_CMD | Modifiers::COMMAND;
            press(
                &context,
                &mut studio,
                KeyboardKey::W,
                cmd | Modifiers::SHIFT,
            );
            press(&context, &mut studio, KeyboardKey::W, cmd | Modifiers::ALT);
            press(&context, &mut studio, KeyboardKey::F4, Modifiers::CTRL);
            assert_eq!(studio.presentation.model().editor.tabs.len(), count);
            (KeyboardKey::W, cmd)
        } else {
            (KeyboardKey::F4, Modifiers::CTRL)
        };
        press(&context, &mut studio, key, mods);
        assert_eq!(studio.presentation.model().editor.tabs.len(), count - 1);

        press(&context, &mut studio, KeyboardKey::Num1, Modifiers::ALT);
        assert_eq!(
            studio.presentation.model().focus,
            FocusTarget::Panel(PanelId::Project)
        );
        press(&context, &mut studio, key, mods);
        assert!(studio.presentation.model().project.is_none());
        assert_eq!(studio.presentation.model().editor.tabs.len(), count - 1);
    }
}

#[test]
fn egui_middle_click_closes_inactive_tab_without_selecting_it() {
    let context = Context::default();
    let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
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
    let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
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

#[test]
fn egui_notifications_rail_opens_history_and_clears_unread_on_hide() {
    let context = Context::default();
    let mut studio = Studio::demo(&context, Localization::russian(), false, false, false);
    studio.presentation.session_notice(Key::SessionLoadError);
    flush(&context, &mut studio);
    let stripe = layout(&studio).right_rail;
    let configuration = pos2(
        stripe.center().x,
        stripe.top() + metrics::RAIL_BUTTON_HEIGHT * 0.5,
    );
    let logs = configuration + eframe::egui::vec2(0., metrics::RAIL_BUTTON_HEIGHT);
    let bell = logs + eframe::egui::vec2(0., metrics::RAIL_BUTTON_HEIGHT);
    click(&context, &mut studio, configuration);
    assert!(studio.presentation.model().configuration.is_some());
    assert!(layout(&studio).configuration.is_some());
    click(&context, &mut studio, logs);
    assert!(studio.presentation.model().configuration.is_none());
    assert!(studio.presentation.model().logs.is_some());
    click(&context, &mut studio, bell);
    let state = studio.presentation.model();
    assert!(state.logs.is_none());
    assert_eq!(state.notifications.unwrap().entries().count(), 1);
    assert!(layout(&studio).notifications.is_some());
    assert!(
        studio
            .presentation
            .model()
            .rails
            .notification_unread
            .is_some()
    );
    press(&context, &mut studio, KeyboardKey::F4, Modifiers::CTRL);
    assert!(studio.presentation.model().notifications.is_none());
    assert!(
        studio
            .presentation
            .model()
            .rails
            .notification_unread
            .is_none()
    );
    click(&context, &mut studio, bell);
    let panel = layout(&studio).notifications.unwrap();
    click(
        &context,
        &mut studio,
        pos2(
            panel.right() - 49.,
            panel.top() + metrics::PANE_HEADER_HEIGHT * 0.5,
        ),
    );
    assert!(
        studio
            .presentation
            .model()
            .notifications
            .unwrap()
            .is_empty()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn egui_stale_buffer_exit_requires_explicit_second_confirmation() {
    use crate::{
        presentation::{ProjectAction, ProjectCompletion},
        workspace::{LoadedDocument, LoadedFile, SaveResult, Workspace},
    };
    use msstudio::projects::{ProjectError, ProjectRepository};
    use std::{
        fs,
        path::PathBuf,
        time::{Instant, SystemTime, UNIX_EPOCH},
    };
    struct Area(PathBuf);
    impl Drop for Area {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let area = Area(std::env::temp_dir().join(format!(
            "msstudio-stale-ui-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )));
    fs::create_dir(&area.0).unwrap();
    let root_path = area.0.join("root");
    fs::create_dir(&root_path).unwrap();
    fs::write(root_path.join("a.txt"), "old").unwrap();
    fs::write(root_path.join("b.txt"), "other").unwrap();
    let repo = ProjectRepository::new(area.0.join("metadata"));
    let project = repo.create("Test").unwrap();
    let project = repo.add_root(&project.id(), "Build", &root_path).unwrap();
    let root = &project.roots()[0];
    let mut workspace = Workspace::for_project(&project);
    workspace.append_root(
        root,
        Ok(Some(&project.scan_root(&root.id()).unwrap())),
        true,
    );
    let file = workspace.file_ids()[0];
    let other = workspace.file_ids()[1];
    assert!(workspace.accept_loaded_file(
        other,
        LoadedFile::Text(Box::new(LoadedDocument::new(
            "other".into(),
            Ok(None),
            std::path::Path::new("b.txt")
        )))
    ));
    assert!(workspace.accept_loaded_file(
        file,
        LoadedFile::Text(Box::new(LoadedDocument::new(
            "old".into(),
            Ok(None),
            std::path::Path::new("a.txt")
        )))
    ));
    let context = Context::default();
    let mut state = Presentation::new(Localization::russian());
    state.open_project_manager();
    state.complete_project(ProjectCompletion::Listed(Ok(vec![project.clone()])));
    state.dispatch_project(ProjectAction::Open(project.id()));
    state.complete_project(ProjectCompletion::Opened(Ok((project, workspace))));
    assert!(state.update_text(file, "unsaved text".into(), Instant::now()));
    let job = state.next_save(Instant::now(), true).0.unwrap();
    let encoded = job.encoded();
    state.finish_save(SaveResult {
        job,
        result: Err(ProjectError::RootBindingChanged),
        analysis: None,
        encoded,
    });
    assert_eq!(
        state.copy_stale_draft(file),
        Effect::Clipboard("unsaved text".into())
    );
    // Нельзя отказаться от обычной несохранённой вкладки в группе.
    state.dispatch(Action::OpenFile(other));
    assert!(state.update_text(other, "different".into(), Instant::now()));
    assert!(state.stale_exit_files(&[file, other]).is_none());
    let mut studio = Studio::with_state(
        &context,
        Localization::russian(),
        false,
        false,
        false,
        state,
        ProjectIo::new(Ok(repo)),
    );
    assert!(studio.guard_action(&context, Action::CloseFile(file)));
    fn text_pos(output: &FullOutput, text: &str) -> Option<eframe::egui::Pos2> {
        fn find(shape: &eframe::egui::Shape, text: &str) -> Option<eframe::egui::Pos2> {
            match shape {
                eframe::egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.pos + t.galley.size() / 2.)
                }
                eframe::egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, text)),
                _ => None,
            }
        }
        output.shapes.iter().find_map(|s| find(&s.shape, text))
    }
    flush(&context, &mut studio);
    let out = frame(&context, &mut studio, Vec::new(), Modifiers::NONE);
    let leave = text_pos(&out, Localization::russian().text(Key::EditorStaleExit))
        .expect("explicit stale exit button");
    click(&context, &mut studio, leave);
    assert_eq!(studio.presentation.model().editor.tabs.len(), 2);
    let out = frame(&context, &mut studio, Vec::new(), Modifiers::NONE);
    let confirm = text_pos(
        &out,
        Localization::russian().text(Key::EditorStaleConfirmExit),
    )
    .expect("independent confirmation button");
    click(&context, &mut studio, confirm);
    assert!(studio.pending_edit_exit.is_none());
    let tabs = studio.presentation.model().editor.tabs;
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].id, other);
    assert!(tabs[0].dirty);
    assert_eq!(fs::read_to_string(root_path.join("a.txt")).unwrap(), "old");
    assert_eq!(
        fs::read_to_string(root_path.join("b.txt")).unwrap(),
        "other"
    );
}
