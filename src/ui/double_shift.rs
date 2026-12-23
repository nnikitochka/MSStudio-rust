use eframe::egui::{Context, Event, Key, Modifiers};

const STEP_MS: u64 = 300;
const STALE_MS: u64 = 500;
const AFTER_TYPING_MS: u64 = 100;

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    FirstDown(u64),
    FirstUp(u64),
    SecondDown(u64),
}

/// egui-winit 0.38 передаёт физические ShiftLeft/ShiftRight вместе с общим состоянием
/// модификаторов. Считаем только физические рёбра, чтобы не задвоить один жест.
#[derive(Default)]
pub(super) struct DoubleShift {
    shift_sides: u8,
    phase: Phase,
    last_key: Option<u64>,
    held_keys: Vec<Key>,
}

impl DoubleShift {
    pub(super) fn detect(&mut self, context: &Context, enabled: bool) -> bool {
        if context.current_pass_index() != 0 {
            return false;
        }
        context.input(|input| {
            let time = (input.time * 1_000.).round() as u64;
            let mut fired = false;
            for event in &input.events {
                if matches!(event, Event::WindowFocused(false)) {
                    fired = false;
                }
                fired |= self.event(event, time, enabled && input.focused);
            }
            if !enabled || !input.focused {
                self.phase = Phase::Idle;
                false
            } else {
                fired
            }
        })
    }

    fn event(&mut self, event: &Event, time: u64, enabled: bool) -> bool {
        match event {
            Event::ModifiersChanged(mods) if has_other_modifiers(*mods) => {
                self.phase = Phase::Idle;
                false
            }
            Event::Key {
                key,
                pressed,
                physical_key,
                modifiers,
                ..
            } => {
                let physical = physical_key.unwrap_or(*key);
                let side = match physical {
                    Key::ShiftLeft => 1,
                    Key::ShiftRight => 2,
                    _ => 0,
                };
                if side != 0 {
                    return self.shift(
                        side,
                        *pressed,
                        time,
                        enabled && !has_other_modifiers(*modifiers),
                    );
                }
                if *pressed && !self.held_keys.contains(&physical) {
                    self.held_keys.push(physical);
                } else if !pressed {
                    self.held_keys.retain(|&held| held != physical);
                }
                self.phase = Phase::Idle;
                self.last_key = (!matches!(key, Key::Escape | Key::Tab)).then_some(time);
                false
            }
            Event::Copy
            | Event::Cut
            | Event::Paste(_)
            | Event::PasteImage(_)
            | Event::MiddleClickPaste { .. }
            | Event::Text(_)
            | Event::Ime(_) => {
                self.phase = Phase::Idle;
                self.last_key = Some(time);
                false
            }
            Event::PointerButton { .. } | Event::MouseWheel { .. } => {
                self.phase = Phase::Idle;
                false
            }
            Event::WindowFocused(_) => {
                *self = Self::default();
                false
            }
            _ => false,
        }
    }

    fn shift(&mut self, side: u8, pressed: bool, time: u64, enabled: bool) -> bool {
        let was_down = self.shift_sides != 0;
        if pressed {
            self.shift_sides |= side;
        } else {
            self.shift_sides &= !side;
        }
        let down = self.shift_sides != 0;
        if !enabled || !self.held_keys.is_empty() {
            self.phase = Phase::Idle;
            return false;
        }
        if was_down == down {
            return false;
        }
        if self
            .last_key
            .is_some_and(|last| time.saturating_sub(last) < AFTER_TYPING_MS)
        {
            self.phase = Phase::Idle;
            return false;
        }

        // Отдельный предел для каждого ребра, как в ModifierKeyDoubleClickHandler.
        let elapsed = |started| time.saturating_sub(started);
        self.phase = match self.phase {
            Phase::Idle if down => Phase::FirstDown(time),
            Phase::FirstDown(started) if !down && elapsed(started) <= STEP_MS => {
                Phase::FirstUp(time)
            }
            Phase::FirstUp(started) if down && elapsed(started) <= STEP_MS => {
                Phase::SecondDown(time)
            }
            Phase::FirstUp(started) if down && elapsed(started) > STALE_MS => {
                Phase::FirstDown(time)
            }
            Phase::SecondDown(started) if !down && elapsed(started) <= STEP_MS => {
                self.phase = Phase::Idle;
                return true;
            }
            _ => Phase::Idle,
        };
        false
    }
}

fn has_other_modifiers(mods: Modifiers) -> bool {
    mods.alt || mods.ctrl || mods.command || mods.mac_cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shift_event(key: Key, pressed: bool) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: if pressed {
                Modifiers::SHIFT
            } else {
                Modifiers::NONE
            },
        }
    }

    fn shift(state: &mut DoubleShift, down: bool, at_ms: u64) -> bool {
        state.event(&shift_event(Key::ShiftLeft, down), at_ms, true)
    }

    #[test]
    fn left_and_right_shifts_count_once_when_held_in_parallel() {
        let mut state = DoubleShift::default();
        for (index, (key, down)) in [
            (Key::ShiftLeft, true),
            (Key::ShiftRight, true),
            (Key::ShiftLeft, false),
            (Key::ShiftRight, false),
            (Key::ShiftRight, true),
        ]
        .into_iter()
        .enumerate()
        {
            assert!(!state.event(&shift_event(key, down), index as u64 * 30, true));
        }
        assert!(state.event(&shift_event(Key::ShiftRight, false), 150, true));
    }

    #[test]
    fn only_second_release_fires_with_exact_step_limit() {
        let mut state = DoubleShift::default();
        for (down, at) in [(true, 0), (false, 300), (true, 600), (true, 800)] {
            assert!(!shift(&mut state, down, at));
        }
        assert!(shift(&mut state, false, 900));
        assert!(!shift(&mut state, false, 902));
    }

    #[test]
    fn an_overlong_step_resets_gesture() {
        for times in [[0, 301, 500, 530], [0, 10, 311, 320], [0, 10, 20, 321]] {
            let mut state = DoubleShift::default();
            for (index, time) in times.into_iter().enumerate() {
                assert!(!shift(&mut state, index % 2 == 0, time));
            }
        }
        let mut state = DoubleShift::default();
        assert!(!shift(&mut state, true, 0));
        assert!(!shift(&mut state, false, 30));
        for (down, at) in [(true, 531), (false, 550), (true, 570)] {
            assert!(!shift(&mut state, down, at));
        }
        assert!(shift(&mut state, false, 600));
    }

    #[test]
    fn other_modifiers_keys_and_focus_loss_cancel_the_gesture() {
        for interruption in [
            Event::ModifiersChanged(Modifiers::SHIFT | Modifiers::CTRL),
            Event::Key {
                key: Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::SHIFT,
            },
            Event::WindowFocused(false),
        ] {
            let mut state = DoubleShift::default();
            assert!(!shift(&mut state, true, 0));
            assert!(!state.event(&interruption, 10, true));
            for (down, at) in [(false, 30), (true, 60), (false, 90)] {
                assert!(!shift(&mut state, down, at));
            }
        }
    }
}
