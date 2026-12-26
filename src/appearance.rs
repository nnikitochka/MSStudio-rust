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
pub enum InterfaceScale {
    Percent90,
    #[default]
    Percent100,
    Percent110,
    Percent125,
    Percent150,
}

impl InterfaceScale {
    pub const ALL: [Self; 5] = [
        Self::Percent90,
        Self::Percent100,
        Self::Percent110,
        Self::Percent125,
        Self::Percent150,
    ];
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
    pub scale: InterfaceScale,
}

impl AppearanceSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}
