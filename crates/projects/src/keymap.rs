//! Настраиваемая карта команд MS Studio; ввод ОС и байты PTY в неё не входят.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

mod actions;
mod stroke;

pub use actions::{ActionId, Scope};
pub use stroke::{Binding, KeyCode, Modifiers, Platform, Stroke};

type Overrides = BTreeMap<ActionId, Option<Binding>>;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct Keymap {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    other: Overrides,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    mac: Overrides,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeymapIssue {
    Reserved,
    Conflict(ActionId),
}

impl Keymap {
    fn overrides(&self, platform: Platform) -> &Overrides {
        match platform {
            Platform::Mac => &self.mac,
            Platform::Other => &self.other,
        }
    }

    fn overrides_mut(&mut self, platform: Platform) -> &mut Overrides {
        match platform {
            Platform::Mac => &mut self.mac,
            Platform::Other => &mut self.other,
        }
    }

    pub fn is_default(&self) -> bool {
        self.other.is_empty() && self.mac.is_empty()
    }

    pub fn stored_cost(&self) -> usize {
        if self.is_default() {
            0
        } else {
            // Верхняя оценка сериализации обоих компактных списков.
            64 + (self.other.len() + self.mac.len()) * 160
        }
    }

    pub fn is_custom(&self, action: ActionId, platform: Platform) -> bool {
        self.overrides(platform).contains_key(&action)
    }

    pub fn bindings(&self, action: ActionId, platform: Platform) -> &[Binding] {
        self.overrides(platform)
            .get(&action)
            .map_or_else(|| action.defaults(platform), Option::as_slice)
    }

    pub fn conflict(
        &self,
        action: ActionId,
        platform: Platform,
        binding: Binding,
    ) -> Option<ActionId> {
        ActionId::ALL.iter().copied().find(|&other| {
            other != action
                && action.scope().overlaps(other.scope())
                && self.bindings(other, platform).contains(&binding)
        })
    }

    pub fn accepts(action: ActionId, platform: Platform, binding: Binding) -> bool {
        use ActionId::*;
        use KeyCode::*;
        use Scope::*;

        if action.defaults(platform).contains(&binding) {
            return true;
        }
        let Binding::Stroke(Stroke { key, modifiers }) = binding else {
            return action == SearchEverywhere;
        };

        // Эти клавиши остаются обычным вводом/навигацией, если не
        // назначено конкретное действие по умолчанию (например, Delete в дереве).
        if !modifiers.ctrl && !modifiers.alt && !modifiers.mac_cmd && !is_non_text_key(key) {
            return false;
        }
        let primary = match platform {
            Platform::Mac => Modifiers::CMD,
            Platform::Other => Modifiers::CTRL,
        };
        // События родного буфера winit не несут физическую клавишу.
        // Их можно однозначно использовать только для команды того же смысла.
        if modifiers == primary {
            let compatible = match key {
                C => Some(
                    matches!(action, EditorCopy | TreeCopy)
                        || (action == TerminalCopy && platform == Platform::Mac),
                ),
                V => Some(
                    matches!(action, EditorPaste | TreePaste)
                        || (action == TerminalPaste && platform == Platform::Mac),
                ),
                X => Some(
                    matches!(action, EditorCut | TreeCut)
                        || (action == TerminalCopy && platform == Platform::Mac),
                ),
                _ => None,
            };
            if let Some(compatible) = compatible {
                return compatible;
            }
        }
        // Win32 преобразует эти дополнительные сочетания в события
        // буфера без исходного кода клавиши. Их нельзя обещать как новые.
        if platform == Platform::Other
            && ((key == Insert && matches!(modifiers, Modifiers::CTRL | Modifiers::SHIFT))
                || (key == Delete && modifiers.shift))
        {
            return false;
        }
        // Глобальная команда и команда консоли не должны менять управляющие
        // байты PTY (например, Ctrl+C, Ctrl+Z и Ctrl+V).
        if matches!(action.scope(), Global | Terminal)
            && modifiers == Modifiers::CTRL
            && matches!(
                key,
                A | B
                    | C
                    | D
                    | E
                    | F
                    | G
                    | H
                    | I
                    | J
                    | K
                    | L
                    | M
                    | N
                    | O
                    | P
                    | Q
                    | R
                    | S
                    | T
                    | U
                    | V
                    | W
                    | X
                    | Y
                    | Z
                    | Space
                    | Num2
                    | Num6
                    | OpenBracket
                    | Backslash
                    | CloseBracket
                    | Minus
            )
        {
            return false;
        }
        true
    }

    pub fn assign(
        &mut self,
        action: ActionId,
        platform: Platform,
        binding: Binding,
    ) -> Result<bool, KeymapIssue> {
        if !Self::accepts(action, platform, binding) {
            return Err(KeymapIssue::Reserved);
        }
        if let Some(conflict) = self.conflict(action, platform, binding) {
            return Err(KeymapIssue::Conflict(conflict));
        }
        let overrides = self.overrides_mut(platform);
        if action.defaults(platform) == [binding] {
            Ok(overrides.remove(&action).is_some())
        } else {
            Ok(overrides.insert(action, Some(binding)) != Some(Some(binding)))
        }
    }

    pub fn unbind(&mut self, action: ActionId, platform: Platform) -> bool {
        let overrides = self.overrides_mut(platform);
        if action.defaults(platform).is_empty() {
            overrides.remove(&action).is_some()
        } else {
            overrides.insert(action, None) != Some(None)
        }
    }

    pub fn reset(&mut self, action: ActionId, platform: Platform) -> Result<bool, KeymapIssue> {
        for &binding in action.defaults(platform) {
            if let Some(conflict) = self.conflict(action, platform, binding) {
                return Err(KeymapIssue::Conflict(conflict));
            }
        }
        Ok(self.overrides_mut(platform).remove(&action).is_some())
    }

    fn restore_overrides(&mut self, value: &Value, platform: Platform) {
        let Some(entries) = value.as_object() else {
            return;
        };
        let overrides = self.overrides_mut(platform);
        for (id, value) in entries {
            let Ok(action) = serde_json::from_value::<ActionId>(Value::String(id.clone())) else {
                continue;
            };
            let Ok(binding) = serde_json::from_value::<Option<Binding>>(value.clone()) else {
                continue;
            };
            if binding.is_some_and(|binding| !Self::accepts(action, platform, binding)) {
                continue;
            }
            if binding.is_some_and(|binding| action.defaults(platform) == [binding])
                || (binding.is_none() && action.defaults(platform).is_empty())
            {
                continue;
            }
            overrides.insert(action, binding);
        }
        // Сначала прочитаны все отключения, поэтому переназначенная клавиша
        // с явно отключённым прежним действием не теряется при перезапуске.
        // При конфликте с новым умолчанием приоритет у умолчания; при
        // повреждённой паре переопределений сохраняем первое по каталогу.
        loop {
            let conflicts = ActionId::ALL.iter().copied().find_map(|action| {
                let binding = self.overrides(platform).get(&action)?.as_ref()?;
                let other = self.conflict(action, platform, *binding)?;
                Some(if self.is_custom(other, platform) {
                    action.max(other)
                } else {
                    action
                })
            });
            let Some(action) = conflicts else {
                break;
            };
            self.overrides_mut(platform).remove(&action);
        }
    }
}

fn is_non_text_key(key: KeyCode) -> bool {
    use KeyCode::*;
    matches!(
        key,
        F1 | F2
            | F3
            | F4
            | F5
            | F6
            | F7
            | F8
            | F9
            | F10
            | F11
            | F12
            | F13
            | F14
            | F15
            | F16
            | F17
            | F18
            | F19
            | F20
            | F21
            | F22
            | F23
            | F24
            | F25
            | F26
            | F27
            | F28
            | F29
            | F30
            | F31
            | F32
            | F33
            | F34
            | F35
            | Menu
            | Pause
            | Help
            | BrowserBack
            | BrowserForward
            | BrowserRefresh
            | BrowserSearch
            | BrowserHome
            | BrowserFavorites
            | BrowserStop
            | MediaPlayPause
            | MediaTrackNext
            | MediaTrackPrevious
            | MediaStop
            | AudioVolumeMute
            | AudioVolumeDown
            | AudioVolumeUp
            | LaunchMail
            | LaunchApp1
            | LaunchApp2
    )
}

impl<'de> Deserialize<'de> for Keymap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Снимок сессии уже ограничен по объёму. Новые/повреждённые записи
        // клавиатуры не должны отменять восстановление всех вкладок.
        let raw = Value::deserialize(deserializer)?;
        let mut keymap = Self::default();
        for (name, platform) in [("other", Platform::Other), ("mac", Platform::Mac)] {
            if let Some(entries) = raw.get(name) {
                keymap.restore_overrides(entries, platform);
            }
        }
        Ok(keymap)
    }
}

#[cfg(test)]
mod tests;
