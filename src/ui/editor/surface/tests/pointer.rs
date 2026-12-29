use super::*;

#[test]
fn selected_text_drag_owns_the_pointer_and_emits_one_revision_bound_drop() {
    let ctx = Context::default();
    let doc = selected_fixture(7, 5);
    let source = pos2(100., 110.);
    let target = pos2(140., 145.);
    assert!(
        route(
            &ctx,
            &doc,
            true,
            false,
            vec![primary(source, true, Modifiers::NONE)]
        )
        .is_none()
    );
    assert!(pointer_captured(&ctx, &doc));
    assert!(route(&ctx, &doc, true, false, vec![Event::PointerMoved(target)]).is_none());
    let release = route(
        &ctx,
        &doc,
        true,
        false,
        vec![primary(target, false, Modifiers::CTRL)],
    )
    .unwrap()
    .ok()
    .unwrap();
    assert_eq!(
        release.revision,
        doc.editor_buffer.as_ref().unwrap().revision
    );
    assert!(matches!(
        release.commands.as_slice(),
        [EditorInput::DropSelection {
            source: Selection { anchor: 7, head: 5 },
            target: 2,
            copy: true,
        }]
    ));
    assert!(!pointer_captured(&ctx, &doc));
    assert!(
        route(
            &ctx,
            &doc,
            true,
            false,
            vec![primary(target, false, Modifiers::NONE)]
        )
        .is_none()
    );
}

#[test]
fn held_selection_stays_until_release_and_repeated_click_uses_regular_selection() {
    let ctx = Context::default();
    let doc = selected_fixture(7, 5);
    let at = pos2(100., 110.);
    assert!(
        route(
            &ctx,
            &doc,
            true,
            false,
            vec![primary(at, true, Modifiers::NONE)]
        )
        .is_none()
    );
    let click = route(
        &ctx,
        &doc,
        true,
        false,
        vec![primary(at, false, Modifiers::NONE)],
    )
    .unwrap()
    .ok()
    .unwrap();
    assert!(matches!(
        click.commands.as_slice(),
        [EditorInput::SetCaret {
            byte: 2,
            extend: false
        }]
    ));
    let repeated = route(
        &ctx,
        &doc,
        true,
        false,
        vec![primary(at, true, Modifiers::NONE)],
    )
    .unwrap()
    .ok()
    .unwrap();
    assert!(matches!(
        repeated.commands.as_slice(),
        [EditorInput::SetSelection { .. }]
    ));
    assert!(!pointer_captured(&ctx, &doc));
}

#[test]
fn drop_never_mutates_on_ambiguous_cancelled_stale_or_outside_pointer() {
    let source = pos2(100., 110.);
    let target = pos2(140., 145.);
    for conflict in [
        key(Key::Escape, Modifiers::NONE),
        Event::Text("x".into()),
        Event::Ime(ImeEvent::Preedit {
            text: "入力".into(),
            active_range_chars: None,
        }),
        Event::Ime(ImeEvent::DeleteSurrounding {
            before_chars: 1,
            after_chars: 0,
        }),
        primary(source, true, Modifiers::NONE),
    ] {
        let ctx = Context::default();
        let doc = selected_fixture(7, 5);
        assert!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![primary(source, true, Modifiers::NONE)]
            )
            .is_none()
        );
        assert!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![
                    Event::PointerMoved(target),
                    primary(target, false, Modifiers::NONE),
                    conflict
                ]
            )
            .is_none()
        );
    }
    let ctx = Context::default();
    let doc = selected_fixture(7, 5);
    let combined = route(
        &ctx,
        &doc,
        true,
        false,
        vec![
            primary(source, true, Modifiers::NONE),
            Event::PointerMoved(target),
            primary(target, false, Modifiers::NONE),
        ],
    )
    .unwrap()
    .ok()
    .unwrap();
    assert!(
        combined
            .commands
            .iter()
            .all(|command| !matches!(command, EditorInput::DropSelection { .. }))
    );

    for variant in 0..5 {
        let ctx = Context::default();
        let mut doc = if variant == 0 {
            selected_fixture(1, 3)
        } else {
            selected_fixture(7, 5)
        };
        assert!(
            route(
                &ctx,
                &doc,
                true,
                false,
                vec![primary(source, true, Modifiers::NONE)]
            )
            .is_none()
        );
        let mut at = target;
        let mut frozen = false;
        let mut active = true;
        match variant {
            1 => doc.generation += 1,
            2 => frozen = true,
            3 => at = pos2(550., 155.),
            4 => active = false,
            _ => {}
        }
        let release = route(
            &ctx,
            &doc,
            active,
            frozen,
            vec![primary(at, false, Modifiers::NONE)],
        );
        if variant == 4 {
            // Возврат provenance клавиатуры не является правкой.
            assert!(
                matches!(release, Some(Ok(input)) if matches!(input.commands.as_slice(), [EditorInput::EndTyping]))
            );
        } else {
            assert!(release.is_none(), "unexpected drop for variant {variant}");
        }
    }
}

#[test]
fn primary_requires_single_owning_middle_press_and_pastes_at_hit_without_selection_mutation() {
    let ctx = Context::default();
    let doc = selected_fixture(4, 1);
    let source = doc.editor_buffer.as_ref().unwrap().primary;
    let inside = pos2(100., 120.);
    let outside = pos2(15., 25.);
    let result = route(
        &ctx,
        &doc,
        true,
        false,
        vec![middle_press(inside), primary_text(inside)],
    )
    .and_then(Result::ok)
    .expect("paired PRIMARY");
    assert!(
        matches!(result.commands.as_slice(), [EditorInput::PastePrimaryAt {
        source: original, target: 2, text
    }] if *original == source && text == "Ж\r\n")
    );
    assert!(has_document_input(&result));

    for events in [
        vec![middle_press(outside), primary_text(outside)],
        vec![primary_text(inside)],
        vec![
            middle_press(inside),
            primary_text(inside),
            primary_text(inside),
        ],
        vec![middle_press(inside), primary_text(outside)],
        vec![
            middle_press(inside),
            primary_text(inside),
            Event::PointerMoved(outside),
        ],
    ] {
        let batch = route(&Context::default(), &doc, true, false, events);
        assert!(batch.and_then(Result::ok).is_none_or(|input| {
            input
                .commands
                .iter()
                .all(|cmd| !matches!(cmd, EditorInput::PastePrimaryAt { .. }))
        }));
    }
}

#[test]
fn floating_control_owns_primary_press_and_linux_primary_paste() {
    let doc = fixture();
    let bounds = Rect::from_min_size(pos2(360., 70.), vec2(78., 26.));
    let at = bounds.center();
    let outside = pos2(100., 120.);
    for events in [
        vec![
            primary(at, true, Modifiers::NONE),
            primary(at, false, Modifiers::NONE),
        ],
        vec![middle_press(at), primary_text(at)],
    ] {
        let input =
            route_with_control(&Context::default(), &doc, true, false, events, Some(bounds));
        assert!(input.and_then(Result::ok).is_none_or(|batch| {
            batch.commands.iter().all(|command| {
                !matches!(
                    command,
                    EditorInput::SetSelection { .. } | EditorInput::PastePrimaryAt { .. }
                )
            })
        }));
    }
    let input = route_with_control(
        &Context::default(),
        &doc,
        true,
        false,
        vec![middle_press(outside), primary_text(outside)],
        Some(bounds),
    )
    .and_then(Result::ok)
    .expect("ordinary text retains PRIMARY");
    assert!(matches!(
        input.commands.as_slice(),
        [EditorInput::PastePrimaryAt { .. }]
    ));
}

#[test]
fn owned_blank_tail_press_enters_existing_selection_path_and_not_scrollbars() {
    let doc = fixture();
    let document = Rect::from_min_max(pos2(20., 35.), pos2(400., 280.));
    let viewport = document.with_min_x(80.);
    let tail =
        crate::ui::editor::viewport::eof_tail(Some(80.), viewport, vec2(600., 45.), viewport);
    let owner = widget_id(doc.epoch, doc.id, doc.generation);
    for (at, expected) in [
        (pos2(91., 180.), true),
        (pos2(350., 150.), true),
        (pos2(44., 180.), false),
        (pos2(200., 279.), false),
    ] {
        let ctx = Context::default();
        let mut result = None;
        for events in [
            vec![],
            vec![
                Event::PointerMoved(at),
                Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        ] {
            ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_max(Pos2::ZERO, pos2(800., 480.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let mut surface =
                        Surface::new(ui, &doc, owner, document, viewport, true, false).unwrap();
                    let _ = surface.collect_eof_press(ui, tail);
                    result = surface.finish(ui, &ISLAND_DARK.editor, &mut Vec::new(), None);
                },
            )
            .drop_without_applying_deltas();
        }
        let pressed = result.and_then(Result::ok).is_some_and(|batch| batch.commands.iter().any(|command| {
            matches!(command, EditorInput::SetCaret { byte, extend: false } if *byte == doc.document.text.len())
        }));
        assert_eq!(pressed, expected, "{at:?}");
    }
}

#[test]
fn drag_into_blank_area_below_short_file_reaches_eof() {
    let ctx = Context::default();
    let doc = fixture();
    let rect = Rect::from_min_size(pos2(0., 0.), vec2(400., 260.));
    let owner = widget_id(doc.epoch, doc.id, doc.generation);
    ctx.run_headless_ui(RawInput::default(), |ui| {
        let mut surface = Surface::new(ui, &doc, owner, rect, rect, true, false).unwrap();
        let at = pos2(100., 180.);
        surface.pointer.push(PointerHit {
            pos: at,
            target_pos: at,
            kind: PointerKind::Release,
            target: None,
            selected_text: false,
            task: false,
            drop_target: None,
            link: None,
        });
        surface.pointer.push(PointerHit {
            pos: pos2(450., 180.),
            target_pos: at,
            kind: PointerKind::Release,
            target: None,
            selected_text: false,
            task: false,
            drop_target: None,
            link: None,
        });
        let index = doc.document.line_count() - 1;
        let visual = VisualLine::layout(
            ui.painter(),
            &doc.document,
            index,
            None,
            &ISLAND_DARK.editor,
            false,
        );
        let row_rect = Rect::from_min_size(pos2(50., 50.), vec2(340., 22.));
        let row = ui.interact(
            row_rect,
            owner.with("test-row"),
            eframe::egui::Sense::click_and_drag(),
        );
        let number = ui.interact(
            row_rect.with_min_x(0.).with_max_x(45.),
            owner.with("test-number"),
            eframe::egui::Sense::click_and_drag(),
        );
        surface.collect_row_hits(
            ui,
            &visual,
            visual.origin(row_rect, 8.),
            &row,
            &number,
            (index, 8.),
        );
        assert_eq!(
            surface.pointer[0].target.as_ref().map(|hit| hit.byte),
            Some(doc.document.text.len())
        );
        assert_eq!(
            surface.pointer[0].drop_target.map(|hit| hit.byte),
            Some(doc.document.text.len())
        );
        assert!(surface.pointer[1].drop_target.is_none());
    })
    .drop_without_applying_deltas();
}
