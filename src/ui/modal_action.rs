//! Общая кнопка основного действия модального окна. Решение о доступности
//! и само типизированное действие остаются у вызывающей модели.
use super::widgets::color;
use crate::theme::{ISLAND_DARK, metrics};
use eframe::egui::{
    Align, Button, Context, Event, FontFamily, FontId, Id, ImeEvent, Key, Layout, Modal,
    ModalResponse, Modifiers, Popup, RichText, Stroke, TextEdit, Ui, vec2,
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
    primary_id: Option<Id>,
    composing: bool,
}

pub(super) struct Primary {
    enter: bool,
    raw_enter: bool,
    enabled: bool,
    id: Option<Id>,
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
        id: None,
    };
    let Some(stage) = stage else {
        return modal.show(ctx, |ui| content(ui, &mut primary));
    };
    let frame = ctx.cumulative_frame_nr();
    let layer = modal.area.layer();
    let (top, focus) = ctx.memory(|m| (m.top_modal_layer(), m.focused()));
    let modal_focus = focus.is_some_and(|id| {
        ctx.read_response(id)
            .is_some_and(|response| response.layer_id == layer)
    });
    let field_focus =
        modal_focus && focus.is_some_and(|id| TextEdit::load_state(ctx, id).is_some());
    let old = ctx.data(|data| data.get_temp::<Seen>(memory_key()));
    // Enter belongs to an explicitly focused secondary control (especially
    // Cancel). The default action must never override that choice.
    let other_control_focus =
        modal_focus && !field_focus && focus != old.and_then(|seen| seen.primary_id);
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
        let safe_enter = prior
            && top == Some(layer)
            && !popup
            && input.focused
            && allowed_field
            && !was_composing
            && !composing
            && input.modifiers == Modifiers::NONE
            && fresh_enter(&input.raw.events)
            && fresh_enter(&input.events);
        primary.enter = safe_enter && !other_control_focus;
        // Modal-only button navigation must not treat a held Enter as an
        // egui synthetic click on Cancel (or on a disabled/default button).
        // Inputs with an actual text/popup owner retain their events.
        // Preserve a fresh Enter on a secondary focused control, so egui can
        // perform its intended action rather than invoking the primary.
        if !popup
            && !field_focus
            && (top.is_none() || top == Some(layer))
            && !(other_control_focus && safe_enter)
        {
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
                primary_id: primary.id,
                composing,
            },
        )
    });
    response
}

/// Compact IDEA-style modal controls. Keep the existing modal action routing.
pub(super) fn dialog_style(ui: &mut Ui) {
    ui.spacing_mut().item_spacing = vec2(8., 8.);
    ui.spacing_mut().interact_size.y = metrics::DIALOG_CONTROL_HEIGHT;
    ui.spacing_mut().button_padding = vec2(10., 4.);
    ui.visuals_mut().widgets.inactive.bg_stroke =
        Stroke::new(1., color(ISLAND_DARK.toolbar_border));
}

pub(super) fn title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(FontId::new(
        15.,
        FontFamily::Name("inter-reference-bold".into()),
    )));
}

pub(super) fn dialog_button(label: &str) -> Button<'_> {
    Button::new(label).min_size(vec2(
        metrics::DIALOG_BUTTON_WIDTH,
        metrics::DIALOG_CONTROL_HEIGHT,
    ))
}

/// Reserve a bounded footer row, so right alignment does not use all of the
/// remaining modal height. Controls wrap on unusually narrow dialog widths.
pub(super) fn footer(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    ui.add_space(4.);
    ui.separator();
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), metrics::DIALOG_CONTROL_HEIGHT),
        Layout::right_to_left(Align::Center).with_main_wrap(true),
        content,
    );
}

impl Primary {
    pub(super) fn footer_button(&mut self, ui: &mut Ui, label: &str, enabled: bool) -> bool {
        self.sized_button(
            ui,
            label,
            enabled,
            vec2(metrics::DIALOG_BUTTON_WIDTH, metrics::DIALOG_CONTROL_HEIGHT),
        )
    }

    pub(super) fn destructive_button(&mut self, ui: &mut Ui, label: &str, enabled: bool) -> bool {
        self.render(
            ui,
            label,
            enabled,
            Some(vec2(
                metrics::DIALOG_BUTTON_WIDTH,
                metrics::DIALOG_CONTROL_HEIGHT,
            )),
            true,
        )
    }

    pub(super) fn sized_button(
        &mut self,
        ui: &mut Ui,
        label: &str,
        enabled: bool,
        size: eframe::egui::Vec2,
    ) -> bool {
        self.render(ui, label, enabled, Some(size), false)
    }

    fn render(
        &mut self,
        ui: &mut Ui,
        label: &str,
        enabled: bool,
        size: Option<eframe::egui::Vec2>,
        destructive: bool,
    ) -> bool {
        let enabled = enabled && ui.is_enabled();
        let mut button = if enabled {
            Button::new(RichText::new(label).color(color(ISLAND_DARK.on_accent))).fill(color(
                if destructive {
                    ISLAND_DARK.danger
                } else {
                    ISLAND_DARK.dialog_primary
                },
            ))
        } else {
            Button::new(label)
        };
        if let Some(size) = size {
            button = button.min_size(size);
        }
        let response = ui.add_enabled(enabled, button);
        #[cfg(test)]
        super::test_support::ui_lab::observe::response(ui, "dialog.primary", &response);
        let available = enabled
            && !ui.is_sizing_pass()
            && ui.is_visible()
            && ui.is_rect_visible(response.rect)
            && response.enabled();
        self.enabled = available;
        self.id = Some(response.id);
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
    fn footer_is_compact_right_aligned_and_wraps() {
        for width in [400., 280., 180.] {
            let ctx = Context::default();
            let _ = ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_max(pos2(0., 0.), pos2(800., 600.))),
                    ..Default::default()
                },
                |ui| {
                    ui.allocate_ui(vec2(width, 120.), |ui| {
                        ui.set_width(width);
                        dialog_style(ui);
                        let before = ui.cursor().top();
                        let right = ui.max_rect().right();
                        let left = ui.max_rect().left();
                        let mut rects = Vec::new();
                        footer(ui, |ui| {
                            for label in ["Cancel", "Confirm", "Other"] {
                                rects.push(ui.add(dialog_button(label)).rect);
                            }
                        });
                        for rect in &rects {
                            assert!(
                                rect.left() >= left - 1. && rect.right() <= right + 1.,
                                "{rect:?} outside {left}..{right}"
                            );
                            assert!(rect.height() >= metrics::DIALOG_CONTROL_HEIGHT);
                        }
                        assert!((rects[0].right() - right).abs() <= 1.);
                        for (i, a) in rects.iter().enumerate() {
                            for b in &rects[i + 1..] {
                                assert!(!a.intersects(*b));
                            }
                        }
                        assert!(ui.cursor().top() - before < 150.);
                        if width == 400. {
                            assert_eq!(rects[0].top(), rects[1].top());
                            assert_eq!(rects[1].top(), rects[2].top());
                        }
                    });
                },
            );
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
                        |ui, primary| primary.footer_button(ui, "OK", enabled),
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
    fn focused_cancel_owns_enter_in_destructive_modal() {
        let ctx = Context::default();
        let id = Id::unique("cancel-focus-destructive-modal");
        let mut confirmed = 0;
        let mut cancelled = 0;
        let mut cancel_id = None;
        for index in 0..5 {
            let events = if index == 3 {
                vec![event(false), release()]
            } else {
                vec![]
            };
            ctx.run_headless_ui(
                RawInput {
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    let result = show(
                        Modal::new(id),
                        ui.ctx(),
                        Some(id),
                        Fields::Preserve,
                        |ui, primary| {
                            let cancel = ui.add(dialog_button("Cancel"));
                            if index < 3 && !ui.is_sizing_pass() {
                                cancel.request_focus();
                                cancel_id = Some(cancel.id);
                            }
                            (
                                cancel.clicked(),
                                primary.destructive_button(ui, "Delete", true),
                            )
                        },
                    );
                    cancelled += usize::from(result.inner.0);
                    confirmed += usize::from(result.inner.1);
                },
            )
            .drop_without_applying_deltas();
            if index == 2 {
                assert_eq!(ctx.memory(|m| m.focused()), cancel_id);
            }
        }
        assert_eq!(confirmed, 0, "focused Cancel must never invoke Delete");
        assert_eq!(cancelled, 1, "fresh Enter must activate the focused Cancel");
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
                            primary.footer_button(ui, "OK", true)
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
                    |ui, primary| primary.footer_button(ui, "OK", true),
                );
                assert!(!response.inner);
                Popup::close_id(ui.ctx(), popup);
            },
        );
    }
}
