use super::*;

#[test]
fn modal_editor_preserves_scroll_selection_and_pending_reveal() {
    use crate::{localization::Localization, presentation::BufferView, workspace::FileId};
    use eframe::egui::{
        Context, Event, Modifiers, OutputCommand, RawInput, UiBuilder, scroll_area::State,
    };
    use msstudio::editor_engine::{EditorBuffer, Selection, TextLimit};

    let context = Context::default();
    let studio = Studio::demo(&context, Localization::russian(), false, false, false);
    let rect = Rect::from_min_size(pos2(0., 0.), vec2(640., 400.));
    let source = (format!("key: {}\n", "x".repeat(130))).repeat(150);
    let buffer = EditorBuffer::new(source, TextLimit::default()).unwrap();
    let document =
        PreviewText::for_engine_snapshot(buffer.view().clone(), std::path::Path::new("x.yml"));
    let selection = Selection { anchor: 0, head: 7 };
    let mut active = EditorDocument {
        folding: None,
        nbt_edit: None,
        epoch: 1,
        id: FileId::Live(7),
        generation: 1,
        document_editable: true,
        editable: true,
        editor_buffer: Some(BufferView {
            revision: buffer.revision(),
            caret_count: 1,
            primary: selection,
            displayed_caret: 7,
        }),
        document,
        caret: (1, 8),
        scroll: Some([90, 530]),
        restore_scroll: true,
        reveal_caret: false,
    };
    let owner = surface::widget_id(active.epoch, active.id, active.generation);
    let normal_id = scroll::state_id("editor-preview", owner);
    let frozen_id = scroll::frozen_state_id("editor-preview");
    let frame = |active: &EditorDocument, enabled: bool, events: Vec<Event>| {
        let mut actions = Vec::new();
        let mut update = None;
        let output = context.run_headless_ui(
            RawInput {
                screen_rect: Some(rect),
                events,
                ..Default::default()
            },
            |ui| {
                let mut render = |ui: &mut Ui| {
                    update = studio.virtual_document(ui, rect, active, true, &mut actions);
                };
                if enabled {
                    render(ui)
                } else {
                    ui.scope_builder(UiBuilder::new().disabled(), render);
                }
            },
        );
        (actions, update, output)
    };
    for preview in [false, true] {
        if preview {
            active.editor_buffer = None;
        }
        active.restore_scroll = true;
        active.reveal_caret = false;
        let (_, _, output) = frame(&active, true, vec![]);
        output.drop_without_applying_deltas();
        let before = State::load(&context, normal_id).unwrap().clamped_offset();
        assert_eq!(before, vec2(90., 530.));
        active.restore_scroll = false;
        active.reveal_caret = true;
        let (actions, update, output) = frame(
            &active,
            false,
            vec![
                Event::Text("not an edit".into()),
                Event::Copy,
                Event::Paste("not a paste".into()),
                Event::PointerButton {
                    pos: pos2(550., 100.),
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::CTRL,
                },
                Event::PointerButton {
                    pos: pos2(550., 100.),
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::CTRL,
                },
            ],
        );
        assert!(actions.is_empty() && update.is_none());
        assert!(
            output
                .platform_output
                .commands
                .iter()
                .all(|command| !matches!(
                    command,
                    OutputCommand::OpenUrl(_)
                        | OutputCommand::CopyText(_)
                        | OutputCommand::TextSelectionSettled(_)
                ))
        );
        output.drop_without_applying_deltas();
        assert_eq!(
            State::load(&context, normal_id).unwrap().clamped_offset(),
            before
        );
        assert_eq!(
            State::load(&context, frozen_id).unwrap().clamped_offset(),
            before
        );
        if let Some(model) = &active.editor_buffer {
            assert_eq!(model.primary, selection);
        }
        let (actions, _, output) = frame(&active, true, vec![]);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a,Action::CaretRevealHandled(file) if *file==active.id))
        );
        output.drop_without_applying_deltas();
    }
}

#[test]
fn custom_selection_has_idea_seams_newline_width_and_unmodified_glyph_colors() {
    use crate::{
        localization::Localization, presentation::BufferView, theme::ISLAND_DARK, workspace::FileId,
    };
    use eframe::egui::{Context, RawInput, Shape, ViewportId};
    use msstudio::editor_engine::{EditorBuffer, Selection, TextLimit};
    let source = "  plugin-profiling: false\n  connection-throttle: 4000\n  query-plugins: true\n  deprecated-verbose: default\n  shutdown-message: Server closed";
    let anchor = source.find("\n  query-plugins").unwrap();
    let end = source.find("\n  shutdown-message").unwrap();
    let buffer = EditorBuffer::new(source.into(), TextLimit::default()).unwrap();
    let document =
        PreviewText::for_engine_snapshot(buffer.view().clone(), std::path::Path::new("test.yml"));
    let doc = EditorDocument {
        folding: None,
        nbt_edit: None,
        epoch: 1,
        id: FileId::Live(7),
        generation: 1,
        document_editable: true,
        editable: true,
        editor_buffer: Some(BufferView {
            revision: buffer.revision(),
            caret_count: 1,
            primary: Selection {
                anchor: end,
                head: anchor,
            },
            displayed_caret: anchor,
        }),
        caret: document.line_column(anchor),
        document,
        scroll: None,
        restore_scroll: false,
        reveal_caret: false,
    };
    for scale in [1_f32, 1.25, 2.] {
        let context = Context::default();
        let studio = Studio::demo(&context, Localization::russian(), false, false, false);
        let area = Rect::from_min_size(pos2(0., 0.), vec2(680., 420.));
        let frame = |active: bool| {
            let mut raw = RawInput {
                screen_rect: Some(area),
                focused: true,
                ..Default::default()
            };
            raw.viewports
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            context.run_headless_ui(raw, |ui| {
                let _ = studio.virtual_document(ui, area, &doc, active, &mut Vec::new());
            })
        };
        let output = frame(true);
        let fill = color(ISLAND_DARK.editor.selection);
        let meshes = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Mesh(mesh) if mesh.vertices.iter().any(|vertex| vertex.color == fill) => {
                    Some(mesh)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(meshes.len(), 3);
        let first_width = meshes[0].calc_bounds().width();
        assert!(first_width < 20.);
        let upper = meshes[1].calc_bounds();
        let lower = meshes[2].calc_bounds();
        assert!((upper.bottom() - lower.top()).abs() < 1. / scale);
        let x_at = |mesh: &eframe::egui::epaint::Mesh, y: f32| {
            mesh.vertices
                .iter()
                .filter(|vertex| vertex.color == fill && (vertex.pos.y - y).abs() < 0.02)
                .map(|vertex| vertex.pos.x)
                .fold(f32::INFINITY, f32::min)
        };
        assert!((x_at(meshes[1], upper.bottom()) - x_at(meshes[2], lower.top())).abs() < 0.02);
        let fg = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text().contains("query-plugins") => Some(
                    text.galley
                        .job
                        .sections
                        .iter()
                        .map(|section| section.format.color)
                        .collect::<Vec<_>>(),
                ),
                _ => None,
            })
            .unwrap();
        output.drop_without_applying_deltas();
        let inactive = frame(false);
        let inactive_fill = color(ISLAND_DARK.editor.inactive_selection);
        assert!(inactive.shapes.iter().any(|shape|matches!(&shape.shape,Shape::Mesh(mesh) if mesh.vertices.iter().any(|vertex|vertex.color==inactive_fill))));
        assert!(inactive.shapes.iter().any(|shape|matches!(&shape.shape,Shape::Text(text) if text.galley.text().contains("query-plugins") && text.galley.job.sections.iter().map(|section|section.format.color).eq(fg.iter().copied()))));
        inactive.drop_without_applying_deltas();
    }
}

#[test]
fn idle_ime_notifications_and_copy_do_not_restart_the_visible_caret_or_selection() {
    use crate::{localization::Localization, presentation::EditorBatch, theme::ISLAND_DARK};
    use eframe::egui::{Context, Event, ImeEvent, Key, Modifiers, RawInput, Shape};
    use msstudio::editor_engine::Selection;
    let ctx = Context::default();
    ctx.set_os(eframe::egui::os::OperatingSystem::Nix);
    let studio = Studio::demo(&ctx, Localization::russian(), false, false, false);
    let source = "alpha: beta\nsecond: gamma\n";
    let (mut workspace, mut document) = test_fixture::editor(source, "test.yml", true);
    test_fixture::select(
        &mut workspace,
        &mut document,
        Selection {
            anchor: 11,
            head: 7,
        },
    );
    let area = Rect::from_min_size(pos2(0., 0.), vec2(680., 420.));
    let frame = |workspace: &mut _, document: &mut EditorDocument, time, active, events| {
        let mut actions = Vec::new();
        let mut update = None;
        let output = ctx.run_headless_ui(
            RawInput {
                screen_rect: Some(area),
                focused: true,
                time: Some(time),
                events,
                ..Default::default()
            },
            |ui| {
                let target = EditorBatch {
                    epoch: document.epoch,
                    id: document.id,
                    generation: document.generation,
                    revision: document.editor_buffer.as_ref().unwrap().revision,
                    commands: Vec::new(),
                };
                if active && let Some(input) = surface::take_prepaint_input(ui.ctx(), target) {
                    test_fixture::apply(ui.ctx(), workspace, document, Some(Ok(input)), Vec::new());
                }
                update = studio.virtual_document(ui, area, document, active, &mut actions);
            },
        );
        test_fixture::apply(&ctx, workspace, document, update, actions);
        let caret = output.shapes.iter().any(|shape| matches!(&shape.shape, Shape::Path(path) if path.fill == color(ISLAND_DARK.editor.caret)));
        let selection = |fill| {
            output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Mesh(mesh)
                        if mesh
                            .vertices
                            .iter()
                            .any(|vertex| vertex.color == color(fill)) =>
                    {
                        Some(mesh.calc_bounds())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let active_fill = selection(ISLAND_DARK.editor.selection);
        let inactive_fill = selection(ISLAND_DARK.editor.inactive_selection);
        output.drop_without_applying_deltas();
        (caret, active_fill, inactive_fill)
    };
    let empty = || {
        Event::Ime(ImeEvent::Preedit {
            text: String::new(),
            active_range_chars: Some(0..0),
        })
    };
    let key = |key, modifiers| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let initial = frame(&mut workspace, &mut document, 10., true, vec![]);
    assert!(initial.0);
    assert!(!initial.1.is_empty());
    for (time, events, visible) in [
        (10.2, vec![empty()], true),
        (10.6, vec![empty()], false),
        (
            10.8,
            vec![Event::Ime(ImeEvent::Commit(String::new()))],
            false,
        ),
        (11.05, vec![empty()], true),
        (11.6, vec![Event::Copy], false),
        (11.65, vec![key(Key::ArrowUp, Modifiers::CTRL)], false),
    ] {
        let next = frame(&mut workspace, &mut document, time, true, events);
        assert_eq!(next.0, visible, "caret at {time}");
        assert_eq!(next.1, initial.1, "selection at {time}");
    }
    let inactive = frame(&mut workspace, &mut document, 11.7, false, vec![]);
    assert!(!inactive.0 && inactive.1.is_empty());
    assert_eq!(inactive.2, initial.1);
    let restored = frame(&mut workspace, &mut document, 11.8, true, vec![]);
    assert!(restored.0);
    assert_eq!(restored.1, initial.1);
    assert_eq!(document.document.text.as_ref(), source);
    let before = frame(&mut workspace, &mut document, 12.4, true, vec![]);
    assert!(!before.0);
    let byte = document.editor_buffer.as_ref().unwrap().displayed_caret;
    let edited = frame(
        &mut workspace,
        &mut document,
        12.5,
        true,
        vec![key(Key::Delete, Modifiers::NONE)],
    );
    assert!(edited.0);
    assert!(edited.1.is_empty());
    assert_eq!(
        document.editor_buffer.as_ref().unwrap().displayed_caret,
        byte
    );
    assert_ne!(document.document.text.as_ref(), source);
    let hidden = frame(&mut workspace, &mut document, 13.1, true, vec![empty()]);
    assert!(!hidden.0);
    let undo = frame(
        &mut workspace,
        &mut document,
        13.2,
        true,
        vec![key(Key::Z, Modifiers::CTRL)],
    );
    assert!(undo.0);
    assert_eq!(document.document.text.as_ref(), source);
}

#[test]
fn multiline_ime_projects_visible_rows_without_persisting_scroll_or_editing_then_escape_restores() {
    use crate::{
        localization::Localization,
        presentation::{BufferView, EditorInput},
        workspace::FileId,
    };
    use eframe::egui::{
        Context, Event, ImeEvent, Key, Modifiers, RawInput, Shape, scroll_area::State,
    };
    use msstudio::editor_engine::{EditorBuffer, Selection, TextLimit};

    let context = Context::default();
    let studio = Studio::demo(&context, Localization::russian(), false, false, false);
    let source = format!(
        "{}first old\n{}last tail\n{}",
        "before\n".repeat(20),
        "middle\n".repeat(100),
        "after\n".repeat(200)
    );
    let start = source.find("old").unwrap();
    let end = source.find(" tail").unwrap();
    let buffer = EditorBuffer::new(source.clone(), TextLimit::default()).unwrap();
    let document =
        PreviewText::for_engine_snapshot(buffer.view().clone(), std::path::Path::new("x.txt"));
    let mut active = EditorDocument {
        folding: None,
        nbt_edit: None,
        epoch: 1,
        id: FileId::Live(7),
        generation: 1,
        document_editable: true,
        editable: true,
        editor_buffer: Some(BufferView {
            revision: buffer.revision(),
            caret_count: 1,
            primary: Selection {
                anchor: start,
                head: end,
            },
            displayed_caret: end,
        }),
        document,
        caret: (122, 5),
        scroll: Some([0, 400]),
        restore_scroll: true,
        reveal_caret: false,
    };
    let rect = Rect::from_min_size(pos2(20., 50.), vec2(640., 390.));
    let owner = surface::widget_id(active.epoch, active.id, active.generation);
    let source_scroll = scroll::state_id("editor-preview", owner);
    let ime_scroll = scroll::state_id("editor-ime-projection", Id::unique("active-editor-ime"));
    let frame = |active: &EditorDocument, events: Vec<Event>| {
        let mut actions = Vec::new();
        let mut response = None;
        let output = context.run_headless_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(800., 500.))),
                events,
                ..Default::default()
            },
            |ui| {
                response = studio.virtual_document(ui, rect, active, true, &mut actions);
            },
        );
        (actions, response, output)
    };
    let (_, _, output) = frame(&active, vec![]);
    output.drop_without_applying_deltas();
    assert_eq!(
        State::load(&context, source_scroll)
            .unwrap()
            .clamped_offset()
            .y,
        400.
    );
    active.restore_scroll = false;
    let (actions, response, output) = frame(
        &active,
        vec![Event::Ime(ImeEvent::Preedit {
            text: "甲\n🐈\n字".into(),
            active_range_chars: Some(2..2),
        })],
    );
    assert!(matches!(
        response.and_then(Result::ok).unwrap().commands.as_slice(),
        [EditorInput::EndTyping]
    ));
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::SetEditorScroll(..)))
    );
    assert_eq!(
        State::load(&context, source_scroll)
            .unwrap()
            .clamped_offset()
            .y,
        400.
    );
    assert!(
        State::load(&context, ime_scroll)
            .unwrap()
            .clamped_offset()
            .y
            < 1000.
    );
    let texts = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(texts.contains(&"first 甲") && texts.contains(&"🐈") && texts.contains(&"字 tail"));
    assert!(!texts.contains(&"middle"));
    let caret = output.platform_output.ime.as_ref().unwrap().cursor_rect;
    assert!(rect.contains(caret.center()));
    output.drop_without_applying_deltas();
    let initial_ime = State::load(&context, ime_scroll).unwrap().clamped_offset();
    let (actions, _, output) = frame(
        &active,
        vec![
            Event::PointerMoved(rect.center()),
            Event::MouseWheel {
                unit: eframe::egui::MouseWheelUnit::Point,
                delta: vec2(0., -80.),
                modifiers: Modifiers::NONE,
                source: eframe::egui::MouseWheelSource::Wheel,
                phase: eframe::egui::TouchPhase::Move,
            },
        ],
    );
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::SetEditorScroll(..)))
    );
    assert_eq!(
        State::load(&context, source_scroll)
            .unwrap()
            .clamped_offset()
            .y,
        400.
    );
    assert_ne!(
        State::load(&context, ime_scroll).unwrap().clamped_offset(),
        initial_ime
    );
    output.drop_without_applying_deltas();

    let (actions, response, output) = frame(
        &active,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert!(response.is_none());
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::SetEditorScroll(..)))
    );
    output.drop_without_applying_deltas();
    for _ in 0..5 {
        let (actions, response, output) = frame(&active, vec![]);
        assert!(response.is_none());
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::SetEditorScroll(..)))
        );
        output.drop_without_applying_deltas();
    }
    assert_eq!(
        State::load(&context, source_scroll)
            .unwrap()
            .clamped_offset()
            .y,
        400.
    );
    assert_eq!(&*active.document.text, source.as_str());
    assert_eq!(
        active.editor_buffer.as_ref().unwrap().primary,
        Selection {
            anchor: start,
            head: end
        }
    );
}
