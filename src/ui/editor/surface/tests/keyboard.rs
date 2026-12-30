use super::*;
use crate::ui::editor::surface::input_owner::is_prepaint_event;

fn default_bindings(os: eframe::egui::os::OperatingSystem) -> crate::ui::keymap::Bindings {
    let ctx = Context::default();
    ctx.set_os(os);
    crate::ui::keymap::active(&ctx)
}

#[test]
fn inactive_ime_notification_is_passive_but_composition_input_is_not() {
    use crate::ui::editor::surface::input_owner::completion_prefix_has_input;
    use eframe::egui::os::OperatingSystem;

    let bindings = default_bindings(OperatingSystem::Nix);
    let preedit = |text: &str, active_range_chars| {
        Event::Ime(ImeEvent::Preedit {
            text: text.into(),
            active_range_chars,
        })
    };
    let mut inactive = preedit("", None);
    assert!(!completion_prefix_has_input(
        std::slice::from_ref(&inactive),
        &bindings
    ));
    assert!(is_prepaint_event(&inactive, &bindings));
    assert!(keyboard_event(&mut inactive, &bindings).is_none());
    for event in [
        preedit("完成", None),
        preedit("", Some(0..0)),
        Event::Ime(ImeEvent::Commit("完成".into())),
        Event::Ime(ImeEvent::DeleteSurrounding {
            before_chars: 1,
            after_chars: 0,
        }),
    ] {
        assert!(completion_prefix_has_input(
            std::slice::from_ref(&event),
            &bindings
        ));
        assert!(!is_prepaint_event(&event, &bindings));
    }
}

#[test]
fn comment_shortcut_uses_physical_slash_independent_of_logical_layout() {
    use crate::presentation::EditorOperation;
    use eframe::egui::os::OperatingSystem;

    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    let cmd = Modifiers::MAC_CMD | Modifiers::COMMAND;
    let event = |logical, physical, modifiers, pressed, os| {
        keyboard_event(
            &mut Event::Key {
                key: logical,
                physical_key: physical,
                pressed,
                repeat: false,
                modifiers,
            },
            &default_bindings(os),
        )
    };
    for (os, primary) in [
        (OperatingSystem::Nix, ctrl),
        (OperatingSystem::Windows, ctrl),
        (OperatingSystem::Mac, cmd),
    ] {
        for (logical, physical) in [
            (Key::Slash, Some(Key::Slash)),
            (Key::Slash, None),
            (Key::Slash, Some(Key::Num7)),
            (Key::Period, Some(Key::Slash)),
            (Key::A, Some(Key::Slash)),
        ] {
            assert!(matches!(
                event(logical, physical, primary, true, os),
                Some(EditorInput::Operation(EditorOperation::ToggleComment))
            ));
            assert!(is_prepaint_event(
                &Event::Key {
                    key: logical,
                    physical_key: physical,
                    pressed: true,
                    repeat: false,
                    modifiers: primary,
                },
                &default_bindings(os),
            ));
        }
        for (physical, mods, pressed) in [
            (Some(Key::Period), primary, true),
            (None, primary, true),
            (Some(Key::Slash), Modifiers::NONE, true),
            (Some(Key::Slash), primary | Modifiers::SHIFT, true),
            (Some(Key::Slash), primary | Modifiers::ALT, true),
            (Some(Key::Slash), primary, false),
        ] {
            assert!(event(Key::Period, physical, mods, pressed, os).is_none());
        }
    }
    assert!(matches!(
        event(Key::A, Some(Key::A), ctrl, true, OperatingSystem::Nix),
        Some(EditorInput::SelectAll)
    ));
    let mut text = Event::Text(".".into());
    assert!(matches!(
        keyboard_event(&mut text, &default_bindings(OperatingSystem::Nix)),
        Some(EditorInput::Type(value)) if value == "."
    ));
}

#[test]
fn vertical_keys_preserve_shaped_x_through_a_short_row_with_shift() {
    let ctx = Context::default();
    let source = "a\tБx\nq\n0123456789\n";
    let mut document = fixture();
    document.document = PreviewText::for_path(source.into(), Path::new("x.txt"));
    let start = Selection::caret(2);
    let short_end = source.find("q\n").unwrap() + 1;
    document.editor_buffer.as_mut().unwrap().primary = start;
    let first = route(
        &ctx,
        &document,
        true,
        false,
        vec![key(Key::ArrowDown, Modifiers::NONE)],
    )
    .and_then(Result::ok)
    .expect("команды вертикальной навигации");
    assert!(
        matches!(first.commands.as_slice(), [EditorInput::MoveVertical {
        rows: 1, page_scroll: false, extend: false, exact: Some((from, to))
    }] if *from == start && *to == short_end)
    );

    let short = Selection::caret(short_end);
    document.editor_buffer.as_mut().unwrap().primary = short;
    let model = document.editor_buffer.as_ref().unwrap();
    let mut target = Some(EditorBatch {
        id: document.id,
        epoch: document.epoch,
        generation: document.generation,
        revision: model.revision,
        commands: Vec::new(),
    });
    ctx.run_headless_ui(
        RawInput {
            events: vec![Event::Copy],
            ..Default::default()
        },
        |ui| {
            let input = take_prepaint_input(ui.ctx(), target.take().unwrap())
                .expect("copy uses the prepaint route");
            assert!(matches!(input.commands.as_slice(), [EditorInput::Copy]));
            let owner = widget_id(document.epoch, document.id, document.generation);
            let rect = Rect::from_min_size(pos2(40., 70.), vec2(400., 260.));
            let surface = Surface::new(ui, &document, owner, rect, rect, true, false).unwrap();
            assert!(surface.state.vertical_goal.is_some());
            assert!(
                surface
                    .finish(ui, &ISLAND_DARK.editor, &mut Vec::new(), None)
                    .is_none()
            );
        },
    )
    .drop_without_applying_deltas();
    let shift = Modifiers {
        shift: true,
        ..Modifiers::NONE
    };
    let second = route(
        &ctx,
        &document,
        true,
        false,
        vec![key(Key::ShiftLeft, shift), key(Key::ArrowDown, shift)],
    )
    .and_then(Result::ok)
    .expect("команды вертикальной навигации");
    // После tab визуальный X дальше двух колонок; короткая строка
    // не сбрасывает его до своей единственной колонки.
    let long = short_end + 1;
    let destination = match second.commands.as_slice() {
        [
            EditorInput::MoveVertical {
                rows: 1,
                page_scroll: false,
                extend: true,
                exact: Some((from, to)),
            },
            EditorInput::PublishSelection,
        ] if *from == short && (*to > long + 2 && *to < long + 10) => *to,
        _ => panic!("неожиданный пакет вертикальной навигации"),
    };

    // Горизонтальная команда завершает серию вертикальных движений.
    document.editor_buffer.as_mut().unwrap().primary = Selection {
        anchor: short_end,
        head: destination,
    };
    let _ = route(
        &ctx,
        &document,
        true,
        false,
        vec![key(Key::End, Modifiers::NONE)],
    );
    assert!(Interaction::previous(&ctx).unwrap().vertical_goal.is_none());
}

#[test]
fn mixed_page_uses_domain_order_and_plain_page_waits_for_the_viewport() {
    let ctx = Context::default();
    let document = fixture();
    let os = eframe::egui::os::OperatingSystem::Nix;
    assert!(!is_prepaint_event(
        &key(Key::PageDown, Modifiers::NONE),
        &default_bindings(os)
    ));
    assert!(!is_prepaint_event(
        &key(Key::ArrowUp, Modifiers::NONE),
        &default_bindings(os)
    ));

    let eof = document.document.text.len();
    let page = route(
        &ctx,
        &document,
        true,
        false,
        vec![key(Key::PageDown, Modifiers::NONE)],
    )
    .and_then(Result::ok)
    .expect("команды вертикальной навигации");
    assert!(
        matches!(page.commands.as_slice(), [EditorInput::MoveVertical {
        rows: 11, page_scroll: true, extend: false, exact: Some((from, to))
    }] if *from == Selection::caret(0) && *to == eof)
    );
    assert!(!has_document_input(&page));

    let batch = route(
        &ctx,
        &document,
        true,
        false,
        vec![
            Event::Text("Ж".into()),
            key(Key::PageUp, Modifiers::NONE),
            key(Key::ArrowDown, Modifiers::NONE),
        ],
    )
    .and_then(Result::ok)
    .expect("команды вертикальной навигации");
    assert!(matches!(batch.commands.as_slice(), [
        EditorInput::Type(ch),
        EditorInput::MoveVertical { rows: -11, page_scroll: true, exact: None, .. },
        EditorInput::MoveVertical { rows: 1, page_scroll: false, exact: None, .. }
    ] if ch == "Ж"));
}

#[test]
fn strict_vertical_arrows_use_document_edges_and_control_only_scrolls_viewport() {
    let ctx = Context::default();
    let mut document = selected_fixture(1, 1);
    let source = "012\nabcdef";
    document.document = PreviewText::for_path(source.into(), Path::new("x.txt"));
    let up = route(
        &ctx,
        &document,
        true,
        false,
        vec![key(Key::ArrowUp, Modifiers::NONE)],
    )
    .and_then(Result::ok)
    .expect("up");
    assert!(
        matches!(up.commands.as_slice(), [EditorInput::MoveVertical {
        exact: Some((from, 0)), rows: -1, page_scroll: false, ..
    }] if *from == Selection::caret(1))
    );
    assert!(Interaction::previous(&ctx).unwrap().vertical_goal.is_some());

    document.editor_buffer.as_mut().unwrap().primary = Selection::caret(0);
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    let event = key(Key::ArrowDown, ctrl);
    for os in [
        eframe::egui::os::OperatingSystem::Nix,
        eframe::egui::os::OperatingSystem::Windows,
    ] {
        ctx.set_os(os);
        assert!(!is_prepaint_event(&event, &default_bindings(os)));
        let scroll = route(&ctx, &document, true, false, vec![event.clone()])
            .and_then(Result::ok)
            .expect("scroll");
        assert!(matches!(
            scroll.commands.as_slice(),
            [EditorInput::ScrollRows(1)]
        ));
        assert!(Interaction::previous(&ctx).unwrap().vertical_goal.is_some());
    }

    document.editor_buffer.as_mut().unwrap().primary = Selection::caret(5);
    let down = route(
        &ctx,
        &document,
        true,
        false,
        vec![key(Key::ArrowDown, Modifiers::NONE)],
    )
    .and_then(Result::ok)
    .expect("down");
    assert!(
        matches!(down.commands.as_slice(), [EditorInput::MoveVertical {
        exact: Some((from, to)), rows: 1, page_scroll: false, ..
    }] if *from == Selection::caret(5) && *to == source.len())
    );
}

#[test]
fn page_displacement_is_single_use_and_stamped_to_owner_revision_and_frame() {
    let ctx = Context::default();
    let document = fixture();
    let revision = document.editor_buffer.as_ref().unwrap().revision;
    let owner = Id::unique("page-owner");
    let run = |callback: &mut dyn FnMut()| {
        ctx.run_headless_ui(RawInput::default(), |_| callback())
            .drop_without_applying_deltas()
    };

    run(&mut || vertical::remember_page(&ctx, owner, 2, revision));
    run(&mut || {
        assert_eq!(vertical::take_page(&ctx, owner, Some(revision)), Some(44.));
        assert_eq!(vertical::take_page(&ctx, owner, Some(revision)), None);
        vertical::remember_page(&ctx, owner, 2, revision);
    });
    run(&mut || {
        assert_eq!(
            vertical::take_page(&ctx, owner.with("other file"), Some(revision)),
            None
        );
        assert_eq!(vertical::take_page(&ctx, owner, Some(revision)), None);
        vertical::remember_page(&ctx, owner, 2, revision);
    });
    run(&mut || {
        assert_eq!(vertical::take_page(&ctx, owner, None), None);
        vertical::remember_page(&ctx, owner, 2, revision);
    });
    run(&mut || {});
    run(&mut || assert_eq!(vertical::take_page(&ctx, owner, Some(revision)), None));
}

#[test]
fn keeps_click_keys_unicode_paste_and_clipboard_in_order() {
    let ctx = Context::default();
    ctx.set_os(eframe::egui::os::OperatingSystem::Windows);
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    let doc = fixture();
    let click = Event::PointerButton {
        pos: pos2(100., 110.),
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    };
    let batch = route(
        &ctx,
        &doc,
        false,
        false,
        vec![
            Event::Text("не редактору".into()),
            click,
            Event::Text("Ж".into()),
            key(Key::ArrowLeft, Modifiers::SHIFT),
            Event::Copy,
            Event::Paste("🚀".into()),
            key(Key::Z, ctrl),
            key(Key::Z, ctrl | Modifiers::SHIFT),
            key(Key::Home, ctrl),
            key(Key::End, ctrl | Modifiers::SHIFT),
        ],
    )
    .unwrap()
    .ok()
    .unwrap();
    assert_eq!(batch.id, doc.id);
    assert_eq!(batch.revision, doc.editor_buffer.as_ref().unwrap().revision);
    assert!(matches!(batch.commands.as_slice(), [
        EditorInput::SetCaret { byte: 2, extend: false },
        EditorInput::Type(first),
        EditorInput::Move { direction: EditorMove::Left, extend: true },
        EditorInput::Copy,
        EditorInput::Insert(paste),
        EditorInput::Undo,
        EditorInput::Redo,
        EditorInput::Move { direction: EditorMove::DocumentStart, extend: false },
        EditorInput::Move { direction: EditorMove::DocumentEnd, extend: true },
        EditorInput::PublishSelection,
    ] if first == "Ж" && paste == "🚀"));
}

#[test]
fn primary_never_competes_with_ordinary_input_or_remains_active_in_reader_and_modal() {
    let inside = pos2(100., 120.);
    let mut doc = selected_fixture(4, 1);
    let events = || vec![middle_press(inside), primary_text(inside)];
    let ctx = Context::default();
    let mut mixed = events();
    mixed.push(Event::Text("x".into()));
    let typed = route(&ctx, &doc, true, false, mixed)
        .and_then(Result::ok)
        .expect("ordinary input remains");
    assert!(
        matches!(typed.commands.as_slice(), [EditorInput::EndTyping,EditorInput::Type(text)] if text == "x")
    );
    for (editable, frozen) in [(false, false), (true, true)] {
        doc.editable = editable;
        let batch = route(&Context::default(), &doc, true, frozen, events());
        assert!(batch.and_then(Result::ok).is_none_or(|input| {
            input
                .commands
                .iter()
                .all(|cmd| !matches!(cmd, EditorInput::PastePrimaryAt { .. }))
        }));
    }
}

#[test]
fn platform_text_from_alt_layout_is_preserved_in_normal_event_path() {
    let ctx = Context::default();
    let doc = fixture();
    let input = route(
        &ctx,
        &doc,
        true,
        false,
        vec![
            Event::ModifiersChanged(Modifiers::ALT),
            Event::Text("€".into()),
        ],
    )
    .unwrap()
    .ok()
    .unwrap();
    assert!(matches!(input.commands.as_slice(), [EditorInput::Type(text)] if text == "€"));
}

#[test]
fn enter_does_not_duplicate_a_platform_newline() {
    let ctx = Context::default();
    let doc = fixture();
    let input = route(
        &ctx,
        &doc,
        true,
        false,
        vec![key(Key::Enter, Modifiers::NONE), Event::Text("\n".into())],
    )
    .unwrap()
    .ok()
    .unwrap();
    assert!(matches!(
        input.commands.as_slice(),
        [
            EditorInput::Operation(crate::workspace::editor_commands::Operation::Enter),
            EditorInput::PublishSelection
        ]
    ));
}

#[test]
fn structural_selection_caret_uses_origin_not_directed_range_head() {
    let ctx = Context::default();
    let mut doc = fixture();
    let model = doc.editor_buffer.as_mut().unwrap();
    model.primary = Selection { anchor: 4, head: 8 };
    model.displayed_caret = 5;
    let owner = widget_id(doc.epoch, doc.id, doc.generation);
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(400., 260.));
    ctx.run_headless_ui(RawInput::default(), |ui| {
        let mut surface = Surface::new(ui, &doc, owner, rect, rect, true, false).unwrap();
        let visual = VisualLine::layout(
            ui.painter(),
            &doc.document,
            0,
            None,
            &ISLAND_DARK.editor,
            false,
        );
        let row = Rect::from_min_size(pos2(40., 20.), vec2(340., 22.));
        let origin = visual.origin(row, 8.);
        surface.set_caret_rect(&visual, origin, row);
        assert_eq!(surface.state.caret, 5);
        let (caret, _) = surface.caret_rect.unwrap();
        assert_eq!(caret.left(), origin.x + visual.local_x(5).unwrap());
        assert_ne!(caret.left(), origin.x + visual.local_x(8).unwrap());
    })
    .drop_without_applying_deltas();
}

#[test]
fn ctrl_w_and_shift_ctrl_w_route_structural_selection_and_primary_only() {
    let ctx = Context::default();
    ctx.set_os(eframe::egui::os::OperatingSystem::Windows);
    let doc = fixture();
    let batch = route(
        &ctx,
        &doc,
        true,
        false,
        vec![
            key(Key::W, Modifiers::CTRL),
            key(Key::W, Modifiers::CTRL | Modifiers::SHIFT),
        ],
    )
    .unwrap()
    .ok()
    .unwrap();
    assert!(matches!(
        batch.commands.as_slice(),
        [
            EditorInput::ExpandSelection { shrink: false },
            EditorInput::ExpandSelection { shrink: true },
            EditorInput::PublishSelection,
        ]
    ));
    assert!(!has_document_input(&batch));
    assert!(
        key_command(
            &default_bindings(eframe::egui::os::OperatingSystem::Nix),
            Key::W,
            None,
            Modifiers::CTRL | Modifiers::ALT,
        )
        .is_none()
    );
}

#[test]
fn prepaint_keyboard_after_pointer_selection_can_reveal_a_distant_caret() {
    let ctx = Context::default();
    let mut doc = fixture();
    let text = "line\n".repeat(200);
    let buffer = EditorBuffer::new(text.clone(), TextLimit::default()).unwrap();
    doc.document = PreviewText::for_path(text, Path::new("x.txt"));
    doc.editor_buffer = Some(BufferView {
        revision: buffer.revision(),
        caret_count: 1,
        primary: Selection::caret(0),
        displayed_caret: 0,
    });
    let owner = widget_id(doc.epoch, doc.id, doc.generation);
    let rect = Rect::from_min_size(pos2(0., 0.), vec2(400., 260.));
    ctx.run_headless_ui(RawInput::default(), |ui| {
        let mut surface = Surface::new(ui, &doc, owner, rect, rect, true, false).unwrap();
        surface.state.skip_reveal = true;
        surface.state.owned_last_frame = true;
        surface.state.store(ui.ctx());
    })
    .drop_without_applying_deltas();
    let view = doc.editor_buffer.as_mut().unwrap();
    view.primary = Selection::caret(buffer.text().len());
    view.displayed_caret = buffer.text().len();
    ctx.run_headless_ui(RawInput::default(), |ui| {
        let frame = ui.ctx().cumulative_frame_nr();
        ui.ctx().data_mut(|data| {
            data.insert_temp(Id::unique("editor-prepaint-activity"), (owner, frame, true))
        });
        let surface = Surface::new(ui, &doc, owner, rect, rect, true, false).unwrap();
        assert!(surface.needs_reveal());
        assert!(
            surface
                .reveal_offset(0., doc.document.line_count() - 1, Vec2::ZERO)
                .y
                > 2000.
        );
    })
    .drop_without_applying_deltas();
}

#[test]
fn oversized_event_batch_is_explicitly_refused_and_outside_click_loses_keyboard() {
    let ctx = Context::default();
    let doc = fixture();
    let click = Event::PointerButton {
        pos: pos2(20., 25.),
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    };
    assert!(matches!(
        route(
            &ctx,
            &doc,
            true,
            false,
            vec![Event::Text("x".into()); MAX_PLATFORM_EVENTS + 1]
        ),
        Some(Err(Label::EditorInputInterrupted))
    ));
    let batch = route(
        &ctx,
        &doc,
        true,
        false,
        vec![click, Event::Text("x".into())],
    )
    .unwrap()
    .ok()
    .unwrap();
    assert!(matches!(
        batch.commands.as_slice(),
        [EditorInput::EndTyping]
    ));
    assert!(route(&ctx, &doc, true, false, vec![Event::Text("x".into())]).is_none());
}

#[test]
fn editor_uses_only_the_applied_selection_and_clipboard_bindings() {
    use eframe::egui::os::OperatingSystem;
    use msstudio::keymap::{
        ActionId, Binding, KeyCode, Keymap, Modifiers as ChordModifiers, Platform, Stroke,
    };

    let context = Context::default();
    context.set_os(OperatingSystem::Nix);
    let mut map = Keymap::default();
    let remap = |key| {
        Binding::Stroke(Stroke {
            key,
            modifiers: ChordModifiers::CTRL,
        })
    };
    map.assign(
        ActionId::ExpandSelection,
        Platform::Other,
        remap(KeyCode::K),
    )
    .unwrap();
    map.assign(ActionId::EditorCopy, Platform::Other, remap(KeyCode::J))
        .unwrap();
    crate::ui::keymap::publish(&context, &map);

    let document = fixture();
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    let route = |events| {
        route(&context, &document, true, false, events)
            .and_then(Result::ok)
            .map_or_else(Vec::new, |batch| batch.commands)
    };

    let stale = route(vec![key(Key::W, ctrl), Event::Copy]);
    assert!(!stale.iter().any(|command| matches!(
        command,
        EditorInput::ExpandSelection { .. } | EditorInput::Copy
    )));
    let active = route(vec![key(Key::K, ctrl), key(Key::J, ctrl)]);
    assert!(matches!(
        active.as_slice(),
        [
            EditorInput::ExpandSelection { shrink: false },
            EditorInput::Copy,
            EditorInput::PublishSelection,
        ]
    ));
}
