use super::*;

#[test]
fn editable_cursor_only_owns_text_and_never_overrides_an_explicit_cursor() {
    let ctx = Context::default();
    let rect = Rect::from_min_size(pos2(40., 70.), vec2(400., 260.));
    let frame = |pos, enabled, previous| {
        ctx.run_headless_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 480.))),
                events: vec![Event::PointerMoved(pos)],
                ..Default::default()
            },
            |ui| {
                ui.ctx().set_cursor_icon(previous);
                text_cursor(ui, rect, vec2(500., 2000.), rect.top(), enabled);
            },
        )
        .platform_output
        .cursor_icon
    };
    assert_eq!(
        frame(rect.center(), true, CursorIcon::Default),
        CursorIcon::Text
    );
    for at in [
        pos2(30., 80.),
        rect.right_center() - vec2(1., 0.),
        rect.center_bottom() - vec2(0., 1.),
    ] {
        assert_eq!(frame(at, true, CursorIcon::Default), CursorIcon::Default);
    }
    assert_eq!(
        frame(rect.center(), false, CursorIcon::Default),
        CursorIcon::Default
    );
    assert_eq!(
        frame(rect.center(), true, CursorIcon::PointingHand),
        CursorIcon::PointingHand
    );
    assert_eq!(
        frame(rect.center(), true, CursorIcon::Move),
        CursorIcon::Move
    );
}

#[test]
fn ctrl_link_uses_both_ends_of_the_click_preserves_selection_and_does_not_open_in_renderer() {
    let doc = linked_fixture();
    let pointer = pos2(100., 110.);
    let range = doc.document.links()[0].clone();
    for (start, end, outcome) in [
        (Modifiers::CTRL, Modifiers::CTRL, true),
        (Modifiers::CTRL, Modifiers::NONE, false),
    ] {
        let context = Context::default();
        let press = route(
            &context,
            &doc,
            true,
            false,
            vec![primary(pointer, true, start)],
        );
        assert!(press.is_none());
        assert!(pointer_captured(&context, &doc));
        let release = route(
            &context,
            &doc,
            true,
            false,
            vec![primary(pointer, false, end)],
        );
        if outcome {
            let input = release.unwrap().ok().unwrap();
            assert!(
                matches!(input.commands.as_slice(), [EditorInput::OpenCommentLink { range: hit }] if hit == &range)
            );
            assert_eq!(input.revision, doc.editor_buffer.as_ref().unwrap().revision);
        } else {
            assert!(release.is_none());
        }
        assert!(!pointer_captured(&context, &doc));
    }
    let context = Context::default();
    let plain = route(
        &context,
        &doc,
        true,
        false,
        vec![
            primary(pointer, true, Modifiers::NONE),
            primary(pointer, false, Modifiers::NONE),
        ],
    )
    .unwrap()
    .ok()
    .unwrap();
    assert!(matches!(
        plain.commands.as_slice(),
        [EditorInput::SetCaret { .. }, EditorInput::PublishSelection]
    ));
}

#[test]
fn read_only_surface_routes_selection_copy_diagnostic_and_motion_but_not_edits() {
    let ctx = Context::default();
    let mut document = selected_fixture(0, 1);
    document.editable = false;
    let shift = Modifiers::SHIFT;
    let ordinary = Modifiers::NONE;
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    let result = route(
        &ctx,
        &document,
        true,
        false,
        vec![
            Event::Copy,
            Event::Cut,
            Event::Paste("mutation".into()),
            Event::Text("Ж".into()),
            key(Key::Backspace, ordinary),
            key(Key::Enter, ordinary),
            key(Key::Z, ctrl),
            Event::Ime(ImeEvent::Preedit {
                text: "ф".into(),
                active_range_chars: None,
            }),
            Event::Ime(ImeEvent::Commit("фи".into())),
            key(Key::ArrowRight, shift),
            key(Key::F2, ordinary),
        ],
    )
    .and_then(Result::ok)
    .expect("reader navigation");
    assert!(matches!(
        result.commands.as_slice(),
        [
            EditorInput::Copy,
            EditorInput::Move {
                direction: EditorMove::Right,
                extend: true
            },
            EditorInput::Diagnostic(_),
            EditorInput::PublishSelection
        ]
    ));
    assert!(
        Interaction::previous(&ctx)
            .is_some_and(|state| !state.owns_composition && state.preedit.is_empty())
    );
}

#[test]
fn read_only_comment_link_accepts_plain_click_and_cancels_when_capability_changes() {
    let ctx = Context::default();
    let mut document = linked_fixture();
    let link = document.document.links().first().unwrap().clone();
    let inside = pos2(100., 110.);
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    // Изменение режима между press/release не продолжает старый захват.
    assert!(
        route(
            &ctx,
            &document,
            true,
            false,
            vec![primary(inside, true, ctrl)]
        )
        .is_none()
    );
    document.editable = false;
    assert!(
        route(
            &ctx,
            &document,
            true,
            false,
            vec![primary(inside, false, Modifiers::NONE)]
        )
        .is_none()
    );
    // В режиме только-чтение обычный клик по ссылке не меняет выделение.
    assert!(
        route(
            &ctx,
            &document,
            true,
            false,
            vec![primary(inside, true, Modifiers::NONE)]
        )
        .is_none()
    );
    let release = route(
        &ctx,
        &document,
        true,
        false,
        vec![primary(inside, false, Modifiers::NONE)],
    )
    .and_then(Result::ok)
    .expect("reader comment link");
    assert!(
        matches!(release.commands.as_slice(), [EditorInput::OpenCommentLink {range}] if *range == link)
    );
}

#[test]
fn link_capture_cancels_on_pointer_drag_modal_or_changed_revision() {
    let pointer = pos2(100., 110.);
    for variant in 0..4 {
        let context = Context::default();
        let mut doc = linked_fixture();
        assert!(
            route(
                &context,
                &doc,
                true,
                false,
                vec![primary(pointer, true, Modifiers::CTRL),]
            )
            .is_none()
        );
        let mut events = Vec::new();
        if variant == 0 {
            events.push(Event::PointerMoved(pos2(200., 110.)));
        } else if variant == 1 {
            events.push(key(Key::Escape, Modifiers::NONE));
        } else if variant == 2 {
            let other = EditorBuffer::new("new".into(), TextLimit::default()).unwrap();
            doc.editor_buffer.as_mut().unwrap().revision = other.revision();
        }
        events.push(primary(pointer, false, Modifiers::CTRL));
        assert!(route(&context, &doc, true, variant == 3, events).is_none());
    }
}

#[test]
fn visual_focus_is_owned_by_candidate_body_not_find_or_frozen_workbench() {
    let context = Context::default();
    let doc = fixture();
    let rect = Rect::from_min_size(pos2(40., 70.), vec2(400., 260.));
    let owner = widget_id(doc.epoch, doc.id, doc.generation);
    for (active, find, frozen, expected) in [
        (true, false, false, true),
        (true, true, false, false),
        (true, false, true, false),
        (false, false, false, false),
    ] {
        context
            .run_headless_ui(RawInput::default(), |ui| {
                ui.scope_builder(
                    if frozen {
                        UiBuilder::new().disabled()
                    } else {
                        UiBuilder::new()
                    },
                    |ui| {
                        let surface =
                            Surface::new(ui, &doc, owner, rect, rect, active, find).unwrap();
                        assert_eq!(surface.has_focus(), expected);
                        assert_eq!(surface.draws_current_caret(), expected);
                    },
                );
            })
            .drop_without_applying_deltas();
    }
}

#[test]
fn primary_can_focus_a_previously_inactive_body() {
    let ctx = Context::default();
    let doc = fixture();
    let at = pos2(100., 120.);
    let paste = route(
        &ctx,
        &doc,
        false,
        false,
        vec![middle_press(at), primary_text(at)],
    )
    .and_then(Result::ok)
    .expect("body clicked from foreign focus");
    assert!(matches!(
        paste.commands.as_slice(),
        [EditorInput::PastePrimaryAt { .. }]
    ));
    assert!(Interaction::previous(&ctx).unwrap().owned_last_frame);
    // Presentation promotes FocusTarget::Editor after accepted insertion.
    let typed = route(&ctx, &doc, true, false, vec![Event::Text("x".into())])
        .and_then(Result::ok)
        .expect("typing owns editor");
    assert!(matches!(typed.commands.as_slice(),[EditorInput::Type(text)] if text=="x"));
}
