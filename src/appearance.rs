//! Глобальные настройки внешнего вида. Не зависят от egui и проекта.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceFont {
    #[default]
    Inter,
    UbuntuLight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonoFont {
    #[default]
    JetBrainsMono,
    Hack,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppearanceScale {
    Percent90,
    #[default]
    Percent100,
    Percent110,
    Percent125,
    Percent150,
}

impl AppearanceScale {
    pub const ALL: [Self; 5] = [
        Self::Percent90,
        Self::Percent100,
        Self::Percent110,
        Self::Percent125,
        Self::Percent150,
    ];
    /// Move through the same bounded scales offered by the settings dialog.
    pub fn adjacent(self, increase: bool) -> Self {
        let index = Self::ALL
            .iter()
            .position(|&value| value == self)
            .unwrap_or_default();
        let next = if increase {
            (index + 1).min(Self::ALL.len() - 1)
        } else {
            index.saturating_sub(1)
        };
        Self::ALL[next]
    }

    pub fn percent(self) -> u16 {
        match self {
            Self::Percent90 => 90,
            Self::Percent100 => 100,
            Self::Percent110 => 110,
            Self::Percent125 => 125,
            Self::Percent150 => 150,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppearanceSettings {
    pub interface_font: InterfaceFont,
    pub mono_font: MonoFont,
    pub scale: AppearanceScale,
    pub editor_scale: AppearanceScale,
}

impl AppearanceSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_appearance_keeps_interface_scale_and_defaults_editor_scale() {
        let old = serde_json::json!({"interface_font": InterfaceFont::Inter, "mono_font": MonoFont::JetBrainsMono, "scale": AppearanceScale::Percent125});
        let appearance: AppearanceSettings = serde_json::from_value(old).unwrap();
        assert_eq!(appearance.scale, AppearanceScale::Percent125);
        assert_eq!(appearance.editor_scale, AppearanceScale::Percent100);
    }
}
