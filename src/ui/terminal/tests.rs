use super::{
    interaction::{Intent, reduce_input},
    viewport::{CaretPaint, paint_screen, rgb},
    *,
};
use crate::ui::test_support::HeadlessContextExt;
fn release(key: KeyboardKey, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: false,
        repeat: false,
        modifiers,
    }
}
#[test]
fn caret_and_cell_inversion_follow_session_input_lifecycle() {
    use msstudio::terminal::{CellView, CursorView};
    use std::{path::PathBuf, sync::Arc};

    let background = RGB { r: 0, g: 0, b: 0 };
    let foreground = RGB { r: 0, g: 200, b: 0 };
    let grid = Grid {
        rect: Rect::from_min_size(pos2(20., 20.), vec2(10., 20.)),
        cell: vec2(10., 20.),
        cols: 1,
        rows: 1,
    };
    let screen = Screen {
        columns: 1,
        rows: 1,
        mode: Mode::NONE,
        scroll_offset: 0,
        history_size: 0,
        selection_line: None,
        background,
        cursor: Some(CursorView {
            row: 0,
            column: 0,
            shape: Shape::Block,
            color: RGB {
                r: 255,
                g: 255,
                b: 255,
            },
        }),
        cells: vec![CellView {
            row: 0,
            column: 0,
            character: 'X',
            combining: vec![],
            foreground,
            background,
            flags: Flags::empty(),
        }],
        links: vec![],
    };
    for (status, visible) in [
        (Status::Starting, false),
        (
            Status::Running {
                shell: Arc::from("java"),
                directory: Arc::new(PathBuf::from(".")),
            },
            true,
        ),
        (Status::Stopping, true),
        (Status::Closing, false),
        (Status::Exited(Some(143)), false),
        (Status::Failed(Failure::Worker), false),
    ] {
        for active in [false, true] {
            let output = Context::default().run_headless_ui(egui::RawInput::default(), |ui| {
                paint_screen(
                    ui.painter(),
                    grid,
                    &screen,
                    None,
                    CaretPaint::for_status(&status, active),
                    (false, None),
                    Color32::BLUE,
                );
            });
            let rect = output.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Rect(rect) if rect.rect == grid.rect => Some(rect),
                _ => None,
            });
            assert_eq!(rect.is_some(), visible, "{status:?}, focus={active}");
            if let Some(rect) = rect {
                if active {
                    assert_eq!(rect.fill, Color32::WHITE);
                } else {
                    assert_eq!(rect.stroke.color, Color32::WHITE);
                }
            }
            let text = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(text) if text.galley.text() == "X" => Some(text),
                    _ => None,
                })
                .expect("вывод PTY остаётся видимым");
            assert_eq!(
                text.fallback_color,
                if visible && active {
                    rgb(background)
                } else {
                    rgb(foreground)
                }
            );
            assert!(screen.cursor.is_some());
        }
    }
}

#[test]
fn empty_or_ended_terminal_shortcut_and_local_selection_keep_owner() {
    let ctx = Context::default();
    let mut pane = Pane::default();
    ctx.run_headless_ui(egui::RawInput::default(), |ui| {
        pane.show_group(ui.ctx(), Some(SessionGroup::Shell));
    })
    .drop_without_applying_deltas();
    let shifted = Modifiers::CTRL | Modifiers::SHIFT;
    let shortcut = || Event::Key {
        key: KeyboardKey::T,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: shifted,
    };
    // No running PTY is required for the explicit New Tab chord.
    ctx.run_headless_ui(
        egui::RawInput {
            events: vec![shortcut()],
            ..Default::default()
        },
        |ui| {
            pane.keyboard(ui.ctx(), false, false);
        },
    )
    .drop_without_applying_deltas();
    assert!(pane.take_request().is_none());
    // A held key across a focus transfer is not a new shortcut.
    ctx.run_headless_ui(
        egui::RawInput {
            events: vec![release(KeyboardKey::T, Modifiers::NONE)],
            ..Default::default()
        },
        |ui| pane.keyboard(ui.ctx(), false, false),
    )
    .drop_without_applying_deltas();
    ctx.run_headless_ui(
        egui::RawInput {
            events: vec![shortcut(), Event::Text("old text".into())],
            ..Default::default()
        },
        |ui| {
            pane.keyboard(ui.ctx(), true, false);
        },
    )
    .drop_without_applying_deltas();
    assert!(pane.changes_owner());
    assert!(pane.blocks_editor_input());
    assert_eq!(pane.take_request(), Some(Request::NewTab));
    // A local selection on ended output survives idle keyboard passes
    // between native mouse press/move/release.
    pane.drag.set(Some(MouseDrag {
        button: PointerButton::Primary,
        report: false,
        mode: Mode::NONE,
        last: CellPosition {
            row: 0,
            column: 0,
            right_half: false,
        },
        selection: None,
    }));
    ctx.run_headless_ui(egui::RawInput::default(), |ui| {
        pane.keyboard(ui.ctx(), true, false);
    })
    .drop_without_applying_deltas();
    assert!(pane.drag.get().is_some());
    ctx.run_headless_ui(egui::RawInput::default(), |ui| {
        pane.keyboard(ui.ctx(), false, true);
    })
    .drop_without_applying_deltas();
    assert!(pane.drag.get().is_none());
}

#[test]
fn closing_popup_owns_escape_until_end_of_frame() {
    let ctx = Context::default();
    let mut pane = Pane::default();
    let popup = eframe::egui::Id::unique("terminal-popup-test");
    ctx.run_headless_ui(egui::RawInput::default(), |ui| {
        pane.show_group(ui.ctx(), Some(SessionGroup::Server));
        egui::Popup::open_id(ui.ctx(), popup);
    })
    .drop_without_applying_deltas();
    let escape = || Event::Key {
        key: KeyboardKey::Escape,
        physical_key: Some(KeyboardKey::Escape),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let raw = || egui::RawInput {
        events: vec![escape(), release(KeyboardKey::Escape, Modifiers::NONE)],
        ..Default::default()
    };
    ctx.run_headless_ui(raw(), |ui| {
        let was_open = egui::Popup::is_any_open(ui.ctx());
        assert!(was_open);
        // Popup::show закрывает меню, не изымая событие из очереди.
        egui::Popup::close_id(ui.ctx(), popup);
        assert!(!egui::Popup::is_any_open(ui.ctx()));
        pane.keyboard_after_draw(ui.ctx(), FrameOwner::Active, false, was_open);
        assert!(ui.input(|input| input.events.contains(&escape())));
    })
    .drop_without_applying_deltas();
    ctx.run_headless_ui(raw(), |ui| {
        assert!(!egui::Popup::is_any_open(ui.ctx()));
        pane.keyboard_after_draw(ui.ctx(), FrameOwner::Active, false, false);
        assert!(!ui.input(|input| input.events.contains(&escape())));
    })
    .drop_without_applying_deltas();
}

#[test]
fn first_server_console_drag_selects_while_taking_focus() {
    use crate::{
        presentation::{Action, PanelId, Presentation},
        theme::ISLAND_DARK,
    };
    use std::time::Instant;

    let ctx = Context::default();
    let mut pane = Pane::default();
    pane.show_group(&ctx, Some(SessionGroup::Server));
    let body = Rect::from_min_size(pos2(40., 40.), vec2(400., 160.));
    let mut state = Presentation::default();
    state.dispatch(Action::ActivatePanel(PanelId::Server));
    state.dispatch(Action::FocusEditor);
    let frame = |pane: &Pane, state: &Presentation, events| {
        let model = state.model().server.unwrap();
        let mut actions = Vec::new();
        ctx.run_headless_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                pane.draw(
                    ui,
                    body,
                    &model,
                    Localization::russian(),
                    &ISLAND_DARK,
                    &mut actions,
                );
                let owner = if model.input_owner {
                    FrameOwner::Active
                } else if actions.contains(&model.focus_action) {
                    FrameOwner::TakingFocus
                } else {
                    FrameOwner::None
                };
                pane.keyboard_after_draw(ui.ctx(), owner, true, false);
            },
        )
        .drop_without_applying_deltas();
        actions
    };
    frame(&pane, &state, vec![]);
    let size = pane.size.get();
    // Готовая VT-сетка без дочернего процесса: недоступный каталог
    // отклоняется ещё до поиска оболочки или запуска программы.
    pane.sessions
        .open(SessionGroup::Server, || TerminalTab {
            session: Session::start(
                Program::Shell(Directory::Unavailable),
                Err(ProjectError::RootNotFound),
                size,
                ISLAND_DARK.terminal,
                || {},
            ),
            server: None,
            notice: Cell::new(None),
            failure_reported: false,
        })
        .unwrap();
    let session = pane.session().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !session.worker_done() {
        assert!(
            Instant::now() < deadline,
            "тестовая сетка не завершила инициализацию"
        );
        std::thread::sleep(Duration::from_millis(1));
    }

    let grid = pane.grid.get().unwrap();
    let start = grid.rect.min + vec2(grid.cell.x * 0.1, grid.cell.y * 1.5);
    let end = start + vec2(grid.cell.x * 4.7, 0.);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(&pane, &state, vec![Event::PointerMoved(start)]);
    assert!(!state.console_focus());
    let actions = frame(&pane, &state, vec![button(start, true)]);
    assert!(actions.contains(&Action::FocusPanel(PanelId::Server)));
    assert!(pane.drag.get().is_some_and(|drag| drag.selection.is_some()));
    for action in actions {
        state.dispatch(action);
    }
    assert!(state.console_focus());
    frame(&pane, &state, vec![Event::PointerMoved(end)]);
    frame(&pane, &state, vec![button(end, false)]);
    assert!(pane.drag.get().is_none());
    let highlighted = session
        .screen(true)
        .unwrap()
        .cells
        .into_iter()
        .filter(|cell| cell.row == 1 && cell.background == ISLAND_DARK.terminal.selection)
        .map(|cell| cell.column)
        .collect::<Vec<_>>();
    assert_eq!(highlighted, [0, 1, 2, 3, 4]);
}

#[test]
fn taking_console_focus_keeps_local_selection_but_not_keyboard_ownership() {
    let ctx = Context::default();
    let mut pane = Pane::default();
    pane.show_group(&ctx, Some(SessionGroup::Server));
    let modifiers = Modifiers::CTRL | Modifiers::SHIFT;
    let copy = Event::Key {
        key: KeyboardKey::C,
        physical_key: Some(KeyboardKey::C),
        pressed: true,
        repeat: false,
        modifiers,
    };
    for (owner, popup, focused, keep) in [
        (FrameOwner::TakingFocus, false, true, true),
        (FrameOwner::TakingFocus, true, true, false),
        (FrameOwner::TakingFocus, false, false, false),
        (FrameOwner::None, false, true, false),
    ] {
        pane.drag.set(Some(MouseDrag {
            button: PointerButton::Primary,
            report: false,
            mode: Mode::NONE,
            last: CellPosition {
                row: 0,
                column: 0,
                right_half: false,
            },
            selection: None,
        }));
        ctx.run_headless_ui(
            egui::RawInput {
                focused,
                events: vec![
                    Event::ModifiersChanged(modifiers),
                    copy.clone(),
                    release(KeyboardKey::C, modifiers),
                ],
                ..Default::default()
            },
            |ui| {
                pane.keyboard_after_draw(ui.ctx(), owner, false, popup);
                assert!(ui.input(|input| input.events.contains(&copy)));
                assert_eq!(pane.drag.get().is_some(), keep);
            },
        )
        .drop_without_applying_deltas();
    }
}

#[test]
fn new_tab_shortcut_is_shell_only_and_group_switch_discards_old_request() {
    let ctx = Context::default();
    let mut pane = Pane::default();
    let events = || {
        vec![Event::Key {
            key: KeyboardKey::T,
            physical_key: Some(KeyboardKey::T),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL | Modifiers::SHIFT,
        }]
    };
    let show = |pane: &mut Pane, group| {
        ctx.run_headless_ui(egui::RawInput::default(), |ui| {
            pane.show_group(ui.ctx(), group);
        })
        .drop_without_applying_deltas();
    };
    let frame = |pane: &Pane, events| {
        ctx.run_headless_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| pane.keyboard(ui.ctx(), true, false),
        )
        .drop_without_applying_deltas();
    };

    // Обе панели могут быть пустыми; ни одна смена вида сама не запускает PTY.
    assert!(!pane.has_session(SessionGroup::Shell));
    assert!(!pane.has_session(SessionGroup::Server));
    show(&mut pane, Some(SessionGroup::Server));
    frame(&pane, events());
    assert_eq!(pane.group(), SessionGroup::Server);
    assert!(pane.take_request().is_none());
    assert!(pane.metrics().is_none());
    frame(&pane, vec![release(KeyboardKey::T, Modifiers::NONE)]);

    show(&mut pane, Some(SessionGroup::Shell));
    frame(&pane, events());
    assert!(pane.changes_owner());
    show(&mut pane, Some(SessionGroup::Server));
    assert!(pane.take_request().is_none());
    assert!(!pane.changes_owner());
    frame(&pane, vec![release(KeyboardKey::T, Modifiers::NONE)]);
    show(&mut pane, None);
    frame(&pane, events());
    assert!(pane.take_request().is_none());
    assert!(pane.metrics().is_none());
}

#[test]
fn copy_shortcut_does_not_send_etx_but_plain_ctrl_c_does() {
    let mut state = KeyState::default();
    let shifted = Modifiers::CTRL | Modifiers::SHIFT;
    let mut events = vec![
        Event::Key {
            key: KeyboardKey::C,
            physical_key: Some(KeyboardKey::C),
            pressed: true,
            repeat: false,
            modifiers: shifted,
        },
        release(KeyboardKey::C, shifted),
        Event::ModifiersChanged(Modifiers::CTRL),
        Event::Copy,
    ];
    assert_eq!(
        reduce_default_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
        vec![Intent::Copy, Intent::Bytes(vec![3])]
    );
}

#[test]
fn literal_ctrl_v_never_injects_clipboard_and_event_order_is_preserved() {
    let mut state = KeyState::default();
    let mut events = vec![
        Event::Text("a".into()),
        Event::ModifiersChanged(Modifiers::CTRL),
        Event::Paste("rm not executed\n".into()),
        Event::ModifiersChanged(Modifiers::NONE),
        release(KeyboardKey::V, Modifiers::NONE),
        Event::Text("c".into()),
    ];
    assert_eq!(
        reduce_default_input(&mut state, &mut events, Modifiers::NONE, Mode::NONE),
        vec![Intent::Bytes(b"a\x16c".to_vec())]
    );
    let mut events = vec![
        Event::ModifiersChanged(Modifiers::CTRL),
        release(KeyboardKey::V, Modifiers::CTRL),
    ];
    assert_eq!(
        reduce_default_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
        vec![Intent::Bytes(vec![22])]
    );
    state.reset(Modifiers::CTRL);
    let mut events = vec![release(KeyboardKey::V, Modifiers::CTRL)];
    assert!(reduce_default_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE).is_empty());
    state.reset(Modifiers::NONE);
    let mut events = vec![Event::Paste("ambiguous\n".into())];
    assert!(reduce_default_input(&mut state, &mut events, Modifiers::NONE, Mode::NONE).is_empty());
}
#[test]
fn held_v_does_not_repeat_on_shift_release_or_late_owner_release() {
    let mut state = KeyState::default();
    let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
    let press = |key, modifiers| Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    };
    let mut events = vec![
        Event::ModifiersChanged(Modifiers::CTRL),
        Event::ModifiersChanged(ctrl_shift),
        press(KeyboardKey::V, ctrl_shift),
        Event::ModifiersChanged(Modifiers::CTRL),
        release(KeyboardKey::V, Modifiers::CTRL),
    ];
    assert_eq!(
        reduce_default_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
        vec![Intent::Paste]
    );
    state.reset(Modifiers::NONE);
    let mut events = vec![
        press(KeyboardKey::V, Modifiers::NONE),
        Event::Text("v".into()),
        Event::ModifiersChanged(Modifiers::CTRL),
        release(KeyboardKey::V, Modifiers::CTRL),
    ];
    assert_eq!(
        reduce_default_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
        vec![Intent::Bytes(b"v".to_vec())]
    );
    state.reset(Modifiers::NONE);
    let mut events = vec![release(KeyboardKey::V, Modifiers::CTRL)];
    assert!(reduce_default_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE).is_empty());
    state.reset(Modifiers::NONE);
    let mut events = vec![
        Event::ModifiersChanged(Modifiers::CTRL),
        release(KeyboardKey::V, Modifiers::CTRL),
        release(KeyboardKey::V, Modifiers::CTRL),
    ];
    assert_eq!(
        reduce_default_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
        vec![Intent::Bytes(vec![22, 22])]
    );
}
#[test]
fn full_shifted_v_release_then_fresh_empty_literal_chord() {
    let mut state = KeyState::default();
    let shifted = Modifiers::CTRL | Modifiers::SHIFT;
    let mut events = vec![
        Event::ModifiersChanged(shifted),
        Event::Key {
            key: KeyboardKey::V,
            physical_key: Some(KeyboardKey::V),
            pressed: true,
            repeat: false,
            modifiers: shifted,
        },
        release(KeyboardKey::V, shifted),
        Event::ModifiersChanged(Modifiers::NONE),
        Event::ModifiersChanged(Modifiers::CTRL),
        release(KeyboardKey::V, Modifiers::CTRL),
    ];
    assert_eq!(
        reduce_default_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
        vec![Intent::Paste, Intent::Bytes(vec![22])]
    );
}

fn reduce_default_input(
    state: &mut KeyState,
    events: &mut Vec<Event>,
    modifiers: Modifiers,
    mode: Mode,
) -> Vec<Intent> {
    reduce_input(
        state,
        events,
        modifiers,
        mode,
        &crate::ui::keymap::Bindings::default(),
        false,
    )
}

#[test]
fn stopped_server_console_viewport_uses_current_panel_dimensions() {
    use crate::{
        presentation::{Action, PanelId, Presentation},
        theme::ISLAND_DARK,
    };
    use std::time::Instant;

    let ctx = Context::default();
    let mut pane = Pane::default();
    pane.show_group(&ctx, Some(SessionGroup::Server));
    let mut state = Presentation::default();
    state.dispatch(Action::ActivatePanel(PanelId::Server));
    let model = state.model().server.unwrap();
    let render = |pane: &Pane, width, height| {
        ctx.run_headless_ui(egui::RawInput::default(), |ui| {
            pane.draw(
                ui,
                Rect::from_min_size(pos2(40., 40.), vec2(width, height)),
                &model,
                Localization::russian(),
                &ISLAND_DARK,
                &mut Vec::new(),
            );
        })
        .drop_without_applying_deltas();
    };
    render(&pane, 360., 120.);
    // Без Java, shell или рабочих серверов: отказ до запуска процесса.
    pane.sessions
        .open(SessionGroup::Server, || TerminalTab {
            session: Session::start(
                Program::Shell(Directory::Unavailable),
                Err(ProjectError::RootNotFound),
                pane.size.get(),
                ISLAND_DARK.terminal,
                || {},
            ),
            server: None,
            notice: Cell::new(None),
            failure_reported: false,
        })
        .unwrap();
    let session = pane.session().unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !session.worker_done() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let initial = pane.size.get();
    for (width, height) in [(640., 260.), (200., 260.), (200., 90.), (360., 120.)] {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            render(&pane, width, height);
            let size = pane.size.get();
            let grid = pane.grid.get().unwrap();
            assert_eq!(
                (grid.cols, grid.rows),
                (size.columns as usize, size.rows as usize)
            );
            if pane
                .screen
                .borrow()
                .as_ref()
                .is_some_and(|screen| screen.columns == grid.cols && screen.rows == grid.rows)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "stopped console is still using old dimensions"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(matches!(session.status(), Status::Failed(_)));
        assert!(session.worker_done());
    }
    assert_eq!(pane.size.get(), initial);
}

#[test]
fn terminal_select_all_consumes_the_shortcut_only_for_local_output() {
    use super::interaction::ctrl_a_selects_output;
    use crate::ui::keymap::Bindings;
    for (group, running, mode, scroll_offset, local) in [
        (SessionGroup::Server, true, Mode::NONE, 0, true),
        (SessionGroup::Shell, true, Mode::NONE, 0, false),
        (SessionGroup::Shell, true, Mode::NONE, 1, true),
        (SessionGroup::Shell, false, Mode::NONE, 0, true),
        (SessionGroup::Server, false, Mode::NONE, 0, true),
        (SessionGroup::Server, true, Mode::ALT_SCREEN, 0, false),
        (SessionGroup::Shell, true, Mode::MOUSE_MODE, 7, false),
        (SessionGroup::Shell, false, Mode::ALT_SCREEN, 0, true),
    ] {
        let ctrl_a_selects = ctrl_a_selects_output(group, running, mode, scroll_offset);
        assert_eq!(ctrl_a_selects, local);
        for (modifiers, select) in [
            (Modifiers::CTRL, local),
            (Modifiers::CTRL | Modifiers::SHIFT, true),
        ] {
            let mut state = KeyState::default();
            let mut events = vec![
                Event::Key {
                    key: KeyboardKey::A,
                    physical_key: Some(KeyboardKey::A),
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
                release(KeyboardKey::A, modifiers),
            ];
            let intents = reduce_input(
                &mut state,
                &mut events,
                Modifiers::NONE,
                mode,
                &Bindings::default(),
                ctrl_a_selects,
            );
            assert_eq!(
                intents,
                if select {
                    vec![Intent::SelectAll]
                } else {
                    vec![Intent::Bytes(vec![1])]
                }
            );
            assert!(events.is_empty());
        }
    }
}
