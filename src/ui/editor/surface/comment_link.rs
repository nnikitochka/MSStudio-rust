//! Клик над авторитетной ссылкой (Ctrl при редактировании и для объявления). Ревизия и
//! диапазон; открытие передаётся модели вместе с остальными проверками.

use std::ops::Range;

use eframe::egui::{Event, Key, PointerButton, Pos2, Ui};
use msstudio::editor_engine::Revision;

use super::{
    super::keyboard_commands::conflicting_input,
    pointer::{PointerHit, PointerKind},
};

#[derive(Clone)]
struct Press {
    revision: Revision,
    range: Range<usize>,
    at: Pos2,
    semantic_stamp: Option<u64>,
}

#[derive(Clone, Default)]
pub(super) struct LinkGesture {
    press: Option<Press>,
    released_frame: Option<u64>,
}

pub(super) enum Outcome {
    Owned,
    Open(Range<usize>),
}

impl LinkGesture {
    pub fn held(&self, revision: Revision) -> bool {
        self.press
            .as_ref()
            .is_some_and(|press| press.revision == revision)
    }

    pub fn cancel(&mut self) {
        self.press = None;
    }

    pub fn reconcile(&mut self, revision: Revision) {
        if !self.held(revision) {
            self.cancel();
        }
    }

    pub fn route(
        &mut self,
        ui: &Ui,
        revision: Revision,
        pointer: &[PointerHit],
        distance: f32,
        needs_ctrl: impl Fn(&Range<usize>) -> bool,
        stamp: impl Fn(&Range<usize>) -> Option<u64>,
    ) -> Option<Outcome> {
        let frame = ui.ctx().cumulative_frame_nr();
        if self.released_frame == Some(frame) {
            return Some(Outcome::Owned);
        }
        if self.press.is_none()
            && !pointer
                .iter()
                .any(|hit| hit.kind == PointerKind::Press && hit.link.is_some())
        {
            return None;
        }
        let platform = crate::ui::keymap::platform(ui.ctx());
        ui.input_mut(|input| {
            let mut press = None;
            let mut release = None;
            let mut ambiguous = false;
            for (index, event) in input.events.iter().enumerate() {
                if let Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers,
                } = event
                {
                    let slot = if *pressed { &mut press } else { &mut release };
                    ambiguous |= slot
                        .replace((
                            index,
                            *pos,
                            crate::ui::keymap::navigation_modifier(platform, *modifiers),
                        ))
                        .is_some();
                }
            }
            ambiguous |= press
                .zip(release)
                .is_some_and(|(before, after)| before.0 > after.0);
            let escape = |event: &Event| {
                matches!(
                    event,
                    Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        ..
                    }
                )
            };
            if ambiguous
                || input.events.iter().any(|event| {
                    conflicting_input(event)
                        || matches!(
                            event,
                            Event::PointerGone
                                | Event::WindowFocused(false)
                                | Event::Ime(eframe::egui::ImeEvent::DeleteSurrounding { .. })
                        )
                })
            {
                if self.press.take().is_some() && input.events.iter().any(escape) {
                    input.events.retain(|event| !escape(event));
                    return Some(Outcome::Owned);
                }
                return None;
            }

            let link_at = |at, kind| {
                pointer
                    .iter()
                    .find(|hit| hit.pos == at && hit.kind == kind)
                    .and_then(|hit| hit.link.as_ref())
            };
            if let Some((_, at, ctrl)) = press {
                self.cancel();
                let range =
                    link_at(at, PointerKind::Press).filter(|range| ctrl || !needs_ctrl(range))?;
                self.press = Some(Press {
                    revision,
                    range: range.clone(),
                    semantic_stamp: stamp(range),
                    at,
                });
            }
            let held = self
                .press
                .as_ref()
                .filter(|held| held.revision == revision)?;
            let during = press.map_or(0, |event| event.0 + 1)
                ..release.map_or(input.events.len(), |event| event.0);
            let dragged = input.events.get(during).is_some_and(|events| {
                events.iter().any(|event| {
                    matches!(event, Event::PointerMoved(at) if at.distance(held.at) > distance)
                })
            });
            if dragged {
                self.cancel();
                return Some(Outcome::Owned);
            }
            if let Some((_, at, ctrl)) = release {
                let same_click = held.semantic_stamp == stamp(&held.range)
                    && (ctrl || !needs_ctrl(&held.range))
                    && at.distance(held.at) <= distance
                    && link_at(at, PointerKind::Release) == Some(&held.range);
                let held = self.press.take().expect("active link press");
                // Одно действие даже при повторной раскладке кадра egui.
                self.released_frame = Some(frame);
                return Some(if same_click {
                    Outcome::Open(held.range)
                } else {
                    Outcome::Owned
                });
            }
            if !input.pointer.primary_down() {
                self.cancel();
            }
            Some(Outcome::Owned)
        })
    }
}
