//! Снимок сессии из стабильных идентификаторов, а не сессионных номеров UI.
//! Восстановление файлов выполняется в том же рабочем потоке, что и анализ корней.

use crate::domain::{
    projects::{Project, ProjectFileId},
    session::{MAX_EXPANDED, MAX_TABS, ProjectSessionState, TabState, TreeSelection},
};

use super::*;

// Даже тысячи длинных путей не должны раздувать снимок метаданных.
const EXPANDED_PATH_BUDGET: usize = 512 * 1024;
// Оставляем запас для общей оболочки JSON и настроек окна/панелей.
const PROJECT_STATE_BUDGET: usize = 1000 * 1024;
// Запас на ID, две координаты и оформление JSON.
pub const ROOT_SCROLL_METADATA_COST: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TreeScrollRestore {
    RootSwitch,
    Session,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TreePanel {
    #[default]
    Files,
    Plugins,
}

#[derive(Default)]
pub(super) struct PluginTreeState {
    selected: Option<TreeSelection>,
    scroll: Option<[u32; 2]>,
}

impl PluginTreeState {
    fn is_empty(&self) -> bool {
        self.selected.is_none() && self.scroll.is_none()
    }
}

impl Workspace {
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub(crate) fn tree_scroll(&self) -> Option<[u32; 2]> {
        self.active_root.map(|root| {
            self.tree_scroll_by_root
                .get(&root)
                .copied()
                .unwrap_or_default()
        })
    }
    pub(crate) fn restore_tree_scroll(&self) -> Option<TreeScrollRestore> {
        self.restore_tree_scroll
    }

    pub(crate) fn set_tree_scroll(&mut self, root: ServerRootId, x: u32, y: u32) -> bool {
        if self.active_root != Some(root)
            || self.root_health(root) == Some(super::RootHealth::Pending)
        {
            return false;
        }
        self.restore_tree_scroll = None;
        let offset = [x, y];
        if self.tree_scroll() == Some(offset) {
            return false;
        }
        self.tree_scroll_by_root.insert(root, offset);
        true
    }

    pub(crate) fn plugins_scroll(&self) -> Option<[u32; 2]> {
        self.active_root.map(|root| {
            self.plugin_tree_by_root
                .get(&root)
                .and_then(|state| state.scroll)
                .unwrap_or_default()
        })
    }

    pub(crate) fn restore_plugins_scroll(&self) -> Option<TreeScrollRestore> {
        self.restore_plugin_scroll
            .then_some(TreeScrollRestore::Session)
    }

    pub(crate) fn set_plugins_scroll(&mut self, root: ServerRootId, x: u32, y: u32) -> bool {
        if self.active_root != Some(root)
            || self
                .root_health(root)
                .is_none_or(|health| !health.indexed())
        {
            return false;
        }
        self.restore_plugin_scroll = false;
        let offset = [x, y];
        if self.plugins_scroll() == Some(offset) {
            return false;
        }
        self.plugin_tree_by_root.entry(root).or_default().scroll = Some(offset);
        true
    }

    pub(crate) fn plugin_selection(&self, root: ServerRootId) -> Option<&TreeSelection> {
        self.plugin_tree_by_root.get(&root)?.selected.as_ref()
    }

    pub(crate) fn is_plugin_selected(&self, root: ServerRootId, id: TreeId) -> bool {
        self.plugin_selection(root)
            .is_some_and(|selection| self.matches_tree_selection(id, selection))
    }

    pub(crate) fn select_plugin_row(&mut self, root: ServerRootId, id: TreeId) -> bool {
        if self.active_root != Some(root) || self.is_plugin_selected(root, id) {
            return false;
        }
        let Some(selection) = self.selection_identity(id) else {
            return false;
        };
        self.plugin_tree_by_root.entry(root).or_default().selected = Some(selection);
        true
    }

    pub(crate) fn clear_plugins_selection(&mut self) -> bool {
        let Some(root) = self.active_root else {
            return false;
        };
        self.plugin_tree_by_root
            .get_mut(&root)
            .is_some_and(|state| state.selected.take().is_some())
    }

    fn matches_tree_selection(&self, id: TreeId, saved: &TreeSelection) -> bool {
        match (id, saved) {
            (TreeId::Folder(id), TreeSelection::Directory(path)) => {
                self.folders.get(&id) == Some(path)
            }
            (TreeId::File(id), TreeSelection::File(path)) => {
                self.files.get(&id).and_then(|meta| meta.source.as_ref()) == Some(path)
            }
            _ => false,
        }
    }

    pub(super) fn restore_files_selection(&mut self, root: ServerRootId) {
        if self.active_root != Some(root) || self.root_health(root) == Some(RootHealth::Pending) {
            return;
        }
        if let Some(saved) = self.tree_selection_by_root.remove(&root) {
            self.selected_node = self
                .visible_nodes()
                .into_iter()
                .find_map(|(id, _)| self.matches_tree_selection(id, &saved).then_some(id));
        }
    }

    /// Не восстанавливаем выбор по пути после подтверждённой замены объекта.
    pub(super) fn invalidate_tree_selections(&mut self, affects: impl Fn(&ProjectFileId) -> bool) {
        let invalid = |selection: &TreeSelection| match selection {
            TreeSelection::Directory(path) | TreeSelection::File(path) => affects(path),
            TreeSelection::ProjectRoot => false,
        };
        if self
            .selected_node
            .and_then(|id| self.selection_identity(id))
            .is_some_and(|id| invalid(&id))
        {
            self.selected_node = None;
        }
        self.tree_selection_by_root
            .retain(|_, selection| !invalid(selection));
        self.plugin_tree_by_root.retain(|_, state| {
            if state.selected.as_ref().is_some_and(invalid) {
                state.selected = None;
            }
            !state.is_empty()
        });
    }

    pub(super) fn clear_tree_root_state(&mut self, root: ServerRootId) {
        self.tree_selection_by_root.remove(&root);
        self.plugin_tree_by_root.remove(&root);
    }

    pub(super) fn revalidate_tree_root_state(&mut self, root: ServerRootId) {
        let exists = |saved: &TreeSelection| match saved {
            TreeSelection::Directory(path) => self.folders.values().any(|entry| entry == path),
            TreeSelection::File(path) => self
                .file_order
                .iter()
                .any(|id| self.files.get(id).and_then(|meta| meta.source.as_ref()) == Some(path)),
            TreeSelection::ProjectRoot => false,
        };
        if self
            .tree_selection_by_root
            .get(&root)
            .is_some_and(|saved| !exists(saved))
        {
            self.tree_selection_by_root.remove(&root);
        }
        if self
            .plugin_tree_by_root
            .get(&root)
            .and_then(|state| state.selected.as_ref())
            .is_some_and(|saved| !exists(saved))
            && let Some(state) = self.plugin_tree_by_root.get_mut(&root)
        {
            state.selected = None;
        }
    }

    pub(super) fn reveal_plugin_entry(&mut self, destination: &ProjectFileId, id: TreeId) {
        let root = destination.root_id();
        let path = destination.relative_path();
        // Файлы, лежащие прямо в plugins/, не попадают в проекцию.
        let min_components = if matches!(id, TreeId::Folder(_)) {
            2
        } else {
            3
        };
        if !path.starts_with("plugins") || path.components().count() < min_components {
            return;
        }
        let Some(selection) = self.selection_identity(id) else {
            return;
        };
        for (&folder, parent) in &self.folders {
            if parent.root_id() == root
                && parent.relative_path() != path
                && path.starts_with(parent.relative_path())
            {
                self.expanded.insert(folder);
            }
        }
        self.plugin_tree_by_root.entry(root).or_default().selected = Some(selection);
    }

    pub(crate) fn editor_scroll(&self, file: FileId) -> Option<[u32; 2]> {
        self.editor_scroll.get(&file).copied()
    }
    pub(crate) fn restore_editor_scroll(&self, file: FileId) -> bool {
        self.restore_editor_scroll.contains(&file)
    }
    pub(crate) fn set_editor_scroll(&mut self, file: FileId, x: u32, y: u32) -> bool {
        if self.active_file != Some(file) {
            return false;
        }
        self.restore_editor_scroll.remove(&file);
        let offset = [x, y];
        if self.editor_scroll.get(&file) == Some(&offset) {
            return false;
        }
        self.editor_scroll.insert(file, offset);
        true
    }

    pub(super) fn selection_identity(&self, id: TreeId) -> Option<TreeSelection> {
        match id {
            TreeId::Folder(folder) => self
                .folders
                .get(&folder)
                .cloned()
                .map(TreeSelection::Directory),
            TreeId::File(file) => self
                .files
                .get(&file)?
                .source
                .clone()
                .map(TreeSelection::File),
        }
    }

    pub(crate) fn session_state(&self) -> Option<ProjectSessionState> {
        let project_id = self.project?;
        let selected = self
            .selected_node
            .and_then(|id| self.selection_identity(id));
        let active = self
            .active_file
            .and_then(|id| self.files.get(&id)?.source.clone());
        let selected_cost = selected.as_ref().map_or(0, tree_selection_cost);
        let mut fixed = 2048
            + self.tree_scroll_by_root.len() * ROOT_SCROLL_METADATA_COST
            + self.tab_metadata_cost()
            + selected_cost
            + active.as_ref().map_or(0, session_path_cost);
        let tree_selection_by_root = self
            .tree_selection_by_root
            .iter()
            .filter_map(|(&root, saved)| {
                let cost = ROOT_SCROLL_METADATA_COST + tree_selection_cost(saved);
                if fixed + cost > PROJECT_STATE_BUDGET {
                    return None;
                }
                fixed += cost;
                Some((root, saved.clone()))
            })
            .collect();
        let plugins_by_root = self
            .plugin_tree_by_root
            .iter()
            .filter(|(_, state)| !state.is_empty())
            .filter_map(|(&root, state)| {
                if fixed + ROOT_SCROLL_METADATA_COST > PROJECT_STATE_BUDGET {
                    return None;
                }
                fixed += ROOT_SCROLL_METADATA_COST;
                let selected = state.selected.as_ref().and_then(|saved| {
                    let cost = tree_selection_cost(saved);
                    if fixed + cost > PROJECT_STATE_BUDGET {
                        return None;
                    }
                    fixed += cost;
                    Some(saved.clone())
                });
                let scroll = state.scroll.map(to_saved_scroll);
                (selected.is_some() || scroll.is_some()).then_some((
                    root,
                    crate::domain::session::PluginTreeState { selected, scroll },
                ))
            })
            .collect();
        let mut budget = EXPANDED_PATH_BUDGET.min(PROJECT_STATE_BUDGET.saturating_sub(fixed));
        let expanded = self
            .expanded
            .iter()
            .filter_map(|id| self.folders.get(id))
            .chain(self.pending_expanded.iter())
            .filter_map(|path| {
                let cost = session_path_cost(path);
                if cost > budget {
                    return None;
                }
                budget -= cost;
                Some(path.clone())
            })
            .take(MAX_EXPANDED)
            .collect();
        Some(ProjectSessionState {
            project_id,
            active_root: self.active_root,
            project_root_expanded: true,
            expanded,
            selected,
            tabs: self
                .open_files
                .iter()
                .filter_map(|&id| {
                    Some(TabState {
                        file: self.files.get(&id)?.source.clone()?,
                        caret: self.caret(id),
                        scroll: self.editor_scroll(id).map(to_saved_scroll),
                    })
                })
                .take(MAX_TABS)
                .collect(),
            active,
            tree_scroll: None,
            tree_scroll_by_root: self
                .tree_scroll_by_root
                .iter()
                .map(|(&root, &offset)| (root, to_saved_scroll(offset)))
                .collect(),
            tree_selection_by_root,
            plugins_by_root,
            root_revisions: self
                .server_trees
                .iter()
                .map(|tree| (tree.id, tree.binding.revision()))
                .collect(),
            panels: Default::default(),
        })
    }

    pub(crate) fn restore_recovery(
        &mut self,
        paths: &[ProjectFileId],
        mut read: impl FnMut(
            &ProjectFileId,
        ) -> Result<
            Option<super::LoadedDocument>,
            crate::domain::projects::ProjectError,
        >,
    ) -> bool {
        if paths.is_empty() {
            return false;
        }
        let selected = self.active_file;
        let mut skipped = false;
        for path in paths {
            let existing = self
                .files
                .iter()
                .find_map(|(&id, meta)| (meta.source.as_ref() == Some(path)).then_some(id));
            if existing.is_some_and(|id| self.has_preview(id)) {
                continue;
            }
            let Some(id) = existing.or_else(|| self.register_recovery_file(path)) else {
                skipped = true;
                continue;
            };
            if !self.defer_tab(id, true) {
                if existing.is_none() {
                    self.retained_files.remove(&id);
                    self.files.remove(&id);
                }
                skipped = true;
                continue;
            }
            match read(path) {
                Ok(Some(document)) => {
                    if !self.insert_loaded(id, document) {
                        self.fail_deferred_load(id, DeferredError::CacheFull);
                        skipped = true;
                    }
                }
                Ok(None) => self.fail_deferred_load(id, DeferredError::RecoveryLarge),
                Err(error) => {
                    self.fail_deferred_load(id, DeferredError::Read(error.into()));
                    skipped = true;
                }
            }
        }
        // Если ни одна страховая копия не поместилась, вкладка остаётся
        // доступной для повторного чтения; оригинал и черновик не меняются.
        self.set_active(
            selected
                .or(self.active_file)
                .or_else(|| self.open_files.first().copied()),
        );
        skipped
    }

    /// Пропущенные или изменившиеся файлы не отменяют восстановление остальных
    /// вкладок. Текст читается заново безопасным доменным методом.
    pub(crate) fn restore_session(
        &mut self,
        project: &Project,
        state: &ProjectSessionState,
        mut read: impl FnMut(
            &ProjectFileId,
        )
            -> Result<super::RestoredFile, crate::domain::projects::ProjectError>,
    ) -> bool {
        if self.project != Some(state.project_id) || self.project != Some(project.id()) {
            return false;
        }
        let current: HashSet<_> = project
            .roots()
            .iter()
            .filter(|root| {
                root.binding().revision()
                    == state.root_revisions.get(&root.id()).copied().unwrap_or(0)
            })
            .map(|root| root.id())
            .collect();
        let wanted: HashSet<_> = state
            .expanded
            .iter()
            .take(MAX_EXPANDED)
            .filter(|path| current.contains(&path.root_id()))
            .collect();
        self.expanded.clear();
        self.pending_expanded = wanted
            .iter()
            .filter(|path| self.root_health(path.root_id()) == Some(super::RootHealth::Pending))
            .map(|path| (**path).clone())
            .collect();
        for (&folder, path) in &self.folders {
            if wanted.contains(path) {
                self.expanded.insert(folder);
            }
        }
        if let Some(root) = state.active_root {
            self.select_root(root);
        }
        self.selected_node = None;

        // Сопоставляем лишь сохранённые ссылки, а не строим второй индекс 60k файлов.
        let wanted_files: HashSet<_> = state
            .tabs
            .iter()
            .take(MAX_TABS)
            .map(|tab| &tab.file)
            .filter(|file| current.contains(&file.root_id()))
            .collect();
        let ids: HashMap<_, _> = self
            .files
            .iter()
            .filter_map(|(&id, meta)| {
                let source = meta.source.as_ref()?;
                wanted_files
                    .contains(source)
                    .then_some((source.clone(), id))
            })
            .collect();

        self.tree_selection_by_root = state
            .tree_selection_by_root
            .iter()
            .filter(|(root, _)| current.contains(root))
            .map(|(&root, saved)| (root, saved.clone()))
            .collect();
        if let Some(saved @ (TreeSelection::Directory(source) | TreeSelection::File(source))) =
            &state.selected
            && current.contains(&source.root_id())
        {
            self.tree_selection_by_root
                .entry(source.root_id())
                .or_insert_with(|| saved.clone());
        }
        self.plugin_tree_by_root = state
            .plugins_by_root
            .iter()
            .filter(|(root, _)| current.contains(root))
            .map(|(&root, saved)| {
                (
                    root,
                    PluginTreeState {
                        selected: saved.selected.clone(),
                        scroll: saved.scroll.map(from_saved_scroll),
                    },
                )
            })
            .collect();
        for root in current.iter().copied() {
            if self
                .root_health(root)
                .is_some_and(|health| health.indexed())
            {
                self.revalidate_tree_root_state(root);
            }
        }
        if let Some(root) = self.active_root {
            self.restore_files_selection(root);
            self.restore_plugin_scroll = true;
        }

        // Удалённые сборки не переносят смещение на новый активный корень.
        self.tree_scroll_by_root = self
            .server_roots()
            .filter(|(root, _)| current.contains(root))
            .filter_map(|(root, _)| {
                Some((
                    root,
                    from_saved_scroll(*state.tree_scroll_by_root.get(&root)?),
                ))
            })
            .collect();
        // У старого снимка без ID выбранной сборки нет однозначного владельца.
        if let (Some(root), Some(offset)) = (state.active_root, state.tree_scroll)
            && self.active_root == Some(root)
            && current.contains(&root)
        {
            self.tree_scroll_by_root
                .entry(root)
                .or_insert_with(|| from_saved_scroll(offset));
        }
        self.restore_tree_scroll = self.active_root.map(|_| TreeScrollRestore::Session);

        // Восстанавливаем порядок и метаданные вкладок, не читая содержимое
        // всех файлов. Реальный снимок нужен пока только активной вкладке.
        let mut skipped = false;
        for tab in state.tabs.iter().take(MAX_TABS) {
            let Some(&id) = ids.get(&tab.file) else {
                skipped = true;
                continue;
            };
            if !self.defer_tab(id, false) {
                skipped = true;
                continue;
            }
            self.carets.insert(id, tab.caret);
            if let Some(scroll) = tab.scroll {
                self.editor_scroll.insert(id, from_saved_scroll(scroll));
                self.restore_editor_scroll.insert(id);
            }
        }
        let active = state
            .active
            .as_ref()
            .and_then(|path| ids.get(path).copied())
            .filter(|file| self.open_files.contains(file))
            .or_else(|| self.open_files.first().copied());
        // Сессия не сериализует MRU; остальные восстановленные вкладки
        // всё равно доступны из переключателя без немедленного чтения.
        self.recent_files = self
            .open_files
            .iter()
            .rev()
            .take(super::MAX_RECENT_FILES)
            .copied()
            .collect();
        self.set_active(active);
        if let Some(id) = active
            && let Some(source) = self.files.get(&id).and_then(|meta| meta.source.clone())
        {
            let accepted = match read(&source) {
                Ok(super::RestoredFile::Text(document)) => self.insert_loaded(id, *document),
                Ok(super::RestoredFile::Image(format)) => self.insert_image_marker(id, format),
                Ok(super::RestoredFile::Nbt(state)) => self.insert_nbt(id, state),
                Ok(super::RestoredFile::LargeText(handle)) => {
                    self.insert_large_text(id, handle, None)
                }
                Ok(super::RestoredFile::DeferredRecovery) => {
                    self.defer_tab(id, true);
                    self.fail_deferred_load(id, DeferredError::RecoveryLarge);
                    true
                }
                Err(error) => {
                    self.fail_deferred_load(id, DeferredError::Read(error.into()));
                    skipped = true;
                    return skipped;
                }
            };
            if !accepted {
                self.fail_deferred_load(id, DeferredError::CacheFull);
                skipped = true;
            }
        }
        skipped
    }
}

// Консервативная оценка размера: экранирование Unicode/control или
// кодирование нативного пути требует больше исходных байтов.
pub fn session_path_cost(path: &ProjectFileId) -> usize {
    128 + path
        .relative_path()
        .as_os_str()
        .as_encoded_bytes()
        .len()
        .saturating_mul(6)
}

pub fn tree_selection_cost(selection: &TreeSelection) -> usize {
    match selection {
        TreeSelection::ProjectRoot => 0,
        TreeSelection::Directory(path) | TreeSelection::File(path) => session_path_cost(path),
    }
}

fn to_saved_scroll(offset: [u32; 2]) -> [f32; 2] {
    offset.map(|value| value as f32)
}
fn from_saved_scroll(offset: [f32; 2]) -> [u32; 2] {
    offset.map(|value| value.max(0.).round() as u32)
}
