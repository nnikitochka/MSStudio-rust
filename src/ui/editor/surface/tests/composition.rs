use super::*;

#[test]
fn stationary_outside_selection_uses_timer_and_release_keeps_accepted_lead() {
    use crate::ui::editor::test_fixture;
    let ctx = Context::default();
    let _studio = crate::ui::Studio::demo(
        &ctx,
        crate::localization::Localization::russian(),
        false,
        false,
        false,
    );
    let source = "0123456789\n".repeat(100);
    let (mut workspace, mut document) = test_fixture::editor(&source, "a.txt", true);
    let rect = Rect::from_min_size(pos2(40., 70.), vec2(400., 260.));
    let press = pos2(100., 110.);
    let outside = pos2(100., 370.);
    let event = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let mut frame = |time, events, active, expected_reveal| {
        let mut batch = None;
        ctx.run_headless_ui(
            RawInput {
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 480.))),
                events,
                ..Default::default()
            },
            |ui| {
                let owner = widget_id(document.epoch, document.id, document.generation);
                let mut surface =
                    Surface::new(ui, &document, owner, rect, rect, active, false).unwrap();
                assert_eq!(surface.needs_reveal(), expected_reveal);
                surface.state.gesture.set_viewport(rect);
                surface.scroll_bounds = Some(SelectionBounds {
                    viewport: rect,
                    offset: Vec2::ZERO,
                    maximum: vec2(500., 2000.),
                    cell_width: 8.,
                });
                for hit in &mut surface.pointer {
                    hit.target = Some(Hit::test_at(if hit.kind == PointerKind::Press {
                        2
                    } else {
                        source.len()
                    }));
                }
                batch = surface.finish(ui, &ISLAND_DARK.editor, &mut Vec::new(), None);
            },
        )
        .drop_without_applying_deltas();
        test_fixture::apply(&ctx, &mut workspace, &mut document, batch, vec![]);
        document.editor_buffer.as_ref().unwrap().primary
    };
    assert_eq!(
        frame(
            1.,
            vec![Event::PointerMoved(press), event(press, true)],
            true,
            false
        ),
        Selection::caret(2)
    );
    assert_eq!(
        frame(1.01, vec![Event::PointerMoved(outside)], true, false),
        Selection::caret(2)
    );
    assert_eq!(frame(1.05, vec![], true, false), Selection::caret(2));
    let selected = frame(1.111, vec![], true, false);
    assert_eq!(selected.anchor, 2);
    assert_eq!(selected.head / 11, 3);
    assert_eq!(
        frame(
            1.12,
            vec![Event::Ime(ImeEvent::Preedit {
                text: String::new(),
                active_range_chars: None
            })],
            true,
            true
        ),
        selected
    );
    let later = frame(1.211, vec![], true, false);
    assert!(later.head > selected.head);
    assert_eq!(frame(1.22, vec![event(outside, false)], true, true), later);
    assert_eq!(frame(2., vec![], true, false), later);
    // A later independent capture cannot keep ticking after losing its owner.
    frame(
        3.,
        vec![Event::PointerMoved(press), event(press, true)],
        true,
        false,
    );
    frame(3.01, vec![Event::PointerMoved(outside)], true, false);
    let lost = frame(3.02, vec![Event::WindowFocused(false)], false, false);
    assert_eq!(frame(4., vec![], false, false), lost);
}

#[test]
fn primary_interrupts_preedit_and_delayed_commit_cannot_modify_previous_selection() {
    let ctx = Context::default();
    let doc = selected_fixture(4, 1);
    let inside = pos2(100., 120.);
    let _ = route(
        &ctx,
        &doc,
        true,
        false,
        vec![Event::Ime(ImeEvent::Preedit {
            text: "入力".into(),
            active_range_chars: Some(0..1),
        })],
    );
    let result = route(
        &ctx,
        &doc,
        true,
        false,
        vec![middle_press(inside), primary_text(inside)],
    )
    .and_then(Result::ok)
    .expect("PRIMARY interrupts IME");
    assert!(matches!(
        result.commands.as_slice(),
        [EditorInput::PastePrimaryAt { .. }]
    ));
    assert!(matches!(
        route(
            &ctx,
            &doc,
            true,
            false,
            vec![Event::Ime(ImeEvent::Commit("完成".into()))]
        ),
        Some(Err(Label::EditorInputInterrupted))
    ));
}

#[test]
fn actual_ime_delete_requires_owner_and_only_allows_a_following_ime_commit() {
    let ctx = Context::default();
    let doc = selected_fixture(4, 1);
    let source = doc.editor_buffer.as_ref().unwrap().primary;
    let preedit = || {
        Event::Ime(ImeEvent::Preedit {
            text: "入力".into(),
            active_range_chars: Some(1..2),
        })
    };
    let delete = || {
        Event::Ime(ImeEvent::DeleteSurrounding {
            before_chars: 1,
            after_chars: 2,
        })
    };
    let commit = || Event::Ime(ImeEvent::Commit("完成".into()));

    let _ = route(&ctx, &doc, true, false, vec![preedit()]);
    let deletion = route(&ctx, &doc, true, false, vec![delete()])
        .and_then(Result::ok)
        .expect("IME DeleteSurrounding");
    assert!(
        matches!(deletion.commands.as_slice(),[EditorInput::DeleteSurrounding{
        source: original,before_chars:1,after_chars:2
    }] if *original == source)
    );
    assert!(Interaction::previous(&ctx).unwrap().owns_composition);

    let _ = route(&ctx, &doc, true, false, vec![preedit()]);
    let both = route(&ctx, &doc, true, false, vec![delete(), commit()])
        .and_then(Result::ok)
        .expect("ordered IME deletion and commit");
    assert!(matches!(both.commands.as_slice(),[
        EditorInput::DeleteSurrounding{..},EditorInput::ImeCommit(text)
    ] if text == "完成"));

    let _ = route(&ctx, &doc, true, false, vec![preedit()]);
    let paste = route(
        &ctx,
        &doc,
        true,
        false,
        vec![delete(), Event::Paste("ordinary".into())],
    )
    .and_then(Result::ok)
    .expect("ordinary paste remains");
    assert!(matches!(paste.commands.as_slice(),[EditorInput::Insert(text)] if text == "ordinary"));

    let _ = route(&ctx, &doc, true, false, vec![preedit()]);
    assert!(matches!(
        route(
            &ctx,
            &doc,
            true,
            false,
            vec![delete(), delete(), preedit(), commit()]
        ),
        Some(Err(Label::EditorInputInterrupted))
    ));
    let _ = route(&ctx, &doc, true, false, vec![preedit()]);
    let owner = Interaction::previous(&ctx).unwrap().owner;
    invalidate_composition(&ctx, owner);
    assert!(matches!(
        route(&ctx, &doc, true, false, vec![commit()]),
        Some(Err(Label::EditorInputInterrupted))
    ));
}

#[test]
fn projected_composition_revision_can_only_advance_after_accepted_surrounding() {
    let ctx = Context::default();
    let mut doc = fixture();
    let preedit = || {
        Event::Ime(ImeEvent::Preedit {
            text: "one\ntwo".into(),
            active_range_chars: Some(4..4),
        })
    };
    let _ = route(&ctx, &doc, true, false, vec![preedit()]);
    let owner = Interaction::previous(&ctx).unwrap().owner;
    let mut buffer = EditorBuffer::new("x".into(), TextLimit::default()).unwrap();
    let current = buffer.revision();
    buffer
        .apply_guarded(
            current,
            &[msstudio::editor_engine::Replacement {
                range: 0..1,
                text: "y",
            }],
            &[Selection::caret(1)],
            0,
            |_| true,
        )
        .unwrap();
    let next = buffer.revision();
    assert_ne!(doc.editor_buffer.as_ref().unwrap().revision, next);
    doc.editor_buffer.as_mut().unwrap().revision = next;
    // An external revision without an accepted surrounding callback must
    // invalidate the previously composed text.
    assert!(matches!(
        route(
            &ctx,
            &doc,
            true,
            false,
            vec![Event::Ime(ImeEvent::Commit("stale".into()))]
        ),
        Some(Err(Label::EditorInputInterrupted))
    ));
    let _ = route(&ctx, &doc, true, false, vec![preedit()]);
    advance_composition(&ctx, owner, current);
    doc.editor_buffer.as_mut().unwrap().revision = current;
    let accepted = route(
        &ctx,
        &doc,
        true,
        false,
        vec![Event::Ime(ImeEvent::Commit("confirmed".into()))],
    )
    .and_then(Result::ok)
    .expect("guarded surrounding advances composition");
    assert!(
        matches!(accepted.commands.as_slice(),[EditorInput::ImeCommit(text)] if text=="confirmed")
    );
}

#[test]
fn ambiguous_primary_and_ime_commit_preserves_committed_composition_only() {
    let ctx = Context::default();
    let doc = selected_fixture(4, 1);
    let at = pos2(100., 120.);
    let _ = route(
        &ctx,
        &doc,
        true,
        false,
        vec![Event::Ime(ImeEvent::Preedit {
            text: "入力".into(),
            active_range_chars: Some(1..2),
        })],
    );
    let committed = route(
        &ctx,
        &doc,
        true,
        false,
        vec![
            middle_press(at),
            primary_text(at),
            Event::Ime(ImeEvent::Commit("完成".into())),
        ],
    )
    .and_then(Result::ok)
    .expect("commit is not a PRIMARY paste");
    assert!(
        matches!(committed.commands.as_slice(),[EditorInput::ImeCommit(text)] if text == "完成")
    );
}

#[test]
fn pure_ime_return_is_not_a_second_enter_but_multiline_commit_is_retained() {
    let ctx = Context::default();
    let doc = fixture();
    let enter = route(
        &ctx,
        &doc,
        true,
        false,
        vec![
            Event::Ime(ImeEvent::Preedit {
                text: "\r".into(),
                active_range_chars: None,
            }),
            Event::Ime(ImeEvent::Commit("\n".into())),
            key(Key::Enter, Modifiers::NONE),
        ],
    )
    .and_then(Result::ok)
    .expect("one keyboard Enter");
    assert!(matches!(
        enter.commands.as_slice(),
        [EditorInput::Operation(_), EditorInput::PublishSelection]
    ));
    let _ = route(
        &ctx,
        &doc,
        true,
        false,
        vec![Event::Ime(ImeEvent::Preedit {
            text: "入力".into(),
            active_range_chars: Some(1..2),
        })],
    );
    assert!(
        route(
            &ctx,
            &doc,
            true,
            false,
            vec![
                Event::Ime(ImeEvent::Preedit {
                    text: "\n".into(),
                    active_range_chars: None
                }),
                Event::Ime(ImeEvent::Commit("\r".into()))
            ]
        )
        .is_none()
    );
    assert!(
        Interaction::previous(&ctx)
            .is_some_and(|state| state.owns_composition && !state.preedit.is_empty())
    );
    let committed = route(
        &ctx,
        &doc,
        true,
        false,
        vec![Event::Ime(ImeEvent::Commit("完成\n继续".into()))],
    )
    .and_then(Result::ok)
    .expect("multiline IME commit");
    assert!(
        matches!(committed.commands.as_slice(),[EditorInput::ImeCommit(text)] if text=="完成\n继续")
    );
}

#[test]
fn ime_preedit_cancel_and_modal_do_not_mutate_or_route_stale_commit() {
    let ctx = Context::default();
    let mut doc = fixture();
    let preedit = || {
        Event::Ime(ImeEvent::Preedit {
            text: "入力".into(),
            active_range_chars: None,
        })
    };
    let commit = || Event::Ime(ImeEvent::Commit("完成".into()));
    assert!(matches!(
        route(&ctx, &doc, true, false, vec![preedit()])
            .unwrap()
            .ok()
            .unwrap()
            .commands
            .as_slice(),
        [EditorInput::EndTyping]
    ));
    assert!(
        route(
            &ctx,
            &doc,
            true,
            false,
            vec![key(Key::Escape, Modifiers::NONE)]
        )
        .is_none()
    );
    assert!(matches!(
        route(&ctx, &doc, true, false, vec![commit()]),
        Some(Err(Label::EditorInputInterrupted))
    ));
    let applied = route(&ctx, &doc, true, false, vec![preedit(), commit()])
        .unwrap()
        .ok()
        .unwrap();
    assert!(
        matches!(applied.commands.as_slice(), [EditorInput::EndTyping, EditorInput::ImeCommit(text)] if text == "完成")
    );
    assert!(matches!(
        route(&ctx, &doc, true, false, vec![preedit()])
            .unwrap()
            .ok()
            .unwrap()
            .commands
            .as_slice(),
        [EditorInput::EndTyping]
    ));
    assert!(
        route(
            &ctx,
            &doc,
            true,
            true,
            vec![commit(), Event::Text("x".into())]
        )
        .is_none()
    );
    doc.generation += 1;
    assert!(route(&ctx, &doc, true, false, vec![]).is_none());
    assert!(matches!(
        route(&ctx, &doc, true, false, vec![commit()]),
        Some(Err(Label::EditorInputInterrupted))
    ));
}

#[test]
fn commit_without_preedit_ends_pair_provenance_before_insertion() {
    let ctx = Context::default();
    let doc = fixture();
    assert!(route(&ctx, &doc, true, false, vec![]).is_none());
    let batch = route(
        &ctx,
        &doc,
        true,
        false,
        vec![Event::Ime(ImeEvent::Commit("完成".into()))],
    )
    .unwrap()
    .ok()
    .unwrap();
    assert!(
        matches!(batch.commands.as_slice(), [EditorInput::EndTyping, EditorInput::ImeCommit(text)] if text == "完成")
    );
}

#[test]
fn paste_after_empty_preedit_cancels_the_old_commit_without_losing_paste() {
    let ctx = Context::default();
    let doc = fixture();
    let preedit = |text: &str| {
        Event::Ime(ImeEvent::Preedit {
            text: text.into(),
            active_range_chars: None,
        })
    };
    assert!(
        route(
            &ctx,
            &doc,
            true,
            false,
            vec![preedit("\n入力"), preedit("")]
        )
        .unwrap()
        .ok()
        .is_some_and(|batch| matches!(batch.commands.as_slice(), [EditorInput::EndTyping]))
    );
    let paste = route(
        &ctx,
        &doc,
        true,
        false,
        vec![Event::Paste("новый текст".into())],
    )
    .unwrap()
    .ok()
    .unwrap();
    assert!(
        matches!(paste.commands.as_slice(), [EditorInput::Insert(text)] if text == "новый текст")
    );
    assert!(matches!(
        route(
            &ctx,
            &doc,
            true,
            false,
            vec![Event::Ime(ImeEvent::Commit("старый".into()))]
        ),
        Some(Err(Label::EditorInputInterrupted))
    ));
}
