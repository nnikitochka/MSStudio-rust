//! Снимок сессии из стабильных идентификаторов, а не сессионных номеров UI.
//! Восстановление файлов выполняется в том же рабочем потоке, что и анализ корней.

use crate::domain::{
    projects::{Project, ProjectFileId},
    session::{
        MAX_EXPANDED, MAX_TABS, ProjectSessionState, TabState, TreeSelection, TreeSelectionGroup,
    },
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
    group: Option<TreeSelectionGroup>,
    scroll: Option<[u32; 2]>,
}

impl PluginTreeState {
    fn is_empty(&self) -> bool {
        self.selected.is_none() && self.group.is_none() && self.scroll.is_none()
    }
}

/// Индекс только запрошенных путей: размер зависит от числа восстановленных
/// вкладок/черновиков, а не от количества файлов в дереве сборки.
fn locate_session_files<'a, 'b>(
    wanted: impl Iterator<Item = &'a ProjectFileId>,
    indexed: impl Iterator<Item = (FileId, &'b ProjectFileId)>,
) -> HashMap<&'a ProjectFileId, Option<FileId>> {
    let mut ids: HashMap<_, _> = wanted.map(|path| (path, None)).collect();
    let mut missing = ids.len();
    if missing != 0 {
        for (file, path) in indexed {
            if let Some(slot @ None) = ids.get_mut(path) {
                *slot = Some(file);
                missing -= 1;
                if missing == 0 {
                    break;
                }
            }
        }
    }
    ids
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

    pub(crate) fn is_plugin_selected(&self, root: ServerRootId, id: TreeId) -> bool {
        self.active_root == Some(root) && self.plugin_selection.contains(id)
    }

    pub(crate) fn select_plugin_row(&mut self, root: ServerRootId, id: TreeId) -> bool {
        self.active_root == Some(root) && self.plugin_selection.single(id)
    }

    pub(crate) fn clear_plugins_selection(&mut self) -> bool {
        self.plugin_selection.clear()
    }

    fn snapshot_selection(
        &self,
        selection: &SelectionSet<TreeId>,
        budget: usize,
    ) -> (Option<TreeSelection>, Option<TreeSelectionGroup>) {
        let mut cost = 128;
        let mut members = Vec::new();
        for id in selection.members() {
            let path = match id {
                TreeId::Folder(id) => self.folders.get(&id),
                TreeId::File(id) => self.files.get(&id).and_then(|meta| meta.source.as_ref()),
            };
            let Some(path) = path else {
                continue;
            };
            cost += 128 + session_path_cost(path);
            if cost > budget {
                // Не восстанавливаем обрезанную группу, которая могла бы
                // стать целью другого разрушительного действия.
                return (None, None);
            }
            members.push(id);
        }
        let mut members: Vec<_> = members
            .into_iter()
            .filter_map(|id| self.selection_identity(id))
            .collect();
        members.sort_unstable();
        let lead = selection
            .lead()
            .and_then(|id| self.selection_identity(id))
            .or_else(|| members.first().cloned());
        let anchor = selection
            .anchor()
            .and_then(|id| self.selection_identity(id))
            .or_else(|| lead.clone());
        let group = if members.len() > 1 {
            anchor.map(|anchor| TreeSelectionGroup { members, anchor })
        } else {
            None
        };
        let cost = lead.as_ref().map_or(0, tree_selection_cost)
            + group.as_ref().map_or(0, tree_group_cost);
        if cost > budget {
            (None, None)
        } else {
            (lead, group)
        }
    }

    pub(super) fn save_tree_selections(&mut self, root: ServerRootId) {
        if self.root_health(root) == Some(RootHealth::Pending) {
            return;
        }
        // ID реестра живут весь epoch, поэтому переключение не копирует пути.
        self.inactive_files_selection
            .insert(root, std::mem::take(&mut self.tree_selection));
        self.inactive_plugins_selection
            .insert(root, std::mem::take(&mut self.plugin_selection));
    }

    fn resolve_saved_selection(
        &self,
        lead: &TreeSelection,
        group: Option<&TreeSelectionGroup>,
        visible_only: bool,
    ) -> SelectionSet<TreeId> {
        let members = group.map_or(std::slice::from_ref(lead), |g| g.members.as_slice());
        let mut folders = HashSet::new();
        let mut files = HashSet::new();
        for entry in members {
            match entry {
                TreeSelection::Directory(path) => {
                    folders.insert(path);
                }
                TreeSelection::File(path) => {
                    files.insert(path);
                }
                TreeSelection::ProjectRoot => {}
            }
        }
        let visible = visible_only.then(|| {
            self.visible_nodes()
                .into_iter()
                .map(|(id, _)| id)
                .collect::<HashSet<_>>()
        });
        let allowed = |id| visible.as_ref().is_none_or(|rows| rows.contains(&id));
        let mut found = HashMap::new();
        for (&id, path) in &self.folders {
            if folders.contains(path) && allowed(TreeId::Folder(id)) {
                found.insert(TreeSelection::Directory(path.clone()), TreeId::Folder(id));
            }
        }
        for &id in &self.file_order {
            let Some(path) = self.files.get(&id).and_then(|meta| meta.source.as_ref()) else {
                continue;
            };
            if files.contains(path) && allowed(TreeId::File(id)) {
                found.insert(TreeSelection::File(path.clone()), TreeId::File(id));
            }
        }
        let mut result = SelectionSet::default();
        result.restore(
            members.iter().filter_map(|saved| found.get(saved).copied()),
            found.get(lead).copied(),
            group.and_then(|g| found.get(&g.anchor).copied()),
        );
        result
    }

    pub(super) fn restore_files_selection(&mut self, root: ServerRootId) {
        if self.active_root != Some(root) || self.root_health(root) == Some(RootHealth::Pending) {
            return;
        }
        if let Some(runtime) = self.inactive_files_selection.remove(&root) {
            self.tree_selection = runtime;
            self.tree_selection_by_root.remove(&root);
            self.tree_groups_by_root.remove(&root);
        } else if let Some(saved) = self.tree_selection_by_root.remove(&root) {
            let group = self.tree_groups_by_root.remove(&root);
            self.tree_selection = self.resolve_saved_selection(&saved, group.as_ref(), true);
        }
        let plugin = self
            .plugin_tree_by_root
            .get_mut(&root)
            .and_then(|state| state.selected.take().map(|lead| (lead, state.group.take())));
        if let Some(runtime) = self.inactive_plugins_selection.remove(&root) {
            self.plugin_selection = runtime;
        } else if let Some((lead, group)) = plugin {
            self.plugin_selection = self.resolve_saved_selection(&lead, group.as_ref(), false);
        }
    }

    /// Не восстанавливаем выбор по пути после подтверждённой замены объекта.
    pub(super) fn invalidate_tree_selections(&mut self, affects: impl Fn(&ProjectFileId) -> bool) {
        let valid = |saved: &TreeSelection| match saved {
            TreeSelection::Directory(path) | TreeSelection::File(path) => !affects(path),
            TreeSelection::ProjectRoot => false,
        };
        let folders = &self.folders;
        let files = &self.files;
        let live_valid = |id| {
            match id {
                TreeId::Folder(folder) => folders.get(&folder),
                TreeId::File(file) => files.get(&file).and_then(|meta| meta.source.as_ref()),
            }
            .is_some_and(|path| !affects(path))
        };
        self.tree_selection.retain(live_valid);
        self.plugin_selection.retain(live_valid);
        for set in self
            .inactive_files_selection
            .values_mut()
            .chain(self.inactive_plugins_selection.values_mut())
        {
            set.retain(live_valid);
        }
        let roots: Vec<_> = self.tree_selection_by_root.keys().copied().collect();
        for root in roots {
            let mut lead = self.tree_selection_by_root.remove(&root);
            let mut group = self.tree_groups_by_root.remove(&root);
            retain_saved(&mut lead, &mut group, valid);
            if let Some(lead) = lead {
                self.tree_selection_by_root.insert(root, lead);
            }
            if let Some(group) = group {
                self.tree_groups_by_root.insert(root, group);
            }
        }
        self.plugin_tree_by_root.retain(|_, state| {
            retain_saved(&mut state.selected, &mut state.group, valid);
            !state.is_empty()
        });
    }

    pub(super) fn clear_tree_root_state(&mut self, root: ServerRootId) {
        self.tree_selection_by_root.remove(&root);
        self.tree_groups_by_root.remove(&root);
        self.plugin_tree_by_root.remove(&root);
        self.inactive_files_selection.remove(&root);
        self.inactive_plugins_selection.remove(&root);
        if self.active_root == Some(root) {
            self.tree_selection.clear();
            self.plugin_selection.clear();
        }
    }

    pub(super) fn revalidate_tree_root_state(&mut self, root: ServerRootId) {
        if !self.tree_selection_by_root.contains_key(&root)
            && self
                .plugin_tree_by_root
                .get(&root)
                .is_none_or(|s| s.selected.is_none())
        {
            return;
        }
        let folders: HashSet<_> = self
            .folders
            .values()
            .filter(|path| path.root_id() == root)
            .collect();
        let files: HashSet<_> = self
            .file_order
            .iter()
            .filter_map(|id| self.files.get(id)?.source.as_ref())
            .filter(|path| path.root_id() == root)
            .collect();
        let exists = |saved: &TreeSelection| match saved {
            TreeSelection::Directory(path) => folders.contains(path),
            TreeSelection::File(path) => files.contains(path),
            TreeSelection::ProjectRoot => false,
        };
        let mut lead = self.tree_selection_by_root.remove(&root);
        let mut group = self.tree_groups_by_root.remove(&root);
        retain_saved(&mut lead, &mut group, exists);
        if let Some(lead) = lead {
            self.tree_selection_by_root.insert(root, lead);
        }
        if let Some(group) = group {
            self.tree_groups_by_root.insert(root, group);
        }
        if let Some(state) = self.plugin_tree_by_root.get_mut(&root) {
            retain_saved(&mut state.selected, &mut state.group, exists);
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
        for (&folder, parent) in &self.folders {
            if parent.root_id() == root
                && parent.relative_path() != path
                && path.starts_with(parent.relative_path())
            {
                self.expanded.insert(folder);
            }
        }
        if self.active_root == Some(root) {
            self.plugin_selection.single(id);
        } else {
            self.inactive_plugins_selection
                .entry(root)
                .or_default()
                .single(id);
        }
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
        let active = self
            .active_file
            .and_then(|id| self.files.get(&id)?.source.clone());
        let mut fixed = 2048
            + self.tree_scroll_by_root.len() * ROOT_SCROLL_METADATA_COST
            + self.tab_metadata_cost()
            + active.as_ref().map_or(0, session_path_cost);
        let mut selected = None;
        let mut tree_selection_by_root = BTreeMap::new();
        let mut tree_groups_by_root = BTreeMap::new();
        let mut plugins_by_root = BTreeMap::new();
        // Активный корень получает бюджет первым.
        let roots = self.active_root.into_iter().chain(
            self.server_trees
                .iter()
                .map(|tree| tree.id)
                .filter(|root| Some(*root) != self.active_root),
        );
        for root in roots {
            for panel in [TreePanel::Files, TreePanel::Plugins] {
                if fixed + ROOT_SCROLL_METADATA_COST > PROJECT_STATE_BUDGET {
                    break;
                }
                fixed += ROOT_SCROLL_METADATA_COST;
                let state = self.plugin_tree_by_root.get(&root);
                let scroll = state.and_then(|s| s.scroll).map(to_saved_scroll);
                let active = Some(root) == self.active_root;
                let runtime = if active && self.root_health(root) != Some(RootHealth::Pending) {
                    Some(self.selection(panel))
                } else {
                    match panel {
                        TreePanel::Files => self.inactive_files_selection.get(&root),
                        TreePanel::Plugins => self.inactive_plugins_selection.get(&root),
                    }
                };
                let (lead, group) = if let Some(runtime) = runtime {
                    self.snapshot_selection(runtime, PROJECT_STATE_BUDGET - fixed)
                } else {
                    match panel {
                        TreePanel::Files => (
                            self.tree_selection_by_root.get(&root).cloned(),
                            self.tree_groups_by_root.get(&root).cloned(),
                        ),
                        TreePanel::Plugins => (
                            state.and_then(|s| s.selected.clone()),
                            state.and_then(|s| s.group.clone()),
                        ),
                    }
                };
                let cost = lead.as_ref().map_or(0, tree_selection_cost)
                    + group.as_ref().map_or(0, tree_group_cost);
                let (lead, group) = if fixed + cost > PROJECT_STATE_BUDGET {
                    (None, None)
                } else {
                    fixed += cost;
                    (lead, group)
                };
                match panel {
                    TreePanel::Files => {
                        if active {
                            selected = lead;
                        } else if let Some(lead) = lead {
                            tree_selection_by_root.insert(root, lead);
                        }
                        if let Some(group) = group {
                            tree_groups_by_root.insert(root, group);
                        }
                    }
                    TreePanel::Plugins if lead.is_some() || scroll.is_some() => {
                        plugins_by_root.insert(
                            root,
                            crate::domain::session::PluginTreeState {
                                selected: lead,
                                group,
                                scroll,
                            },
                        );
                    }
                    TreePanel::Plugins => {}
                }
            }
        }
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
                        background: self.background_files.contains(&id),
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
            tree_groups_by_root,
            plugins_by_root,
            root_revisions: self
                .server_trees
                .iter()
                .map(|tree| (tree.id, tree.binding.revision()))
                .collect(),
            panels: Default::default(),
        })
    }

    fn indexed_session_files(&self) -> impl Iterator<Item = (FileId, &ProjectFileId)> {
        self.files
            .iter()
            .filter_map(|(&id, meta)| Some((id, meta.source.as_ref()?)))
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
        let mut ids = locate_session_files(paths.iter(), self.indexed_session_files());
        for path in paths {
            let existing = ids.get(path).copied().flatten();
            if existing.is_some_and(|id| self.has_preview(id)) {
                continue;
            }
            let Some(id) = existing.or_else(|| self.register_recovery_file(path)) else {
                skipped = true;
                continue;
            };
            let background = self.background_files.contains(&id)
                || (!self.open_files.contains(&id)
                    && crate::configuration::ConfigurationFile::for_path(path.relative_path())
                        .is_some());
            if !self.defer_tab(id, true) {
                if existing.is_none() {
                    self.retained_files.remove(&id);
                    self.files.remove(&id);
                }
                skipped = true;
                continue;
            }
            if existing.is_none() {
                ids.insert(path, Some(id));
            }
            if background {
                self.background_files.insert(id);
            }
            match read(path) {
                Ok(Some(document)) => {
                    let inserted = if background {
                        self.insert_configuration_document(id, document)
                    } else {
                        self.insert_loaded(id, document)
                    };
                    if !inserted {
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
        self.set_active(selected.or(self.active_file).or_else(|| {
            self.open_files
                .iter()
                .copied()
                .find(|id| !self.background_files.contains(id))
        }));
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
        self.tree_selection.clear();
        self.plugin_selection.clear();
        self.inactive_files_selection.clear();
        self.inactive_plugins_selection.clear();

        // Сопоставляем лишь сохранённые ссылки, а не строим второй индекс 60k файлов.
        let ids = locate_session_files(
            state
                .tabs
                .iter()
                .take(MAX_TABS)
                .map(|tab| &tab.file)
                .filter(|file| current.contains(&file.root_id())),
            self.indexed_session_files(),
        );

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
        self.tree_groups_by_root = state
            .tree_groups_by_root
            .iter()
            .filter(|(root, _)| current.contains(root))
            .map(|(&root, group)| (root, group.clone()))
            .collect();
        self.plugin_tree_by_root = state
            .plugins_by_root
            .iter()
            .filter(|(root, _)| current.contains(root))
            .map(|(&root, saved)| {
                (
                    root,
                    PluginTreeState {
                        selected: saved.selected.clone(),
                        group: saved.group.clone(),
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
            let Some(id) = ids.get(&tab.file).copied().flatten() else {
                skipped = true;
                continue;
            };
            if !self.defer_tab(id, false) {
                skipped = true;
                continue;
            }
            if tab.background {
                self.background_files.insert(id);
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
            .and_then(|path| ids.get(path).copied().flatten())
            .filter(|file| self.open_files.contains(file) && !self.background_files.contains(file))
            .or_else(|| {
                self.open_files
                    .iter()
                    .copied()
                    .find(|id| !self.background_files.contains(id))
            });
        // Сессия не сериализует MRU; остальные восстановленные вкладки
        // всё равно доступны из переключателя без немедленного чтения.
        self.recent_files = self
            .open_files
            .iter()
            .rev()
            .filter(|id| !self.background_files.contains(id))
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

fn retain_saved(
    lead: &mut Option<TreeSelection>,
    group: &mut Option<TreeSelectionGroup>,
    valid: impl Fn(&TreeSelection) -> bool,
) {
    if lead.as_ref().is_some_and(|entry| !valid(entry)) {
        *lead = None;
    }
    if let Some(group) = group.as_mut() {
        group.members.retain(valid);
        if lead.is_none() {
            *lead = group.members.first().cloned();
        }
        if !group.members.contains(&group.anchor)
            && let Some(lead) = lead.as_ref()
        {
            group.anchor = lead.clone();
        }
    }
    if group.as_ref().is_some_and(|g| g.members.len() < 2) {
        *group = None;
    }
}

pub fn tree_group_cost(group: &TreeSelectionGroup) -> usize {
    128 + tree_selection_cost(&group.anchor)
        + group.members.iter().map(tree_selection_cost).sum::<usize>()
}

#[cfg(test)]
mod lookup_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn recovery_lookup_scans_sixty_thousand_entries_at_most_once_for_thirty_two_paths() {
        let root = serde_json::from_str("1").unwrap();
        let other = serde_json::from_str("2").unwrap();
        let file =
            |root, index| ProjectFileId::new(root, format!("plugins/demo/{index}.yml").into());
        let index: Vec<_> = (0..60_000).map(|id| file(root, id)).collect();
        let visits = Cell::new(0);
        let indexed = || {
            index.iter().enumerate().map(|(i, path)| {
                visits.set(visits.get() + 1);
                (FileId::Live(i as u32), path)
            })
        };
        let mut wanted: Vec<_> = (0..31).map(|id| file(root, id * 1_900)).collect();
        wanted.push(file(other, 0));
        let found = locate_session_files(wanted.iter(), indexed());
        assert_eq!(found.len(), wanted.len());
        assert_eq!(visits.get(), index.len());
        for (i, request) in wanted[..31].iter().enumerate() {
            assert_eq!(found[request], Some(FileId::Live(i as u32 * 1_900)));
        }
        assert_eq!(
            found[&wanted[31]], None,
            "тот же путь другой сборки не подходит"
        );

        visits.set(0);
        assert!(locate_session_files(std::iter::empty(), indexed()).is_empty());
        assert_eq!(visits.get(), 0);
        let duplicate = [&index[2], &index[2]];
        let found = locate_session_files(duplicate.into_iter(), indexed());
        assert_eq!(found.len(), 1);
        assert_eq!(found[&index[2]], Some(FileId::Live(2)));
        assert_eq!(visits.get(), 3);
    }
}
