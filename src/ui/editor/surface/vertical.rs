//! Вертикальная навигация использует X реально отрисованных глифов.
//! В пакетах с правкой или несколькими клавишами цель вычисляет Workspace.

use eframe::egui::{Context, Event, Id, Key, Ui, os::OperatingSystem, pos2};
use msstudio::editor_engine::{Revision, Selection};

use crate::{
    presentation::{EditorDocument, EditorInput},
    theme::{EditorPalette, metrics::EDITOR_LINE_HEIGHT},
};

use super::{super::folding, pointer::nearest_grapheme};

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
    logical_rows: i32,
    visual_page: bool,
}

impl Plan {
    pub fn command(&self) -> EditorInput {
        EditorInput::MoveVertical {
            rows: self.logical_rows,
            page_scroll: self.motion.page_scroll && !self.visual_page,
            extend: self.motion.extend,
            exact: Some(self.exact),
        }
    }
    pub(super) fn build(
        ui: &Ui,
        active: &EditorDocument,
        height: f32,
        goal: Option<Goal>,
        palette: &EditorPalette,
        markdown: Option<super::super::markdown::View>,
        geometry: Option<&std::sync::Mutex<super::super::markdown::Geometry>>,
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
        let model = active.editor_buffer.as_ref()?;
        let source = model.primary;
        let doc = &active.document;
        let source_physical = doc.line_index(source.head);
        let source_row = folding::visual(active, source_physical);
        let rows = folding::row_count(active);
        let layout = |row| {
            folding::layout(
                ui.painter(),
                active,
                row,
                None,
                markdown,
                palette,
                crate::localization::Localization::russian(),
            )
        };
        let source_visual = layout(source_row);
        let row = source_row;
        let x = if let Some(goal) =
            goal.filter(|goal| goal.revision == model.revision && goal.expected == source)
        {
            goal.x
        } else {
            source_visual.local_x(source.head)? + source_visual.layout_inset()
        };
        let mut target_visual_row = None;
        let mut row = row as i32 + motion.rows;
        if markdown.is_some() && !motion.page_scroll {
            let caret = source_visual.local_rect(source.head)?;
            let sub = source_visual
                .galley
                .rows
                .iter()
                .position(|r| r.rect().y_range().contains(caret.center().y))
                .unwrap_or(0);
            let next = sub as i32 + motion.rows;
            if next >= 0 && next < source_visual.galley.rows.len() as i32 {
                row = source_row as i32;
                target_visual_row = Some(next as usize);
            } else if motion.rows < 0 {
                target_visual_row = Some(usize::MAX);
            } else {
                target_visual_row = Some(0);
            }
        }
        let page_y = if motion.page_scroll
            && let Some(g) = geometry
        {
            let g = g.lock().unwrap();
            let y = (g.top(source_row)
                + source_visual.caret_y(source.head)
                + height * motion.rows.signum() as f32)
                .clamp(0., g.total());
            row = g.row_at(y) as i32;
            Some(y - g.top(row as usize))
        } else {
            None
        };
        let destination = if let Ok(index) = usize::try_from(row)
            && index < rows
        {
            // Одна целевая строка, даже если она сейчас за пределом viewport.
            let visual = layout(index);
            let origin = pos2(0., 0.);
            let y = target_visual_row
                .and_then(|i| {
                    visual
                        .galley
                        .rows
                        .get(i.min(visual.galley.rows.len().saturating_sub(1)))
                })
                .map_or(visual.galley.size().y / 2., |r| r.rect().center().y);
            let y = page_y.map_or(y, |y| {
                (y - (visual.height() - visual.galley.size().y) * 0.5)
                    .clamp(0., visual.galley.size().y)
            });
            let point = pos2(x - visual.layout_inset(), y);
            let byte = visual.hit(point, origin).0;
            let physical = doc.line_index(byte);
            let dest = nearest_grapheme(doc, &visual, origin, point, physical, byte);
            // At a soft-wrap boundary the canonical affinity is the next
            // visual row. Up from that boundary must not get stuck at its
            // own byte when the prior row ends at the same position.
            if markdown.is_some() && dest == source.head && motion.rows < 0 && source_row == index {
                use unicode_segmentation::UnicodeSegmentation;
                let start = doc.line_range(physical).start;
                let previous = doc.text[start..dest]
                    .grapheme_indices(true)
                    .next_back()
                    .map_or(dest, |(at, _)| start + at);
                folding::projection(active)
                    .and_then(|p| p.hidden_at(previous))
                    .map_or(previous, |r| r.range().start)
            } else {
                dest
            }
        } else if row < 0 {
            0
        } else {
            doc.text.len()
        };
        Some(Self {
            motion,
            logical_rows: if folding::projection(active).is_some() {
                doc.line_index(destination) as i32 - source_physical as i32
            } else {
                row - source_row as i32
            },
            visual_page: page_y.is_some() || folding::projection(active).is_some(),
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
            Id::unique("document-editor-page"),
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
        let id = Id::unique("document-editor-page");
        let value = data.get_temp::<PageScroll>(id)?;
        data.remove::<PageScroll>(id);
        Some(value)
    })?;
    (scroll.owner == owner
        && Some(scroll.revision) == revision
        && ctx.cumulative_frame_nr().saturating_sub(scroll.frame) == 1)
        .then_some(scroll.rows as f32 * EDITOR_LINE_HEIGHT)
}
