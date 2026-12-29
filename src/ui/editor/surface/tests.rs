use crate::{presentation::EditorMove, ui::test_support::HeadlessContextExt};
use std::path::Path;

use eframe::egui::{Modifiers, RawInput, UiBuilder};
use msstudio::editor_engine::{EditorBuffer, Selection, TextLimit};

use crate::{
    presentation::BufferView,
    theme::ISLAND_DARK,
    workspace::{FileId, PreviewText},
};

use super::*;

fn fixture() -> EditorDocument {
    let buffer = EditorBuffer::new("x = 'Ж'\n".into(), TextLimit::default()).unwrap();
    EditorDocument {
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
            primary: Selection::caret(0),
            displayed_caret: 0,
        }),
        document: PreviewText::for_path(buffer.text().to_owned(), Path::new("test.toml")),
        caret: (1, 1),
        scroll: None,
        restore_scroll: false,
        reveal_caret: false,
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn route(
    ctx: &Context,
    document: &EditorDocument,
    active: bool,
    frozen: bool,
    events: Vec<Event>,
) -> Option<Result<EditorBatch, Label>> {
    route_with_control(ctx, document, active, frozen, events, None)
}

fn route_with_control(
    ctx: &Context,
    document: &EditorDocument,
    active: bool,
    frozen: bool,
    events: Vec<Event>,
    control: Option<Rect>,
) -> Option<Result<EditorBatch, Label>> {
    let rect = Rect::from_min_size(pos2(40., 70.), vec2(400., 260.));
    let mut batch = None;
    ctx.run_headless_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 480.))),
            events,
            ..Default::default()
        },
        |ui| {
            let disable = if frozen {
                UiBuilder::new().disabled()
            } else {
                UiBuilder::new()
            };
            ui.scope_builder(disable, |child| {
                let owner = widget_id(document.epoch, document.id, document.generation);
                let mut surface =
                    Surface::new(child, document, owner, rect, rect, active, false).unwrap();
                // Имитируем уже подтверждённое попадание после виртуальной
                // раскладки; сами границы проверяются тестами viewport.
                if let Some(paste) = &mut surface.primary_paste {
                    paste.set_test_target(2);
                }
                for hit in &mut surface.pointer {
                    hit.target = Some(Hit::test_at(2));
                    hit.selected_text = true;
                    hit.link = (hit.pos.x <= 120.)
                        .then(|| document.document.links().first().cloned())
                        .flatten();
                    hit.drop_target = rect.contains(hit.pos).then_some(text_drag::Target {
                        byte: 2,
                        caret: Rect::from_min_size(hit.pos, vec2(0., 20.)),
                    });
                }
                if let Some(bounds) = control {
                    surface.exclude_control_presses(bounds);
                }
                batch = surface.finish(child, &ISLAND_DARK.editor, &mut Vec::new(), None);
            });
        },
    )
    .drop_without_applying_deltas();
    batch
}

fn selected_fixture(anchor: usize, head: usize) -> EditorDocument {
    let mut doc = fixture();
    doc.editor_buffer.as_mut().unwrap().primary = Selection { anchor, head };
    doc
}

fn primary(at: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }
}

fn linked_fixture() -> EditorDocument {
    let mut document = selected_fixture(18, 5);
    document.document = PreviewText::for_path(
        "# https://example.invalid/a\nkey: true\n".into(),
        Path::new("config.yml"),
    );
    document
}

fn middle_press(at: Pos2) -> Event {
    Event::PointerButton {
        pos: at,
        button: PointerButton::Middle,
        pressed: true,
        modifiers: Modifiers::NONE,
    }
}

fn primary_text(at: Pos2) -> Event {
    Event::MiddleClickPaste {
        pos: at,
        text: "Ж\r\n".into(),
    }
}

mod composition;
mod keyboard;
mod ownership;
mod pointer;
