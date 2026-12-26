//! Общая кнопка основного действия модального окна. Решение о доступности
//! и само типизированное действие остаются у вызывающей модели.
use super::widgets::color;
use crate::theme::ISLAND_DARK;
use eframe::egui::{
    Button, Context, Event, Id, ImeEvent, Key, Modal, ModalResponse, Modifiers, Popup, RichText,
    TextEdit, Ui,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Fields {
    /// Enter в текстовом поле — ввод, не подтверждение диалога.
    Preserve,
    /// Только для существующей формы имени с однострочным Submit.
    SubmitSingleLine,
}

#[derive(Clone, Copy)]
struct Seen {
    stage: Id,
    frame: u64,
    enabled: bool,
    focus: Option<Id>,
    composing: bool,
}

pub(super) struct Primary {
    enter: bool,
    raw_enter: bool,
    enabled: bool,
}

fn memory_key() -> Id {
    Id::unique("modal-primary-seen")
}

fn enter_press(event: &Event) -> bool {
    matches!(
        event,
        Event::Key {
            key: Key::Enter,
            pressed: true,
            ..
        }
    )
}

/// Exact, fresh Enter, without a second command or context-changing event.
fn fresh_enter(events: &[Event]) -> bool {
    let mut presses = 0;
    for event in events {
        match event {
            Event::Key {
                key: Key::Enter,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } if *modifiers == Modifiers::NONE => presses += 1,
            Event::Key {
                key: Key::Enter,
                pressed: false,
                ..
            }
            | Event::PointerMoved(_)
            | Event::MouseMoved(_) => {}
            Event::ModifiersChanged(mods) if *mods == Modifiers::NONE => {}
            _ => return false,
        }
    }
    presses == 1
}

/// `stage` identifies the actual confirmation, not merely its outer area.
/// None leaves the ordinary multi-choice dialog's existing keyboard behavior.
pub(super) fn show<T>(
    modal: Modal,
    ctx: &Context,
    stage: Option<Id>,
    fields: Fields,
    content: impl FnOnce(&mut Ui, &mut Primary) -> T,
) -> ModalResponse<T> {
    let mut primary = Primary {
        enter: false,
        raw_enter: false,
        enabled: false,
    };
    let Some(stage) = stage else {
        return modal.show(ctx, |ui| content(ui, &mut primary));
    };
    let frame = ctx.cumulative_frame_nr();
    let layer = modal.area.layer();
    let (top, focus) = ctx.memory(|m| (m.top_modal_layer(), m.focused()));
    let field_focus = focus.is_some_and(|id| {
        ctx.read_response(id)
            .is_some_and(|response| response.layer_id == layer)
            && TextEdit::load_state(ctx, id).is_some()
    });
    let old = ctx.data(|data| data.get_temp::<Seen>(memory_key()));
    let prior = old.is_some_and(|seen| {
        seen.stage == stage && seen.frame.checked_add(1) == Some(frame) && seen.enabled
    });
    let mut composing = old.is_some_and(|seen| {
        seen.stage == stage && seen.focus == focus && field_focus && seen.composing
    });
    let popup = Popup::is_any_open(ctx);
    let stable_window = ctx.input_mut(|input| {
        primary.raw_enter = input.raw.events.iter().any(enter_press);
        let was_composing = composing;
        for event in &input.raw.events {
            match event {
                Event::Ime(ImeEvent::Preedit { text, .. }) => composing = !text.is_empty(),
                Event::Ime(ImeEvent::Commit(_)) => composing = false,
                _ => {}
            }
        }
        let allowed_field = !field_focus || fields == Fields::SubmitSingleLine;
        primary.enter = prior
            && top == Some(layer)
            && !popup
            && input.focused
            && allowed_field
            && !was_composing
            && !composing
            && input.modifiers == Modifiers::NONE
            && fresh_enter(&input.raw.events)
            && fresh_enter(&input.events);
        // Modal-only button navigation must not treat a held Enter as an
        // egui synthetic click on Cancel (or on a disabled/default button).
        // Inputs with an actual text/popup owner retain their events.
        if !popup && !field_focus && (top.is_none() || top == Some(layer)) {
            input.events.retain(|event| !enter_press(event));
        }
        input.focused
            && !input
                .raw
                .events
                .iter()
                .any(|e| matches!(e, Event::WindowFocused(_)))
    });
    let response = modal.show(ctx, |ui| content(ui, &mut primary));
    // Preserve the last real painted pass; sizing and disabled buttons cannot
    // arm the next confirmation. A repeat layout in the same frame cannot arm
    // an Enter because `prior` requires the preceding frame.
    let focus = ctx.memory(|m| m.focused());
    ctx.data_mut(|data| {
        data.insert_temp(
            memory_key(),
            Seen {
                stage,
                frame,
                enabled: primary.enabled
                    && stable_window
                    && response.is_top_modal
                    && !response.any_popup_open,
                focus,
                composing,
            },
        )
    });
    response
}

impl Primary {
    /// Render exactly one declared primary. No model mutation or fallback.
    pub(super) fn button(&mut self, ui: &mut Ui, label: &str, enabled: bool) -> bool {
        let enabled = enabled && ui.is_enabled();
        let response = if enabled {
            ui.add(
                Button::new(RichText::new(label).color(color(ISLAND_DARK.on_accent)))
                    .fill(color(ISLAND_DARK.dialog_primary)),
            )
        } else {
            ui.add_enabled(false, Button::new(label))
        };
        let available = enabled
            && !ui.is_sizing_pass()
            && ui.is_visible()
            && ui.is_rect_visible(response.rect)
            && response.enabled();
        self.enabled = available;
        // An actual pointer/accessibility/Space click is still supported.
        // Never accept egui's keyboard-generated click for an unqualified
        // Enter, including repeats or an Enter already owned by a text field.
        let clicked = response.clicked_by(eframe::egui::PointerButton::Primary)
            || (!self.raw_enter && response.clicked());
        let enter = std::mem::take(&mut self.enter);
        available && (clicked || (enter && !Popup::is_any_open(ui.ctx())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::{RawInput, Rect, pos2};

    fn event(repeat: bool) -> Event {
        Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers: Modifiers::NONE,
        }
    }
    fn release() -> Event {
        Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn exact_enter_excludes_repeat_text_ime_and_mixed_actions() {
        assert!(fresh_enter(&[event(false), release()]));
        assert!(!fresh_enter(&[event(true)]));
        assert!(!fresh_enter(&[event(false), event(false)]));
        assert!(!fresh_enter(&[event(false), Event::Text("x".into())]));
        assert!(!fresh_enter(&[
            event(false),
            Event::Ime(ImeEvent::Commit("x".into()))
        ]));
        assert!(!fresh_enter(&[event(false), Event::WindowFocused(false)]));
        let mut modified = event(false);
        if let Event::Key { modifiers, .. } = &mut modified {
            *modifiers = Modifiers::CTRL;
        }
        assert!(!fresh_enter(&[modified]));
    }

    #[test]
    fn enter_acts_only_on_already_shown_enabled_stage() {
        let ctx = Context::default();
        let id = Id::unique("primary-test-modal");
        let mut clicks = 0;
        let mut run = |stage: Id, enabled: bool, events: Vec<Event>| {
            let _ = ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_max(pos2(0., 0.), pos2(800., 600.))),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = show(
                        Modal::new(id),
                        ui.ctx(),
                        Some(stage),
                        Fields::Preserve,
                        |ui, primary| primary.button(ui, "OK", enabled),
                    );
                    clicks += usize::from(response.inner);
                },
            );
            clicks
        };
        let first = id.with("first");
        let next = id.with("second");
        assert_eq!(run(first, true, vec![event(false), release()]), 0);
        // Initial sizing may take one extra pass/frame.
        assert_eq!(run(first, true, vec![]), 0);
        assert_eq!(run(first, true, vec![]), 0);
        assert_eq!(run(first, true, vec![event(false), release()]), 1);
        // egui computes repeat based on actual held keys (not the input's
        // repeat bit). Keep Enter held across the new stage, then release.
        assert_eq!(run(next, true, vec![event(false)]), 1);
        assert_eq!(run(next, true, vec![event(true)]), 1);
        assert_eq!(run(next, true, vec![release()]), 1);
        assert_eq!(run(next, true, vec![event(false), release()]), 2);
        assert_eq!(run(next, false, vec![event(false), release()]), 2);
        assert_eq!(run(next, true, vec![event(false), release()]), 2);
        assert_eq!(run(next, true, vec![event(false), release()]), 3);
    }

    #[test]
    fn text_edit_and_popup_keep_enter_ownership() {
        let ctx = Context::default();
        let id = Id::unique("primary-text-test");
        let mut text = String::new();
        let mut clicks = 0;
        for index in 0..5 {
            let events = if index == 3 {
                vec![event(false), release()]
            } else {
                vec![]
            };
            let _ = ctx.run_headless_ui(
                RawInput {
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = show(
                        Modal::new(id),
                        ui.ctx(),
                        Some(id),
                        Fields::Preserve,
                        |ui, primary| {
                            let field = ui.add(TextEdit::multiline(&mut text));
                            if index < 3 && !ui.is_sizing_pass() {
                                field.request_focus();
                            }
                            primary.button(ui, "OK", true)
                        },
                    );
                    clicks += usize::from(response.inner);
                },
            );
        }
        assert_eq!(clicks, 0);
        assert_eq!(text, "\n");
        let popup = Id::unique("primary-test-popup");
        let _ = ctx.run_headless_ui(
            RawInput {
                focused: true,
                events: vec![event(false), release()],
                ..Default::default()
            },
            |ui| {
                if let Some(focus) = ui.memory(|m| m.focused()) {
                    ui.memory_mut(|m| m.surrender_focus(focus));
                }
                Popup::open_id(ui.ctx(), popup);
                let response = show(
                    Modal::new(id),
                    ui.ctx(),
                    Some(id),
                    Fields::Preserve,
                    |ui, primary| primary.button(ui, "OK", true),
                );
                assert!(!response.inner);
                Popup::close_id(ui.ctx(), popup);
            },
        );
    }
}
