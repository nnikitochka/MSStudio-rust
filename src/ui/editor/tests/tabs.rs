use super::*;

#[test]
fn tab_divider_disappears_only_while_active_document_search_is_open() {
    use crate::localization::{Key, Localization};
    use eframe::egui::{Context, Event, Key as KeyboardKey, Modifiers, RawInput, Shape};

    let ctx = Context::default();
    ctx.set_os(eframe::egui::os::OperatingSystem::Windows);
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let rect = Rect::from_min_size(pos2(0., 0.), vec2(680., 420.));
    let (_, document) = test_fixture::editor("first: needle\n", "first.yml", true);
    let mut model = EditorModel {
        plugin_board: None,
        log: None,
        epoch: document.epoch,
        tabs: vec![],
        document: Some(document),
        image: None,
        nbt: None,
        deferred: None,
        large_text: None,
        full_mode: None,
        empty_prompt: Key::EditorEmpty,
        empty_shortcut: Key::EditorEmptyShortcut,
        active: true,
        focus_action: Action::FocusEditor,
    };
    let frame = |model: &EditorModel, events, should_show| {
        let output = ctx.run_headless_ui(
            RawInput {
                screen_rect: Some(rect),
                events,
                ..Default::default()
            },
            |ui| {
                let _ = studio.editor(ui, rect, model, &mut Vec::new());
            },
        );
        let found = output.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Rect(line)
            if line.fill == color(ISLAND_DARK.header_divider)
                && line.rect.width() > rect.width() - 2.
                && line.rect.height() == 1.
                && line.rect.bottom() == metrics::TAB_HEADER_HEIGHT)
        });
        assert_eq!(found, should_show);
        output.drop_without_applying_deltas();
    };
    let key = |key, modifiers, pressed| Event::Key {
        key,
        modifiers,
        physical_key: None,
        pressed,
        repeat: false,
    };
    frame(&model, vec![], true);
    frame(&model, vec![key(KeyboardKey::F, ctrl, true)], false);
    frame(&model, vec![key(KeyboardKey::F, ctrl, false)], false);
    frame(&model, vec![key(KeyboardKey::R, ctrl, true)], false);
    frame(&model, vec![key(KeyboardKey::R, ctrl, false)], false);
    // Смена вкладки не наследует состояние поиска другого документа.
    let first = model.document.take().unwrap();
    let (_, mut second) = test_fixture::editor("second: value\n", "second.yml", true);
    second.id = crate::workspace::FileId::Commands;
    model.document = Some(second);
    frame(&model, vec![], true);
    model.document = Some(first);
    frame(&model, vec![], false);
    frame(
        &model,
        vec![key(KeyboardKey::Escape, Modifiers::NONE, true)],
        true,
    );
    frame(
        &model,
        vec![key(KeyboardKey::Escape, Modifiers::NONE, false)],
        true,
    );
    model.document = None;
    frame(&model, vec![], true);
}

#[test]
fn tab_divider_follows_rendered_log_and_large_file_search() {
    use crate::{
        localization::{Key, Localization},
        presentation::{DisplayLogPage, EditorLargeText, LogViewerModel},
        workspace::FileId,
    };
    use eframe::egui::{Context, Event, Key as KeyboardKey, Modifiers, RawInput, Shape};
    use msstudio::projects::{LargeTextPage, LogWindow, LoggerProfile};
    use std::sync::Arc;

    let ctx = Context::default();
    ctx.set_os(eframe::egui::os::OperatingSystem::Windows);
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let rect = Rect::from_min_size(pos2(0., 0.), vec2(680., 420.));
    let raw = b"first needle\nsecond\n";
    let log = LogViewerModel {
        id: 77,
        name: Arc::from("latest.log"),
        active: true,
        page: Some(DisplayLogPage::from_window(
            LogWindow {
                offset: 0,
                end: raw.len() as u64,
                total: raw.len() as u64,
                anchor: 0,
                seek: true,
                context_start: 0,
                context_starts_line: true,
                bytes: raw.to_vec(),
            },
            Arc::new(LoggerProfile::fallback()),
        )),
        busy: false,
        notice: None,
        seed_query: None,
    };
    let mut model = EditorModel {
        plugin_board: None,
        log: Some(log),
        epoch: 1,
        tabs: vec![],
        document: None,
        image: None,
        nbt: None,
        deferred: None,
        large_text: None,
        full_mode: None,
        empty_prompt: Key::EditorEmpty,
        empty_shortcut: Key::EditorEmptyShortcut,
        active: true,
        focus_action: Action::FocusEditor,
    };
    let frame = |model: &EditorModel, events, should_show| {
        let output = ctx.run_headless_ui(
            RawInput {
                screen_rect: Some(rect),
                events,
                ..Default::default()
            },
            |ui| {
                let _ = studio.editor(ui, rect, model, &mut Vec::new());
            },
        );
        let found = output.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Rect(line)
            if line.fill == color(ISLAND_DARK.header_divider)
                && line.rect.width() > rect.width() - 2.
                && line.rect.height() == 1.
                && line.rect.bottom() == metrics::TAB_HEADER_HEIGHT)
        });
        assert_eq!(found, should_show);
        output.drop_without_applying_deltas();
    };
    let key = |key, modifiers, pressed| Event::Key {
        key,
        modifiers,
        physical_key: None,
        pressed,
        repeat: false,
    };
    let find = |pressed| vec![key(KeyboardKey::F, ctrl, pressed)];
    let escape = |pressed| vec![key(KeyboardKey::Escape, Modifiers::NONE, pressed)];
    frame(&model, vec![], true);
    frame(&model, find(true), false);
    frame(&model, find(false), false);
    // Потеря фокуса не закрывает реально видимую полосу.
    model.active = false;
    frame(&model, vec![], false);
    model.active = true;
    // Сохранённое состояние открыто, но содержимое лога ещё не получено.
    let page = model.log.as_mut().unwrap().page.take();
    model.log.as_mut().unwrap().busy = true;
    frame(&model, vec![], true);
    model.log.as_mut().unwrap().page = page;
    model.log.as_mut().unwrap().busy = false;
    frame(&model, vec![], false);
    // Поиск открытого лога не влияет на соседнюю вкладку конфигурации.
    model.log.as_mut().unwrap().active = false;
    let (_, document) = test_fixture::editor("a: needle\n", "a.yml", true);
    model.document = Some(document);
    frame(&model, vec![], true);
    model.document = None;
    model.log.as_mut().unwrap().active = true;
    frame(&model, vec![], false);
    frame(&model, escape(true), true);
    frame(&model, escape(false), true);
    frame(&model, find(true), false);
    frame(&model, find(false), false);
    model.log.as_mut().unwrap().id = 78;
    frame(&model, vec![], true);
    model.log = None;
    frame(&model, vec![], true);

    // Экономный просмотр использует ту же полосу Find и своё состояние.
    let text: Arc<str> = Arc::from("large needle\n");
    model.large_text = Some(EditorLargeText {
        id: FileId::Live(9),
        stream_generation: 1,
        size: text.len() as u64,
        page: Some(LargeTextPage {
            offset: 0,
            end: text.len() as u64,
            total: text.len() as u64,
            anchor: 0,
            seek: true,
            text,
        }),
        loading: false,
        error: None,
        full_error: None,
    });
    frame(&model, vec![], true);
    frame(&model, find(true), false);
    frame(&model, find(false), false);
    let page = model.large_text.as_mut().unwrap().page.take();
    model.large_text.as_mut().unwrap().loading = true;
    frame(&model, vec![], true);
    model.large_text.as_mut().unwrap().page = page;
    model.large_text.as_mut().unwrap().loading = false;
    frame(&model, vec![], false);
    frame(&model, escape(true), true);
    frame(&model, escape(false), true);
}

#[test]
fn file_tab_wheel_scroll_preserves_selection_and_modal_offset() {
    use crate::{localization::Localization, workspace::FileId};
    use eframe::egui::{
        Context, Event, Modifiers, MouseWheelSource, MouseWheelUnit, RawInput, TouchPhase,
        UiBuilder, scroll_area::State,
    };
    let context = Context::default();
    let studio = Studio::demo(&context, Localization::russian(), false, false, false);
    let mut model = studio.presentation.model().editor;
    let sample = &model.tabs[0];
    let commands = sample.context;
    let close_label = sample.close_label;
    model.epoch = 7;
    model.document = None;
    model.tabs = (0..20)
        .map(|index| EditorTab {
            id: FileId::Live(index),
            generation: 1,
            name: format!("tab-{index:02}-long-name.yml").into(),
            kind: crate::workspace::FileKind::Yaml,
            selected: index == 0,
            dirty: false,
            select_action: Action::OpenFile(FileId::Live(index)),
            close_label,
            close_action: Action::Unavailable,
            context: commands,
            maximize_action: Action::Unavailable,
        })
        .collect();
    let rect = Rect::from_min_size(pos2(0., 0.), vec2(600., 400.));
    let frame_in = |model: &EditorModel, enabled: bool, events: Vec<Event>, rect: Rect| {
        let mut actions = Vec::new();
        context
            .run_headless_ui(
                RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let mut render = |ui: &mut Ui| {
                        let _ = studio.editor(ui, rect, model, &mut actions);
                    };
                    if enabled {
                        render(ui);
                    } else {
                        ui.scope_builder(UiBuilder::new().disabled(), render);
                    }
                },
            )
            .drop_without_applying_deltas();
        assert!(actions.is_empty(), "прокрутка не меняет выбранную вкладку");
    };
    let normal_id = scroll::state_id("editor-tabs", model.epoch);
    let frame = |model: &EditorModel, enabled: bool, events: Vec<Event>| {
        frame_in(model, enabled, events, rect);
    };
    let offset = || State::load(&context, normal_id).unwrap().clamped_offset().x;
    let strip = pos2(100., 18.);
    let wheel = |model: &EditorModel, enabled: bool, pointer, lines| {
        frame(
            model,
            enabled,
            vec![
                Event::PointerMoved(pointer),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Line,
                    delta: vec2(0., lines),
                    phase: TouchPhase::Move,
                    modifiers: Modifiers::NONE,
                    source: MouseWheelSource::Wheel,
                },
            ],
        );
        // egui постепенно применяет дискретный шаг колеса. Дожидаемся
        // конца прокрутки без зависимости от скорости выполнения теста.
        for _ in 0..30 {
            frame(model, enabled, vec![]);
        }
    };

    frame(&model, true, vec![]);
    assert_eq!(offset(), 0.);
    wheel(&model, true, strip, 3.);
    assert_eq!(offset(), 0.);
    wheel(&model, true, strip, -3.);
    let scrolled = offset();
    assert!(scrolled > 0.);
    wheel(&model, true, pos2(100., 120.), -3.);
    assert_eq!(offset(), scrolled);
    wheel(&model, false, strip, -3.);
    assert_eq!(offset(), scrolled);
    assert_eq!(
        State::load(&context, scroll::frozen_state_id("editor-tabs"))
            .unwrap()
            .clamped_offset()
            .x,
        scrolled
    );
    frame(&model, true, vec![]);
    assert_eq!(offset(), scrolled);

    frame(
        &model,
        true,
        vec![Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(-5., 0.),
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
            source: MouseWheelSource::Trackpad,
        }],
    );
    assert!(offset() > scrolled);
    wheel(&model, true, strip, 50.);
    assert_eq!(offset(), 0.);

    // Прокрутка не блокирует раскрытие вкладки при реальной смене выбора.
    model.tabs[0].selected = false;
    model.tabs[19].selected = true;
    frame(&model, true, vec![]);
    frame(&model, true, vec![]);
    assert!(offset() > 1500.);
    wheel(&model, true, strip, -3.);
    let last = offset();
    wheel(&model, true, strip, -3.);
    assert_eq!(offset(), last);
    // Вкладка раскрывается лишь раз: ручная прокрутка не возвращается к ней.
    wheel(&model, true, strip, 100.);
    assert_eq!(offset(), 0.);
    model.tabs[19].selected = false;
    model.tabs[10].selected = true;
    frame(&model, false, vec![]);
    assert_eq!(offset(), 0.);
    frame(&model, true, vec![]);
    frame(&model, true, vec![]);
    assert!(offset() > 500.);

    // После изменения ширины активная вкладка снова доступна, даже
    // если перед этим пользователь прокрутил ленту в начало.
    wheel(&model, true, strip, 100.);
    assert_eq!(offset(), 0.);
    let narrower = rect.with_max_x(330.);
    frame_in(&model, true, vec![], narrower);
    frame_in(&model, true, vec![], narrower);
    assert!(offset() > 500.);

    model.tabs.truncate(1);
    model.tabs[0].selected = true;
    wheel(&model, true, strip, -3.);
    assert_eq!(offset(), 0.);
}

#[test]
fn file_tab_cards_leave_the_top_bar_lane_clear() {
    use crate::{localization::Localization, workspace::FileId};
    use eframe::egui::{
        Context, Event, FullOutput, Modifiers, MouseWheelSource, MouseWheelUnit, RawInput, Shape,
        TouchPhase, ViewportId, scroll_area::State,
    };

    for scale in [1., 1.25] {
        let context = Context::default();
        let studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let mut model = studio.presentation.model().editor;
        let sample = &model.tabs[0];
        let (close_label, commands) = (sample.close_label, sample.context);
        model.active = true;
        model.document = None;
        model.tabs = (0..20)
            .map(|index| {
                let id = FileId::Live(index);
                EditorTab {
                    id,
                    generation: 1,
                    name: format!("tab-{index:02}-long-name.yml").into(),
                    kind: crate::workspace::FileKind::Yaml,
                    selected: index == 0,
                    dirty: false,
                    select_action: Action::OpenFile(id),
                    close_label,
                    close_action: Action::CloseFile(id),
                    context: commands,
                    maximize_action: Action::Unavailable,
                }
            })
            .collect();
        let rect = Rect::from_min_size(pos2(20.25, 30.25), vec2(600., 400.));
        let mut time = 0.;
        let mut frame = |mut events: Vec<Event>| {
            let modifiers = events
                .iter()
                .find_map(|event| match event {
                    Event::PointerButton { modifiers, .. } => Some(*modifiers),
                    _ => None,
                })
                .unwrap_or(Modifiers::NONE);
            events.insert(0, Event::ModifiersChanged(modifiers));
            let mut actions = Vec::new();
            time += 0.35;
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(640., 450.))),
                time: Some(time),
                events,
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let output = context.run_headless_ui(input, |ui| {
                let _ = studio.editor(ui, rect, &model, &mut actions);
            });
            (output, actions)
        };
        let filled = |output: &FullOutput, rgb| {
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    Shape::Rect(shape) if shape.fill == color(rgb) => Some(shape.rect),
                    _ => None,
                })
        };
        let button = |pos, pressed, button, modifiers| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        };
        let press = |pos, pressed| button(pos, pressed, PointerButton::Primary, Modifiers::NONE);

        let (output, _) = frame(vec![]);
        let selected = filled(&output, studio.palette.tab).unwrap();
        let over_tab = pos2(selected.right() + 20., selected.center().y);
        frame(vec![Event::PointerMoved(over_tab)]);
        let (output, _) = frame(vec![]);
        let hovered = filled(&output, studio.palette.tab_hover).unwrap();
        let thumb = filled(&output, studio.palette.tab_scroll_thumb >> 8).unwrap();
        let over_thumb = thumb.center();
        let (output, _) = frame(vec![Event::PointerMoved(over_thumb)]);
        let hot_thumb = filled(&output, studio.palette.tab_scroll_thumb_hover >> 8).unwrap();
        assert_eq!(filled(&output, studio.palette.tab), Some(selected));
        assert_eq!(hot_thumb.height(), metrics::TAB_SCROLLBAR_HOVER_WIDTH);
        assert_eq!(selected.top() - hot_thumb.bottom(), 1., "масштаб {scale}");
        assert_eq!(hovered.top() - hot_thumb.bottom(), 1., "масштаб {scale}");
        assert_eq!(hovered.left() - selected.right(), 7., "масштаб {scale}");
        assert_eq!(
            selected.left() - rect.left().round_to_pixels(scale).round_ui(),
            7.,
            "масштаб {scale}"
        );
        assert_eq!(selected.height(), metrics::TAB_HEIGHT);
        assert!(selected.bottom() <= rect.top() + metrics::TAB_HEADER_HEIGHT);

        assert!(frame(vec![press(over_thumb, true)]).1.is_empty());
        assert!(frame(vec![press(over_thumb, false)]).1.is_empty());
        frame(vec![Event::PointerMoved(over_tab)]);
        assert_eq!(
            frame(vec![press(over_tab, true)]).1,
            [Action::OpenFile(FileId::Live(1))]
        );
        assert!(frame(vec![press(over_tab, false)]).1.is_empty());
        let close = pos2(hovered.right() - 12., hovered.center().y);
        frame(vec![Event::PointerMoved(close)]);
        assert!(frame(vec![press(close, true)]).1.is_empty());
        assert_eq!(
            frame(vec![press(close, false)]).1,
            [Action::CloseFile(FileId::Live(1))]
        );

        // У полей ISLANDS под карточкой та же зона кнопки; модифицированный
        // клик закрывает вкладку, не выбирая её на нажатии.
        let close_bottom = pos2(close.x, hovered.bottom() + 2.);
        frame(vec![Event::PointerMoved(close_bottom)]);
        assert!(frame(vec![press(close_bottom, true)]).1.is_empty());
        assert_eq!(
            frame(vec![press(close_bottom, false)]).1,
            [Action::CloseFile(FileId::Live(1))]
        );
        frame(vec![Event::PointerMoved(over_tab)]);
        for (key, modifiers) in [
            (PointerButton::Primary, Modifiers::SHIFT),
            (PointerButton::Middle, Modifiers::NONE),
        ] {
            assert!(
                frame(vec![button(over_tab, true, key, modifiers)])
                    .1
                    .is_empty()
            );
            assert_eq!(
                frame(vec![button(over_tab, false, key, modifiers)]).1,
                [Action::CloseFile(FileId::Live(1))]
            );
        }

        let id = scroll::state_id("editor-tabs", model.epoch);
        let offset = || State::load(&context, id).unwrap().clamped_offset().x;
        assert_eq!(offset(), 0.);
        frame(vec![Event::PointerMoved(over_thumb)]);
        let (_, actions) = frame(vec![Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0., -40.),
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
            source: MouseWheelSource::Wheel,
        }]);
        frame(vec![]);
        assert!(offset() > 0., "колесо работает и над бегунком");
        assert!(actions.is_empty());
    }
}
