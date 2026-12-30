//! Переживающее перезапуск состояние рабочей области. Без содержимого файлов.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::io;

use serde::{Deserialize, Serialize};

use crate::project_files::safe_open;
use crate::projects::{MAX_FILE_BYTES, MAX_ROOTS, ProjectFileId, ProjectId, ServerRootId};

mod color_presets;
mod extension_package;
mod language_package;
mod repository;
#[cfg(test)]
mod tests;

pub use color_presets::{ColorPreset, ColorPresets};
pub use language_package::{
    InstalledLanguageProvider, LanguagePackageError, LanguagePackageInfo, LanguagePackagePreview,
};
pub use repository::SessionRepository;

pub const MAX_PROJECTS: usize = 64;
pub const MAX_TREE_SELECTION: usize = 60_000;
pub const MAX_TABS: usize = 256;
pub const MAX_EXPANDED: usize = 4096;
/// Предпочтительная ширина в логических единицах, не доля окна.
pub const DEFAULT_SIDE_WIDTH: u16 = 275;
pub const MAX_SIDE_WIDTH: u16 = 32_768;
const MAX_PATH_BYTES: usize = 16 * 1024;
const MAX_STATE_BYTES: usize = 1024 * 1024;

/// Глобальная доля консоли внутри панели сервера в базисных пунктах.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ServerConsoleRatio(u16);

impl ServerConsoleRatio {
    pub const MIN: u16 = 1000;
    pub const MAX: u16 = 9000;

    pub fn from_basis_points(value: u16) -> Option<Self> {
        (Self::MIN..=Self::MAX)
            .contains(&value)
            .then_some(Self(value))
    }

    pub const fn basis_points(self) -> u16 {
        self.0
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for ServerConsoleRatio {
    fn default() -> Self {
        Self(6500)
    }
}

/// Предпочтительный размер содержимого настроек в логических пунктах.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SettingsWindowSize([u16; 2]);

impl SettingsWindowSize {
    pub const MIN: [u16; 2] = [336, 240];
    pub const MAX: u16 = 32_768;

    pub fn from_points(points: [u16; 2]) -> Option<Self> {
        Self::with_minimum(points, Self::MIN)
    }

    fn with_minimum(points: [u16; 2], minimum: [u16; 2]) -> Option<Self> {
        points
            .into_iter()
            .zip(minimum)
            .all(|(value, min)| (min..=Self::MAX).contains(&value))
            .then_some(Self(points))
    }

    pub const fn points(self) -> [u16; 2] {
        self.0
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for SettingsWindowSize {
    fn default() -> Self {
        Self([700, 370])
    }
}

/// Положение каждой оси внутри свободного диапазона перемещения окна.
/// None оставляет прежнее центрирование; координата не зависит от DPI.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SettingsWindowPosition([Option<u16>; 2]);

impl SettingsWindowPosition {
    pub const MAX: u16 = 10_000;

    pub fn from_basis_points(points: [Option<u16>; 2]) -> Option<Self> {
        points
            .into_iter()
            .flatten()
            .all(|value| value <= Self::MAX)
            .then_some(Self(points))
    }

    pub const fn basis_points(self) -> [Option<u16>; 2] {
        self.0
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Предпочтительная ширина категорий настроек в логических пунктах.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SettingsSidebarWidth(u16);

impl SettingsSidebarWidth {
    pub const MIN: u16 = 88;
    pub const MAX: u16 = SettingsWindowSize::MAX;

    pub fn from_points(points: u16) -> Option<Self> {
        (Self::MIN..=Self::MAX)
            .contains(&points)
            .then_some(Self(points))
    }

    pub const fn points(self) -> u16 {
        self.0
    }
}

/// Устойчивый вид окна IDE, не связанный со сборкой или вкладкой.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogWindowKind {
    Settings,
    RunSettings,
    JavaDownload,
    Projects,
    Materials,
    PluginDependencies,
    Processes,
    ResourceReadiness,
}

pub type DialogWindowSize = SettingsWindowSize;
pub type DialogWindowPosition = SettingsWindowPosition;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DialogWindowState {
    pub size: DialogWindowSize,
    #[serde(default, skip_serializing_if = "SettingsWindowPosition::is_default")]
    pub position: DialogWindowPosition,
}

impl DialogWindowKind {
    /// Небольшая немодальная панель не снижает защитный минимум диалогов настроек.
    pub const fn minimum_size(self) -> [u16; 2] {
        match self {
            Self::Processes | Self::ResourceReadiness => [300, 100],
            _ => SettingsWindowSize::MIN,
        }
    }

    pub fn size_from_points(self, points: [u16; 2]) -> Option<DialogWindowSize> {
        DialogWindowSize::with_minimum(points, self.minimum_size())
    }

    pub fn default_geometry(self) -> DialogWindowState {
        let points = match self {
            Self::Settings => [700, 370],
            Self::RunSettings => [590, 436],
            Self::JavaDownload => [486, 320],
            Self::Projects => [508, 410],
            Self::Materials => [572, 500],
            Self::PluginDependencies => [1000, 640],
            Self::Processes | Self::ResourceReadiness => [300, 100],
        };
        DialogWindowState {
            size: SettingsWindowSize(points),
            position: SettingsWindowPosition::default(),
        }
    }
}

impl DialogWindowState {
    fn valid_for(self, kind: DialogWindowKind) -> bool {
        kind.size_from_points(self.size.points()).is_some()
            && SettingsWindowPosition::from_basis_points(self.position.basis_points()).is_some()
    }
}

/// Общие предпочтения диалогов. Настройки сохраняют свои старые поля v1,
/// чтобы обновление не сбрасывало уже выбранные размер, положение и категории.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DialogWindows(BTreeMap<DialogWindowKind, DialogWindowState>);

impl DialogWindows {
    pub fn get(&self, kind: DialogWindowKind) -> DialogWindowState {
        self.saved(kind).unwrap_or_else(|| kind.default_geometry())
    }

    pub fn saved(&self, kind: DialogWindowKind) -> Option<DialogWindowState> {
        self.0.get(&kind).copied()
    }

    pub fn set(&mut self, kind: DialogWindowKind, state: DialogWindowState) -> bool {
        if kind == DialogWindowKind::Settings || !state.valid_for(kind) {
            return false;
        }
        // Начальная геометрия «Процессов» зависит от содержимого: даже минимальный
        // размер, явно выбранный пользователем, отличен от отсутствия предпочтения.
        if !matches!(
            kind,
            DialogWindowKind::Processes | DialogWindowKind::ResourceReadiness
        ) && state == kind.default_geometry()
        {
            self.0.remove(&kind).is_some()
        } else {
            self.0.insert(kind, state) != Some(state)
        }
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn valid(&self) -> bool {
        self.0
            .iter()
            .all(|(kind, state)| *kind != DialogWindowKind::Settings && state.valid_for(*kind))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionState {
    #[serde(
        default,
        skip_serializing_if = "crate::appearance::AppearanceSettings::is_default"
    )]
    pub appearance: crate::appearance::AppearanceSettings,
    #[serde(
        default,
        skip_serializing_if = "crate::appearance::ColorPreviewSettings::is_default"
    )]
    pub color_preview: crate::appearance::ColorPreviewSettings,
    #[serde(default, skip_serializing_if = "crate::keymap::Keymap::is_default")]
    pub keymap: crate::keymap::Keymap,
    #[serde(default, skip_serializing_if = "SettingsWindowSize::is_default")]
    pub settings_window_size: SettingsWindowSize,
    #[serde(default, skip_serializing_if = "SettingsWindowPosition::is_default")]
    pub settings_window_position: SettingsWindowPosition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_sidebar_width: Option<SettingsSidebarWidth>,
    #[serde(default, skip_serializing_if = "DialogWindows::is_empty")]
    pub dialog_windows: DialogWindows,
    #[serde(default, skip_serializing_if = "ServerConsoleRatio::is_default")]
    pub server_console_ratio: ServerConsoleRatio,
    #[serde(
        default,
        skip_serializing_if = "msstudio_extensions::DisabledExtensions::is_empty"
    )]
    pub disabled_extensions: msstudio_extensions::DisabledExtensions,
    #[serde(default, skip_serializing_if = "ColorPresets::is_empty")]
    pub color_presets: ColorPresets,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_favorites: Vec<String>,
    pub last_project: Option<ProjectId>,
    pub projects: Vec<ProjectSessionState>,
    pub panels: PanelState,
    pub window: WindowState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSessionState {
    pub project_id: ProjectId,
    #[serde(default)]
    pub active_root: Option<ServerRootId>,
    // Поле прежних сессий; отдельные строки проекта в новом дереве не нужны.
    pub project_root_expanded: bool,
    /// Пустой относительный путь означает именованный серверный корень.
    pub expanded: Vec<ProjectFileId>,
    pub selected: Option<TreeSelection>,
    pub tabs: Vec<TabState>,
    pub active: Option<ProjectFileId>,
    /// Поле прежних сессий: смещение только явно выбранной сборки.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_scroll: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tree_scroll_by_root: BTreeMap<ServerRootId, [f32; 2]>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tree_selection_by_root: BTreeMap<ServerRootId, TreeSelection>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tree_groups_by_root: BTreeMap<ServerRootId, TreeSelectionGroup>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plugins_by_root: BTreeMap<ServerRootId, PluginTreeState>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub root_revisions: BTreeMap<ServerRootId, u64>,
    pub panels: PanelState,
}

impl ProjectSessionState {
    pub fn new(project_id: ProjectId) -> Self {
        Self {
            project_id,
            active_root: None,
            project_root_expanded: true,
            expanded: Vec::new(),
            selected: None,
            tabs: Vec::new(),
            active: None,
            tree_scroll: None,
            tree_scroll_by_root: BTreeMap::new(),
            tree_selection_by_root: BTreeMap::new(),
            tree_groups_by_root: BTreeMap::new(),
            plugins_by_root: BTreeMap::new(),
            root_revisions: BTreeMap::new(),
            panels: PanelState::default(),
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum TreeSelection {
    ProjectRoot,
    Directory(ProjectFileId),
    File(ProjectFileId),
}

/// Lead хранится также в прежнем поле selected для совместимости
/// с одиночным выбором, дополнительные члены записываются только для группы.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeSelectionGroup {
    pub members: Vec<TreeSelection>,
    pub anchor: TreeSelection,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginTreeState {
    pub selected: Option<TreeSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<TreeSelectionGroup>,
    pub scroll: Option<[f32; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabState {
    pub file: ProjectFileId,
    /// Файл загружен для работы с формой, а не для показа содержимого.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    /// Строка и столбец, начиная с единицы.
    pub caret: (usize, usize),
    pub scroll: Option<[f32; 2]>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum SessionPanel {
    Project,
    Terminal,
    Logs,
    Plugins,
    Problems,
    Server,
    Configuration,
    Resources,
    Colors,
    // Только чтение прежнего формата session.json v1. Не runtime-панель.
    Details,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum ResourceTab {
    #[default]
    Sounds,
    Favorites,
}

impl ResourceTab {
    fn is_default(value: &Self) -> bool {
        *value == Self::default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelState {
    /// Формат v1: проект, терминал и зарезервированный старый слот Details.
    pub visible: [bool; 3],
    /// Ширина боковых панелей в логических единицах; в прежних сессиях — доля.
    pub project_size: u16,
    pub terminal_size: u16,
    /// Зарезервированное поле v1; после нормализации не задаёт раскладку.
    pub details_size: u16,
    #[serde(default)]
    pub logs: SidePanelState,
    #[serde(default)]
    pub configuration: SidePanelState,
    #[serde(default, skip_serializing_if = "SidePanelState::is_default")]
    pub resources: SidePanelState,
    #[serde(default, skip_serializing_if = "ResourceTab::is_default")]
    pub resource_tab: ResourceTab,
    #[serde(default)]
    pub plugins: SidePanelState,
    #[serde(default)]
    pub problems: BottomPanelState,
    #[serde(default)]
    pub server: BottomPanelState,
    #[serde(
        default = "default_colors_panel",
        skip_serializing_if = "colors_panel_is_default"
    )]
    pub colors: BottomPanelState,
    #[serde(default)]
    pub side_sizes_are_widths: bool,
    pub maximized: Option<SessionPanel>,
    /// None означает редактор.
    pub focus: Option<SessionPanel>,
    /// Видимость и максимизированная панель до временного скрытия всех панелей.
    pub restore: Option<([bool; 3], Option<SessionPanel>)>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SidePanelState {
    pub visible: bool,
    pub width: u16,
    pub restore_visible: bool,
}

impl SidePanelState {
    fn is_default(value: &Self) -> bool {
        value == &Self::default()
    }
}

impl Default for SidePanelState {
    fn default() -> Self {
        Self {
            visible: false,
            width: DEFAULT_SIDE_WIDTH,
            restore_visible: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BottomPanelState {
    pub visible: bool,
    /// Доля высоты в базисных пунктах, независимо от терминала.
    pub ratio: u16,
    pub restore_visible: bool,
}

pub fn default_colors_panel() -> BottomPanelState {
    BottomPanelState {
        ratio: 4700,
        ..BottomPanelState::default()
    }
}

fn colors_panel_is_default(value: &BottomPanelState) -> bool {
    value == &default_colors_panel()
}

impl Default for BottomPanelState {
    fn default() -> Self {
        Self {
            visible: false,
            ratio: 3300,
            restore_visible: false,
        }
    }
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            visible: [true, true, false],
            project_size: DEFAULT_SIDE_WIDTH,
            terminal_size: 3300,
            details_size: DEFAULT_SIDE_WIDTH,
            logs: SidePanelState::default(),
            configuration: SidePanelState::default(),
            resources: SidePanelState::default(),
            resource_tab: ResourceTab::default(),
            plugins: SidePanelState::default(),
            problems: BottomPanelState::default(),
            server: BottomPanelState::default(),
            colors: default_colors_panel(),
            side_sizes_are_widths: true,
            maximized: None,
            focus: None,
            restore: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowState {
    /// В логических единицах, независимо от DPI экрана.
    pub inner_size: [f32; 2],
    pub outer_position: Option<[f32; 2]>,
    pub maximized: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            inner_size: [1180.0, 760.0],
            outer_position: None,
            maximized: false,
        }
    }
}

impl SessionState {
    /// Прежние сессии хранили относительные веса боковых панелей.
    /// Переводим их по сохранённому нормальному окну, используя геометрию
    /// именно старого формата: два рейла по 38 и два внешних отступа по 3.
    /// Уже переведённые профили не зависят от дальнейших размеров окна.
    pub fn resolve_side_widths(&mut self) -> bool {
        const OLD_HORIZONTAL_CHROME: f32 = 82.;
        const OLD_MIN_WINDOW_WIDTH: f32 = 680.;
        let normal_width = self.window.inner_size[0];
        let reference_width = (if normal_width.is_finite() {
            normal_width.clamp(OLD_MIN_WINDOW_WIDTH, f32::from(MAX_SIDE_WIDTH))
        } else {
            WindowState::default().inner_size[0]
        }) - OLD_HORIZONTAL_CHROME;
        let mut changed = self.panels.resolve_side_widths(reference_width);
        for project in &mut self.projects {
            changed |= project.panels.resolve_side_widths(reference_width);
        }
        changed
    }

    /// Удалённая панель принималась в v1. Сбрасываем её во всех
    /// сохранённых профилях, не меняя размеры, вкладки и предпочтения
    /// остальных панелей. Формат сохраняем совместимым с прежними читателями.
    pub fn retire_file_details(&mut self) -> bool {
        let mut changed = self.panels.retire_file_details();
        for project in &mut self.projects {
            changed |= project.panels.retire_file_details();
        }
        changed
    }

    fn validate(&self) -> Result<(), SessionError> {
        if self.projects.len() > MAX_PROJECTS {
            return Err(SessionError::LimitExceeded);
        }
        if self.last_project.is_some_and(|id| !id.valid())
            || !self.color_preview.valid()
            || !self.disabled_extensions.valid()
            || !self.color_presets.valid()
            || !crate::resource_browser::valid_favorite_ids(&self.resource_favorites)
            || !self.panels.valid_sizes()
            || !self.dialog_windows.valid()
            || SettingsWindowSize::from_points(self.settings_window_size.points()).is_none()
            || SettingsWindowPosition::from_basis_points(
                self.settings_window_position.basis_points(),
            )
            .is_none()
            || self
                .settings_sidebar_width
                .is_some_and(|width| SettingsSidebarWidth::from_points(width.points()).is_none())
            || ServerConsoleRatio::from_basis_points(self.server_console_ratio.basis_points())
                .is_none()
            || !coordinates_in_range(self.window.inner_size, 1.0, 32_768.0)
            || self
                .window
                .outer_position
                .is_some_and(|position| !coordinates_in_range(position, -65_536.0, 65_536.0))
        {
            return Err(SessionError::InvalidState);
        }

        let mut ids = HashSet::new();
        for project in &self.projects {
            if !project.project_id.valid() || !ids.insert(project.project_id) {
                return Err(SessionError::InvalidState);
            }
            project.validate()?;
        }
        Ok(())
    }
}

impl ProjectSessionState {
    fn validate(&self) -> Result<(), SessionError> {
        if self.expanded.len() > MAX_EXPANDED
            || self.tabs.len() > MAX_TABS
            || self.tree_scroll_by_root.len() > MAX_ROOTS
            || self.tree_selection_by_root.len() > MAX_ROOTS
            || self.tree_groups_by_root.len() > MAX_ROOTS
            || self.plugins_by_root.len() > MAX_ROOTS
            || self.root_revisions.len() > MAX_ROOTS
        {
            return Err(SessionError::LimitExceeded);
        }
        if self.active_root.is_some_and(|root| !root.valid())
            || !valid_scroll(self.tree_scroll)
            || self
                .tree_scroll_by_root
                .iter()
                .any(|(&root, &offset)| !root.valid() || !valid_scroll(Some(offset)))
            || self.root_revisions.keys().any(|id| !id.valid())
            || !self.panels.valid_sizes()
        {
            return Err(SessionError::InvalidState);
        }
        let mut directories = HashSet::new();
        for directory in &self.expanded {
            validate_path(directory, true)?;
            if !directories.insert(directory) {
                return Err(SessionError::InvalidState);
            }
        }
        match &self.selected {
            Some(TreeSelection::Directory(directory)) => validate_path(directory, true)?,
            Some(TreeSelection::File(file)) => validate_path(file, false)?,
            _ => {}
        }
        for (&root, selection) in &self.tree_selection_by_root {
            validate_tree_selection(root, selection, false)?;
        }
        for (&root, group) in &self.tree_groups_by_root {
            let lead = if self.active_root == Some(root) {
                self.selected.as_ref()
            } else {
                self.tree_selection_by_root.get(&root)
            };
            validate_selection_group(root, group, lead, false)?;
        }
        for (&root, state) in &self.plugins_by_root {
            if !root.valid() || !valid_scroll(state.scroll) {
                return Err(SessionError::InvalidState);
            }
            if let Some(selection) = &state.selected {
                validate_tree_selection(root, selection, true)?;
            }
            if let Some(group) = &state.group {
                validate_selection_group(root, group, state.selected.as_ref(), true)?;
            }
        }
        let mut files = HashSet::new();
        for tab in &self.tabs {
            validate_path(&tab.file, false)?;
            if !files.insert(&tab.file)
                || !(1..=MAX_FILE_BYTES as usize + 1).contains(&tab.caret.0)
                || !(1..=MAX_FILE_BYTES as usize + 1).contains(&tab.caret.1)
                || !valid_scroll(tab.scroll)
            {
                return Err(SessionError::InvalidState);
            }
        }
        if self
            .active
            .as_ref()
            .is_some_and(|file| !files.contains(file))
        {
            return Err(SessionError::InvalidState);
        }
        Ok(())
    }
}

fn validate_selection_group(
    root: ServerRootId,
    group: &TreeSelectionGroup,
    lead: Option<&TreeSelection>,
    plugins: bool,
) -> Result<(), SessionError> {
    if group.members.len() > MAX_TREE_SELECTION {
        return Err(SessionError::LimitExceeded);
    }
    let members: HashSet<_> = group.members.iter().collect();
    if members.len() != group.members.len()
        || members.len() < 2
        || !members.contains(&group.anchor)
        || lead.is_none_or(|lead| !members.contains(lead))
    {
        return Err(SessionError::InvalidState);
    }
    for member in &group.members {
        validate_tree_selection(root, member, plugins)?;
    }
    Ok(())
}

fn validate_tree_selection(
    root: ServerRootId,
    selection: &TreeSelection,
    plugins: bool,
) -> Result<(), SessionError> {
    let (path, directory) = match selection {
        TreeSelection::Directory(path) => (path, true),
        TreeSelection::File(path) => (path, false),
        TreeSelection::ProjectRoot => return Err(SessionError::InvalidState),
    };
    if path.root_id() != root
        || (plugins
            && (!path.relative_path().starts_with("plugins")
                || path.relative_path().components().count() < if directory { 2 } else { 3 }))
    {
        return Err(SessionError::InvalidState);
    }
    validate_path(path, directory)
}

impl PanelState {
    fn retire_file_details(&mut self) -> bool {
        let before = self.clone();
        self.visible[2] = false;
        self.details_size = DEFAULT_SIDE_WIDTH;
        if self.focus == Some(SessionPanel::Details) {
            self.focus = None;
        }
        if self.maximized == Some(SessionPanel::Details) {
            self.maximized = None;
        }
        // Старый формат хранит Terminal в массиве отдельно от Problems и Server.
        // Нормализуем конфликтующий снимок, сохраняя известного владельца фокуса.
        let choose_bottom =
            |terminal, problems, server, colors, preferred: Option<SessionPanel>| {
                let visible = |p| match p {
                    SessionPanel::Terminal => terminal,
                    SessionPanel::Problems => problems,
                    SessionPanel::Server => server,
                    SessionPanel::Colors => colors,
                    _ => false,
                };
                preferred.filter(|&p| visible(p)).or_else(|| {
                    [
                        SessionPanel::Colors,
                        SessionPanel::Server,
                        SessionPanel::Problems,
                        SessionPanel::Terminal,
                    ]
                    .into_iter()
                    .find(|&p| visible(p))
                })
            };
        let bottom = choose_bottom(
            self.visible[1],
            self.problems.visible,
            self.server.visible,
            self.colors.visible,
            self.focus
                .filter(|p| {
                    matches!(
                        p,
                        SessionPanel::Terminal
                            | SessionPanel::Problems
                            | SessionPanel::Server
                            | SessionPanel::Colors
                    )
                })
                .or(self.maximized),
        );
        self.visible[1] = bottom == Some(SessionPanel::Terminal);
        self.problems.visible = bottom == Some(SessionPanel::Problems);
        self.server.visible = bottom == Some(SessionPanel::Server);
        self.colors.visible = bottom == Some(SessionPanel::Colors);
        let is_bottom = |p| {
            matches!(
                p,
                SessionPanel::Terminal
                    | SessionPanel::Problems
                    | SessionPanel::Server
                    | SessionPanel::Colors
            )
        };
        self.focus = self.focus.filter(|&p| !is_bottom(p) || bottom == Some(p));
        self.maximized = self
            .maximized
            .filter(|&p| !is_bottom(p) || bottom == Some(p));
        // Правый остров тоже имеет только одного владельца. Старые
        // профили без configuration читаются с её выключенным состоянием.
        let choose_right = |logs, configuration, resources, preferred: Option<SessionPanel>| {
            let visible = |p| match p {
                SessionPanel::Logs => logs,
                SessionPanel::Configuration => configuration,
                SessionPanel::Resources => resources,
                _ => false,
            };
            preferred.filter(|&p| visible(p)).or_else(|| {
                [
                    SessionPanel::Resources,
                    SessionPanel::Configuration,
                    SessionPanel::Logs,
                ]
                .into_iter()
                .find(|&p| visible(p))
            })
        };
        let is_right = |p| {
            matches!(
                p,
                SessionPanel::Logs | SessionPanel::Configuration | SessionPanel::Resources
            )
        };
        let right = choose_right(
            self.logs.visible,
            self.configuration.visible,
            self.resources.visible,
            self.focus.filter(|&p| is_right(p)).or(self.maximized),
        );
        self.logs.visible = right == Some(SessionPanel::Logs);
        self.configuration.visible = right == Some(SessionPanel::Configuration);
        self.resources.visible = right == Some(SessionPanel::Resources);
        self.focus = self.focus.filter(|&p| !is_right(p) || right == Some(p));
        self.maximized = self.maximized.filter(|&p| !is_right(p) || right == Some(p));
        self.restore = self.restore.and_then(|(mut visible, maximized)| {
            visible[2] = false;
            let bottom = choose_bottom(
                visible[1],
                self.problems.restore_visible,
                self.server.restore_visible,
                self.colors.restore_visible,
                maximized,
            );
            visible[1] = bottom == Some(SessionPanel::Terminal);
            self.problems.restore_visible = bottom == Some(SessionPanel::Problems);
            self.server.restore_visible = bottom == Some(SessionPanel::Server);
            let right = choose_right(
                self.logs.restore_visible,
                self.configuration.restore_visible,
                self.resources.restore_visible,
                maximized,
            );
            self.logs.restore_visible = right == Some(SessionPanel::Logs);
            self.configuration.restore_visible = right == Some(SessionPanel::Configuration);
            self.resources.restore_visible = right == Some(SessionPanel::Resources);
            self.colors.restore_visible = bottom == Some(SessionPanel::Colors);
            (visible[..2].iter().any(|&v| v)
                || self.logs.restore_visible
                || self.configuration.restore_visible
                || self.resources.restore_visible
                || self.plugins.restore_visible
                || self.problems.restore_visible
                || self.server.restore_visible
                || self.colors.restore_visible)
                .then_some((
                    visible,
                    maximized.filter(|&panel| {
                        panel != SessionPanel::Details
                            && (!is_bottom(panel) || bottom == Some(panel))
                            && (!is_right(panel) || right == Some(panel))
                    }),
                ))
        });
        if self.restore.is_none() {
            self.logs.restore_visible = false;
            self.configuration.restore_visible = false;
            self.resources.restore_visible = false;
            self.plugins.restore_visible = false;
            self.problems.restore_visible = false;
            self.server.restore_visible = false;
            self.colors.restore_visible = false;
        }
        *self != before
    }

    fn resolve_side_widths(&mut self, reference_width: f32) -> bool {
        if self.side_sizes_are_widths {
            return false;
        }
        let to_width = |basis_points: u16| {
            (reference_width * f32::from(basis_points.min(10_000)) / 10_000.)
                .round()
                .clamp(0., f32::from(MAX_SIDE_WIDTH)) as u16
        };
        self.project_size = to_width(self.project_size);
        self.details_size = to_width(self.details_size);
        self.side_sizes_are_widths = true;
        true
    }

    fn valid_sizes(&self) -> bool {
        let side_limit = if self.side_sizes_are_widths {
            MAX_SIDE_WIDTH
        } else {
            10_000
        };
        self.project_size <= side_limit
            && self.details_size <= side_limit
            && self.logs.width <= MAX_SIDE_WIDTH
            && self.configuration.width <= MAX_SIDE_WIDTH
            && self.resources.width <= MAX_SIDE_WIDTH
            && self.plugins.width <= MAX_SIDE_WIDTH
            && self.terminal_size <= 10_000
            && self.problems.ratio <= 10_000
            && self.server.ratio <= 10_000
            && self.colors.ratio <= 10_000
    }
}

fn validate_path(id: &ProjectFileId, allow_root: bool) -> Result<(), SessionError> {
    let path = id.relative_path();
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.len() > MAX_PATH_BYTES {
        return Err(SessionError::LimitExceeded);
    }
    if !id.root_id().valid()
        || bytes.contains(&0)
        || !(allow_root && bytes.is_empty() || safe_open::valid_relative_path(path))
    {
        return Err(SessionError::InvalidState);
    }
    Ok(())
}

fn coordinates_in_range(coordinates: [f32; 2], min: f32, max: f32) -> bool {
    coordinates
        .into_iter()
        .all(|coordinate| coordinate.is_finite() && (min..=max).contains(&coordinate))
}

fn valid_scroll(scroll: Option<[f32; 2]>) -> bool {
    scroll.is_none_or(|coordinates| coordinates_in_range(coordinates, 0.0, 100_000_000.0))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionError {
    Io(io::ErrorKind),
    StorageUnavailable,
    InvalidState,
    StateTooLarge,
    LimitExceeded,
}

impl From<io::Error> for SessionError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::InvalidData => Self::InvalidState,
            io::ErrorKind::FileTooLarge => Self::StateTooLarge,
            kind => Self::Io(kind),
        }
    }
}

impl fmt::Display for SessionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for SessionError {}
