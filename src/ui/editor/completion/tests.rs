use super::*;
use crate::{
    localization::Localization,
    presentation::{Action, CompletionCase},
    project_io::ProjectIo,
    ui::test_support::HeadlessContextExt,
};
use msstudio_app::project_io::fixtures::EditingFixture;

#[test]
fn completion_popup_keyboard_selection_applies_one_editor_edit() {
    let source = "items:\n  dia\n";
    let mut fixture = EditingFixture::for_file("config.yml", source);
    fixture.state.dispatch(Action::SetCaret(fixture.file, 2, 6));
    let ctx = Context::default();
    let mut studio = Studio::with_state(
        &ctx,
        Localization::russian(),
        false,
        false,
        false,
        fixture.state,
        ProjectIo::new(Err(msstudio::projects::ProjectError::StorageUnavailable)),
    );
    let frame = |studio: &mut Studio, events| {
        ctx.run_headless_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1180.0, 760.0),
                )),
                events,
                ..Default::default()
            },
            |ui| studio.workbench(ui),
        )
        .drop_without_applying_deltas();
    };
    for _ in 0..4 {
        frame(&mut studio, vec![]);
    }
    let (batch, editable) = studio.presentation.editor_input_target().unwrap();
    assert!(editable);
    assert!(
        crate::ui::editor::surface::typing_has_owner(&ctx, &batch),
        "editor claimed input"
    );
    let target = studio.presentation.completion_target_for_test().unwrap();
    studio.completion.requested = Some(target.clone());
    studio.completion.popup = Some(Popup::new(CompletionItems {
        range: target.caret - 3..target.caret,
        needs_colon: true,
        candidates: vec!["diamond".into(), "diamond_block".into(), "stone".into()],
        prefix: "dia".into(),
        case: CompletionCase::Preserve,
    }));
    frame(&mut studio, vec![]);
    assert!(
        studio
            .completion
            .popup
            .as_ref()
            .and_then(|popup| popup.rect)
            .is_some()
    );
    let key = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let initial_rect = studio.completion.popup.as_ref().unwrap().rect;
    frame(&mut studio, vec![Event::Text("z".into())]);
    let empty_popup = studio
        .completion
        .popup
        .as_ref()
        .expect("IDEA keeps empty lookup after typing");
    assert!(empty_popup.matches.is_empty());
    assert!(!empty_popup.empty_hint);
    assert_eq!(
        empty_popup.rect.unwrap().width(),
        initial_rect.unwrap().width()
    );
    frame(&mut studio, vec![key(Key::Backspace)]);
    assert_eq!(studio.completion.popup.as_ref().unwrap().matches, [0, 1]);
    assert_eq!(studio.completion.popup.as_ref().unwrap().rect, initial_rect);
    frame(&mut studio, vec![key(Key::ArrowUp)]);
    assert_eq!(studio.completion.popup.as_ref().unwrap().selected, 1);
    assert_eq!(studio.completion.popup.as_ref().unwrap().rect, initial_rect);
    frame(&mut studio, vec![key(Key::ArrowDown)]);
    assert_eq!(studio.completion.popup.as_ref().unwrap().selected, 0);
    let rect = initial_rect.unwrap();
    let pointer = pos2(
        rect.right() - 12.,
        rect.top() + metrics::COMPLETION_BODY_INSET + 1. + metrics::COMPLETION_ROW_HEIGHT * 1.5,
    );
    let button = |pressed| Event::PointerButton {
        pos: pointer,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(&mut studio, vec![Event::PointerMoved(pointer)]);
    assert_eq!(
        studio.completion.popup.as_ref().unwrap().selected,
        0,
        "hover does not select"
    );
    frame(&mut studio, vec![button(true)]);
    frame(&mut studio, vec![button(false)]);
    assert_eq!(
        studio.completion.popup.as_ref().unwrap().selected,
        1,
        "single click on the far edge selects the entire row"
    );
    assert_eq!(
        studio
            .presentation
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        source,
        "single click never inserts"
    );
    frame(&mut studio, vec![Event::Text("mond_".into())]);
    let popup = studio
        .completion
        .popup
        .as_ref()
        .expect("typing keeps lookup");
    assert_eq!(popup.items.prefix, "diamond_");
    assert_eq!(popup.matches, [1]);
    frame(&mut studio, vec![key(Key::Backspace)]);
    let popup = studio
        .completion
        .popup
        .as_ref()
        .expect("backspace keeps lookup");
    assert_eq!(popup.items.prefix, "diamond");
    assert_eq!(popup.matches, [0, 1]);
    assert_eq!(popup.selected, 1);
    frame(&mut studio, vec![key(Key::ArrowLeft)]);
    assert_eq!(
        studio.completion.popup.as_ref().unwrap().items.prefix,
        "diamon"
    );
    frame(&mut studio, vec![key(Key::ArrowRight)]);
    assert_eq!(
        studio.completion.popup.as_ref().unwrap().items.prefix,
        "diamond"
    );
    // Ввод и принятие в одном кадре: сначала фильтрация, затем Enter.
    frame(&mut studio, vec![Event::Text("_z".into())]);
    assert!(studio.completion.popup.as_ref().unwrap().matches.is_empty());
    let empty_target = studio.presentation.completion_target_for_test().unwrap();
    frame(&mut studio, vec![key(Key::ArrowDown), key(Key::PageUp)]);
    assert!(studio.presentation.completion_current(&empty_target));
    // В одном кадре с Enter пустой список сначала восстанавливается.
    frame(&mut studio, vec![key(Key::Backspace), key(Key::Enter)]);
    assert!(studio.completion.popup.is_none());
    assert_eq!(
        studio
            .presentation
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "items:\n  diamond_block: \n"
    );

    // Новый сеанс: длинный список и колесо не меняют каретку или выбор.
    studio
        .presentation
        .dispatch(Action::SetCaret(fixture.file, 2, 3));
    frame(&mut studio, vec![]);
    let target = studio.presentation.completion_target_for_test().unwrap();
    studio.completion.requested = Some(target.clone());
    studio.completion.popup = Some(Popup::new(CompletionItems {
        range: target.caret..target.caret + "diamond_block".len(),
        needs_colon: false,
        candidates: (0..30).map(|i| format!("item_{i:02}").into()).collect(),
        prefix: String::new(),
        case: CompletionCase::Preserve,
    }));
    frame(&mut studio, vec![]);
    let rect = studio.completion.popup.as_ref().unwrap().rect.unwrap();
    frame(&mut studio, vec![Event::PointerMoved(rect.center())]);
    frame(
        &mut studio,
        vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., -96.),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        }],
    );
    let popup = studio.completion.popup.as_ref().unwrap();
    assert!(popup.offset > 0., "wheel scrolls lookup");
    assert_eq!(popup.selected, 0, "wheel never changes selection");
    assert!(studio.presentation.completion_current(&target));
    frame(&mut studio, vec![key(Key::Escape)]);
    assert!(studio.completion.popup.is_none());
    assert!(studio.presentation.completion_current(&target));

    // Двойной клик принимает, одиночный выбор и Escape не меняют файл.
    studio
        .presentation
        .dispatch(Action::SetCaret(fixture.file, 2, 16));
    frame(&mut studio, vec![]);
    let target = studio.presentation.completion_target_for_test().unwrap();
    studio.completion.requested = Some(target.clone());
    studio.completion.popup = Some(Popup::new(CompletionItems {
        range: target.caret - "diamond_block".len()..target.caret,
        needs_colon: false,
        candidates: vec!["stone".into(), "stone_bricks".into()],
        prefix: String::new(),
        case: CompletionCase::Preserve,
    }));
    frame(&mut studio, vec![]);
    let rect = studio.completion.popup.as_ref().unwrap().rect.unwrap();
    let pointer = pos2(
        rect.center().x,
        rect.top() + metrics::COMPLETION_BODY_INSET + 1. + metrics::COMPLETION_ROW_HEIGHT * 0.5,
    );
    let button = |pressed| Event::PointerButton {
        pos: pointer,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(&mut studio, vec![Event::PointerMoved(pointer)]);
    frame(&mut studio, vec![button(true)]);
    frame(&mut studio, vec![button(false)]);
    assert!(studio.completion.popup.is_some());
    frame(&mut studio, vec![button(true)]);
    frame(&mut studio, vec![button(false)]);
    assert!(studio.completion.popup.is_none());
    assert_eq!(
        studio
            .presentation
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "items:\n  stone: \n"
    );
}
fn seeded_lookup(source: &str, caret: usize, items: CompletionItems) -> (Context, Studio) {
    let mut fixture = EditingFixture::for_file("config.yml", source);
    fixture
        .state
        .dispatch(Action::SetCaret(fixture.file, 2, caret));
    let ctx = Context::default();
    let mut studio = Studio::with_state(
        &ctx,
        Localization::russian(),
        false,
        false,
        false,
        fixture.state,
        ProjectIo::new(Err(msstudio::projects::ProjectError::StorageUnavailable)),
    );
    for _ in 0..4 {
        lookup_frame(&ctx, &mut studio, vec![]).drop_without_applying_deltas();
    }
    let target = studio.presentation.completion_target_for_test().unwrap();
    assert_eq!(items.range.start + items.prefix.len(), target.caret);
    studio.completion.requested = Some(target);
    studio.completion.popup = Some(Popup::new(items));
    for _ in 0..4 {
        lookup_frame(&ctx, &mut studio, vec![]).drop_without_applying_deltas();
    }
    let target = studio.completion.requested.as_ref().unwrap();
    let owner = super::super::surface::widget_id(target.epoch, target.id, target.generation);
    assert!(ctx.memory(|memory| memory.has_focus(owner)));
    (ctx, studio)
}

fn lookup_frame(ctx: &Context, studio: &mut Studio, events: Vec<Event>) -> egui::FullOutput {
    ctx.run_headless_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1180., 760.))),
            events,
            ..Default::default()
        },
        |ui| studio.workbench(ui),
    )
}

fn lookup_key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn lookup_pointer(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn lookup_resource_id_keeps_live_filter_through_namespace_path_and_dot() {
    for (source, value, range, caret) in [
        ("sounds:\n  m\n", false, 10..11, 4),
        ("sounds:\n  sound: m\n", true, 17..18, 11),
    ] {
        let (ctx, mut studio) = seeded_lookup(
            source,
            caret,
            CompletionItems {
                range,
                needs_colon: !value,
                prefix: "m".into(),
                case: CompletionCase::Preserve,
                candidates: vec![
                    CompletionCandidate::sound_catalog_fixture(
                        "minecraft:entity/foo.bar-baz",
                        value,
                    ),
                    CompletionCandidate::sound_catalog_fixture(
                        "minecraft:block.stone.break",
                        value,
                    ),
                ],
            },
        );
        for part in [
            "inecraft", ":", "entity", "/", "foo", ".", "bar", "-", "baz",
        ] {
            lookup_frame(&ctx, &mut studio, vec![Event::Text(part.into())])
                .drop_without_applying_deltas();
            assert!(
                studio.completion.popup.is_some(),
                "lookup closed on {part} (value={value})"
            );
        }
        assert_eq!(studio.completion.popup.as_ref().unwrap().matches, [0]);
        lookup_frame(&ctx, &mut studio, vec![lookup_key(Key::Tab)]).drop_without_applying_deltas();
        let text = studio
            .presentation
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text;
        let expected = if value {
            "sounds:\n  sound: 'minecraft:entity/foo.bar-baz'\n"
        } else {
            "sounds:\n  minecraft:entity/foo.bar-baz: \n"
        };
        assert_eq!(text.as_ref(), expected);
    }
}

#[test]
fn lookup_mixed_right_metadata_uses_only_that_rows_space() {
    let name_without = "first_synthetic_material_identifier";
    let name_with = "other_synthetic_material_identifier";
    let candidates = || vec![name_without.into(), name_with.into()];
    let (ctx, mut studio) = seeded_lookup(
        "items:\n  \n",
        3,
        CompletionItems {
            range: 9..9,
            needs_colon: true,
            candidates: candidates(),
            prefix: String::new(),
            case: CompletionCase::Preserve,
        },
    );
    let base = lookup_frame(&ctx, &mut studio, vec![]);
    let base_width = studio
        .completion
        .popup
        .as_ref()
        .unwrap()
        .rect
        .unwrap()
        .width();
    assert!(!base.shapes.iter().any(
        |entry| matches!(&entry.shape, egui::Shape::Text(text) if text.galley.text() == "Material")
    ));
    base.drop_without_applying_deltas();
    let popup = studio.completion.popup.as_mut().unwrap();
    popup.items.candidates[1].right_text = Some("fixture-detail".into());
    let mixed = lookup_frame(&ctx, &mut studio, vec![]);
    let width = studio
        .completion
        .popup
        .as_ref()
        .unwrap()
        .rect
        .unwrap()
        .width();
    assert!(width > base_width, "only the real detail widens the lookup");
    let clip_right = |name| {
        mixed
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                egui::Shape::Text(text) if text.galley.text() == name => {
                    Some(entry.clip_rect.right())
                }
                _ => None,
            })
            .expect("label actually drawn")
    };
    assert!(
        clip_right(name_without) > clip_right(name_with),
        "row without detail uses all available name space"
    );
    assert!(mixed.shapes.iter().any(|entry| matches!(&entry.shape, egui::Shape::Text(text) if text.galley.text() == "fixture-detail")));
    mixed.drop_without_applying_deltas();
}

fn material_items() -> CompletionItems {
    CompletionItems {
        range: 9..15,
        needs_colon: true,
        candidates: vec!["DIAMOND".into(), "DIAMOND_BLOCK".into()],
        prefix: "dia".into(),
        case: CompletionCase::FollowLastAsciiLetter {
            default_lowercase: true,
        },
    }
}

#[test]
fn lookup_case_changes_without_losing_manual_selection_and_tab_replaces_suffix() {
    let (ctx, mut studio) = seeded_lookup("items:\n  diaxyz\n", 6, material_items());
    lookup_frame(&ctx, &mut studio, vec![lookup_key(Key::ArrowDown)])
        .drop_without_applying_deltas();
    let output = lookup_frame(
        &ctx,
        &mut studio,
        vec![lookup_key(Key::Backspace), Event::Text("A".into())],
    );
    assert!(output.shapes.iter().any(|entry| matches!(&entry.shape, egui::Shape::Text(text) if text.galley.text() == "DIAMOND_BLOCK")));
    output.drop_without_applying_deltas();
    let popup = studio.completion.popup.as_ref().unwrap();
    assert_eq!(popup.selected, 1);
    assert_eq!(popup.items.prefix, "diA");

    // Регистр определяется префиксом у каретки, а ручной выбор
    // сохраняется при переходе через последнюю заглавную букву.
    let output = lookup_frame(&ctx, &mut studio, vec![lookup_key(Key::ArrowLeft)]);
    assert!(output.shapes.iter().any(|entry| matches!(&entry.shape, egui::Shape::Text(text) if text.galley.text() == "diamond_block")));
    output.drop_without_applying_deltas();
    let popup = studio.completion.popup.as_ref().unwrap();
    assert_eq!(popup.items.prefix, "di");
    assert_eq!(popup.selected, 1);
    let output = lookup_frame(&ctx, &mut studio, vec![lookup_key(Key::ArrowRight)]);
    assert!(output.shapes.iter().any(|entry| matches!(&entry.shape, egui::Shape::Text(text) if text.galley.text() == "DIAMOND_BLOCK")));
    output.drop_without_applying_deltas();
    let popup = studio.completion.popup.as_ref().unwrap();
    assert_eq!(popup.items.prefix, "diA");
    assert_eq!(popup.selected, 1);
    lookup_frame(
        &ctx,
        &mut studio,
        vec![lookup_key(Key::Tab), Event::Text("\t".into())],
    )
    .drop_without_applying_deltas();
    assert!(studio.completion.popup.is_none());
    assert_eq!(
        studio
            .presentation
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "items:\n  DIAMOND_BLOCK: \n"
    );
    lookup_frame(&ctx, &mut studio, vec![Event::Text("5".into())]).drop_without_applying_deltas();
    assert_eq!(
        studio
            .presentation
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "items:\n  DIAMOND_BLOCK: 5\n"
    );
}

#[test]
fn lookup_click_and_tab_in_one_frame_selects_clicked_row_and_keeps_editor_focus() {
    let (ctx, mut studio) = seeded_lookup("items:\n  diaxyz\n", 6, material_items());
    let popup = studio.completion.popup.as_ref().unwrap();
    let row = popup
        .row_hits
        .iter()
        .find(|&&(_, index)| index == 1)
        .unwrap()
        .0;
    let point = row.center();
    lookup_frame(
        &ctx,
        &mut studio,
        vec![
            Event::PointerMoved(point),
            lookup_pointer(point, true),
            lookup_pointer(point, false),
            lookup_key(Key::Tab),
        ],
    )
    .drop_without_applying_deltas();
    assert!(studio.completion.popup.is_none());
    assert_eq!(
        studio
            .presentation
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "items:\n  diamond_block: \n"
    );
    lookup_frame(&ctx, &mut studio, vec![Event::Text("7".into())]).drop_without_applying_deltas();
    assert_eq!(
        studio
            .presentation
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "items:\n  diamond_block: 7\n"
    );
    lookup_frame(&ctx, &mut studio, vec![lookup_key(Key::Tab)]).drop_without_applying_deltas();
    let text = studio
        .presentation
        .model()
        .editor
        .document
        .unwrap()
        .document
        .text;
    assert_ne!(text.as_ref(), "items:\n  diamond_block: 7\n");
    assert!(text.starts_with("items:\n  diamond_block: 7"));
}

#[test]
fn lookup_same_frame_prefix_navigation_and_click_use_the_painted_candidate() {
    let (ctx, mut studio) = seeded_lookup(
        "items:\n  dixyz\n",
        5,
        CompletionItems {
            range: 9..14,
            needs_colon: true,
            candidates: vec!["DIAMOND".into(), "DIAMOND_BLOCK".into(), "DIRT".into()],
            prefix: "di".into(),
            case: CompletionCase::FollowLastAsciiLetter {
                default_lowercase: true,
            },
        },
    );
    let point = studio
        .completion
        .popup
        .as_ref()
        .unwrap()
        .row_hits
        .iter()
        .find(|&&(_, candidate)| candidate == 2)
        .unwrap()
        .0
        .center();
    lookup_frame(
        &ctx,
        &mut studio,
        vec![
            Event::Text("r".into()),
            lookup_key(Key::ArrowDown),
            Event::PointerMoved(point),
            lookup_pointer(point, true),
            lookup_pointer(point, false),
            lookup_key(Key::Tab),
        ],
    )
    .drop_without_applying_deltas();
    assert!(studio.completion.popup.is_none());
    assert_eq!(
        studio
            .presentation
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        "items:\n  dirt: \n"
    );
}

#[test]
fn lookup_refilter_reselects_best_only_until_the_user_moves_selection() {
    let mut popup = Popup::new(CompletionItems {
        range: 0..0,
        needs_colon: true,
        prefix: String::new(),
        case: CompletionCase::Preserve,
        candidates: vec!["blackstone".into(), "stone".into()],
    });
    assert_eq!(popup.selected_index(), Some(0));
    popup.items.prefix = "stone".into();
    popup.refilter();
    assert_eq!(popup.selected_index(), Some(1));
    assert!(popup.toggle_sort());
    assert_eq!(popup.matches, [0, 1]);
    assert_eq!(popup.selected_index(), Some(1));
    popup.navigate(Navigation::Down);
    assert_eq!(popup.selected_index(), Some(0));
    popup.items.prefix = "ston".into();
    popup.refilter();
    assert_eq!(popup.selected_index(), Some(0));
}

#[test]
fn lookup_page_counts_a_partially_visible_row() {
    let mut popup = Popup::new(CompletionItems {
        range: 0..0,
        needs_colon: true,
        prefix: String::new(),
        case: CompletionCase::Preserve,
        candidates: (0..30).map(|i| format!("item_{i:02}").into()).collect(),
    });
    popup.viewport_height = Some(276.);
    popup.navigate(Navigation::PageDown);
    assert_eq!((popup.selected, popup.scroll_to), (11, Some(264.)));
    popup.navigate(Navigation::PageUp);
    assert_eq!((popup.selected, popup.scroll_to), (0, Some(0.)));
}

#[test]
fn lookup_navigation_preserves_viewport_and_wraps_with_two_row_padding() {
    let mut popup = Popup::new(CompletionItems {
        range: 0..0,
        needs_colon: true,
        prefix: String::new(),
        case: CompletionCase::Preserve,
        candidates: (0..30).map(|i| format!("item_{i:02}").into()).collect(),
    });
    popup.visible_rows = 5;
    popup.row_height = 24.;
    popup.navigate(Navigation::Down);
    assert_eq!((popup.selected, popup.scroll_to), (1, Some(0.)));
    popup.navigate(Navigation::Down);
    assert_eq!((popup.selected, popup.scroll_to), (2, Some(0.)));
    popup.navigate(Navigation::Down);
    assert_eq!((popup.selected, popup.scroll_to), (3, Some(24.)));
    popup.navigate(Navigation::Up);
    assert_eq!((popup.selected, popup.scroll_to), (2, Some(0.)));
    popup.navigate(Navigation::PageDown);
    assert_eq!((popup.selected, popup.scroll_to), (6, Some(96.)));
    popup.navigate(Navigation::PageUp);
    assert_eq!((popup.selected, popup.scroll_to), (2, Some(0.)));
    popup.selected = 0;
    popup.navigate(Navigation::Up);
    assert_eq!((popup.selected, popup.scroll_to), (29, Some(600.)));
    popup.navigate(Navigation::Down);
    assert_eq!((popup.selected, popup.scroll_to), (0, Some(0.)));
}

#[test]
fn hocon_lookup_requires_explicit_completion_and_keeps_only_requested_revision() {
    let source = "alpha=1\nserver { port=2, pool=3 }\nref=\n";
    let mut fixture = EditingFixture::for_file("root.conf", source);
    fixture.state.dispatch(Action::SetCaret(fixture.file, 3, 5));
    let ctx = Context::default();
    let mut studio = Studio::with_state(
        &ctx,
        Localization::russian(),
        false,
        false,
        false,
        fixture.state,
        ProjectIo::new(Ok(fixture.repo.clone())),
    );
    let frame = |studio: &mut Studio, events| {
        ctx.run_headless_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1180., 760.),
                )),
                events,
                ..Default::default()
            },
            |ui| studio.workbench(ui),
        )
        .drop_without_applying_deltas();
    };
    let key = |key, modifiers| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let apply_type = |studio: &mut Studio, text: &str| {
        let (mut batch, editable) = studio.presentation.editor_input_target().unwrap();
        assert!(editable);
        batch.commands = vec![EditorInput::Type(text.into())];
        assert!(studio.apply_editor_batch(&ctx, batch));
    };
    let document_text = |studio: &Studio| {
        studio
            .presentation
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .to_string()
    };
    let no_lookup = |studio: &Studio| {
        assert!(studio.completion.popup.is_none());
        assert!(studio.completion.requested.is_none());
        assert!(!studio.project_io.completion_pending());
    };
    let explicit = |studio: &mut Studio| {
        // Проверяем очередь уже принятого явного действия. Порядок настоящих
        // клавиш и настраиваемое сочетание проверяет отдельный тест ниже.
        studio.request_completion();
    };
    let take_popup = |studio: &mut Studio| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while studio.completion.popup.is_none() {
            studio.poll_completion(&ctx);
            assert!(
                std::time::Instant::now() < deadline,
                "явный lookup не опубликован"
            );
            std::thread::yield_now();
        }
        frame(studio, vec![]);
    };
    for _ in 0..4 {
        frame(&mut studio, vec![]);
    }
    for text in ["$", "{", "?", "s"] {
        apply_type(&mut studio, text);
        no_lookup(&studio);
    }
    assert!(document_text(&studio).contains("ref=${?s"));
    frame(&mut studio, vec![]);
    explicit(&mut studio);
    assert!(studio.project_io.completion_pending());
    // Ввод при незавершённом запросе не создаёт новый. Только повторное
    // явное действие для новой ревизии запоминает последнего адресата.
    apply_type(&mut studio, "e");
    assert!(document_text(&studio).contains("ref=${?se"));
    assert!(!studio.completion.queued_manual);
    frame(&mut studio, vec![]);
    explicit(&mut studio);
    assert!(studio.completion.queued_manual);
    take_popup(&mut studio);
    let popup = studio.completion.popup.as_ref().unwrap();
    assert_eq!(popup.items.prefix, "se");
    assert_eq!(popup.matches.len(), 1);
    assert_eq!(popup.items.candidates[popup.matches[0]].name, "server");
    assert!(popup.rect.is_some());
    apply_type(&mut studio, "r");
    assert_eq!(
        studio.completion.popup.as_ref().unwrap().items.prefix,
        "ser"
    );
    assert!(!studio.project_io.completion_pending());
    frame(&mut studio, vec![]);
    frame(&mut studio, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(document_text(&studio).contains("ref=${?server"));
    no_lookup(&studio);
    apply_type(&mut studio, ".");
    no_lookup(&studio);
    assert!(document_text(&studio).contains("ref=${?server."));
    frame(&mut studio, vec![]);
    explicit(&mut studio);
    take_popup(&mut studio);
    assert_eq!(studio.completion.popup.as_ref().unwrap().matches.len(), 2);
    apply_type(&mut studio, "por");
    assert_eq!(studio.completion.popup.as_ref().unwrap().matches.len(), 1);
    assert!(!studio.project_io.completion_pending());
    frame(&mut studio, vec![]);
    frame(&mut studio, vec![key(Key::Escape, Modifiers::NONE)]);
    no_lookup(&studio);
    apply_type(&mut studio, "t");
    no_lookup(&studio);
    frame(&mut studio, vec![]);
    explicit(&mut studio);
    take_popup(&mut studio);
    frame(&mut studio, vec![key(Key::Tab, Modifiers::NONE)]);
    assert!(document_text(&studio).contains("ref=${?server.port"));
    no_lookup(&studio);
}

#[test]
fn hocon_repeated_explicit_lookup_orders_typing_before_latest_request_in_one_frame() {
    assert_hocon_explicit_lookup_after_typing(true);
}

#[test]
fn hocon_explicit_lookup_after_empty_wayland_preedit_notification() {
    assert_hocon_explicit_lookup_after_typing(false);
}

fn assert_hocon_explicit_lookup_after_typing(same_frame: bool) {
    let source = "server { port=2, policy=3 }\nref=${server.p}\n";
    let mut fixture = EditingFixture::for_file("root.conf", source);
    // Каретка сразу после p, до закрывающей скобки подстановки.
    let caret = source.find("server.p").unwrap() + "server.p".len();
    fixture
        .state
        .dispatch(Action::SetCaret(fixture.file, 2, 15));
    let ctx = Context::default();
    let mut studio = Studio::with_state(
        &ctx,
        Localization::russian(),
        false,
        false,
        false,
        fixture.state,
        ProjectIo::new(Ok(fixture.repo.clone())),
    );
    for _ in 0..4 {
        lookup_frame(&ctx, &mut studio, vec![]).drop_without_applying_deltas();
    }
    let target = studio.presentation.completion_target_for_test().unwrap();
    assert_eq!(target.caret, caret);
    let (input, editable) = studio.presentation.editor_input_target().unwrap();
    assert!(editable && super::super::surface::typing_has_owner(&ctx, &input));
    let stroke = |key, pressed, modifiers| Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    };
    let mut events = Vec::new();
    if same_frame {
        // Повторная явная команда в том же пакете, до готовности первого запроса.
        events.extend([
            stroke(Key::Space, true, Modifiers::CTRL),
            stroke(Key::Space, false, Modifiers::CTRL),
        ]);
    }
    events.extend([
        stroke(Key::O, true, Modifiers::NONE),
        Event::Text("o".into()),
        stroke(Key::O, false, Modifiers::NONE),
        stroke(Key::R, true, Modifiers::NONE),
        Event::Text("r".into()),
        stroke(Key::R, false, Modifiers::NONE),
    ]);
    if !same_frame {
        // Нативный Wayland: буквы в одном кадре, затем пустой Preedit,
        // нажатие Ctrl и явный Complete в следующем, без нового текста.
        lookup_frame(&ctx, &mut studio, std::mem::take(&mut events)).drop_without_applying_deltas();
        assert!(studio.completion.requested.is_none());
        assert!(!studio.project_io.completion_pending());
    }
    events.extend([
        Event::Ime(egui::ImeEvent::Preedit {
            text: String::new(),
            active_range_chars: None,
        }),
        stroke(Key::ControlLeft, true, Modifiers::NONE),
        Event::ModifiersChanged(Modifiers::CTRL),
        stroke(Key::Space, true, Modifiers::CTRL),
        stroke(Key::Space, false, Modifiers::CTRL),
    ]);
    lookup_frame(&ctx, &mut studio, events).drop_without_applying_deltas();
    let typed = source.replace("${server.p}", "${server.por}");
    assert_eq!(
        studio
            .presentation
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        typed
    );
    assert!(studio.project_io.completion_pending());
    let target = studio
        .completion
        .requested
        .as_ref()
        .expect("не потеряно второе явное нажатие");
    assert!(studio.presentation.completion_current(target));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while studio.completion.popup.is_none() {
        studio.poll_completion(&ctx);
        assert!(
            std::time::Instant::now() < deadline,
            "явный запрос последнего префикса не опубликован"
        );
        std::thread::yield_now();
    }
    lookup_frame(&ctx, &mut studio, vec![]).drop_without_applying_deltas();
    let popup = studio.completion.popup.as_ref().unwrap();
    assert_eq!(popup.items.prefix, "por");
    assert_eq!(popup.matches.len(), 1);
    assert_eq!(popup.items.candidates[popup.matches[0]].name, "port");
    lookup_frame(&ctx, &mut studio, vec![lookup_key(Key::Enter)]).drop_without_applying_deltas();
    assert_eq!(
        studio
            .presentation
            .model()
            .editor
            .document
            .unwrap()
            .document
            .text
            .as_ref(),
        typed.replace("${server.por}", "${server.port}")
    );
    assert!(studio.completion.popup.is_none());
    assert!(!studio.project_io.completion_pending());
}
