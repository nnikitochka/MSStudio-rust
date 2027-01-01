//! Глобальные настройки внешнего вида. Не зависят от egui и проекта.
use std::path::{Component, Path, PathBuf};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppearanceSettings {
    pub interface_font: InterfaceFont,
    pub mono_font: MonoFont,
    pub scale: AppearanceScale,
    pub editor_scale: AppearanceScale,
    #[serde(skip_serializing_if = "is_true")]
    pub highlight_selection_occurrences: bool,
    #[serde(skip_serializing_if = "is_true")]
    pub group_numeric_literals: bool,
    #[serde(skip_serializing_if = "is_true")]
    pub hocon_usage_lenses: bool,
    #[serde(skip_serializing_if = "is_true")]
    pub code_vision: bool,
}

fn is_true(value: &bool) -> bool {
    *value
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            interface_font: InterfaceFont::default(),
            mono_font: MonoFont::default(),
            scale: AppearanceScale::default(),
            editor_scale: AppearanceScale::default(),
            highlight_selection_occurrences: true,
            group_numeric_literals: true,
            hocon_usage_lenses: true,
            code_vision: true,
        }
    }
}

impl AppearanceSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Источник шрифта исключительно для цветового предпросмотра, не редактора.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorPreviewFont {
    #[default]
    Ide,
    Minecraft,
    Custom(PathBuf),
}

impl ColorPreviewFont {
    /// Дешёвая проверка метаданных настройки. Файл читает и проверяет worker
    /// после явного выбора пользователя, не десериализация и не рендер.
    pub fn accepts_custom_path(path: &Path) -> bool {
        path.is_absolute()
            && path.as_os_str().len() <= 16 * 1024
            && path.to_str().is_some_and(|text| !text.contains('\0'))
            && !path
                .components()
                .any(|part| matches!(part, Component::ParentDir))
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    extension.eq_ignore_ascii_case("ttf") || extension.eq_ignore_ascii_case("otf")
                })
    }
}

/// Глобальное предпочтение отображения; версия Minecraft определяется по
/// открытой сборке, а не сохраняется вместе с настройкой интерфейса.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ColorPreviewSettings {
    pub enabled: bool,
    pub font: ColorPreviewFont,
    pub plain_values: bool,
    pub group_list_rows: bool,
    pub animate_obfuscated_text: bool,
}

impl Default for ColorPreviewSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            font: ColorPreviewFont::default(),
            plain_values: false,
            group_list_rows: true,
            animate_obfuscated_text: true,
        }
    }
}

impl ColorPreviewSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub(crate) fn valid(&self) -> bool {
        match &self.font {
            ColorPreviewFont::Ide | ColorPreviewFont::Minecraft => true,
            ColorPreviewFont::Custom(path) => ColorPreviewFont::accepts_custom_path(path),
        }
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
