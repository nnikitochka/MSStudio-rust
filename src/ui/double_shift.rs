use eframe::egui::{Context, Event, ImeEvent, Key, Modifiers};

const STEP_MS: u64 = 300;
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
    // Общее отпускание может прийти до физического (на другом кадре).
    // Ждём физическое ребро, но не сохраняем захват на новое нажатие.
    all_shift_released: bool,
    phase: Phase,
    composing: bool,
    last_key: Option<u64>,
    held_keys: Vec<Key>,
}

impl DoubleShift {
    pub(super) fn detect(&mut self, context: &Context, enabled: bool) -> bool {
        if context.current_pass_index() != 0 {
            return false;
        }
        context.input(|input| {
            if !input.focused {
                *self = Self::default();
                return false;
            }
            let time = (input.time * 1_000.).round() as u64;
            let mut fired = false;
            // Наблюдаем исходный пакет, прежде чем владелец виджета удалит
            // отдельные команды из events. Ничего сами не поглощаем.
            for event in &input.raw.events {
                if matches!(event, Event::WindowFocused(false)) {
                    fired = false;
                }
                fired |= self.event(event, time, enabled);
            }
            // При пропущенном UI-проходе не удерживаем чужую клавишу,
            // если egui уже видит, что все клавиши (кроме Shift) отпущены.
            if !self.held_keys.is_empty() && input.keys_down.iter().all(|key| shift_side(*key) != 0)
            {
                self.held_keys.clear();
            }
            if !enabled {
                self.phase = Phase::Idle;
                self.composing = false;
                false
            } else {
                fired
            }
        })
    }

    fn event(&mut self, event: &Event, time: u64, enabled: bool) -> bool {
        match event {
            Event::ModifiersChanged(mods) => {
                if has_other_modifiers(*mods) {
                    self.phase = Phase::Idle;
                }
                if !mods.shift && self.shift_sides != 0 {
                    self.all_shift_released = true;
                }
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
                let side = shift_side(physical);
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
            | Event::Text(_) => {
                self.phase = Phase::Idle;
                self.last_key = Some(time);
                false
            }
            Event::Ime(ImeEvent::Preedit { text, .. } | ImeEvent::Commit(text)) => {
                if self.composing || !text.is_empty() {
                    self.phase = Phase::Idle;
                }
                if !text.is_empty() {
                    self.last_key = Some(time);
                }
                self.composing =
                    matches!(event, Event::Ime(ImeEvent::Preedit { .. })) && !text.is_empty();
                false
            }
            Event::Ime(ImeEvent::DeleteSurrounding {
                before_chars,
                after_chars,
            }) if *before_chars != 0 || *after_chars != 0 => {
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
        // Если физическое отпускание потеряно, уже наблюдавшееся общее
        // отпускание доказывает, что новое нажатие не является повтором.
        // Не засчитываем потерянное отпускание как законченное нажатие.
        if pressed && self.all_shift_released {
            self.shift_sides = 0;
            self.all_shift_released = false;
            self.phase = Phase::Idle;
        }
        let was_down = self.shift_sides != 0;
        if pressed {
            self.shift_sides |= side;
        } else {
            self.shift_sides &= !side;
        }
        let down = self.shift_sides != 0;
        if !down {
            self.all_shift_released = false;
        }
        if !enabled || self.composing || !self.held_keys.is_empty() {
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
            // Старое ожидание истекло: это нажатие уже начинает новый
            // жест. Не теряем его в промежутке между 300 и 500 мс.
            Phase::FirstUp(_) if down => Phase::FirstDown(time),
            Phase::SecondDown(started) if !down && elapsed(started) <= STEP_MS => {
                self.phase = Phase::Idle;
                return true;
            }
            _ => Phase::Idle,
        };
        false
    }
}

fn shift_side(key: Key) -> u8 {
    match key {
        Key::ShiftLeft => 1,
        Key::ShiftRight => 2,
        _ => 0,
    }
}

fn has_other_modifiers(mods: Modifiers) -> bool {
    mods.alt || mods.ctrl || mods.command || mods.mac_cmd
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;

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
    fn expired_single_tap_does_not_eat_the_next_pair() {
        for gap in [301, 400, 500, 501, 2_000] {
            let mut state = DoubleShift::default();
            assert!(!shift(&mut state, true, 0));
            assert!(!shift(&mut state, false, 30));
            let start = 30 + gap;
            assert!(!shift(&mut state, true, start));
            assert!(!shift(&mut state, false, start + 40));
            assert!(!state.event(&shift_event(Key::ShiftRight, true), start + 100, true,));
            assert!(state.event(&shift_event(Key::ShiftRight, false), start + 140, true,));
        }
    }

    fn observe_frame(
        state: &mut DoubleShift,
        context: &Context,
        at_ms: u64,
        events: Vec<Event>,
        focused: bool,
        enabled: bool,
    ) -> bool {
        let mut fired = false;
        context
            .run_headless_ui(
                eframe::egui::RawInput {
                    time: Some(at_ms as f64 / 1000.),
                    focused,
                    events,
                    ..Default::default()
                },
                |ui| {
                    // Имитируем виджет, уже обработавший исходные клавиши.
                    ui.ctx().input_mut(|input| input.events.clear());
                    fired |= state.detect(ui.ctx(), enabled);
                },
            )
            .drop_without_applying_deltas();
        fired
    }

    #[test]
    fn raw_modifier_and_physical_edges_work_in_both_orders_across_frames() {
        for modifier_first in [true, false] {
            let context = Context::default();
            let mut state = DoubleShift::default();
            let mut time = 0;
            for (index, (key, down)) in [
                (Key::ShiftLeft, true),
                (Key::ShiftLeft, false),
                (Key::ShiftRight, true),
                (Key::ShiftRight, false),
            ]
            .into_iter()
            .enumerate()
            {
                let physical = shift_event(key, down);
                let modifier = Event::ModifiersChanged(if down {
                    Modifiers::SHIFT
                } else {
                    Modifiers::NONE
                });
                let events = if modifier_first {
                    [modifier, physical]
                } else {
                    [physical, modifier]
                };
                for (offset, event) in events.into_iter().enumerate() {
                    let is_release = offset == usize::from(modifier_first);
                    assert_eq!(
                        observe_frame(&mut state, &context, time, vec![event], true, true),
                        index == 3 && is_release
                    );
                    time += 5;
                }
                time += 40;
            }
        }
    }

    #[test]
    fn incomplete_native_release_cannot_count_or_block_the_next_real_pair() {
        let mut state = DoubleShift::default();
        assert!(!shift(&mut state, true, 0));
        assert!(!state.event(&Event::ModifiersChanged(Modifiers::NONE), 40, true));
        // Отпускание без физического события само по себе ничего не завершает.
        assert!(!state.event(&Event::ModifiersChanged(Modifiers::SHIFT), 100, true));
        assert!(!shift(&mut state, true, 100));
        assert!(!shift(&mut state, false, 140));
        assert!(!shift(&mut state, true, 200));
        assert!(shift(&mut state, false, 240));
    }

    #[test]
    fn passive_ime_notification_is_not_typing_but_real_composition_cancels() {
        for text in ["", "текст"] {
            let mut state = DoubleShift::default();
            assert!(!shift(&mut state, true, 0));
            assert!(!shift(&mut state, false, 30));
            assert!(!state.event(
                &Event::Ime(ImeEvent::Preedit {
                    text: text.into(),
                    active_range_chars: None
                }),
                50,
                true,
            ));
            assert!(!shift(&mut state, true, 70));
            assert_eq!(shift(&mut state, false, 90), text.is_empty());
        }
    }

    #[test]
    fn active_ime_blocks_even_after_typing_guard_expires_until_dismissed() {
        let mut state = DoubleShift::default();
        assert!(!state.event(
            &Event::Ime(ImeEvent::Preedit {
                text: "かな".into(),
                active_range_chars: None
            }),
            0,
            true,
        ));
        for (down, at) in [(true, 200), (false, 230), (true, 260), (false, 290)] {
            assert!(!shift(&mut state, down, at));
        }
        assert!(!state.event(
            &Event::Ime(ImeEvent::Preedit {
                text: String::new(),
                active_range_chars: None,
            }),
            310,
            true
        ));
        for (down, at) in [(true, 350), (false, 380), (true, 410)] {
            assert!(!shift(&mut state, down, at));
        }
        assert!(shift(&mut state, false, 440));
    }

    #[test]
    fn focus_and_disabled_owner_break_pending_pair_then_recover() {
        for lost_focus in [true, false] {
            let context = Context::default();
            let mut state = DoubleShift::default();
            let mut frame = |time, events, focused, enabled| {
                observe_frame(&mut state, &context, time, events, focused, enabled)
            };
            assert!(!frame(
                0,
                vec![shift_event(Key::ShiftLeft, true)],
                true,
                true
            ));
            assert!(!frame(
                1,
                vec![shift_event(Key::ShiftLeft, false)],
                true,
                true
            ));
            assert!(!frame(2, vec![], !lost_focus, lost_focus));
            // После возврата первая быстрая пара должна сработать,
            // а не использовать нажатие из предыдущего владельца ввода.
            for (i, event) in [
                shift_event(Key::ShiftLeft, true),
                shift_event(Key::ShiftLeft, false),
                shift_event(Key::ShiftRight, true),
                shift_event(Key::ShiftRight, false),
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(frame(10 + i as u64 * 30, vec![event], true, true), i == 3,);
            }
        }
    }

    #[test]
    fn immediately_after_typing_respects_reference_guard_and_recovers() {
        let mut state = DoubleShift::default();
        assert!(!state.event(&Event::Text("x".into()), 0, true));
        for (down, at) in [(true, 20), (false, 40), (true, 60), (false, 80)] {
            assert!(!shift(&mut state, down, at));
        }
        for (down, at) in [(true, 100), (false, 130), (true, 160)] {
            assert!(!shift(&mut state, down, at));
        }
        assert!(shift(&mut state, false, 190));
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
