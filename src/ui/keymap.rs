//! Общий адаптер сочетаний egui; решение о владельце ввода остаётся у панели.
use std::sync::{Arc, OnceLock};

use eframe::egui::{
    Context, Event, Id, InputState, Key, Modifiers as EguiModifiers, os::OperatingSystem,
};
use msstudio::appearance::AppearanceScale;
use msstudio::keymap::{ActionId, Binding, KeyCode, Keymap, Modifiers, Platform, Stroke};

#[derive(Clone)]
pub(super) struct Bindings {
    map: Arc<Keymap>,
    platform: Platform,
}

fn context_id() -> Id {
    Id::unique("msstudio-applied-keymap")
}

pub(super) fn platform(context: &Context) -> Platform {
    if context.os() == OperatingSystem::Mac {
        Platform::Mac
    } else {
        Platform::Other
    }
}

pub(super) fn publish(context: &Context, map: &Keymap) {
    context.data_mut(|data| {
        let id = context_id();
        if let Some(old) = data.get_temp::<Arc<Keymap>>(id) {
            if old.as_ref() != map {
                data.insert_temp(id, Arc::new(map.clone()));
            }
        } else if map != defaults().as_ref() {
            data.insert_temp(id, Arc::new(map.clone()));
        }
    });
}

fn defaults() -> &'static Arc<Keymap> {
    static DEFAULTS: OnceLock<Arc<Keymap>> = OnceLock::new();
    DEFAULTS.get_or_init(|| Arc::new(Keymap::default()))
}

pub(super) fn active(context: &Context) -> Bindings {
    Bindings {
        map: context
            .data(|data| data.get_temp::<Arc<Keymap>>(context_id()))
            .unwrap_or_else(|| Arc::clone(defaults())),
        platform: platform(context),
    }
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            map: Arc::clone(defaults()),
            platform: if cfg!(target_os = "macos") {
                Platform::Mac
            } else {
                Platform::Other
            },
        }
    }
}

fn mods(value: EguiModifiers) -> Modifiers {
    Modifiers {
        ctrl: value.ctrl,
        alt: value.alt,
        shift: value.shift,
        mac_cmd: value.mac_cmd,
    }
}

fn primary(platform: Platform) -> Modifiers {
    Modifiers {
        ctrl: platform == Platform::Other,
        alt: false,
        shift: false,
        mac_cmd: platform == Platform::Mac,
    }
}

pub(in crate::ui) fn navigation_modifier(platform: Platform, value: EguiModifiers) -> bool {
    mods(value) == primary(platform)
}

fn clipboard_key(event: &Event) -> Option<Key> {
    match event {
        Event::Copy => Some(Key::C),
        Event::Cut => Some(Key::X),
        Event::Paste(_) | Event::PasteImage(_) => Some(Key::V),
        _ => None,
    }
}

pub(super) fn paired_text(key: Key, event: &Event) -> bool {
    matches!(event, Event::Text(text) if match key {
        Key::Space => text == " ",
        Key::Tab => text == "\t",
        _ => text.eq_ignore_ascii_case(key.symbol_or_name()),
    })
}

fn canonical_key(logical: Key, physical: Option<Key>) -> Key {
    if physical == Some(Key::Slash) {
        Key::Slash
    } else {
        logical
    }
}

pub(super) fn capture_binding(event: &Event, platform: Platform) -> Option<Binding> {
    let (key, modifiers) = if let Event::Key {
        key,
        physical_key,
        pressed: true,
        repeat: false,
        modifiers,
        ..
    } = event
    {
        (canonical_key(*key, *physical_key), mods(*modifiers))
    } else {
        (clipboard_key(event)?, primary(platform))
    };
    Some(Binding::Stroke(Stroke {
        key: KeyCode::from_name(key.name())?,
        modifiers,
    }))
}

pub(super) fn binding_label(binding: Binding) -> String {
    let Binding::Stroke(stroke) = binding else {
        return "Shift × 2".into();
    };
    let mut label = String::new();
    if stroke.modifiers.ctrl {
        label.push_str("Ctrl+");
    }
    if stroke.modifiers.alt {
        label.push_str("Alt+");
    }
    if stroke.modifiers.shift {
        label.push_str("Shift+");
    }
    if stroke.modifiers.mac_cmd {
        label.push_str("⌘");
    }
    label
        .push_str(Key::from_name(stroke.key.name()).map_or(stroke.key.name(), Key::symbol_or_name));
    label
}

impl Bindings {
    pub(super) fn label(&self, action: ActionId) -> String {
        self.map
            .bindings(action, self.platform)
            .first()
            .copied()
            .map_or_else(String::new, binding_label)
    }

    pub(super) fn has_double_shift(&self, action: ActionId) -> bool {
        self.map
            .bindings(action, self.platform)
            .contains(&Binding::DoubleShift)
    }

    pub(super) fn uses_native_clipboard(&self, action: ActionId) -> bool {
        let key = match action {
            ActionId::TreeCopy | ActionId::EditorCopy | ActionId::TerminalCopy => Key::C,
            ActionId::TreeCut | ActionId::EditorCut => Key::X,
            ActionId::TreePaste | ActionId::EditorPaste | ActionId::TerminalPaste => Key::V,
            _ => return false,
        };
        self.native_clipboard_key(action, key)
    }

    fn native_clipboard_key(&self, action: ActionId, key: Key) -> bool {
        self.map
            .bindings(action, self.platform)
            .iter()
            .any(|binding| {
                matches!(binding, Binding::Stroke(stroke)
                if stroke.key.name() == key.name() && stroke.modifiers == primary(self.platform))
            })
    }

    pub(super) fn matches_key(
        &self,
        action: ActionId,
        key: Key,
        physical: Option<Key>,
        modifiers: EguiModifiers,
    ) -> bool {
        self.map
            .bindings(action, self.platform)
            .iter()
            .any(|binding| {
                let Binding::Stroke(stroke) = binding else {
                    return false;
                };
                let name = stroke.key.name();
                stroke.modifiers == mods(modifiers) && name == canonical_key(key, physical).name()
            })
    }

    pub(super) fn matches(&self, action: ActionId, event: &Event) -> bool {
        match event {
            Event::Key {
                key,
                physical_key,
                modifiers,
                pressed: true,
                ..
            } => self.matches_key(action, *key, *physical_key, *modifiers),
            Event::Copy => {
                matches!(
                    action,
                    ActionId::TreeCopy | ActionId::EditorCopy | ActionId::TerminalCopy
                ) && self.uses_native_clipboard(action)
            }
            Event::Cut => {
                matches!(action, ActionId::TreeCut | ActionId::EditorCut)
                    && self.uses_native_clipboard(action)
                    || action == ActionId::TerminalCopy
                        && self.platform == Platform::Mac
                        && self.native_clipboard_key(action, Key::X)
            }
            Event::Paste(_) | Event::PasteImage(_) => {
                matches!(
                    action,
                    ActionId::TreePaste | ActionId::EditorPaste | ActionId::TerminalPaste
                ) && self.uses_native_clipboard(action)
            }
            _ => false,
        }
    }

    pub(super) fn consume(&self, action: ActionId, input: &mut InputState) -> bool {
        self.consume_modifiers(action, input).is_some()
    }

    pub(super) fn consume_once(&self, action: ActionId, input: &mut InputState) -> bool {
        self.consume_pressed(action, input, false).is_some()
    }

    /// Отбрасываем и текст, который backend поставил сразу за обработанным
    /// Alt/Shift-сочетанием (например, Alt+1), но не соседний ввод.
    pub(super) fn consume_modifiers(
        &self,
        action: ActionId,
        input: &mut InputState,
    ) -> Option<EguiModifiers> {
        self.consume_pressed(action, input, true)
    }

    fn consume_pressed(
        &self,
        action: ActionId,
        input: &mut InputState,
        accepts_repeat: bool,
    ) -> Option<EguiModifiers> {
        let mut matched = None;
        let mut next_text = None;
        input.events.retain(|event| {
            let paired = next_text.take().is_some_and(|key| paired_text(key, event));
            if paired {
                return false;
            }
            if self.matches(action, event) {
                if let Event::Key {
                    key,
                    modifiers,
                    repeat,
                    ..
                } = event
                {
                    if accepts_repeat || !repeat {
                        matched = Some(*modifiers);
                    }
                    next_text = Some(*key);
                } else {
                    matched = Some(EguiModifiers::NONE);
                }
                false
            } else {
                true
            }
        });
        matched
    }
}

pub(super) fn label(context: &Context, action: ActionId) -> String {
    active(context).label(action)
}

pub(super) fn hint<'a>(
    context: &Context,
    action: ActionId,
    text: &'a str,
) -> std::borrow::Cow<'a, str> {
    let shortcut = label(context, action);
    if shortcut.is_empty() {
        text.into()
    } else {
        format!("{text} ({shortcut})").into()
    }
}

pub(super) fn take_interface_scale(
    context: &Context,
    mut scale: AppearanceScale,
) -> Option<AppearanceScale> {
    let bindings = active(context);
    let mut changed = false;
    context.input_mut(|input| {
        let mut preceding = None;
        input.events.retain(|event| {
            if preceding.take().is_some_and(|key| paired_text(key, event)) {
                return false;
            }
            let next = if bindings.matches(ActionId::ZoomIn, event) {
                scale.adjacent(true)
            } else if bindings.matches(ActionId::ZoomOut, event) {
                scale.adjacent(false)
            } else if bindings.matches(ActionId::ZoomReset, event) {
                AppearanceScale::default()
            } else {
                return true;
            };
            scale = next;
            preceding = match event {
                Event::Key { key, .. } => Some(*key),
                _ => None,
            };
            changed = true;
            false
        });
    });
    changed.then_some(scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::HeadlessContextExt;
    use eframe::egui::RawInput;

    fn press(key: Key, physical_key: Option<Key>, modifiers: EguiModifiers) -> Event {
        Event::Key {
            key,
            physical_key,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn captured_slash_on_non_latin_layout_keeps_its_physical_identity() {
        let pressed = press(Key::Period, Some(Key::Slash), EguiModifiers::CTRL);
        let binding = capture_binding(&pressed, Platform::Other).unwrap();
        assert_eq!(
            binding,
            Binding::Stroke(Stroke {
                key: KeyCode::Slash,
                modifiers: Modifiers::CTRL,
            })
        );
        let mut map = Keymap::default();
        map.unbind(ActionId::ToggleComment, Platform::Other);
        map.assign(ActionId::DuplicateLine, Platform::Other, binding)
            .unwrap();
        let bindings = Bindings {
            map: Arc::new(map),
            platform: Platform::Other,
        };
        assert!(bindings.matches(ActionId::DuplicateLine, &pressed));
        assert!(!bindings.matches(ActionId::ToggleComment, &pressed));
        assert!(!bindings.matches(
            ActionId::DuplicateLine,
            &press(Key::Period, Some(Key::Period), EguiModifiers::CTRL)
        ));
    }

    #[test]
    fn updated_keymap_drives_matching_and_caption_without_consuming_old_stroke() {
        let context = Context::default();
        let platform = platform(&context);
        let mut map = Keymap::default();
        let bound = press(Key::F8, Some(Key::F8), EguiModifiers::NONE);
        let old = press(Key::Num1, Some(Key::Num1), EguiModifiers::ALT);
        map.assign(
            ActionId::ToggleProject,
            platform,
            capture_binding(&bound, platform).unwrap(),
        )
        .unwrap();
        publish(&context, &map);
        let output = context.run_headless_ui(
            RawInput {
                events: vec![old.clone(), bound],
                ..Default::default()
            },
            |ui| {
                let bindings = active(ui.ctx());
                assert_eq!(bindings.label(ActionId::ToggleProject), "F8");
                ui.input_mut(|input| {
                    assert!(bindings.consume(ActionId::ToggleProject, input));
                    assert_eq!(input.events, vec![old.clone()]);
                });
            },
        );
        output.drop_without_applying_deltas();
    }
}
