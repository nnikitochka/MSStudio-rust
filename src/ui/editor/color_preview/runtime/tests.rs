use super::*;
use std::path::Path;
#[test]
fn list_backdrop_membership_is_independent_of_plain_font_policy() {
    use crate::ui::editor::test_fixture;
    let (_, active) = test_fixture::editor(
        "title: '&eHeading'\nlore:\n  - '&aFirst'\n  - 'plain'\n  - '&bThird'\n  # &cComment\n  - '&dLast'\n",
        "list.yml",
        true,
    );
    let ready = |line, plain| prepare_row(&active.document, line, plain);
    let first = ready(2, false).list.unwrap();
    let plain = ready(3, true).list.unwrap();
    let third = ready(4, false).list.unwrap();
    assert!(ready(0, true).list.is_none());
    assert!(ready(1, true).list.is_none());
    assert!(ready(3, false).values.is_empty());
    let unchanged_plain = ready(3, false);
    assert!(unchanged_plain.list == Some(plain));
    assert!(unchanged_plain.raw.is_empty());
    assert!(ready(5, true).list.is_none());
    assert_eq!(first.member.next_item_start, Some(plain.member.item_start));
    assert_eq!(plain.member.next_item_start, Some(third.member.item_start));
    assert!(!ready(6, false).values.is_empty());

    let (_, mixed) = test_fixture::editor(
        "lore = [\n  \"&aFirst\", \"plain\",\n  \"&bLast\"\n]",
        "mixed.conf",
        true,
    );
    assert!(prepare_row(&mixed.document, 1, false).list.is_none());
    let list = super::super::list_at_line(&mixed.document, 1).unwrap();
    assert!(prepare_list_summary(&mixed.document, list, false).is_none());
    let mixed = prepare_row(&mixed.document, 1, true);
    assert_eq!(mixed.values.len(), 2);
    assert!(mixed.list.is_none());
}

#[test]
fn new_tab_waits_for_its_local_font_even_while_another_version_is_read() {
    let (_tx, rx) = mpsc::channel();
    let mut runtime = Runtime {
        target_version: Some("26.2".into()),
        resource: Some(ResourceJob {
            version: "26.1".into(),
            cancel: Arc::default(),
            rx,
        }),
        ..Default::default()
    };
    assert!(runtime.awaiting_local_bundle(true));
    assert!(!runtime.awaiting_local_bundle(false));
    runtime.resource.as_mut().unwrap().version = "26.2".into();
    runtime.checked = true;
    assert!(runtime.awaiting_local_bundle(true));
    runtime.download_resource = runtime.resource.take();
    // Проверка уже завершилась отсутствием архива. Ручная сеть не
    // удерживает текст, пока могла бы работать штатная раскладка.
    assert!(!runtime.awaiting_local_bundle(true));
}

#[test]
fn ready_bundle_status_survives_late_local_check() {
    let (_tx, rx) = mpsc::channel();
    let mut runtime = Runtime {
        target_version: Some("26.2".into()),
        bundle: Some(Arc::new(FontBundle {
            version: "26.2".into(),
            partial: false,
            needs_legacy_upgrade: false,
            obfuscation: Default::default(),
            providers: Vec::new(),
        })),
        status: Status::Loading,
        resource: Some(ResourceJob {
            version: "26.2".into(),
            cancel: Arc::default(),
            rx,
        }),
        ..Default::default()
    };
    assert_eq!(runtime.resource_status(), Status::Ready);
    runtime.resource = None;
    assert_eq!(runtime.resource_status(), Status::Ready);
}

#[test]
fn same_tall_viewport_does_not_request_rows_outside_the_budget() {
    use crate::ui::editor::test_fixture;
    let cap = super::super::MAX_ROWS;
    let source = (0..cap + 3)
        .map(|row| format!("name{row}: '&aValue'\n"))
        .collect::<String>();
    let (_, document) = test_fixture::editor(&source, "tall.yml", true);
    let ctx = Context::default();
    set_config(
        &ctx,
        FrameConfig {
            generation: 1,
            enabled: true,
            ..Default::default()
        },
    );
    super::super::begin(&ctx, &document, false);
    let verify = |first| super::super::prepare_visible(&ctx, &document, first..cap + 3);
    assert!(!verify(0));
    let batch = take_request(&ctx).unwrap();
    assert_eq!(batch.rows.len(), cap);
    let rows = batch
        .rows
        .iter()
        .map(|&line| {
            (
                line,
                Row {
                    list: None,
                    raw: String::new(),
                    values: Vec::new(),
                },
            )
        })
        .collect();
    publish_rows(&ctx, &batch, rows);
    assert!(verify(0));
    assert!(take_request(&ctx).is_none());
    // В следующий кадр обычная прокрутка добавляет лишь новую строку.
    ctx.run_ui(Default::default(), |_| {})
        .drop_without_applying_deltas();
    assert!(verify(1));
    let batch = take_request(&ctx).unwrap();
    assert_eq!(batch.rows.into_iter().collect::<Vec<_>>(), vec![cap]);
    assert_eq!(batch.visible.len(), cap);
}

#[test]
fn inline_values_use_verified_literals_and_preserve_quotes_and_neighbors() {
    let source = r#"{"&aKey":"plain","msg":"&aHello &cПривет","next":"<red>World</red>"}"#;
    let doc = crate::workspace::PreviewText::for_path(source.to_owned(), Path::new("x.json"));
    let row = prepare_row(&doc, 0, false);
    assert_eq!(row.values.len(), 2);
    let first = &row.values[0];
    assert_eq!(&source[first.range.clone()], r#""&aHello &cПривет""#);
    assert_eq!(&source[first.interior.clone()], "&aHello &cПривет");
    assert_eq!(first.styled.text, "Hello Привет");
    assert_eq!(row.values[1].styled.text, "World");
    assert_eq!(row.raw, source);
}
#[test]
fn exact_source_offsets_compose_unicode_escapes_and_removed_color_tags() {
    let source = r#"{"v":"\u0026aA\uD83D\uDE00<red>Ж</red>"}"#;
    let doc = crate::workspace::PreviewText::for_path(source.to_owned(), Path::new("x.json"));
    let row = prepare_row(&doc, 0, false);
    let value = &row.values[0];
    assert_eq!(value.styled.text, "A😀Ж");
    let offsets = [
        source.find('A').unwrap(),
        source.find(r"\uD83D").unwrap(),
        source.find('Ж').unwrap(),
        value.interior.end,
    ];
    for (boundary, expected) in value.boundaries.iter().zip(offsets) {
        assert_eq!(value.interior.start + usize::from(boundary.byte), expected);
        assert_eq!(
            usize::from(boundary.column),
            source[value.interior.start..expected].chars().count()
        );
    }
}
#[test]
fn properties_descriptions_without_formatting_are_prepared_with_chosen_font() {
    let source = "whoisLocation=&7Местоположение: {0}\nworkbenchCommandDescription=открывает верстак.\nworldCommandUsage=/<command> [мир]\nworldUsageDescription=перемещает между мирами, в незере или в верхнем мире, не изменяя выбранные значения.\n";
    let doc = crate::workspace::PreviewText::for_path(source.to_owned(), Path::new("x.properties"));
    for row in 0..4 {
        let prepared = prepare_row(&doc, row, true);
        assert_eq!(prepared.values.len(), 1, "row {row}");
        let value = &prepared.values[0];
        assert_eq!(value.styled.spans.is_empty(), row != 0);
        assert_eq!(
            value.boundaries.len(),
            value.styled.text.chars().count() + 1
        );
    }
    assert!(prepare_row(&doc, 1, false).values.is_empty());
}
#[test]
fn unsupported_multiline_or_plain_values_stay_literal() {
    let doc = crate::workspace::PreviewText::for_path(
        "a: '&aHi'\nb: plain\nc: '<red>one<newline>two'\n# &ccomment\n".to_owned(),
        Path::new("x.yaml"),
    );
    assert_eq!(prepare_row(&doc, 0, false).values.len(), 1);
    for row in 1..4 {
        assert!(prepare_row(&doc, row, false).values.is_empty());
    }
}
#[test]
fn color_click_reveals_on_press_and_ignores_jitter() {
    use crate::ui::test_support::HeadlessContextExt;
    use crate::ui::{
        Studio,
        editor::{folding, test_fixture, viewport::Viewport},
    };
    use eframe::egui::{Event, Modifiers, PointerButton, RawInput, Rect, pos2, vec2};
    use msstudio::editor_engine::Selection;
    let source = "motd: '&aHello &cПривет' # comment\nother: plain";
    let ctx = Context::default();
    let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let (mut workspace, mut active) = test_fixture::editor(source, "x.yml", true);
    let screen = Rect::from_min_size(pos2(0., 0.), vec2(680., 460.));
    let area = Rect::from_min_max(pos2(0., 40.), screen.max);
    let target = source.find("ривет").unwrap();
    let mut point = pos2(0., 0.);
    let mut drag_point = pos2(0., 0.);
    let mut key_point = pos2(0., 0.);
    set_config(
        &ctx,
        FrameConfig {
            generation: 1,
            enabled: true,
            mode: PreviewMode::Ide,
            include_plain: false,
            ..Default::default()
        },
    );
    let mut frame = |events: Vec<Event>, seed: bool| {
        let mut shown = String::new();
        ctx.run_headless_ui(
            RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| {
                if seed {
                    super::super::begin(&ctx, &active, true);
                    super::super::request(&ctx, &active, 0);
                    let batch = take_request(&ctx).unwrap();
                    let prepared = prepare_row(&batch.document, 0, false).values.pop().unwrap();
                    publish_rows(
                        &ctx,
                        &batch,
                        vec![(
                            0,
                            Row {
                                list: None,
                                raw: active.document.line(0).to_owned(),
                                values: vec![Value {
                                    range: prepared.range,
                                    interior: prepared.interior,
                                    styled: prepared.styled,
                                    boundaries: prepared.boundaries,
                                    bitmap: None,
                                }],
                            },
                        )],
                    );
                }
                let mut actions = Vec::new();
                let update = studio.virtual_document(ui, area, &active, true, &mut actions);
                let visual = folding::layout(
                    ui.painter(),
                    &active,
                    0,
                    None,
                    None,
                    &ISLAND_DARK.editor,
                    Localization::russian(),
                );
                shown = visual.galley.text().to_owned();
                {
                    let viewport =
                        Viewport::new(ui, area, active.document.line_count(), &ISLAND_DARK.editor);
                    let rect = Rect::from_min_size(
                        pos2(viewport.gutter.content().left(), area.top() + 6.),
                        vec2(400., visual.height()),
                    );
                    let origin = visual.origin(rect, viewport.cell_width);
                    if seed {
                        point = pos2(origin.x + visual.local_x(target).unwrap(), rect.center().y);
                        key_point = pos2(origin.x + visual.local_x(1).unwrap(), rect.center().y);
                    }
                    drag_point = pos2(
                        origin.x + visual.local_x(source.find("Hello").unwrap() + 1).unwrap(),
                        rect.center().y,
                    );
                }
                test_fixture::apply(&ctx, &mut workspace, &mut active, update, actions);
            },
        )
        .drop_without_applying_deltas();
        (
            shown,
            active.editor_buffer.as_ref().unwrap().primary,
            point,
            drag_point,
            key_point,
        )
    };
    let (shown, _, at, _, key) = frame(vec![], true);
    assert!(shown.contains("Hello Привет") && !shown.contains("&a"));
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(vec![Event::PointerMoved(at)], false);
    let (_, selected, _, _, _) = frame(vec![button(at, true)], false);
    assert_eq!(
        selected,
        Selection {
            anchor: target,
            head: target
        }
    );
    let (shown, selected, _, _, _) = frame(vec![], false);
    assert!(
        shown.contains("&aHello &cПривет"),
        "исходник раскрывается в следующем кадре без ожидания отпускания"
    );
    assert_eq!(
        selected,
        Selection {
            anchor: target,
            head: target
        }
    );
    // Небольшое движение между кадрами не выделяет исходные коды.
    let shifted = at + vec2(2., 1.);
    let (shown, selected, _, _, _) = frame(vec![Event::PointerMoved(shifted)], false);
    assert!(
        shown.contains("&aHello &cПривет"),
        "исходник должен раскрыться ещё до release"
    );
    assert_eq!(
        selected,
        Selection {
            anchor: target,
            head: target
        }
    );
    frame(
        vec![
            button(shifted, false),
            Event::PointerMoved(pos2(400., 100.)),
        ],
        false,
    );
    let (shown, selected, _, _, _) = frame(vec![], false);
    assert!(shown.contains("&aHello &cПривет"));
    assert_eq!(
        selected,
        Selection {
            anchor: target,
            head: target
        }
    );
    // Клик вне редактора (хедер) не сбрасывает сохранённую каретку,
    // но уже в следующем кадре значение снова рисуется цветным.
    let header = pos2(200., 20.);
    frame(vec![Event::PointerMoved(header)], false);
    frame(vec![button(header, true)], false);
    let (shown, selected, _, _, _) = frame(vec![], false);
    assert!(shown.contains("Hello Привет") && !shown.contains("&a"));
    assert_eq!(
        selected,
        Selection {
            anchor: target,
            head: target
        }
    );
    frame(vec![button(header, false)], false);
    // Повторный клик в цветной текст восстанавливает редактирование.
    frame(vec![Event::PointerMoved(at)], false);
    frame(vec![button(at, true)], false);
    frame(vec![button(at, false)], false);
    let (shown, selected, _, _, _) = frame(vec![], false);
    assert!(shown.contains("&aHello &cПривет"));
    assert_eq!(
        selected,
        Selection {
            anchor: target,
            head: target
        }
    );
    // Сначала возвращаемся к началу ключа и повторно видим цветное значение.
    frame(vec![Event::PointerMoved(key)], false);
    frame(vec![button(key, true)], false);
    frame(vec![button(key, false)], false);
    let (shown, _, _, _, _) = frame(vec![], false);
    assert!(!shown.contains("&a"));
    // После раскрытия настоящий drag использует геометрию видимого исходника.
    frame(vec![Event::PointerMoved(at)], false);
    frame(vec![button(at, true)], false);
    let (shown, _, _, drag_to, _) = frame(vec![], false);
    assert!(shown.contains("&aHello &cПривет"));
    let (_, selected, _, _, _) = frame(vec![Event::PointerMoved(drag_to)], false);
    assert_eq!(
        selected,
        Selection {
            anchor: target,
            head: source.find("Hello").unwrap() + 1
        }
    );
    frame(vec![button(drag_to, false)], false);
    let (_, selected, _, _, _) = frame(vec![], false);
    assert_eq!(
        selected,
        Selection {
            anchor: target,
            head: source.find("Hello").unwrap() + 1
        }
    );
    assert_eq!(&*active.document.text, source);
}

#[test]
fn inline_bitmap_preserves_source_glyph_baselines_in_every_config_format() {
    use crate::ui::test_support::HeadlessContextExt;
    use crate::ui::{
        Studio,
        editor::{folding, test_fixture, typography::Typography, viewport::VisualLine},
    };
    use eframe::egui::{ColorImage, RawInput};
    use msstudio::appearance::AppearanceScale;
    let ctx = Context::default();
    let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    ctx.run_headless_ui(RawInput::default(), |ui| {
        for scale in [
            AppearanceScale::Percent100,
            AppearanceScale::Percent125,
            AppearanceScale::Percent150,
        ] {
            Typography::apply(&ctx, scale);
            for (path, source) in [
                ("x.yml", "name: '&aHello' # suffix"),
                ("x.toml", "name = '&aHello' # suffix"),
                ("x.conf", r#"name = "&aHello" # suffix"#),
                ("x.json", r#"{"name":"&aHello","tail":128000}"#),
                ("x.properties", "name=&aHello"),
            ] {
                let (_, active) = test_fixture::editor(source, path, true);
                set_config(
                    &ctx,
                    FrameConfig {
                        generation: 1,
                        enabled: true,
                        mode: PreviewMode::Minecraft,
                        include_plain: false,
                        ..Default::default()
                    },
                );
                super::super::begin(&ctx, &active, true);
                super::super::request(&ctx, &active, 0);
                let batch = take_request(&ctx).unwrap();
                let prepared = prepare_row(&batch.document, 0, false).values.pop().unwrap();
                let interior_end = prepared.interior.end;
                let count = prepared.boundaries.len();
                let bitmap = Arc::new(BitmapView {
                    texture: ctx.load_texture(
                        "baseline-test",
                        ColorImage::filled([80, 26], egui::Color32::WHITE),
                        TextureOptions::NEAREST,
                    ),
                    width: 80,
                    height: 26,
                    obfuscation: None,
                    fallbacks: Vec::new(),
                    caret_x: (0..count).map(|i| i as f32 * 8.).collect(),
                });
                publish_rows(
                    &ctx,
                    &batch,
                    vec![(
                        0,
                        Row {
                            list: None,
                            raw: source.to_owned(),
                            values: vec![Value {
                                range: prepared.range,
                                interior: prepared.interior,
                                styled: prepared.styled,
                                boundaries: prepared.boundaries,
                                bitmap: Some(bitmap),
                            }],
                        },
                    )],
                );
                let raw = VisualLine::layout(
                    ui.painter(),
                    &active.document,
                    0,
                    None,
                    &ISLAND_DARK.editor,
                    false,
                );
                let styled = folding::layout(
                    ui.painter(),
                    &active,
                    0,
                    None,
                    None,
                    &ISLAND_DARK.editor,
                    Localization::russian(),
                );
                assert!(styled.is_mapped(), "{path}");
                if path == "x.json" {
                    assert!(styled.galley.text().contains("128,000"));
                    assert_eq!(active.document.text.as_ref(), source);
                }
                assert_eq!(styled.height(), raw.height(), "{path}");
                let baseline = |line: &VisualLine, first: bool| {
                    let row = &line.galley.rows[0];
                    let glyph = if first {
                        row.glyphs.first().unwrap()
                    } else {
                        row.glyphs.last().unwrap()
                    };
                    row.pos.y + glyph.pos.y - line.galley.size().y * 0.5
                };
                assert!(
                    (baseline(&raw, true) - baseline(&styled, true)).abs() <= 0.5,
                    "{path}: префикс смещён"
                );
                if interior_end < source.len() {
                    assert!(
                        (baseline(&raw, false) - baseline(&styled, false)).abs() <= 0.5,
                        "{path}: суффикс смещён"
                    );
                }
                super::super::advance_generation(&ctx, 0, false);
            }
        }
    })
    .drop_without_applying_deltas();
}

#[test]
fn first_document_paint_waits_for_projection_and_warm_tabs_do_not_wait() {
    use crate::ui::{
        Studio,
        editor::{surface, test_fixture},
        test_support::HeadlessContextExt,
    };
    use crate::{presentation::EditorDocument, workspace::FileId};
    use eframe::egui::{Event, ImeEvent, RawInput, Rect, Shape, pos2, vec2};
    use std::collections::BTreeSet;

    fn text(shape: &Shape) -> String {
        match shape {
            Shape::Text(text) => text.galley.text().to_owned(),
            Shape::Vec(group) => group.iter().map(text).collect(),
            _ => String::new(),
        }
    }
    let ctx = Context::default();
    let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let (_, a) = test_fixture::editor("first: '&aAlpha'\n# не значение: &a", "alpha.yml", true);
    let (_, mut b) = test_fixture::editor("second: '&bBeta'", "beta.yml", true);
    let (_, mut plain) = test_fixture::editor("plain", "plain.txt", true);
    b.id = FileId::ServerProperties;
    plain.id = FileId::BuildScript;
    let rect = Rect::from_min_size(pos2(0., 0.), vec2(680., 420.));
    let base = FrameConfig {
        generation: 1,
        enabled: true,
        ..Default::default()
    };
    set_config(
        &ctx,
        FrameConfig {
            resources_pending: true,
            ..base
        },
    );

    let frame = |active: &EditorDocument, ready: Option<(&Batch, bool)>, event: Option<Event>| {
        let typing = event.is_some();
        let events = event.into_iter().collect();
        let output = ctx.run_headless_ui(
            RawInput {
                screen_rect: Some(rect),
                events,
                ..Default::default()
            },
            |ui| {
                if let Some((batch, partial)) = ready {
                    let rows = batch
                        .rows
                        .iter()
                        .take(if partial { 1 } else { usize::MAX })
                        .map(|&line| {
                            let row = prepare_row(&batch.document, line, false);
                            (
                                line,
                                Row {
                                    list: None,
                                    raw: row.raw,
                                    values: row
                                        .values
                                        .into_iter()
                                        .map(|value| Value {
                                            range: value.range,
                                            interior: value.interior,
                                            styled: value.styled,
                                            boundaries: value.boundaries,
                                            bitmap: None,
                                        })
                                        .collect(),
                                },
                            )
                        })
                        .collect();
                    publish_rows(&ctx, batch, rows);
                }
                let update = studio.virtual_document(ui, rect, active, true, &mut Vec::new());
                if typing {
                    assert!(update.is_none(), "ввод в невидимый редактор");
                }
                release_unseen(&ctx);
            },
        );
        let shown: String = output
            .shapes
            .iter()
            .map(|shape| text(&shape.shape))
            .collect();
        output.drop_without_applying_deltas();
        (shown, take_request(&ctx))
    };

    let typing = || Some(Event::Text("невидимый ввод".into()));
    // Preedit не рисует скрытый документ даже при чистом пакете IME.
    let preedit = Event::Ime(ImeEvent::Preedit {
        text: "ねこ".into(),
        active_range_chars: None,
    });
    assert_eq!(frame(&a, None, Some(preedit)).0, "");
    // Ожидающий локальный ресурс не вызывает временную IDE-раскладку.
    assert_eq!(frame(&a, None, typing()).0, "");
    assert!(frame(&a, None, typing()).1.is_none());
    set_config(&ctx, base);
    let (cold_a, work_a) = frame(&a, None, typing());
    assert_eq!(cold_a, "");
    let work_a = work_a.unwrap();
    assert_eq!(work_a.rows, BTreeSet::from([0, 1]));
    assert_eq!(frame(&a, None, typing()).0, "");
    let (partial, pending) = frame(&a, Some((&work_a, true)), typing());
    assert_eq!(partial, "");
    assert_eq!(pending.unwrap().rows, work_a.rows);
    let (warm_a, pending) = frame(&a, Some((&work_a, false)), None);
    assert!(
        warm_a.contains("Alpha") && !warm_a.contains("&aAlpha"),
        "{warm_a:?}"
    );
    assert!(pending.is_none());

    let (cold_b, work_b) = frame(&b, None, None);
    assert_eq!(cold_b, "");
    assert!(!accepts_batch(&ctx, &work_a));
    let (warm_b, pending) = frame(&b, Some((&work_b.unwrap(), false)), None);
    assert!(warm_b.contains("Beta") && !warm_b.contains("&bBeta"));
    assert!(pending.is_none());

    // Именно первый кадр после смены файла, а не новый результат worker.
    for (doc, expected) in [(&a, "Alpha"), (&b, "Beta"), (&a, "Alpha")] {
        let (shown, pending) = frame(doc, None, None);
        assert!(shown.contains(expected));
        assert!(!shown.contains("&aAlpha") && !shown.contains("&bBeta"));
        assert!(pending.is_none());
    }
    assert!(frame(&plain, None, None).0.contains("plain"));
    assert!(frame(&a, None, None).0.contains("Alpha"));
    assert!(frame(&b, None, None).0.contains("Beta"));
    ctx.data_mut(|data| surface::release_widget(data, super::super::owner(&a)));
    let (shown, pending) = frame(&a, None, None);
    assert_eq!(shown, "");
    assert!(pending.is_some());
}

#[test]
fn inline_layout_maps_clicks_and_restores_original_under_caret() {
    use crate::ui::test_support::HeadlessContextExt;
    use crate::{
        localization::Localization,
        theme::ISLAND_DARK,
        ui::{
            Studio,
            editor::{folding, test_fixture},
        },
    };
    use eframe::egui::{Context, RawInput, pos2};
    use msstudio::editor_engine::Selection;
    let source = "motd: '&aHello &kПривет&r' # comment\nother: plain";
    let ctx = Context::default();
    let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let (mut workspace, mut active) = test_fixture::editor(source, "x.yml", true);
    let _ = ctx.run_headless_ui(RawInput::default(), |ui| {
        set_config(
            &ctx,
            FrameConfig {
                generation: 1,
                enabled: true,
                mode: PreviewMode::Ide,
                include_plain: false,
                ..Default::default()
            },
        );
        super::super::begin(&ctx, &active, true);
        super::super::request(&ctx, &active, 0);
        let batch = take_request(&ctx).unwrap();
        let prepared = prepare_row(&batch.document, 0, false);
        assert_eq!(prepared.values.len(), 1);
        let prepared = prepared.values.into_iter().next().unwrap();
        let bounds = prepared.interior.clone();
        publish_rows(
            &ctx,
            &batch,
            vec![(
                0,
                Row {
                    list: None,
                    raw: active.document.line(0).to_owned(),
                    values: vec![Value {
                        range: prepared.range,
                        interior: prepared.interior,
                        styled: prepared.styled,
                        boundaries: prepared.boundaries,
                        bitmap: None,
                    }],
                },
            )],
        );
        let layout = |doc: &crate::presentation::EditorDocument| {
            folding::layout(
                ui.painter(),
                doc,
                0,
                None,
                None,
                &ISLAND_DARK.editor,
                Localization::russian(),
            )
        };
        let shown = layout(&active);
        assert!(shown.galley.text().contains("Hello Привет"));
        assert!(!shown.galley.text().contains("&a"));
        assert!(shown.galley.text().contains("# comment"));
        // &k не меняет цвет, поэтому native text layout склеивает обе части
        // в одну секцию. Анимироваться должна только часть после &k.
        let map = shown.fold_map().unwrap();
        let display = map.native_mask.display(
            ui.painter(),
            pos2(20., 20.),
            &shown.galley,
            map.range().start,
        );
        assert!(Arc::ptr_eq(&display.job, &shown.galley.job));
        let base = &shown.galley.rows[0];
        let animated = &display.rows[0].visuals.mesh.vertices;
        let plain = &base.visuals.mesh.vertices;
        let first = base.glyphs.iter().position(|g| g.chr == 'П').unwrap();
        let a = base.glyphs[first].first_vertex as usize;
        let b = base.glyphs[first + "Привет".chars().count()].first_vertex as usize;
        assert_eq!(&animated[..a], &plain[..a]);
        assert_ne!(&animated[a..b], &plain[a..b]);
        assert_eq!(&animated[b..], &plain[b..]);
        // Нажимаем между буквами П и р, когда перед текстом
        // скрыты цветовой код и код обфускации.
        let glyph = shown.galley.text().find("ривет").unwrap();
        let index = shown.galley.text()[..glyph].chars().count();
        let x = shown
            .galley
            .pos_from_cursor(egui::text::CCursor::new(index))
            .left();
        let caret = shown.hit(pos2(x, 8.), pos2(0., 0.)).0;
        assert_eq!(caret, source.find("ривет").unwrap());
        assert!((shown.local_x(caret).unwrap() - x).abs() < 0.01);
        let marks = shown.range_rects(bounds.start + 1..bounds.end - 1, pos2(0., 0.), 0.);
        assert_eq!(marks.len(), 1);
        test_fixture::select(
            &mut workspace,
            &mut active,
            Selection {
                anchor: caret,
                head: caret,
            },
        );
        assert_eq!(layout(&active).galley.text(), active.document.line(0));
        let outside = source.find("other").unwrap();
        test_fixture::select(
            &mut workspace,
            &mut active,
            Selection {
                anchor: outside,
                head: outside,
            },
        );
        assert!(layout(&active).galley.text().contains("Hello Привет"));
        assert_eq!(&*active.document.text, source);
    });
}

#[test]
fn long_list_keeps_offscreen_colour_without_retaining_its_rows() {
    let source = format!(
        "list = [\n  \"&aЦвет\",\n{}  \"это самый длинный полностью обычный пункт\",
  \"\"\n]\n",
        "  \"plain\",\n".repeat(180),
    );
    let (_, active) = crate::ui::editor::test_fixture::editor(&source, "list.conf", true);
    let list = super::super::list_at_line(&active.document, 91).unwrap();
    let summary = super::prepare_list_summary(&active.document, list, false).unwrap();
    assert!(summary.has_preview);
    assert_eq!((summary.first, summary.last), (1, 183));
    assert_eq!(summary.widest.0, 182);
    let plain = super::prepare_row(&active.document, 91, false);
    assert!(plain.values.is_empty() && plain.raw.is_empty() && plain.list.is_some());
    assert!(
        super::prepare_row(&active.document, 183, false)
            .list
            .is_some()
    );
}

#[test]
fn active_list_projects_all_plain_empty_and_style_only_members_but_not_other_lists() {
    let source = "lore: \n  - '&f'\n  - 'Игровой текст без кодов'\n  - ''\nplain: \n  - 'обычный'\n  - 'ещё'\noutside: 'IDE'\n";
    let (_, active) = crate::ui::editor::test_fixture::editor(source, "list.yml", true);
    let ctx = Context::default();
    set_config(
        &ctx,
        FrameConfig {
            generation: 1,
            enabled: true,
            ..Default::default()
        },
    );
    super::super::begin(&ctx, &active, false);
    assert!(!super::super::prepare_visible(&ctx, &active, 0..8));
    let batch = take_request(&ctx).unwrap();
    let result = prepare_batch_rows(&batch, false);
    assert_eq!(
        result.summaries.iter().filter(|(_, s)| s.is_some()).count(),
        1
    );
    let row = |index| {
        &result
            .rows
            .iter()
            .find(|(line, _)| *line == index)
            .unwrap()
            .1
    };
    for (index, expected) in [(1, ""), (2, "Игровой текст без кодов"), (3, "")]
    {
        let row = row(index);
        assert!(row.list.is_some());
        let value = &row.values[0];
        assert_eq!(value.styled.text, expected);
        assert_eq!(
            value.boundaries.last().unwrap().byte as usize,
            value.interior.len()
        );
    }
    for line in [5, 6] {
        let row = row(line);
        assert!(row.values.is_empty() && row.list.is_none());
    }
    assert!(prepare_row(&active.document, 7, false).values.is_empty());
}

#[test]
fn list_reveal_restores_raw_row_without_changing_canonical_geometry() {
    use crate::ui::{
        Studio,
        editor::{folding, test_fixture},
        test_support::HeadlessContextExt,
    };
    use eframe::egui::{CornerRadius, RawInput, Rect, Shape, epaint::RectShape, pos2, vec2};
    use msstudio::editor_engine::Selection;
    let ctx = Context::default();
    let _studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let source = "lore = [\n  \"&a&b&c&dLong message\",\n    \"short\", # comment\n  \"&f\",\n  \"\"\n]\namount = 128000\n";
    let (mut workspace, mut active) = test_fixture::editor(source, "list.conf", true);
    set_config(
        &ctx,
        FrameConfig {
            generation: 1,
            enabled: true,
            ..Default::default()
        },
    );
    let output = ctx.run_headless_ui(RawInput::default(), |ui| {
        super::super::begin(&ctx, &active, false);
        assert!(!super::super::prepare_visible(&ctx, &active, 0..7));
        let batch = take_request(&ctx).unwrap();
        let PreparedBatch { rows, summaries } = prepare_batch_rows(&batch, false);
        publish(
            &ctx,
            &batch,
            rows.into_iter()
                .map(|(index, prepared)| {
                    (
                        index,
                        Row {
                            list: prepared.list,
                            raw: prepared.raw,
                            values: prepared
                                .values
                                .into_iter()
                                .map(|p| Value {
                                    range: p.range,
                                    interior: p.interior,
                                    styled: p.styled,
                                    boundaries: p.boundaries,
                                    bitmap: None,
                                })
                                .collect(),
                        },
                    )
                })
                .collect(),
            summaries,
        );
        let layout = |doc: &crate::presentation::EditorDocument, line| {
            folding::layout(
                ui.painter(),
                doc,
                line,
                None,
                None,
                &ISLAND_DARK.editor,
                Localization::russian(),
            )
        };
        let baseline: Vec<_> = (1..=4)
            .map(|line| layout(&active, line).list_edges().unwrap())
            .collect();
        let verify = |doc: &crate::presentation::EditorDocument, skipped: &[usize]| {
            let first = (1..=4).find(|line| !skipped.contains(line)).unwrap();
            let expected = layout(doc, first).list_edges().unwrap();
            let tolerance = 1. / ui.pixels_per_point() + 0.1;
            for line in 1..=4 {
                let visual = layout(doc, line);
                if skipped.contains(&line) {
                    assert!(visual.list_edges().is_none(), "{line} still has a backdrop");
                    assert_eq!(visual.galley.text(), doc.document.line(line), "{line}");
                    continue;
                }
                let actual = visual.list_edges().unwrap();
                assert_eq!(
                    actual,
                    baseline[line - 1],
                    "соседний ряд изменил координаты"
                );
                assert!(
                    (actual.0 - expected.0).abs() <= tolerance,
                    "{line}: {actual:?} {expected:?}"
                );
                assert!(
                    (actual.1 - expected.1).abs() <= tolerance,
                    "{line}: {actual:?} {expected:?}"
                );
                let raw = doc.document.line(line);
                let start = doc.document.line_range(line).start;
                let open = start + raw.find('"').unwrap();
                let close = start + raw.rfind('"').unwrap();
                let map = visual.fold_map().unwrap();
                let galley = &visual.galley;
                let row = &galley.rows[0];
                let x = |byte| {
                    let index = map.source_glyph_index(byte, galley.text()).unwrap();
                    let glyph = &row.glyphs[index];
                    (row.pos.x + glyph.pos.x, row.pos.x + glyph.max_x())
                };
                let (left, right) = map.list_edges(galley).unwrap();
                assert!(x(open).1 <= left + tolerance && x(close).0 >= right - tolerance);
                if line == 2 {
                    let origin = visual.origin(
                        Rect::from_min_size(pos2(0., 0.), vec2(500., visual.height())),
                        0.,
                    );
                    let gap = origin + vec2(right - 2., row.height() / 2.);
                    assert_eq!(visual.hit(gap, origin).0, close);
                }
                assert!(!galley.text().contains("&a") && !galley.text().contains("&f"));
            }
        };
        verify(&active, &[]);
        let source_at = |doc: &crate::presentation::EditorDocument, line| {
            doc.document.line_range(line).start + doc.document.line(line).find('"').unwrap() + 1
        };
        let grouped = super::super::config(&ctx);
        let prepared = super::super::row(&ctx, &active, 1).unwrap().0;
        set_config(
            &ctx,
            FrameConfig {
                split_list_backdrops: true,
                ..grouped
            },
        );
        assert_eq!(
            folding::aligned_list_extent(ui.painter(), &active, &ISLAND_DARK.editor, 8.),
            0.
        );
        assert!(super::super::list_lines(&ctx, &active).is_empty());
        assert!(super::super::prepare_visible(&ctx, &active, 0..7));
        assert!(take_request(&ctx).is_none());
        assert!(Arc::ptr_eq(
            &prepared,
            &super::super::row(&ctx, &active, 1).unwrap().0
        ));
        let mut quote_positions = Vec::new();
        for line in 1..=4 {
            assert!(super::super::list_row(&ctx, &active, line).is_none());
            let visual = layout(&active, line);
            assert!(visual.list_edges().is_none());
            let rendered = visual.galley.text();
            assert!(!rendered.contains("&a") && !rendered.contains("&f"));
            let close = active.document.line_range(line).start
                + active.document.line(line).rfind('"').unwrap();
            let index = visual
                .fold_map()
                .unwrap()
                .source_glyph_index(close, rendered)
                .unwrap();
            let glyph = &visual.galley.rows[0].glyphs[index];
            let visual_row =
                Rect::from_min_size(pos2(20., line as f32 * 33.), vec2(600., visual.height()));
            let origin = visual.origin(visual_row, 0.);
            let hit = origin
                + vec2(
                    visual.galley.rows[0].pos.x
                        + glyph.pos.x
                        + (glyph.max_x() - glyph.pos.x) * 0.25,
                    visual.height() / 2.,
                );
            assert_eq!(visual.hit(hit, origin).0, close);
            quote_positions.push(glyph.pos.x);
            visual.decorate(ui.painter(), visual_row, None);
        }
        assert!(quote_positions[0] > quote_positions[1]);
        assert!(quote_positions[1] > quote_positions[3]);
        let number = layout(&active, 6);
        assert!(number.galley.text().contains("128,000"));
        number.decorate(
            ui.painter(),
            Rect::from_min_size(pos2(20., 6. * 33.), vec2(600., number.height())),
            None,
        );
        // Раскрытие строки и выделение используют исходные границы даже
        // без общего фона; включение обратно не требует нового пакета.
        let byte = source_at(&active, 1);
        test_fixture::select(&mut workspace, &mut active, Selection::caret(byte));
        super::super::begin(&ctx, &active, true);
        assert_eq!(layout(&active, 1).galley.text(), active.document.line(1));
        assert!(layout(&active, 2).galley.text().contains("short"));
        super::super::begin(&ctx, &active, false);
        set_config(&ctx, grouped);
        verify(&active, &[]);
        for line in 1..=4 {
            let byte = source_at(&active, line);
            test_fixture::select(&mut workspace, &mut active, Selection::caret(byte));
            super::super::begin(&ctx, &active, true);
            assert!(super::super::revealed_list_rows(&ctx, &active).contains(&Some(line)));
            verify(&active, &[line]);
            super::super::begin(&ctx, &active, false);
            verify(&active, &[]);
        }
        let anchor = source_at(&active, 1);
        let head = source_at(&active, 3);
        test_fixture::select(&mut workspace, &mut active, Selection { anchor, head });
        super::super::begin(&ctx, &active, true);
        verify(&active, &[1, 3]);
        super::super::begin(&ctx, &active, false);
        verify(&active, &[]);
        assert_eq!(&*active.document.text, source);

        // Принятая правка ещё не получила новый цветовой пакет:
        // остальные строки остаются в старом подтверждённом габарите.
        use crate::presentation::{EditorBatch, EditorInput};
        let at = active.document.text.find("Long message").unwrap();
        test_fixture::select(&mut workspace, &mut active, Selection::caret(at));
        super::super::begin(&ctx, &active, true);
        let change = workspace.apply_editor_batch(
            EditorBatch {
                id: active.id,
                epoch: active.epoch,
                generation: active.generation,
                revision: active.editor_buffer.as_ref().unwrap().revision,
                commands: vec![EditorInput::ReplaceRange {
                    range: at..at + "Long message".len(),
                    text: "A substantially different and longer message".into(),
                }],
            },
            std::time::Instant::now(),
        );
        assert!(change.changed);
        test_fixture::sync(&workspace, &mut active);
        super::super::begin(&ctx, &active, true);
        verify(&active, &[1]);
    });
    fn gather(shape: &Shape, marks: &mut Vec<RectShape>) {
        match shape {
            Shape::Rect(mark) if mark.fill == super::super::list_backdrop::tint() => {
                marks.push(mark.clone());
            }
            Shape::Vec(group) => group.iter().for_each(|shape| gather(shape, marks)),
            _ => {}
        }
    }
    let mut marks = Vec::new();
    for shape in &output.shapes {
        gather(&shape.shape, &mut marks);
    }
    assert_eq!(marks.len(), 5);
    assert!(
        marks
            .iter()
            .all(|mark| mark.corner_radius == CornerRadius::same(4))
    );
    assert!(
        marks
            .windows(2)
            .all(|pair| pair[0].rect.bottom() < pair[1].rect.top())
    );
    output.drop_without_applying_deltas();
}
