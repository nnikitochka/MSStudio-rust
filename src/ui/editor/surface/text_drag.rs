//! Захват выделенного текста в виртуальном редакторе. Между кадрами
//! сохраняются только позиции и ревизия, не снимок или буфер документа.

use eframe::egui::{
    Color32, CursorIcon, Event, Modifiers, PointerButton, Pos2, Rect, Stroke, Ui, pos2,
};
use msstudio::editor_engine::{Revision, Selection};

use crate::presentation::{BufferView, EditorInput};

use super::{
    super::keyboard_commands::conflicting_input,
    pointer::{Gesture, PointerHit, PointerKind},
};

#[derive(Clone, Copy)]
pub(super) struct Target {
    pub byte: usize,
    pub caret: Rect,
}

#[derive(Clone)]
pub(super) struct Drag {
    revision: Revision,
    source: Selection,
    press: Pos2,
    moved: bool,
    cancelled: bool,
}

impl Drag {
    pub fn matches(&self, document: &BufferView) -> bool {
        self.revision == document.revision && self.source == document.primary
    }

    pub fn moving(&self) -> bool {
        self.moved && !self.cancelled
    }
}

pub(super) struct Outcome {
    pub command: Option<EditorInput>,
    pub interrupt_ime: bool,
    feedback: Option<(Option<Target>, bool)>,
}

impl Outcome {
    pub fn paint(&self, ui: &Ui, viewport: Rect, color: Color32) {
        let Some((target, copy)) = self.feedback else {
            return;
        };
        ui.ctx().set_cursor_icon(match (target.is_some(), copy) {
            (false, _) => CursorIcon::NoDrop,
            (true, false) => CursorIcon::Move,
            (true, true) => CursorIcon::Copy,
        });
        if let Some(target) = target {
            let caret = target.caret;
            ui.painter_at(viewport).line_segment(
                [
                    pos2(caret.left(), caret.top()),
                    pos2(caret.left(), caret.bottom()),
                ],
                Stroke::new(1.5, color),
            );
        }
    }
}

fn allowed(mods: Modifiers) -> bool {
    !mods.shift && !mods.alt && !mods.mac_cmd
}

fn cancels(event: &Event) -> bool {
    conflicting_input(event)
        || matches!(
            event,
            Event::PointerGone
                | Event::WindowFocused(false)
                | Event::Ime(eframe::egui::ImeEvent::DeleteSurrounding { .. })
        )
        || matches!(event, Event::ModifiersChanged(mods) if !allowed(*mods))
        || matches!(event, Event::PointerButton { pressed: true, button, .. } if *button != PointerButton::Primary)
}

pub(super) fn route(
    ui: &Ui,
    drag: &mut Option<Drag>,
    gesture: &mut Gesture,
    document: &BufferView,
    hits: &[PointerHit],
    (delay, distance): (f64, f32),
) -> Option<Outcome> {
    if drag.is_none()
        && !hits
            .iter()
            .any(|hit| hit.kind == PointerKind::Press && hit.selected_text)
    {
        return None;
    }
    ui.input_mut(|input| {
        let mut press = None;
        let mut release = None;
        let mut ambiguous = false;
        let mut conflict = !allowed(input.modifiers);
        for (index, event) in input.events.iter().enumerate() {
            if let Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            } = event
            {
                let slot = if *pressed { &mut press } else { &mut release };
                ambiguous |= slot.replace((index, *pos, *modifiers)).is_some();
            }
            conflict |= cancels(event);
        }

        let hit = |pos, kind| hits.iter().find(|hit| hit.pos == pos && hit.kind == kind);
        if drag.is_none() {
            let (_, at, modifiers) = press?;
            // В одном пакете без наблюдавшегося удержания перенос не
            // начинаем. Обычная обработка click/double/triple остаётся.
            if ambiguous
                || conflict
                || !allowed(modifiers)
                || release.is_some()
                || !input.pointer.primary_down()
                || gesture.dragging()
                || gesture.repeated(at, input.time, (delay, distance))
                || !hit(at, PointerKind::Press)
                    .is_some_and(|hit| hit.selected_text && (!modifiers.ctrl || hit.link.is_none()))
                || document.primary.anchor == document.primary.head
            {
                return None;
            }
            gesture.cancel();
            *drag = Some(Drag {
                revision: document.revision,
                source: document.primary,
                press: at,
                moved: false,
                cancelled: false,
            });
        } else if let Some(held) = drag {
            held.cancelled |= press.is_some();
        }
        let held = drag.as_mut()?;
        held.cancelled |=
            ambiguous || conflict || release.is_some_and(|(_, _, mods)| !allowed(mods));
        let during = press.map_or(0, |event| event.0 + 1)
            ..release.map_or(input.events.len(), |event| event.0);
        if let Some(events) = input.events.get(during) {
            held.moved |= events.iter().any(|event| {
                matches!(
                    event, Event::PointerMoved(at) if at.distance(held.press) > distance
                )
            });
        }
        let position = release.map(|(_, at, _)| at).or(input.pointer.latest_pos());
        held.moved |= position.is_some_and(|at| at.distance(held.press) > distance);
        let target = position
            .and_then(|at| {
                hit(
                    at,
                    if release.is_some() {
                        PointerKind::Release
                    } else {
                        PointerKind::Hover
                    },
                )
            })
            .and_then(|hit| hit.drop_target);
        let copy = release.map_or(input.modifiers.ctrl, |(_, _, mods)| mods.ctrl);
        let external = target.filter(|target| {
            let range = held.source.range();
            target.byte < range.start || target.byte > range.end
        });
        let mut outcome = Outcome {
            command: None,
            interrupt_ime: input.events.iter().any(|event| matches!(
                event, Event::Ime(eframe::egui::ImeEvent::Preedit { text, .. }) if !text.is_empty()
            ) || matches!(event, Event::Ime(eframe::egui::ImeEvent::DeleteSurrounding { .. }))),
            feedback: None,
        };
        if release.is_some() || !input.pointer.primary_down() {
            if !held.cancelled
                && let Some((_, at, modifiers)) = release
            {
                if held.moved {
                    outcome.command = external.map(|target| EditorInput::DropSelection {
                        source: held.source,
                        target: target.byte,
                        copy,
                    });
                } else if let Some(target) = hit(at, PointerKind::Release)
                    .filter(|hit| hit.drop_target.is_some())
                    .and_then(|hit| hit.target.as_ref())
                {
                    outcome.command = Some(gesture.press(
                        target,
                        at,
                        input.time,
                        (delay, distance),
                        false,
                        modifiers.is_none(),
                    ));
                    gesture.release(at, input.time, distance);
                }
            }
            *drag = None;
        } else if held.moving() {
            outcome.feedback = Some((external, copy));
        }
        // Как и штатный drag, выделенный текст не отдаёт другой
        // команде редактирования старый диапазон во время жеста.
        input.events.retain(|event| {
            !conflicting_input(event)
                && !matches!(
                    event,
                    Event::Ime(eframe::egui::ImeEvent::DeleteSurrounding { .. })
                )
        });
        Some(outcome)
    })
}

/// Приведённые координаты scroller берём только у уже разложенного
/// viewport; за рамками текста жест не создаёт мнимую позицию вставки.
pub(super) fn auto_scroll(ui: &Ui, viewport: Rect, offset: eframe::egui::Vec2, max_scroll_y: f32) {
    let pointer = ui.input(|input| {
        input.pointer.latest_pos().filter(|pos| {
            input.pointer.primary_down()
                && !input.events.iter().any(cancels)
                && viewport.contains(*pos)
        })
    });
    let Some(at) = pointer else { return };
    let clip = ui.clip_rect().intersect(viewport);
    // show_rows сохраняет ширину, но min_rect по Y охватывает только
    // видимый фрагмент. Для вертикального диапазона используем тот же
    // фактический максимум ScrollArea, включая физический нижний отступ.
    let extent = eframe::egui::vec2(ui.min_rect().width(), clip.height() + max_scroll_y);
    let delta = eframe::egui::vec2(
        edge_axis(at.x, clip.left(), clip.right(), offset.x, extent.x),
        edge_axis(at.y, clip.top(), clip.bottom(), offset.y, extent.y),
    );
    if delta != eframe::egui::Vec2::ZERO {
        ui.scroll_with_delta_animation(delta, eframe::egui::style::ScrollAnimation::none());
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(32));
    }
}

fn edge_axis(at: f32, min: f32, max: f32, offset: f32, extent: f32) -> f32 {
    let edge = 14.;
    if at < min + edge && offset >= 1. {
        1. + min + edge - at
    } else if at > max - edge && offset + (max - min) + 1. < extent {
        -1. - (at - (max - edge))
    } else {
        0.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_scroll_uses_total_document_extent_not_visible_virtual_rows() {
        let start = 80.;
        let end = 300.;
        let extent = 120. * 22.;
        assert!(edge_axis(start + 2., start, end, 44., extent) > 0.);
        assert_eq!(edge_axis(start + 2., start, end, 0., extent), 0.);
        assert!(edge_axis(end - 2., start, end, 44., extent) < 0.);
        assert_eq!(
            edge_axis(end - 2., start, end, extent - (end - start), extent),
            0.
        );
        assert_eq!(edge_axis(end - 2., start, end, 0., 22.), 0.);
    }
}
