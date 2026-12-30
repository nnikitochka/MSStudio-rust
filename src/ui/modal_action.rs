//! Общая кнопка основного действия модального окна. Решение о доступности
//! и само типизированное действие остаются у вызывающей модели.
use super::widgets::color;
pub(in crate::ui) mod bounded;
use crate::theme::{ISLAND_DARK, metrics};
use eframe::egui::{
    Align, Button, Context, Event, FontFamily, FontId, Id, ImeEvent, Key, LayerId, Layout, Modal,
    ModalResponse, Modifiers, Popup, Response, RichText, Stroke, TextEdit, Ui, vec2,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Fields {
    /// Enter в текстовом поле — ввод, не подтверждение диалога.
    Preserve,
    /// Только для существующей формы имени с однострочным Submit.
    SubmitSingleLine,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ButtonState {
    id: Id,
    label: Id,
    default: bool,
    available: bool,
}

#[derive(Clone)]
struct Seen {
    layer: LayerId,
    stage: Option<Id>,
    frame: u64,
    ready: bool,
    focus: Option<Id>,
    buttons: Vec<ButtonState>,
    composing: bool,
}

#[derive(Default)]
pub(super) struct Primary {
    target: Option<ButtonState>,
    raw_enter: bool,
    buttons: Vec<ButtonState>,
    #[cfg(test)]
    rects: Vec<eframe::egui::Rect>,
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

fn focus_owner(ctx: &Context, layer: LayerId, focus: Option<Id>) -> (bool, bool) {
    let modal_focus = focus.is_some_and(|id| {
        ctx.read_response(id)
            .is_some_and(|response| response.layer_id == layer)
    });
    let field_focus =
        modal_focus && focus.is_some_and(|id| TextEdit::load_state(ctx, id).is_some());
    (modal_focus, field_focus)
}

/// Resolve the actual keyboard target independently of the button color.
/// A disabled or unrelated focused control never falls back to the default.
fn target(
    buttons: impl IntoIterator<Item = ButtonState>,
    focus: Option<Id>,
    modal_focus: bool,
    field_focus: bool,
    fields: Fields,
    has_default: bool,
) -> Option<ButtonState> {
    if modal_focus && !field_focus {
        buttons
            .into_iter()
            .find(|button| button.available && Some(button.id) == focus)
    } else if has_default && (!field_focus || fields == Fields::SubmitSingleLine) {
        buttons
            .into_iter()
            .find(|button| button.available && button.default)
    } else {
        None
    }
}

/// `stage` identifies the actual default confirmation, not merely its area.
/// None allows explicitly focused controls, never an implicit confirmation.
pub(super) fn show<T>(
    modal: Modal,
    ctx: &Context,
    stage: Option<Id>,
    fields: Fields,
    content: impl FnOnce(&mut Ui, &mut Primary) -> T,
) -> ModalResponse<T> {
    let mut primary = Primary::default();
    let frame = ctx.cumulative_frame_nr();
    let layer = modal.area.layer();
    let (top, focus) = ctx.memory(|m| (m.top_modal_layer(), m.focused()));
    let (modal_focus, field_focus) = focus_owner(ctx, layer, focus);
    let old = ctx.data(|data| data.get_temp::<Seen>(memory_key()));
    let prior = old.as_ref().filter(|seen| {
        seen.layer == layer
            && seen.stage == stage
            && seen.frame.checked_add(1) == Some(frame)
            && seen.ready
    });
    // Secondary controls have their own availability. An ordinary focused
    // widget (e.g. a checkbox) keeps its qualified native Enter, not default.
    let registered_focus =
        prior.is_some_and(|seen| seen.buttons.iter().any(|button| Some(button.id) == focus));
    let ordinary_focus = modal_focus && !field_focus && !registered_focus;
    let mut composing = old.as_ref().is_some_and(|seen| {
        seen.layer == layer
            && seen.stage == stage
            && seen.focus == focus
            && field_focus
            && seen.composing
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
        let safe_enter = prior.is_some()
            && top == Some(layer)
            && !popup
            && input.focused
            && allowed_field
            && !was_composing
            && !composing
            && input.modifiers == Modifiers::NONE
            && fresh_enter(&input.raw.events)
            && fresh_enter(&input.events);
        if safe_enter && let Some(seen) = prior {
            primary.target = target(
                seen.buttons.iter().copied(),
                focus,
                modal_focus,
                field_focus,
                fields,
                stage.is_some(),
            );
        }
        // Registered action buttons are dispatched by this coordinator, not
        // egui's synthetic click. Never eat Enter from a text field or popup.
        if !popup
            && !field_focus
            && (top.is_none() || top == Some(layer))
            && !(ordinary_focus && safe_enter)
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
    let mut real_pass = false;
    let response = modal.show(ctx, |ui| {
        real_pass = !ui.is_sizing_pass() && ui.is_visible() && ui.is_enabled();
        content(ui, &mut primary)
    });
    let focus = ctx.memory(|m| m.focused());
    let ready = real_pass
        && stable_window
        && response.is_top_modal
        && !response.any_popup_open
        && !Popup::is_any_open(ctx);
    ctx.data_mut(|data| {
        data.insert_temp(
            memory_key(),
            Seen {
                layer,
                stage,
                frame,
                ready,
                focus,
                buttons: primary.buttons,
                composing,
            },
        );
    });
    response
}

/// Рисуем родительский диалог под дочерней модалью, не занимая обработку
/// Enter и не меняя историю фокуса активного окна. Вызывающий не
/// обрабатывает действия неинтерактивного родительского слоя.
pub(super) fn show_frozen<T>(
    mut modal: Modal,
    ctx: &Context,
    content: impl FnOnce(&mut Ui, &mut Primary) -> T,
) -> ModalResponse<T> {
    modal.area = modal.area.interactable(false);
    let layer = modal.area.layer();
    let focus = ctx.memory(|memory| memory.focused());
    if let Some(focus) = focus
        && focus_owner(ctx, layer, Some(focus)).0
    {
        ctx.memory_mut(|memory| memory.surrender_focus(focus));
    }
    let mut primary = Primary::default();
    modal.show(ctx, |ui| content(ui, &mut primary))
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

/// A semantic action color belongs to the entire button, not its keyboard
/// assignment. The normal egui focus/hover/pressed styling remains in charge.
fn semantic_button(label: &str, enabled: bool, fill: u32) -> Button<'_> {
    if enabled {
        Button::new(RichText::new(label).color(color(ISLAND_DARK.on_accent))).fill(color(fill))
    } else {
        Button::new(label)
    }
}

impl Primary {
    pub(super) fn footer_button(&mut self, ui: &mut Ui, label: &str, enabled: bool) -> bool {
        let button = semantic_button(
            label,
            enabled && ui.is_enabled(),
            ISLAND_DARK.dialog_primary,
        )
        .min_size(vec2(
            metrics::DIALOG_BUTTON_WIDTH,
            metrics::DIALOG_CONTROL_HEIGHT,
        ));
        self.render(ui, label, enabled, true, button).1
    }

    /// Informational acknowledgement may be the default Enter action while
    /// retaining neutral styling (e.g. Close on an uncertain-operation notice).
    pub(super) fn neutral_default_button(
        &mut self,
        ui: &mut Ui,
        label: &str,
        enabled: bool,
    ) -> bool {
        self.render(ui, label, enabled, true, dialog_button(label))
            .1
    }

    pub(super) fn destructive_button(&mut self, ui: &mut Ui, label: &str, enabled: bool) -> bool {
        let button = semantic_button(label, enabled && ui.is_enabled(), ISLAND_DARK.danger)
            .min_size(vec2(
                metrics::DIALOG_BUTTON_WIDTH,
                metrics::DIALOG_CONTROL_HEIGHT,
            ));
        self.render(ui, label, enabled, true, button).1
    }

    pub(super) fn sized_button(
        &mut self,
        ui: &mut Ui,
        label: &str,
        enabled: bool,
        size: eframe::egui::Vec2,
    ) -> bool {
        let button = semantic_button(
            label,
            enabled && ui.is_enabled(),
            ISLAND_DARK.dialog_primary,
        )
        .min_size(size)
        .truncate();
        self.render(ui, label, enabled, true, button).1
    }

    /// Подтверждение пакета доступно мышью или с явным фокусом клавиатуры.
    /// Enter без фокуса не разрешает нативный код и не удаляет пакет.
    pub(super) fn explicit_sized_button(
        &mut self,
        ui: &mut Ui,
        label: &str,
        enabled: bool,
        size: eframe::egui::Vec2,
        destructive: bool,
    ) -> (Response, bool) {
        let fill = if destructive {
            ISLAND_DARK.danger
        } else {
            ISLAND_DARK.dialog_primary
        };
        let button = semantic_button(label, enabled && ui.is_enabled(), fill)
            .min_size(size)
            .truncate();
        self.render(ui, label, enabled, false, button)
    }

    pub(super) fn secondary_button(&mut self, ui: &mut Ui, label: &str, enabled: bool) -> bool {
        self.secondary(ui, label, enabled, dialog_button(label)).1
    }

    /// Use the same focus/Enter routing for ordinary controls with their own
    /// layout and tooltip. The caller still owns the typed action and size.
    pub(super) fn secondary(
        &mut self,
        ui: &mut Ui,
        label: &str,
        enabled: bool,
        button: Button<'_>,
    ) -> (Response, bool) {
        self.render(ui, label, enabled, false, button)
    }

    fn render(
        &mut self,
        ui: &mut Ui,
        label: &str,
        enabled: bool,
        default: bool,
        button: Button<'_>,
    ) -> (Response, bool) {
        let enabled = enabled && ui.is_enabled();
        let response = ui.add_enabled(enabled, button);
        #[cfg(test)]
        if default {
            super::test_support::ui_lab::observe::response(ui, "dialog.primary", &response);
        }
        let available = enabled
            && !ui.is_sizing_pass()
            && ui.is_visible()
            && ui.is_rect_visible(response.rect)
            && response.enabled();
        let state = ButtonState {
            id: response.id,
            label: Id::unique(("modal-action-label", label)),
            default,
            available,
        };
        // A different label at a reused auto-id does not inherit last frame's
        // keyboard target. Keep the whole current snapshot for focus selection.
        self.buttons.push(state);
        #[cfg(test)]
        self.rects.push(response.rect);
        let clicked = response.clicked_by(eframe::egui::PointerButton::Primary)
            || (!self.raw_enter && response.clicked());
        let enter = available && self.target == Some(state) && !Popup::is_any_open(ui.ctx());
        if enter {
            self.target = None;
        }
        let activated = available && (clicked || enter);
        (response, activated)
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
    fn frozen_parent_preserves_nested_modal_enter_and_layer_ownership() {
        let ctx = Context::default();
        let parent = Id::unique("nested-parent");
        let child = Id::unique("nested-child");
        let mut parent_clicks = 0;
        let mut child_clicks = 0;
        let mut run = |nested: bool, events: Vec<Event>| {
            let mut child_rect = None;
            let _ = ctx.run_headless_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_max(pos2(0., 0.), pos2(800., 600.))),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    let parent_content = |ui: &mut Ui, primary: &mut Primary| {
                        primary.footer_button(ui, "Parent", true)
                    };
                    if nested {
                        let parent_response =
                            show_frozen(Modal::new(parent), ui.ctx(), parent_content);
                        assert!(!parent_response.inner);
                        let response = show(
                            Modal::new(child),
                            ui.ctx(),
                            Some(child),
                            Fields::Preserve,
                            |ui, primary| primary.footer_button(ui, "Child", true),
                        );
                        // Первый sizing pass законно невидим. Как только
                        // слой опубликован, он обязан быть поверх родителя.
                        if eframe::egui::AreaState::load(&ctx, child)
                            .is_some_and(|state| state.interactable)
                        {
                            child_rect = Some(response.response.rect);
                        }
                        child_clicks += usize::from(response.inner);
                    } else {
                        let response = show(
                            Modal::new(parent),
                            ui.ctx(),
                            Some(parent),
                            Fields::Preserve,
                            parent_content,
                        );
                        parent_clicks += usize::from(response.inner);
                    }
                },
            );
            if let Some(rect) = child_rect {
                assert_eq!(
                    ctx.layer_id_at(rect.center()).map(|layer| layer.id),
                    Some(child)
                );
            }
            (parent_clicks, child_clicks)
        };
        for _ in 0..3 {
            assert_eq!(run(false, vec![]), (0, 0));
        }
        assert_eq!(run(false, vec![event(false), release()]), (1, 0));
        // Первый кадр — sizing pass, следующий передаёт top_modal_layer;
        // подтверждение допустимо только после уже видимого активного кадра.
        assert_eq!(run(true, vec![event(false), release()]), (1, 0));
        for _ in 0..3 {
            assert_eq!(run(true, vec![]), (1, 0));
        }
        assert_eq!(run(true, vec![event(false), release()]), (1, 1));
        for _ in 0..3 {
            assert_eq!(run(false, vec![]), (1, 1));
        }
        assert_eq!(run(false, vec![event(false), release()]), (2, 1));
        for _ in 0..4 {
            assert_eq!(run(true, vec![]), (2, 1));
        }
        assert_eq!(run(true, vec![event(false), release()]), (2, 2));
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
    fn review_focused_cancel_owns_enter_when_primary_disabled() {
        let ctx = Context::default();
        let id = Id::unique("cancel-focus-primary-disabled-modal");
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
                                primary.destructive_button(ui, "Delete", false),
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
    fn registered_enter_routing_and_semantic_fills_are_independent() {
        let ctx = Context::default();
        ctx.global_style_mut(|style| style.animation_time = 0.);
        let id = Id::unique("semantic-dialog-colors");
        let run = |stage: Option<Id>,
                   enabled: bool,
                   requested: Option<usize>,
                   events: Vec<Event>,
                   danger: bool| {
            let mut clicked = [false; 3];
            let mut rects = [Rect::NOTHING; 3];
            let output = ctx.run_headless_ui(
                RawInput {
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    show(
                        Modal::new(id),
                        ui.ctx(),
                        stage,
                        Fields::Preserve,
                        |ui, primary| {
                            clicked[0] = if danger {
                                primary.destructive_button(ui, "Delete", enabled)
                            } else {
                                primary.footer_button(ui, "Continue", enabled)
                            };
                            clicked[1] = primary.secondary_button(ui, "Cancel", true);
                            clicked[2] = primary.secondary_button(ui, "Apply", enabled);
                            if !ui.is_sizing_pass() {
                                rects.copy_from_slice(&primary.rects);
                                if let Some(index) = requested {
                                    ui.memory_mut(|m| m.request_focus(primary.buttons[index].id));
                                } else if let Some(focus) = ui.memory(|m| m.focused()) {
                                    ui.memory_mut(|m| m.surrender_focus(focus));
                                }
                            }
                        },
                    );
                },
            );
            let fills: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    eframe::egui::Shape::Rect(rect)
                        if rect.fill == color(ISLAND_DARK.dialog_primary)
                            || rect.fill == color(ISLAND_DARK.danger) =>
                    {
                        Some((rect.fill, rect.rect))
                    }
                    _ => None,
                })
                .collect();
            output.drop_without_applying_deltas();
            if enabled && rects[0].is_positive() && !fills.is_empty() {
                assert_eq!(fills.len(), 1, "only the semantic primary is colored");
                let (fill, painted) = fills[0];
                assert_eq!(
                    fill,
                    color(if danger {
                        ISLAND_DARK.danger
                    } else {
                        ISLAND_DARK.dialog_primary
                    })
                );
                assert!(painted.width() >= rects[0].width() - 2.);
                assert!(
                    painted.height() >= rects[0].height() - 2.,
                    "a thin underline is not a button fill"
                );
                assert!(painted.contains(rects[0].center()));
                assert!(!painted.intersects(rects[1]) && !painted.intersects(rects[2]));
            } else if !enabled {
                assert!(
                    fills.is_empty(),
                    "disabled and secondary buttons must stay neutral"
                );
            }
            (clicked, rects, fills)
        };
        let stage = Some(id.with("confirmation"));
        for _ in 0..3 {
            run(stage, true, None, vec![], true);
        }
        let (_, initial, fills) = run(stage, true, None, vec![], true);
        assert_eq!(fills.len(), 1);
        let (_, focused, fills) = run(stage, true, Some(1), vec![], true);
        assert_eq!(
            focused, initial,
            "keyboard focus does not change button geometry"
        );
        assert_eq!(fills.len(), 1, "danger stays red when Cancel has focus");
        run(stage, false, Some(1), vec![], true);
        let (clicked, _, _) = run(stage, false, Some(1), vec![event(false), release()], true);
        assert_eq!(clicked, [false, true, false]);
        // First move focus out of Cancel; Enter belongs to the focus present
        // at the beginning of the next frame, not a later change in that frame.
        let (_, _, fills) = run(stage, false, None, vec![], true);
        assert!(fills.is_empty());
        let (clicked, _, _) = run(stage, false, None, vec![event(false), release()], true);
        assert_eq!(clicked, [false; 3]);
        run(stage, true, Some(2), vec![], true);
        let (clicked, _, _) = run(stage, true, Some(2), vec![event(false), release()], true);
        assert_eq!(clicked, [false, false, true]);
        // A stage change rejects the previous keyboard target.
        let next = Some(id.with("another-confirmation"));
        assert_eq!(
            run(next, true, Some(2), vec![event(false), release()], true).0,
            [false; 3]
        );
        // Multi-choice stage allows only an explicitly focused action.
        run(None, true, None, vec![], true);
        assert_eq!(
            run(None, true, None, vec![event(false), release()], true).0,
            [false; 3]
        );
        run(None, false, Some(1), vec![], true);
        assert_eq!(
            run(None, false, Some(1), vec![event(false), release()], true).0,
            [false, true, false]
        );
        // Positive actions get a full green fill, independent of focused Cancel.
        run(stage, true, Some(1), vec![], false);
        let (clicked, _, fills) = run(stage, true, Some(1), vec![event(false), release()], false);
        assert_eq!(clicked, [false, true, false]);
        assert_eq!(fills.len(), 1);
        assert_eq!(fills[0].0, color(ISLAND_DARK.dialog_primary));
        run(stage, false, None, vec![], false);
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
