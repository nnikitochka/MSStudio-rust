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
        pane.keyboard_after_draw(ui.ctx(), true, false, was_open);
        assert!(ui.input(|input| input.events.contains(&escape())));
    })
    .drop_without_applying_deltas();
    ctx.run_headless_ui(raw(), |ui| {
        assert!(!egui::Popup::is_any_open(ui.ctx()));
        pane.keyboard_after_draw(ui.ctx(), true, false, false);
        assert!(!ui.input(|input| input.events.contains(&escape())));
    })
    .drop_without_applying_deltas();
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
        reduce_input(&mut state, &mut events, Modifiers::NONE, Mode::NONE),
        vec![Intent::Bytes(b"a\x16c".to_vec())]
    );
    let mut events = vec![
        Event::ModifiersChanged(Modifiers::CTRL),
        release(KeyboardKey::V, Modifiers::CTRL),
    ];
    assert_eq!(
        reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
        vec![Intent::Bytes(vec![22])]
    );
    state.reset(Modifiers::CTRL);
    let mut events = vec![release(KeyboardKey::V, Modifiers::CTRL)];
    assert!(reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE).is_empty());
    state.reset(Modifiers::NONE);
    let mut events = vec![Event::Paste("ambiguous\n".into())];
    assert!(reduce_input(&mut state, &mut events, Modifiers::NONE, Mode::NONE).is_empty());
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
        reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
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
        reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
        vec![Intent::Bytes(b"v".to_vec())]
    );
    state.reset(Modifiers::NONE);
    let mut events = vec![release(KeyboardKey::V, Modifiers::CTRL)];
    assert!(reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE).is_empty());
    state.reset(Modifiers::NONE);
    let mut events = vec![
        Event::ModifiersChanged(Modifiers::CTRL),
        release(KeyboardKey::V, Modifiers::CTRL),
        release(KeyboardKey::V, Modifiers::CTRL),
    ];
    assert_eq!(
        reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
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
        reduce_input(&mut state, &mut events, Modifiers::CTRL, Mode::NONE),
        vec![Intent::Paste, Intent::Bytes(vec![22])]
    );
}
