//! Egui-winit transforms Ctrl+C/V press into Copy/Paste; an empty OS
//! clipboard produces no Paste at all. The V release fallback is internal
//! only and never modifies the OS clipboard or editor events.
use crate::ui::keymap::{self, Bindings};
use eframe::egui::{Context, Event, Id, InputState, Key, Modifiers};
use msstudio::keymap::ActionId;

#[derive(Clone, Copy, Default)]
struct ShortcutState {
    paste_seen: bool,
    block_release: bool,
    plain_v: bool,
    ctrl_seen: bool,
    ctrl_down: bool,
}
fn ctrl(modifiers: Modifiers) -> bool {
    (modifiers.command || modifiers.ctrl) && !modifiers.alt && !modifiers.shift
}

fn consume(
    events: &mut Vec<Event>,
    modifiers: Modifiers,
    state: &mut ShortcutState,
    bindings: &Bindings,
) -> (bool, bool, bool) {
    let mut copy = false;
    let mut paste = false;
    let mut undo = false;
    let native_paste = bindings.uses_native_clipboard(ActionId::TreePaste);
    events.retain(|event| match event {
        Event::Copy => {
            copy |= bindings.matches(ActionId::TreeCopy, event);
            state.ctrl_seen |= ctrl(modifiers) || state.ctrl_down;
            false
        }
        Event::Paste(_) | Event::PasteImage(_) => {
            if !native_paste {
                return false;
            }
            state.block_release = false;
            if !state.paste_seen {
                paste = true;
            }
            state.ctrl_seen |= ctrl(modifiers) || state.ctrl_down;
            state.paste_seen |= state.ctrl_seen;
            false
        }
        Event::Key { repeat, .. } if bindings.matches(ActionId::TreeUndo, event) => {
            undo |= !repeat;
            false
        }
        Event::Key { .. } if bindings.matches(ActionId::TreeCopy, event) => {
            copy = true;
            false
        }
        Event::Key { repeat, .. }
            if !native_paste && bindings.matches(ActionId::TreePaste, event) =>
        {
            paste |= !repeat;
            false
        }
        Event::Key {
            key: Key::V,
            pressed: true,
            modifiers,
            ..
        } if native_paste => {
            if bindings.matches(ActionId::TreePaste, event) {
                state.block_release = false;
                if !state.paste_seen {
                    paste = true;
                }
                state.paste_seen = true;
                state.ctrl_seen = true;
                state.plain_v = false;
                false
            } else {
                state.plain_v = true;
                state.ctrl_seen = false;
                true
            }
        }
        Event::Key {
            key: Key::V,
            pressed: false,
            modifiers,
            ..
        } if native_paste => {
            let eligible = state.ctrl_seen && !state.plain_v && !state.block_release;
            let handled = state.block_release || state.paste_seen || eligible;
            if eligible && !state.paste_seen {
                paste = true;
            }
            state.paste_seen = false;
            state.block_release = false;
            state.plain_v = false;
            state.ctrl_down = ctrl(*modifiers);
            state.ctrl_seen = eligible && state.ctrl_down;
            !handled
        }
        Event::ModifiersChanged(mods) => {
            let down = ctrl(*mods);
            if down && !state.ctrl_down {
                // Новая Ctrl-комбинация наблюдалась владельцем дерева.
                state.ctrl_seen = true;
                state.block_release = false;
                state.paste_seen = false;
                state.plain_v = false;
            }
            state.ctrl_down = down;
            true
        }
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } if !ctrl(*modifiers) && !matches!(key, Key::ControlLeft | Key::ControlRight) => {
            state.ctrl_seen = false;
            true
        }
        Event::WindowFocused(false) => {
            *state = ShortcutState::default();
            true
        }
        _ => true,
    });
    state.ctrl_down = ctrl(modifiers);
    (copy, paste, undo)
}

fn ambiguous_owner(input: &InputState, bindings: &Bindings) -> bool {
    !input.focused
        || input.raw.events.iter().any(|event| {
            if matches!(
                event,
                Event::PointerButton { .. } | Event::WindowFocused(false)
            ) {
                return true;
            }
            if [
                ActionId::OpenSettings,
                ActionId::SearchEverywhere,
                ActionId::ToggleProject,
                ActionId::ToggleTerminal,
                ActionId::ToggleAllPanels,
                ActionId::HideActivePanel,
                ActionId::SwitcherNext,
                ActionId::SwitcherPrevious,
                ActionId::CloseContent,
                ActionId::PreviousFile,
                ActionId::NextFile,
                ActionId::TreeSelectAll,
            ]
            .into_iter()
            .any(|action| bindings.matches(action, event))
            {
                return true;
            }
            let Event::Key {
                key,
                modifiers,
                pressed: true,
                ..
            } = event
            else {
                return false;
            };
            // Сопоставление команд происходит раньше обычной навигации.
            if [
                ActionId::TreeCopy,
                ActionId::TreeCut,
                ActionId::TreePaste,
                ActionId::TreeUndo,
                ActionId::TreeCopyPath,
                ActionId::TreeRename,
                ActionId::TreeDelete,
            ]
            .into_iter()
            .any(|action| bindings.matches(action, event))
            {
                return false;
            }
            let plain = modifiers.is_none();
            let extend =
                modifiers.shift && !modifiers.alt && (!modifiers.ctrl || modifiers.command);
            match key {
                Key::ArrowUp | Key::ArrowDown | Key::Home | Key::End => plain || extend,
                Key::ArrowLeft | Key::ArrowRight | Key::Enter | Key::Escape => plain,
                Key::Tab => plain || modifiers.shift_only(),
                _ => false,
            }
        })
}

/// Реальные IDE-комбинации файловой панели. Тот же консервативный
/// ownership guard; вне дерева и при смене выбора события не потребляются.
pub(in crate::ui) fn take_context_keys(ctx: &Context, tree_focused: bool) -> (bool, bool) {
    if !tree_focused {
        return (false, false);
    }
    let bindings = keymap::active(ctx);
    ctx.input_mut(|input| {
        if ambiguous_owner(input, &bindings) {
            (false, false)
        } else {
            (
                bindings.consume_once(ActionId::TreeCopyPath, input),
                bindings.consume_once(ActionId::TreeDelete, input),
            )
        }
    })
}

/// Переименование только для однозначного владельца файлового дерева.
pub(in crate::ui) fn take_rename_key(ctx: &Context, tree_focused: bool) -> bool {
    if !tree_focused {
        return false;
    }
    let bindings = keymap::active(ctx);
    ctx.input_mut(|input| {
        !ambiguous_owner(input, &bindings) && bindings.consume_once(ActionId::TreeRename, input)
    })
}

/// Абсолютный путь внутри открытого chooser. Не отнимает сочетание
/// у закрывающегося popup или другого владельца ввода.
pub(super) fn take_picker_absolute(ctx: &Context, popup_focused: bool) -> bool {
    if !popup_focused {
        return false;
    }
    let bindings = keymap::active(ctx);
    ctx.input_mut(|input| {
        !ambiguous_owner(input, &bindings) && bindings.consume_once(ActionId::TreeCopyPath, input)
    })
}

pub(in crate::ui) fn take_cut(ctx: &Context, tree_focused: bool) -> bool {
    if !tree_focused {
        return false;
    }
    let bindings = keymap::active(ctx);
    ctx.input_mut(|input| {
        if ambiguous_owner(input, &bindings) {
            return false;
        }
        let cut = bindings.consume_once(ActionId::TreeCut, input);
        // Старое системное событие не обращается к дереву после переназначения.
        input.events.retain(|event| !matches!(event, Event::Cut));
        cut
    })
}

pub(in crate::ui) fn take(ctx: &Context, tree_focused: bool) -> (bool, bool, bool) {
    let id = Id::unique("project-file-clipboard-shortcut");
    let bindings = keymap::active(ctx);
    let mut state = ctx
        .data(|d| d.get_temp::<ShortcutState>(id))
        .unwrap_or_default();
    if !tree_focused {
        // Track the chord without consuming *any* editor/modal input.
        // Ctrl held across an ownership change is not a new tree Ctrl+V.
        state = ctx.input(|input| {
            let mut blocked = state.block_release || state.paste_seen || state.ctrl_down;
            for event in &input.raw.events {
                match event {
                    Event::Paste(_) | Event::PasteImage(_) => blocked = true,
                    Event::Key {
                        key: Key::V,
                        pressed: true,
                        modifiers,
                        ..
                    } if ctrl(*modifiers) => blocked = true,
                    Event::Key {
                        key: Key::V,
                        pressed: false,
                        ..
                    } => blocked = false,
                    Event::ModifiersChanged(mods) if ctrl(*mods) => blocked = true,
                    _ => {}
                }
            }
            let ctrl_down = ctrl(input.modifiers);
            ShortcutState {
                block_release: blocked || ctrl_down,
                ctrl_down,
                ..Default::default()
            }
        });
        ctx.data_mut(|d| {
            if state.block_release || state.ctrl_down {
                d.insert_temp(id, state);
            } else {
                d.remove::<ShortcutState>(id);
            }
        });
        return (false, false, false);
    }
    let result = ctx.input_mut(|input| {
        // Semantic focus describes the previous painted frame. If current
        // input can change focus or selected row, never mutate an old target
        // before editor/tree process that input. Leave text events intact.
        if ambiguous_owner(input, &bindings) {
            // A swallowed native V press can still deliver a later release.
            // Suppress that fallback, not a future explicit Paste event.
            let blocked = input.focused
                && (state.paste_seen
                    || state.ctrl_seen
                    || ctrl(input.modifiers)
                    || input.raw.events.iter().any(|event| match event {
                        Event::Paste(_) | Event::PasteImage(_) => true,
                        Event::ModifiersChanged(mods) => ctrl(*mods),
                        _ => false,
                    }));
            state = ShortcutState {
                block_release: blocked || state.block_release,
                ctrl_down: ctrl(input.modifiers),
                ..Default::default()
            };
            return (false, false, false);
        }
        consume(&mut input.events, input.modifiers, &mut state, &bindings)
    });
    ctx.data_mut(|d| d.insert_temp(id, state));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn consume_default(
        events: &mut Vec<Event>,
        modifiers: Modifiers,
        state: &mut ShortcutState,
    ) -> (bool, bool, bool) {
        consume(events, modifiers, state, &Bindings::default())
    }

    use crate::ui::test_support::HeadlessContextExt;
    fn v_release(modifiers: Modifiers) -> Event {
        Event::Key {
            key: Key::V,
            physical_key: Some(Key::V),
            pressed: false,
            repeat: false,
            modifiers,
        }
    }
    #[test]
    fn path_and_delete_shortcuts_are_tree_only_and_never_target_old_row() {
        use eframe::egui::{PointerButton, RawInput, pos2};
        let ctx = Context::default();
        let key = |key, modifiers| Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        };
        let events = vec![
            key(Key::C, Modifiers::CTRL | Modifiers::SHIFT),
            key(Key::Delete, Modifiers::NONE),
            key(Key::F6, Modifiers::SHIFT),
        ];
        let out = ctx.run_headless_ui(
            RawInput {
                focused: true,
                events: events.clone(),
                ..Default::default()
            },
            |ui| {
                assert!(!take_picker_absolute(ui.ctx(), false));
                assert_eq!(take_context_keys(ui.ctx(), false), (false, false));
                assert!(!take_rename_key(ui.ctx(), false));
                assert_eq!(ui.ctx().input(|i| i.events.len()), 3);
                assert_eq!(take_context_keys(ui.ctx(), true), (true, true));
                assert!(take_rename_key(ui.ctx(), true));
            },
        );
        out.drop_without_applying_deltas();
        let mut events = events;
        events.insert(
            0,
            Event::PointerButton {
                pos: pos2(100., 100.),
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        );
        let out = ctx.run_headless_ui(
            RawInput {
                focused: true,
                events,
                ..Default::default()
            },
            |ui| {
                assert!(!take_picker_absolute(ui.ctx(), true));
                assert!(!take_rename_key(ui.ctx(), true));
                assert_eq!(take_context_keys(ui.ctx(), true), (false, false));
                assert!(ui.ctx().input(|i| i.events.iter().any(|e| matches!(
                    e,
                    Event::Key {
                        key: Key::Delete,
                        ..
                    }
                ))));
            },
        );
        out.drop_without_applying_deltas();
    }

    #[test]
    fn empty_clipboard_release_and_nonempty_press_release_are_single_paste() {
        let mut state = ShortcutState::default();
        let mods = Modifiers::CTRL;
        assert_eq!(
            consume_default(&mut vec![Event::Copy], mods, &mut state),
            (true, false, false)
        );
        assert_eq!(
            consume_default(&mut vec![v_release(mods)], mods, &mut state),
            (false, true, false)
        );
        assert_eq!(
            consume_default(
                &mut vec![Event::Paste("ordinary text".into())],
                mods,
                &mut state
            ),
            (false, true, false)
        );
        assert_eq!(
            consume_default(&mut vec![v_release(mods)], mods, &mut state),
            (false, false, false)
        );
        assert_eq!(
            consume_default(
                &mut vec![
                    Event::ModifiersChanged(mods),
                    Event::ModifiersChanged(Modifiers::NONE),
                    v_release(Modifiers::NONE)
                ],
                Modifiers::NONE,
                &mut state
            ),
            (false, true, false)
        );
    }
    #[test]
    fn ambiguous_click_and_text_paste_in_one_frame_never_mutate_old_tree_target() {
        use eframe::egui::{PointerButton, RawInput, pos2};
        let ctx = Context::default();
        let out = ctx.run_headless_ui(
            RawInput {
                focused: true,
                events: vec![
                    Event::PointerButton {
                        pos: pos2(200., 100.),
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                    Event::Paste("editor text".into()),
                ],
                ..Default::default()
            },
            |ui| {
                assert_eq!(take(ui.ctx(), true), (false, false, false));
                assert!(ui.ctx().input(|input| {
                    input
                        .events
                        .iter()
                        .any(|e| matches!(e, Event::Paste(text) if text == "editor text"))
                }));
            },
        );
        out.drop_without_applying_deltas();
        // Stale followup V release cannot paste into old tree even if focus
        // stayed there; editor retains real Paste when tree focus is false.
        let out = ctx.run_headless_ui(
            RawInput {
                focused: true,
                events: vec![v_release(Modifiers::CTRL)],
                ..Default::default()
            },
            |ui| {
                assert_eq!(take(ui.ctx(), true), (false, false, false));
            },
        );
        out.drop_without_applying_deltas();
        let out = ctx.run_headless_ui(
            RawInput {
                focused: true,
                events: vec![Event::Copy, Event::Paste("still text".into())],
                ..Default::default()
            },
            |ui| {
                assert_eq!(take(ui.ctx(), false), (false, false, false));
                assert!(
                    ui.ctx()
                        .input(|input| input.events.iter().any(|e| matches!(e, Event::Copy)))
                );
                assert!(ui.ctx().input(|input| {
                    input
                        .events
                        .iter()
                        .any(|e| matches!(e, Event::Paste(text) if text == "still text"))
                }));
            },
        );
        out.drop_without_applying_deltas();
    }
    #[test]
    fn editor_paste_release_after_focus_transfer_is_not_a_file_paste() {
        use eframe::egui::RawInput;
        let ctx = Context::default();
        let out = ctx.run_headless_ui(
            RawInput {
                focused: true,
                events: vec![
                    Event::ModifiersChanged(Modifiers::CTRL),
                    Event::Paste("editor".into()),
                ],
                ..Default::default()
            },
            |ui| {
                assert_eq!(take(ui.ctx(), false), (false, false, false));
                assert!(ui.ctx().input(|i| {
                    i.events
                        .iter()
                        .any(|e| matches!(e, Event::Paste(t) if t == "editor"))
                }));
            },
        );
        out.drop_without_applying_deltas();
        let out = ctx.run_headless_ui(
            RawInput {
                focused: true,
                events: vec![v_release(Modifiers::CTRL)],
                ..Default::default()
            },
            |ui| {
                assert_eq!(take(ui.ctx(), true), (false, false, false));
            },
        );
        out.drop_without_applying_deltas();
        let out = ctx.run_headless_ui(
            RawInput {
                focused: true,
                events: vec![
                    Event::ModifiersChanged(Modifiers::NONE),
                    Event::ModifiersChanged(Modifiers::CTRL),
                    v_release(Modifiers::CTRL),
                ],
                ..Default::default()
            },
            |ui| {
                assert_eq!(take(ui.ctx(), true), (false, true, false));
            },
        );
        out.drop_without_applying_deltas();
    }
    #[test]
    fn undo_only_tree_press_not_repeat_or_editor_or_ambiguous_focus() {
        let z = |repeat| Event::Key {
            key: Key::Z,
            physical_key: Some(Key::Z),
            pressed: true,
            repeat,
            modifiers: Modifiers::CTRL,
        };
        let mut state = ShortcutState::default();
        assert_eq!(
            consume_default(&mut vec![z(false)], Modifiers::CTRL, &mut state),
            (false, false, true)
        );
        assert_eq!(
            consume_default(&mut vec![z(true)], Modifiers::CTRL, &mut state),
            (false, false, false)
        );
        let ctx = Context::default();
        let out = ctx.run_headless_ui(egui_input(vec![z(false)]), |ui| {
            assert_eq!(take(ui.ctx(), false), (false, false, false));
            assert!(ui.ctx().input(|i| {
                i.events
                    .iter()
                    .any(|e| matches!(e, Event::Key { key: Key::Z, .. }))
            }));
        });
        out.drop_without_applying_deltas();
        let out = ctx.run_headless_ui(
            egui_input(vec![
                Event::PointerButton {
                    pos: eframe::egui::pos2(200., 120.),
                    button: eframe::egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                z(false),
            ]),
            |ui| {
                assert_eq!(take(ui.ctx(), true), (false, false, false));
            },
        );
        out.drop_without_applying_deltas();
    }
    fn egui_input(events: Vec<Event>) -> eframe::egui::RawInput {
        eframe::egui::RawInput {
            focused: true,
            events,
            ..Default::default()
        }
    }
}
