//! Вертикальная навигация использует X реально отрисованных глифов.
//! В пакетах с правкой или несколькими клавишами цель вычисляет Workspace.

use eframe::egui::{Context, Event, Id, Key, Ui, os::OperatingSystem, pos2};
use msstudio::editor_engine::{Revision, Selection};

use crate::{
    presentation::{EditorDocument, EditorInput},
    theme::{EditorPalette, metrics::EDITOR_LINE_HEIGHT},
};

use super::{super::viewport::VisualLine, pointer::nearest_grapheme};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Motion {
    rows: i32,
    page_scroll: bool,
    extend: bool,
}

impl Motion {
    pub(super) fn from_event(event: &Event, height: f32) -> Option<Self> {
        let Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            return None;
        };
        if modifiers.alt || modifiers.ctrl || modifiers.mac_cmd || modifiers.command {
            return None;
        }
        let page = (height / EDITOR_LINE_HEIGHT).floor().max(1.) as i32;
        let (rows, page_scroll) = match key {
            Key::ArrowUp => (-1, false),
            Key::ArrowDown => (1, false),
            Key::PageUp => (-page, true),
            Key::PageDown => (page, true),
            _ => return None,
        };
        Some(Self {
            rows,
            page_scroll,
            extend: modifiers.shift,
        })
    }

    pub(super) fn command(self, exact: Option<(Selection, usize)>) -> EditorInput {
        EditorInput::MoveVertical {
            rows: self.rows,
            page_scroll: self.page_scroll,
            extend: self.extend,
            exact,
        }
    }
}

/// В IDEA Ctrl+↑/↓ сдвигают viewport на строку, не перенося каретку.
pub(super) fn scroll_rows(event: &Event, os: OperatingSystem) -> Option<i32> {
    let Event::Key {
        key,
        pressed: true,
        modifiers,
        ..
    } = event
    else {
        return None;
    };
    if os != OperatingSystem::Nix
        || !modifiers.ctrl
        || modifiers.shift
        || modifiers.alt
        || modifiers.mac_cmd
    {
        return None;
    }
    match key {
        Key::ArrowUp => Some(-1),
        Key::ArrowDown => Some(1),
        _ => None,
    }
}

#[derive(Clone, Copy)]
pub(super) struct Goal {
    revision: Revision,
    expected: Selection,
    x: f32,
}

pub(super) struct Plan {
    pub motion: Motion,
    pub exact: (Selection, usize),
    pub goal: Goal,
}

impl Plan {
    pub(super) fn build(
        ui: &Ui,
        active: &EditorDocument,
        height: f32,
        goal: Option<Goal>,
        palette: &EditorPalette,
    ) -> Option<Self> {
        let motion = ui.input(|input| {
            let mut found = None;
            if input.pointer.any_down() {
                return None;
            }
            for event in &input.events {
                if let Some(motion) = Motion::from_event(event, height) {
                    if found.replace(motion).is_some() {
                        return None;
                    }
                } else if !matches!(
                    event,
                    Event::Key { pressed: false, .. }
                        | Event::Key {
                            key: Key::ShiftLeft | Key::ShiftRight,
                            ..
                        }
                        | Event::ModifiersChanged(_)
                        | Event::PointerMoved(_)
                ) {
                    return None;
                }
            }
            found
        })?;
        let model = active.experimental.as_ref()?;
        let source = model.primary;
        let doc = &active.document;
        let row = doc.line_index(source.head);
        let x = if let Some(goal) =
            goal.filter(|goal| goal.revision == model.revision && goal.expected == source)
        {
            goal.x
        } else {
            let visual = VisualLine::layout(ui.painter(), doc, row, None, palette, false);
            visual.local_x(source.head)?
        };
        let row = row as i32 + motion.rows;
        let destination = if let Ok(index) = usize::try_from(row)
            && index < doc.line_count()
        {
            // Одна целевая строка, даже если она сейчас за пределом viewport.
            let visual = VisualLine::layout(ui.painter(), doc, index, None, palette, false);
            let origin = pos2(0., 0.);
            let point = pos2(x, visual.galley.size().y / 2.);
            let byte = visual.hit(point, origin).0;
            nearest_grapheme(doc, &visual, origin, point, index, byte)
        } else if row < 0 {
            0
        } else {
            doc.text.len()
        };
        Some(Self {
            motion,
            exact: (source, destination),
            goal: Goal {
                revision: model.revision,
                expected: Selection {
                    anchor: if motion.extend {
                        source.anchor
                    } else {
                        destination
                    },
                    head: destination,
                },
                x,
            },
        })
    }
}

/// Применяется единожды к тому же виджету на следующем кадре после
/// подтверждения Workspace, а не при предварительной обработке клавиши.
#[derive(Clone, Copy)]
struct PageScroll {
    owner: Id,
    frame: u64,
    rows: i32,
    revision: Revision,
}

pub(in crate::ui) fn remember_page(ctx: &Context, owner: Id, rows: i32, revision: Revision) {
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|data| {
        data.insert_temp(
            Id::unique("experimental-editor-page"),
            PageScroll {
                owner,
                frame,
                rows,
                revision,
            },
        );
    });
}

pub(in crate::ui::editor) fn take_page(
    ctx: &Context,
    owner: Id,
    revision: Option<Revision>,
) -> Option<f32> {
    let scroll = ctx.data_mut(|data| {
        let id = Id::unique("experimental-editor-page");
        let value = data.get_temp::<PageScroll>(id)?;
        data.remove::<PageScroll>(id);
        Some(value)
    })?;
    (scroll.owner == owner
        && Some(scroll.revision) == revision
        && ctx.cumulative_frame_nr().saturating_sub(scroll.frame) == 1)
        .then_some(scroll.rows as f32 * EDITOR_LINE_HEIGHT)
}
