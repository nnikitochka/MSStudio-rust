use std::{
    collections::HashMap,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::domain::{
    project_files::{FileKind as DiskKind, NodeKind, ProjectNode, ProjectTree, ScanIssueKind},
    projects::{Project, ProjectError, RootBinding, ServerRoot, ServerRootId},
};

use super::*;

#[derive(Default)]
struct TreeIndex {
    files: HashMap<ProjectFileId, FileId>,
    folders: HashMap<ProjectFileId, FolderId>,
    hocon: Vec<FileId>,
    scripts: Vec<FileId>,
}

impl Workspace {
    /// Освобождает чистые снимки изменённых файлов,
    /// сохраняя сами вкладки и несохранённые данные пользователя.
    pub(crate) fn refresh_imported_files(&mut self, imported: &[ProjectFileId]) {
        let imported: HashSet<_> = imported.iter().collect();
        let files: Vec<_> = self
            .files
            .iter()
            .filter_map(|(&id, meta)| imported.contains(meta.source.as_ref()?).then_some(id))
            .collect();
        for id in files {
            if self.tab_has_pending_data(id) {
                continue;
            }
            self.previews.remove(&id);
            self.images.remove(&id);
            self.nbts.remove(&id);
            self.large_texts.remove(&id);
            self.forget_edit(id);
            self.cache.forget(id);
            if self.open_files.contains(&id) {
                self.defer_tab(id, false);
            }
        }
    }

    pub(crate) fn pending_sources(&self) -> Vec<ProjectFileId> {
        self.open_files
            .iter()
            .filter(|&&id| self.tab_has_pending_data(id))
            .filter_map(|id| self.files.get(id)?.source.clone())
            .collect()
    }

    pub(crate) fn file_alias_candidates(
        &self,
        source: &ProjectFileId,
    ) -> Option<Vec<ProjectFileId>> {
        self.file_alias_candidates_for(source, None)
    }

    pub(crate) fn file_alias_candidates_for(
        &self,
        source: &ProjectFileId,
        destination: Option<&ProjectFileId>,
    ) -> Option<Vec<ProjectFileId>> {
        let mut candidates = HashSet::new();
        for meta in self.files.values() {
            if let Some(candidate) = meta.source.as_ref()
                && (candidate.relative_path().file_name() == source.relative_path().file_name()
                    || destination.is_some_and(|dest| {
                        candidate.relative_path().file_name() == dest.relative_path().file_name()
                    }))
            {
                candidates.insert(candidate.clone());
                if candidates.len() > crate::domain::projects::MAX_DELETE_ALIAS_CANDIDATES {
                    return None;
                }
            }
        }
        Some(candidates.into_iter().collect())
    }

    /// Малый индекс известных конфигов из настоящего дерева, не
    /// из retained/recovery ID. Чтение формы не обходит весь проект.
    pub(crate) fn configuration_files(
        &self,
        root: ServerRootId,
    ) -> [Option<FileId>; crate::configuration::ConfigurationFile::ALL.len()] {
        self.server_trees
            .iter()
            .find(|tree| tree.id == root && !tree.health.unavailable())
            .map_or(
                [None; crate::configuration::ConfigurationFile::ALL.len()],
                |tree| tree.configuration_files,
            )
    }

    pub(crate) fn tree_entry(
        &self,
        node: TreeId,
    ) -> Option<(&ProjectFileId, crate::domain::projects::EntryKind)> {
        use crate::domain::projects::EntryKind;
        match node {
            TreeId::File(id) => Some((self.files.get(&id)?.source.as_ref()?, EntryKind::File)),
            TreeId::Folder(id) => Some((self.folders.get(&id)?, EntryKind::Directory)),
        }
    }

    /// Один проход по индексу для всех имён операции, включая папки и
    /// известные сохранённые ссылки на отсутствующий дочерний путь.
    pub(crate) fn batch_alias_candidates<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a ProjectFileId>,
    ) -> Option<Vec<ProjectFileId>> {
        let names: HashSet<_> = paths
            .into_iter()
            .filter_map(|path| path.relative_path().file_name())
            .collect();
        let mut candidates = HashSet::new();
        for source in self
            .files
            .values()
            .filter_map(|meta| meta.source.as_ref())
            .chain(self.folders.values())
        {
            for path in source.relative_path().ancestors() {
                if path.file_name().is_some_and(|name| {
                    names.contains(name)
                        || (cfg!(windows)
                            && names.iter().any(|candidate| {
                                crate::domain::projects::same_entry_name(name, candidate)
                            }))
                }) {
                    candidates.insert(ProjectFileId::new(source.root_id(), path.to_path_buf()));
                    if candidates.len() > crate::domain::projects::MAX_DELETE_ALIAS_CANDIDATES {
                        return None;
                    }
                }
            }
        }
        Some(candidates.into_iter().collect())
    }

    /// Возможные алиасы префиксов старого/нового имени, в том числе
    /// известный retained-файл под отсутствующей папкой назначения.
    pub(crate) fn name_prefix_candidates(
        &self,
        old: Option<&std::ffi::OsStr>,
        new: &std::ffi::OsStr,
    ) -> Option<Vec<ProjectFileId>> {
        let mut candidates = HashSet::new();
        for source in self
            .files
            .values()
            .filter_map(|meta| meta.source.as_ref())
            .chain(self.folders.values())
        {
            for path in source.relative_path().ancestors() {
                if path
                    .file_name()
                    .is_some_and(|name| Some(name) == old || name == new)
                {
                    candidates.insert(ProjectFileId::new(source.root_id(), path.to_path_buf()));
                    if candidates.len() > crate::domain::projects::MAX_DELETE_ALIAS_CANDIDATES {
                        return None;
                    }
                }
            }
        }
        Some(candidates.into_iter().collect())
    }

    pub(crate) fn refresh_name_prefixes(&mut self, prefixes: &[ProjectFileId]) {
        let sources: Vec<_> = self
            .files
            .values()
            .filter_map(|meta| meta.source.as_ref())
            .filter(|file| {
                prefixes.iter().any(|prefix| {
                    file.root_id() == prefix.root_id()
                        && file.relative_path().starts_with(prefix.relative_path())
                })
            })
            .cloned()
            .collect();
        self.refresh_imported_files(&sources);
    }

    pub(crate) fn sources_have_pending_data(&self, sources: &[ProjectFileId]) -> bool {
        self.open_files.iter().any(|id| {
            self.files
                .get(id)
                .and_then(|meta| meta.source.as_ref())
                .is_some_and(|source| sources.contains(source))
                && self.tab_has_pending_data(*id)
        })
    }

    /// После подтверждённого переноса физический путь перестаёт быть
    /// индексированным, даже если последующий scan завершился ошибкой или
    /// имя занял новый файл. Его старый FileId/кеш не переезжают в новый inode.
    pub(crate) fn remove_deleted_sources(&mut self, sources: &[ProjectFileId]) {
        self.invalidate_tree_selections(|source| sources.contains(source));
        let ids: HashSet<_> = self
            .files
            .iter()
            .filter_map(|(&id, meta)| sources.contains(meta.source.as_ref()?).then_some(id))
            .collect();
        let open: Vec<_> = self
            .open_files
            .iter()
            .copied()
            .filter(|id| ids.contains(id))
            .collect();
        for id in open {
            if self.tab_has_pending_data(id) {
                self.retained_files.insert(id);
            } else {
                self.close(id);
            }
        }
        for &id in &ids {
            if self.tab_has_pending_data(id) {
                continue;
            }
            self.retained_files.remove(&id);
            self.files.remove(&id);
            self.previews.remove(&id);
            self.images.remove(&id);
            self.nbts.remove(&id);
            self.large_texts.remove(&id);
            self.forget_edit(id);
            self.carets.remove(&id);
            self.cache.forget(id);
        }
        self.file_order.retain(|id| !ids.contains(id));
        self.recent_files.retain(|id| !ids.contains(id));
        self.tree_selection
            .retain(|node| !matches!(node, TreeId::File(id) if ids.contains(&id)));
        self.plugin_selection
            .retain(|node| !matches!(node, TreeId::File(id) if ids.contains(&id)));
        for set in self
            .inactive_files_selection
            .values_mut()
            .chain(self.inactive_plugins_selection.values_mut())
        {
            set.retain(|node| !matches!(node, TreeId::File(id) if ids.contains(&id)));
        }
        for root in &mut self.server_trees {
            for file in &mut root.configuration_files {
                if file.is_some_and(|id| ids.contains(&id)) {
                    *file = None;
                }
            }
            self.indexed_nodes = self
                .indexed_nodes
                .saturating_sub(prune_files(&mut root.nodes, &ids));
        }
    }

    /// Переносится только ссылка чистой вкладки, а не содержимое/история.
    /// Устаревший FileId назначения также не может пережить замену имени.
    pub(crate) fn apply_moved_file(
        &mut self,
        destination: &ProjectFileId,
        aliases: &crate::domain::projects::MovedFile,
        trees: &[(ServerRootId, Result<ProjectTree, ProjectError>)],
        panel: TreePanel,
    ) -> bool {
        let old_order = self.open_files.clone();
        let old_background = self.background_files.clone();
        let old_active = self.active_file;
        let old_source_tabs: HashSet<_> = old_order
            .iter()
            .copied()
            .filter(|id| {
                !self.tab_has_pending_data(*id)
                    && self
                        .files
                        .get(id)
                        .and_then(|meta| meta.source.as_ref())
                        .is_some_and(|source| aliases.source_aliases.contains(source))
            })
            .collect();
        let mut obsolete = aliases.source_aliases.clone();
        obsolete.extend(aliases.destination_aliases.iter().cloned());
        self.remove_deleted_sources(&obsolete);
        for (root, tree) in trees {
            self.replace_root_snapshot(*root, tree.as_ref().map(Some).map_err(|err| *err));
        }
        // Даже при лимите сканера можно оставить лёгкую ссылку на известное
        // новое имя. Она прочитается заново и покажет ошибку при его исчезновении.
        let indexed = self
            .file_order
            .iter()
            .copied()
            .find(|id| self.files.get(id).and_then(|m| m.source.as_ref()) == Some(destination));
        let new_id = if old_source_tabs.is_empty() {
            indexed
        } else {
            indexed
                .or_else(|| self.register_recovery_file(destination))
                .and_then(|id| {
                    if self.defer_tab(id, false) {
                        Some(id)
                    } else {
                        if indexed.is_none() {
                            self.retained_files.remove(&id);
                            self.files.remove(&id);
                        }
                        None
                    }
                })
        };
        if let Some(new_id) = new_id {
            if !old_source_tabs.is_empty() {
                if old_source_tabs.iter().all(|id| old_background.contains(id)) {
                    self.background_files.insert(new_id);
                }
                let mut order = Vec::new();
                for id in old_order {
                    let mapped = if old_source_tabs.contains(&id) {
                        new_id
                    } else {
                        id
                    };
                    if self.open_files.contains(&mapped) && !order.contains(&mapped) {
                        order.push(mapped);
                    }
                }
                self.open_files = order;
                if old_active.is_some_and(|id| old_source_tabs.contains(&id)) {
                    self.set_active(Some(new_id));
                } else if old_active.is_some_and(|id| self.open_files.contains(&id)) {
                    self.set_active(old_active);
                }
            }
            if indexed.is_some() {
                self.reveal_tree_file(destination, new_id, panel);
            }
        }
        indexed.is_some() && (old_source_tabs.is_empty() || new_id.is_some())
    }

    /// Инвалидируем оба префикса, включая старые FileId/FolderId
    /// назначения. Переносим только ссылки чистых открытых дочерних файлов
    /// на новую привязку, без текста, каретки или истории правок.
    pub(crate) fn apply_named_prefixes(
        &mut self,
        destination: &ProjectFileId,
        aliases: &[crate::domain::projects::PrefixChange],
        trees: &[(ServerRootId, Result<ProjectTree, ProjectError>)],
        panel: TreePanel,
    ) -> bool {
        self.apply_batch_prefixes(
            aliases,
            &[],
            std::slice::from_ref(destination),
            trees,
            panel,
            false,
        )
    }

    pub(crate) fn apply_batch_prefixes(
        &mut self,
        aliases: &[crate::domain::projects::PrefixChange],
        invalidated: &[ProjectFileId],
        destinations: &[ProjectFileId],
        trees: &[(ServerRootId, Result<ProjectTree, ProjectError>)],
        panel: TreePanel,
        include_exact: bool,
    ) -> bool {
        let under = |file: &ProjectFileId, prefix: &ProjectFileId| {
            file.root_id() == prefix.root_id()
                && file.relative_path().starts_with(prefix.relative_path())
        };
        let affected = |file: &ProjectFileId| {
            invalidated.iter().any(|prefix| under(file, prefix))
                || aliases.iter().any(|alias| {
                    alias.source.as_ref().is_some_and(|old| under(file, old))
                        || under(file, &alias.destination)
                })
        };
        // Запоминаем раскрытые папки по опубликованным префиксам до
        // удаления старых runtime ID, без обхода файловой системы.
        let moved_expansions: Vec<_> = self
            .expanded
            .iter()
            .filter_map(|id| self.folders.get(id))
            .filter_map(|file| {
                aliases.iter().find_map(|alias| {
                    let old = alias.source.as_ref()?;
                    if file.root_id() != old.root_id() {
                        return None;
                    }
                    let suffix = file
                        .relative_path()
                        .strip_prefix(old.relative_path())
                        .ok()?;
                    Some(ProjectFileId::new(
                        alias.destination.root_id(),
                        if suffix.as_os_str().is_empty() {
                            alias.destination.relative_path().to_path_buf()
                        } else {
                            alias.destination.relative_path().join(suffix)
                        },
                    ))
                })
            })
            .collect();
        self.pending_expanded.retain(|source| !affected(source));
        self.invalidate_tree_selections(affected);
        let old_order = self.open_files.clone();
        let old_background = self.background_files.clone();
        let old_active = self.active_file;
        let mut retarget = Vec::new();
        for id in &old_order {
            let Some(file) = self.files.get(id).and_then(|meta| meta.source.as_ref()) else {
                continue;
            };
            if self.tab_has_pending_data(*id) {
                continue;
            }
            for alias in aliases {
                if let Some(old) = &alias.source
                    && file.root_id() == old.root_id()
                    && let Ok(suffix) = file.relative_path().strip_prefix(old.relative_path())
                    && (include_exact || !suffix.as_os_str().is_empty())
                {
                    retarget.push((
                        *id,
                        ProjectFileId::new(
                            alias.destination.root_id(),
                            if suffix.as_os_str().is_empty() {
                                alias.destination.relative_path().to_path_buf()
                            } else {
                                alias.destination.relative_path().join(suffix)
                            },
                        ),
                    ));
                    break;
                }
            }
        }
        let obsolete: Vec<_> = self
            .files
            .values()
            .filter_map(|meta| meta.source.as_ref())
            .filter(|source| affected(source))
            .cloned()
            .collect();
        self.remove_deleted_sources(&obsolete);
        let folders: HashSet<_> = self
            .folders
            .iter()
            .filter_map(|(&id, source)| affected(source).then_some(id))
            .collect();
        self.folders.retain(|id, _| !folders.contains(id));
        self.expanded.retain(|id| !folders.contains(id));
        self.tree_selection
            .retain(|node| !matches!(node, TreeId::Folder(id) if folders.contains(&id)));
        self.plugin_selection
            .retain(|node| !matches!(node, TreeId::Folder(id) if folders.contains(&id)));
        for set in self
            .inactive_files_selection
            .values_mut()
            .chain(self.inactive_plugins_selection.values_mut())
        {
            set.retain(|node| !matches!(node, TreeId::Folder(id) if folders.contains(&id)));
        }
        for root in &mut self.server_trees {
            self.indexed_nodes = self
                .indexed_nodes
                .saturating_sub(prune_folders(&mut root.nodes, &folders));
        }
        for (root, tree) in trees {
            self.replace_root_snapshot(*root, tree.as_ref().map(Some).map_err(|error| *error));
        }
        let expanded: HashSet<_> = moved_expansions.iter().collect();
        for (&id, path) in &self.folders {
            if expanded.contains(path) {
                self.expanded.insert(id);
            }
        }
        let mut remapped = HashMap::new();
        let mut complete = true;
        for (old, source) in retarget {
            let indexed = self.file_order.iter().copied().find(|id| {
                self.files.get(id).and_then(|meta| meta.source.as_ref()) == Some(&source)
            });
            let new = indexed.or_else(|| self.register_recovery_file(&source));
            match new {
                Some(id) if self.open_files.contains(&id) || self.defer_tab(id, false) => {
                    remapped.insert(old, id);
                }
                Some(id) => {
                    complete = false;
                    if indexed.is_none() {
                        self.retained_files.remove(&id);
                        self.files.remove(&id);
                    }
                }
                None => complete = false,
            }
        }
        for &new in remapped.values() {
            if remapped
                .iter()
                .filter(|(_, mapped)| **mapped == new)
                .all(|(old, _)| old_background.contains(old))
            {
                self.background_files.insert(new);
            } else {
                self.background_files.remove(&new);
            }
        }
        let mut order = Vec::new();
        for id in old_order {
            let id = remapped.get(&id).copied().unwrap_or(id);
            if self.open_files.contains(&id) && !order.contains(&id) {
                order.push(id);
            }
        }
        self.open_files = order;
        if let Some(id) = old_active
            .map(|old| remapped.get(&old).copied().unwrap_or(old))
            .filter(|id| self.open_files.contains(id))
        {
            self.set_active(Some(id));
        }
        // Обновляем результат единственным состоянием выбора. Все reveal
        // выполняются до следующего кадра, прокрутка следует только к lead.
        let mut visible_destinations = Vec::new();
        let destination_root = destinations.first().map(ProjectFileId::root_id);
        for destination in destinations {
            complete &= self.reveal_named_entry(destination, panel);
            if Some(destination.root_id()) != destination_root {
                continue;
            }
            let file = self.file_order.iter().copied().find(|id| {
                self.files.get(id).and_then(|meta| meta.source.as_ref()) == Some(destination)
            });
            let folder = self
                .folders
                .iter()
                .find_map(|(&id, source)| (source == destination).then_some(id));
            let id = file.map(TreeId::File).or(folder.map(TreeId::Folder));
            if let Some(id) = id {
                let shown = panel == TreePanel::Files
                    || (destination.relative_path().starts_with("plugins")
                        && destination.relative_path().components().count()
                            >= if file.is_some() { 3 } else { 2 });
                if shown {
                    visible_destinations.push(id);
                }
            }
        }
        if include_exact
            && let Some(root) = destination_root
            && let Some(&first) = visible_destinations.first()
        {
            let selection = match (panel, self.active_root == Some(root)) {
                (TreePanel::Files, true) => &mut self.tree_selection,
                (TreePanel::Plugins, true) => &mut self.plugin_selection,
                (TreePanel::Files, false) => self.inactive_files_selection.entry(root).or_default(),
                (TreePanel::Plugins, false) => {
                    self.inactive_plugins_selection.entry(root).or_default()
                }
            };
            selection.restore(visible_destinations, Some(first), Some(first));
        }
        complete
    }

    pub(crate) fn reveal_tree_file(
        &mut self,
        destination: &ProjectFileId,
        file: FileId,
        panel: TreePanel,
    ) {
        match panel {
            TreePanel::Files => {
                self.reveal_file(file);
            }
            TreePanel::Plugins => self.reveal_plugin_entry(destination, TreeId::File(file)),
        }
    }

    pub(crate) fn reveal_named_entry(
        &mut self,
        destination: &ProjectFileId,
        panel: TreePanel,
    ) -> bool {
        if let Some(file) = self.file_order.iter().copied().find(|id| {
            self.files.get(id).and_then(|meta| meta.source.as_ref()) == Some(destination)
        }) {
            self.reveal_tree_file(destination, file, panel);
            return true;
        }
        let Some(folder) = self
            .folders
            .iter()
            .find_map(|(&id, source)| (source == destination).then_some(id))
        else {
            return false;
        };
        if panel == TreePanel::Plugins {
            self.reveal_plugin_entry(destination, TreeId::Folder(folder));
            return true;
        }
        if self.select_root(destination.root_id()) {
            self.restore_tree_scroll = Some(TreeScrollRestore::RootSwitch);
        }
        for (&id, source) in &self.folders {
            if source.root_id() == destination.root_id()
                && id != folder
                && destination
                    .relative_path()
                    .starts_with(source.relative_path())
            {
                self.expanded.insert(id);
            }
        }
        self.tree_selection.single(TreeId::Folder(folder));
        true
    }

    /// При неполном откате затронутые имена неизвестны. Перечитываем
    /// только чистые редакторские снимки корня; черновики не трогаем.
    pub(crate) fn refresh_import_root(&mut self, root: crate::domain::projects::ServerRootId) {
        let sources: Vec<_> = self
            .open_files
            .iter()
            .filter_map(|id| self.files.get(id)?.source.as_ref())
            .filter(|source| source.root_id() == root)
            .cloned()
            .collect();
        self.refresh_imported_files(&sources);
    }

    pub fn for_project(project: &Project) -> Self {
        static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);
        Self {
            epoch: NEXT_EPOCH.fetch_add(1, Ordering::Relaxed),
            project: Some(project.id()),
            project_name: Some(project.name().into()),
            next_id: 1,
            ..Self::default()
        }
    }

    /// Корень относится к именованной ссылке проекта; весь набор файлов здесь —
    /// метаданные. Даже неизвестные типы остаются видимы без чтения содержимого.
    pub(crate) fn root_binding(&self, id: ServerRootId) -> Option<&RootBinding> {
        self.server_trees
            .iter()
            .find(|tree| tree.id == id)
            .map(|tree| &tree.binding)
    }

    pub(crate) fn root_health(&self, id: ServerRootId) -> Option<RootHealth> {
        self.server_trees
            .iter()
            .find(|tree| tree.id == id)
            .map(|tree| tree.health)
    }

    pub(crate) fn root_pending_data(&self, root: ServerRootId) -> bool {
        self.files.iter().any(|(&id, meta)| {
            meta.source.as_ref().is_some_and(|s| s.root_id() == root)
                && self.tab_has_pending_data(id)
        })
    }

    pub(crate) fn apply_root_failure(&mut self, root: ServerRootId, error: ProjectError) -> bool {
        let ProjectError::RootUnavailable(kind) = error else {
            return false;
        };
        self.refresh_import_root(root);
        self.replace_root_snapshot(root, Err(ProjectError::Io(kind)))
    }

    pub(crate) fn apply_file_root_failure(
        &mut self,
        file: FileId,
        error: crate::domain::image_preview::ImagePreviewError,
    ) -> bool {
        let crate::domain::image_preview::ImagePreviewError::Project(error) = error else {
            return false;
        };
        let Some(root) = self
            .files
            .get(&file)
            .and_then(|meta| meta.source.as_ref())
            .map(ProjectFileId::root_id)
        else {
            return false;
        };
        self.apply_root_failure(root, error)
    }

    /// После подтверждённой смены привязки закрываем только чистые вкладки
    /// этой сборки. Новый путь никогда не получает прежние буферы/undo/ID.
    pub(crate) fn remove_root(&mut self, root: ServerRootId) -> Option<usize> {
        if self.root_pending_data(root) {
            return None;
        }
        let index = self.server_trees.iter().position(|tree| tree.id == root)?;
        let old = self.server_trees.remove(index);
        self.indexed_nodes = self.indexed_nodes.saturating_sub(count_nodes(&old.nodes));
        if old.health.incomplete() {
            self.partial_roots -= 1;
        }
        let files: HashSet<_> = self
            .files
            .iter()
            .filter_map(|(&id, meta)| (meta.source.as_ref()?.root_id() == root).then_some(id))
            .collect();
        let open: Vec<_> = self
            .open_files
            .iter()
            .copied()
            .filter(|id| files.contains(id))
            .collect();
        for id in open {
            self.close(id);
        }
        for &id in &files {
            self.retained_files.remove(&id);
            self.files.remove(&id);
            self.previews.remove(&id);
            self.images.remove(&id);
            self.nbts.remove(&id);
            self.large_texts.remove(&id);
            self.forget_edit(id);
            self.carets.remove(&id);
            self.cache.forget(id);
        }
        self.file_order.retain(|id| !files.contains(id));
        self.recent_files.retain(|id| !files.contains(id));
        self.folders.retain(|id, source| {
            if source.root_id() == root {
                self.expanded.remove(id);
                false
            } else {
                true
            }
        });
        self.pending_expanded
            .retain(|source| source.root_id() != root);
        self.tree_scroll_by_root.remove(&root);
        self.clear_tree_root_state(root);
        if self.active_root == Some(root) {
            self.active_root = None;
            self.tree_selection.clear();
            self.plugin_selection.clear();
            self.restore_tree_scroll = None;
            self.restore_plugin_scroll = false;
            if let Some(neighbor) = self
                .server_trees
                .get(index.min(self.server_trees.len().saturating_sub(1)))
            {
                self.select_root(neighbor.id);
            }
        }
        Some(index)
    }

    pub(crate) fn relink_root(
        &mut self,
        root: &ServerRoot,
        tree: Result<Option<&ProjectTree>, ProjectError>,
    ) -> bool {
        let active = self.active_root == Some(root.id());
        let Some(index) = self.remove_root(root.id()) else {
            return false;
        };
        self.append_root(root, tree, active);
        let new = self.server_trees.pop().expect("new root");
        self.server_trees.insert(index, new);
        self.file_order.clear();
        for root in &self.server_trees {
            collect_files(&root.nodes, &mut self.file_order);
        }
        true
    }

    pub(crate) fn append_pending_root(
        &mut self,
        root: &ServerRoot,
        check: Result<(), ProjectError>,
    ) {
        if let Err(error) = check {
            self.append_root(root, Err(error), false);
            return;
        }
        if self.server_trees.iter().any(|tree| tree.id == root.id()) {
            return;
        }
        self.server_trees.push(ServerTree {
            id: root.id(),
            name: root.name().into(),
            nodes: Vec::new(),
            hocon: Default::default(),
            scripts: None,
            configuration_files: [None; crate::configuration::ConfigurationFile::ALL.len()],
            health: RootHealth::Pending,
            binding: root.binding(),
        });
        if self.active_root.is_none() {
            self.select_root(root.id());
        }
    }

    /// Сканируем нужные корни в порядке приоритета, но плашки и поиск
    /// сохраняют порядок зарегистрированных сборок.
    pub(crate) fn order_roots(&mut self, project: &Project) {
        self.server_trees
            .sort_by_key(|tree| project.roots().iter().position(|root| root.id() == tree.id));
        self.reindex_files();
    }

    pub(crate) fn complete_pending_root(
        &mut self,
        root: ServerRootId,
        tree: Result<Option<&ProjectTree>, ProjectError>,
    ) -> bool {
        if self.root_health(root) != Some(RootHealth::Pending) {
            return false;
        }
        self.replace_root_snapshot(root, tree)
    }

    pub fn append_root(
        &mut self,
        root: &ServerRoot,
        tree: Result<Option<&ProjectTree>, ProjectError>,
        select: bool,
    ) {
        if self.server_trees.iter().any(|tree| tree.id == root.id()) {
            return;
        }
        let (tree, health) = scan_health(tree);
        let mut partial = health != RootHealth::Ready;
        let directory = vec![Arc::<str>::from(root.name())];
        let mut index = TreeIndex::default();
        let children = tree.map_or_else(Vec::new, |tree| {
            self.convert_nodes(
                root.id(),
                tree.entries(),
                &directory,
                &mut partial,
                &mut index,
            )
        });
        if partial {
            self.partial_roots += 1;
        }
        collect_files(&children, &mut self.file_order);
        let mut hocon = super::hocon_inventory::Inventory::default();
        self.hocon_index_pending |= hocon.set(index.hocon);
        let configuration_files = configuration_index(&children, &self.files, &self.folders);
        self.server_trees.push(ServerTree {
            id: root.id(),
            name: root.name().into(),
            nodes: children,
            hocon,
            scripts: language_inventory::from_files(index.scripts),
            configuration_files,
            health: if partial && health == RootHealth::Ready {
                RootHealth::Partial
            } else {
                health
            },
            binding: root.binding(),
        });
        if select || self.active_root.is_none() {
            self.select_root(root.id());
        }
    }

    pub(crate) fn replace_root(
        &mut self,
        root_id: crate::domain::projects::ServerRootId,
        tree: &ProjectTree,
    ) -> bool {
        self.replace_root_snapshot(root_id, Ok(Some(tree)))
    }

    pub(crate) fn replace_root_snapshot(
        &mut self,
        root_id: ServerRootId,
        tree: Result<Option<&ProjectTree>, ProjectError>,
    ) -> bool {
        let Some(index) = self.server_trees.iter().position(|tree| tree.id == root_id) else {
            return false;
        };
        let old_node_count = count_nodes(&self.server_trees[index].nodes);
        self.indexed_nodes = self.indexed_nodes.saturating_sub(old_node_count);
        let (tree, health) = scan_health(tree);
        let mut partial = health != RootHealth::Ready;
        let was_partial = self.server_trees[index].health.incomplete();
        let was_pending = self.server_trees[index].health == RootHealth::Pending;
        self.server_trees[index].nodes = self.reconcile_tree(
            root_id,
            self.server_trees[index].name.clone(),
            tree.map_or(&[], ProjectTree::entries),
            false,
            &mut partial,
        );
        self.reindex_files();
        self.server_trees[index].health = if partial && health == RootHealth::Ready {
            RootHealth::Partial
        } else {
            health
        };
        if partial && !was_partial {
            self.partial_roots += 1;
        } else if !partial && was_partial {
            self.partial_roots = self.partial_roots.saturating_sub(1);
        }
        if was_pending {
            for (&folder, path) in &self.folders {
                if path.root_id() == root_id && self.pending_expanded.contains(path) {
                    self.expanded.insert(folder);
                }
            }
            self.pending_expanded
                .retain(|path| path.root_id() != root_id);
        }
        if health.indexed() {
            self.revalidate_tree_root_state(root_id);
            self.restore_files_selection(root_id);
        }
        true
    }

    /// Автообновление всего зарегистрированного корня. Не переоткрываем
    /// документ и не сбрасываем выбранные/раскрытые неизменившиеся узлы.
    pub(crate) fn replace_live_snapshot(
        &mut self,
        root: ServerRootId,
        tree: Result<ProjectTree, ProjectError>,
    ) -> (bool, bool) {
        let Some(index) = self.server_trees.iter().position(|tree| tree.id == root) else {
            return (false, true);
        };
        let Ok(mut tree) = tree else {
            // Отказ открытия не доказывает исчезновение предыдущего дерева.
            return (false, true);
        };
        if !tree.preserve_unreadable(|path| {
            self.previous_children(&self.server_trees[index].nodes, path)
        }) {
            return (false, true);
        }
        let mut partial = tree.is_partial();
        let same = self.same_tree(&self.server_trees[index].nodes, tree.entries());
        let was_partial = self.server_trees[index].health.incomplete();
        if !same {
            self.indexed_nodes = self
                .indexed_nodes
                .saturating_sub(count_nodes(&self.server_trees[index].nodes));
            self.server_trees[index].nodes = self.reconcile_tree(
                root,
                self.server_trees[index].name.clone(),
                tree.entries(),
                true,
                &mut partial,
            );
            self.reindex_files();
        }
        let health = if partial {
            RootHealth::Partial
        } else {
            RootHealth::Ready
        };
        let health_changed = self.server_trees[index].health != health;
        self.server_trees[index].health = health;
        if !same {
            self.revalidate_tree_root_state(root);
        }
        if partial && !was_partial {
            self.partial_roots += 1;
        } else if !partial && was_partial {
            self.partial_roots = self.partial_roots.saturating_sub(1);
        }
        (!same || health_changed, partial)
    }

    fn previous_children(&self, nodes: &[Node], path: &Path) -> Option<Vec<ProjectNode>> {
        for node in nodes {
            let Node::Folder { children, .. } = node else {
                continue;
            };
            let relative = self.node_source(node)?.relative_path();
            if relative == path {
                return Some(
                    children
                        .iter()
                        .filter_map(|node| self.indexed_node(node))
                        .collect(),
                );
            }
            if path.starts_with(relative) {
                return self.previous_children(children, path);
            }
        }
        None
    }

    fn indexed_node(&self, node: &Node) -> Option<ProjectNode> {
        let relative = self.node_source(node)?.relative_path();
        let kind = match node {
            Node::Folder { children, .. } => NodeKind::Directory {
                children: children
                    .iter()
                    .filter_map(|node| self.indexed_node(node))
                    .collect(),
            },
            Node::File(_) => NodeKind::File(DiskKind::from_path(relative)),
        };
        Some(ProjectNode::from_indexed(relative.into(), kind))
    }

    fn node_source(&self, node: &Node) -> Option<&ProjectFileId> {
        match node {
            Node::File(id) => self.files.get(id)?.source.as_ref(),
            Node::Folder { id, .. } => self.folders.get(id),
        }
    }

    fn same_tree(&self, current: &[Node], fresh: &[ProjectNode]) -> bool {
        current.len() == fresh.len()
            && current.iter().zip(fresh).all(|(node, entry)| {
                self.node_source(node)
                    .is_some_and(|source| source.relative_path() == entry.relative_path())
                    && match (node, entry.kind()) {
                        (Node::Folder { children, .. }, NodeKind::Directory { children: next }) => {
                            self.same_tree(children, next)
                        }
                        (Node::File(_), NodeKind::File(_)) => true,
                        _ => false,
                    }
            })
    }

    fn reconcile_tree(
        &mut self,
        root_id: ServerRootId,
        root_name: Arc<str>,
        entries: &[ProjectNode],
        retain_open: bool,
        partial: &mut bool,
    ) -> Vec<Node> {
        let files_by_source: HashMap<_, _> = self
            .files
            .iter()
            .filter_map(|(&id, meta)| {
                let source = meta.source.as_ref()?;
                (source.root_id() == root_id).then(|| (source.clone(), id))
            })
            .collect();
        let folders_by_source: HashMap<_, _> = self
            .folders
            .iter()
            .filter(|(_, source)| source.root_id() == root_id)
            .map(|(&id, source)| (source.clone(), id))
            .collect();
        let mut index = TreeIndex {
            files: files_by_source,
            folders: folders_by_source,
            hocon: Vec::new(),
            scripts: Vec::new(),
        };
        let nodes = self.convert_nodes(root_id, entries, &[root_name], partial, &mut index);
        if let Some(tree) = self.server_trees.iter_mut().find(|tree| tree.id == root_id) {
            self.hocon_index_pending |= tree.hocon.set(index.hocon);
            language_inventory::replace(&mut tree.scripts, index.scripts);
        }
        let unavailable: HashSet<_> = index.files.into_values().collect();
        for &id in &unavailable {
            if self.tab_has_pending_data(id)
                || ((*partial || retain_open) && self.open_files.contains(&id))
            {
                self.retained_files.insert(id);
            } else {
                self.close(id);
                self.retained_files.remove(&id);
                self.files.remove(&id);
                self.previews.remove(&id);
                self.images.remove(&id);
                self.nbts.remove(&id);
                self.large_texts.remove(&id);
                self.forget_edit(id);
                self.carets.remove(&id);
                self.cache.forget(id);
            }
        }
        self.recent_files
            .retain(|id| !unavailable.contains(id) || retain_open && self.open_files.contains(id));
        // Папки не нужны отсутствующим вкладкам. Не накапливаем метаданные
        // прежних снимков даже при повторяющемся неполном сканировании.
        for id in index.folders.into_values() {
            self.folders.remove(&id);
            self.expanded.remove(&id);
        }
        let valid = |node| match node {
            TreeId::File(id) => !unavailable.contains(&id),
            TreeId::Folder(id) => self.folders.contains_key(&id),
        };
        self.tree_selection.retain(valid);
        self.plugin_selection.retain(valid);
        for set in self
            .inactive_files_selection
            .values_mut()
            .chain(self.inactive_plugins_selection.values_mut())
        {
            set.retain(valid);
        }
        nodes
    }

    fn reindex_files(&mut self) {
        self.file_order.clear();
        for root in &mut self.server_trees {
            collect_files(&root.nodes, &mut self.file_order);
            root.configuration_files = configuration_index(&root.nodes, &self.files, &self.folders);
        }
    }

    pub(crate) fn project_file_for_open(&mut self, source: &ProjectFileId) -> Option<FileId> {
        self.files
            .iter()
            .find_map(|(&id, meta)| (meta.source.as_ref() == Some(source)).then_some(id))
            .or_else(|| self.register_recovery_file(source))
    }

    pub(super) fn register_recovery_file(&mut self, source: &ProjectFileId) -> Option<FileId> {
        let path = source.relative_path();
        let kind = DiskKind::from_path(path);
        let name: Arc<str> = path.file_name()?.to_string_lossy().as_ref().into();
        let root = self
            .server_trees
            .iter()
            .find(|tree| tree.id == source.root_id())?;
        let mut directory = vec![root.name.clone()];
        if let Some(parent) = path.parent() {
            directory.extend(
                parent
                    .iter()
                    .map(|name| Arc::from(name.to_string_lossy().as_ref())),
            );
        }
        let id = FileId::Live(self.allocate_id());
        let (kind, language) = file_presentation(kind, path);
        // Только вкладка восстановления: не подмешиваем несуществующий файл
        // в дерево или индекс поиска по реальным серверным файлам.
        self.retained_files.insert(id);
        self.files.insert(
            id,
            FileMetadata {
                name,
                directory: directory.into(),
                kind,
                language,
                source: Some(source.clone()),
            },
        );
        Some(id)
    }

    pub(super) fn restore_text_metadata(&mut self, id: FileId) {
        let Some(meta) = self.files.get_mut(&id) else {
            return;
        };
        if let Some(source) = meta.source.as_ref() {
            let path = source.relative_path();
            (meta.kind, meta.language) = text_presentation(DiskKind::from_path(path), path);
        }
    }

    fn allocate_id(&mut self) -> u32 {
        // Домен ограничивает число корней (16) и объём снимков (20k на корень).
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn convert_nodes(
        &mut self,
        root_id: crate::domain::projects::ServerRootId,
        nodes: &[ProjectNode],
        directory: &[Arc<str>],
        partial: &mut bool,
        index: &mut TreeIndex,
    ) -> Vec<Node> {
        let mut result = Vec::new();
        // Непосредственные файлы одного каталога разделяют массив пути.
        // Не выделяем его, если в каталоге нет индексированных файлов.
        let mut shared_directory: Option<Arc<[Arc<str>]>> = None;
        for node in nodes {
            if !self.can_index_root() {
                *partial = true;
                break;
            }
            self.indexed_nodes += 1;
            let value = {
                let name: Arc<str> = node.name().to_string_lossy().as_ref().into();
                match node.kind() {
                    NodeKind::Directory { children } => {
                        let source = ProjectFileId::new(root_id, node.relative_path().into());
                        let id = index
                            .folders
                            .remove(&source)
                            .unwrap_or_else(|| FolderId::Live(self.allocate_id()));
                        self.folders.insert(id, source);
                        let mut path = directory.to_vec();
                        path.push(name.clone());
                        let children = self.convert_nodes(root_id, children, &path, partial, index);
                        Node::Folder {
                            id,
                            name,
                            kind: FolderKind::Directory,
                            children,
                        }
                    }
                    NodeKind::File(disk_kind) => {
                        let source = ProjectFileId::new(root_id, node.relative_path().into());
                        let id = index
                            .files
                            .remove(&source)
                            .unwrap_or_else(|| FileId::Live(self.allocate_id()));
                        if *disk_kind == DiskKind::Hocon {
                            index.hocon.push(id);
                        } else if crate::domain::projects::document_index::is_enabled_skript(
                            node.relative_path(),
                        ) && crate::extensions::languages::matching(node.relative_path())
                            .is_some_and(|provider| provider.supports_workspace())
                        {
                            index.scripts.push(id);
                        }
                        self.retained_files.remove(&id);
                        let (kind, language) = if self.nbts.contains_key(&id) {
                            (FileKind::Nbt, "NBT")
                        } else {
                            file_presentation(*disk_kind, node.relative_path())
                        };
                        self.files.insert(
                            id,
                            FileMetadata {
                                name,
                                directory: Arc::clone(
                                    shared_directory.get_or_insert_with(|| directory.into()),
                                ),
                                kind,
                                language,
                                // Логическая идентичность — ID именованного корня и исходный
                                // PathBuf; отброшенные при отображении OS-символы не влияют на чтение.
                                source: Some(source),
                            },
                        );
                        Node::File(id)
                    }
                }
            };
            result.push(value);
        }
        result
    }
}

// Пустой валидный каталог не равен отказу при открытии или чтении корня.
fn scan_health(
    tree: Result<Option<&ProjectTree>, ProjectError>,
) -> (Option<&ProjectTree>, RootHealth) {
    match tree {
        Err(ProjectError::Io(std::io::ErrorKind::NotFound)) => (None, RootHealth::Missing),
        Err(_) => (None, RootHealth::Inaccessible),
        Ok(None) => (None, RootHealth::Partial),
        Ok(Some(tree)) => {
            if tree.entries().is_empty()
                && tree.issues().iter().any(|issue| {
                    issue.relative_path.as_os_str().is_empty()
                        && matches!(issue.kind, ScanIssueKind::Io(_))
                })
            {
                (None, RootHealth::Inaccessible)
            } else {
                (
                    Some(tree),
                    if tree.is_partial() {
                        RootHealth::Partial
                    } else {
                        RootHealth::Ready
                    },
                )
            }
        }
    }
}

fn prune_files(nodes: &mut Vec<Node>, ids: &HashSet<FileId>) -> usize {
    let mut removed = 0;
    nodes.retain_mut(|node| match node {
        Node::File(id) if ids.contains(id) => {
            removed += 1;
            false
        }
        Node::Folder { children, .. } => {
            removed += prune_files(children, ids);
            true
        }
        _ => true,
    });
    removed
}

fn prune_folders(nodes: &mut Vec<Node>, ids: &HashSet<FolderId>) -> usize {
    let mut removed = 0;
    nodes.retain_mut(|node| match node {
        Node::Folder { id, children, .. } if ids.contains(id) => {
            removed += 1 + count_nodes(children);
            false
        }
        Node::Folder { children, .. } => {
            removed += prune_folders(children, ids);
            true
        }
        _ => true,
    });
    removed
}

fn configuration_index(
    nodes: &[Node],
    files: &HashMap<FileId, FileMetadata>,
    folders: &HashMap<FolderId, ProjectFileId>,
) -> [Option<FileId>; crate::configuration::ConfigurationFile::ALL.len()] {
    use crate::configuration::ConfigurationFile;
    let mut result = [None; ConfigurationFile::ALL.len()];
    let mut register = |id: FileId| {
        if let Some(kind) = files
            .get(&id)
            .and_then(|meta| meta.source.as_ref())
            .and_then(|source| ConfigurationFile::for_path(source.relative_path()))
        {
            result[kind as usize] = Some(id);
        }
    };
    for node in nodes {
        match node {
            Node::File(id) => register(*id),
            Node::Folder { id, children, .. }
                if folders
                    .get(id)
                    .is_some_and(|source| source.relative_path() == Path::new("config")) =>
            {
                for child in children {
                    if let Node::File(id) = child {
                        register(*id);
                    }
                }
            }
            Node::Folder { .. } => {}
        }
    }
    result
}

fn collect_files(nodes: &[Node], files: &mut Vec<FileId>) {
    for node in nodes {
        match node {
            Node::Folder { children, .. } => collect_files(children, files),
            Node::File(id) => files.push(*id),
        }
    }
}

fn count_nodes(nodes: &[Node]) -> usize {
    nodes
        .iter()
        .map(|node| match node {
            Node::Folder { children, .. } => 1 + count_nodes(children),
            Node::File(_) => 1,
        })
        .sum()
}

fn file_presentation(kind: DiskKind, relative: &Path) -> (FileKind, &'static str) {
    if crate::domain::nbt::explicit_path(relative) {
        return (FileKind::Nbt, "NBT");
    }
    if crate::domain::image_preview::is_image_path(relative) {
        return (FileKind::Image, "");
    }
    text_presentation(kind, relative)
}

fn text_presentation(kind: DiskKind, relative: &Path) -> (FileKind, &'static str) {
    match kind {
        DiskKind::Properties => (FileKind::Properties, "Properties"),
        DiskKind::Yaml => (FileKind::Yaml, "YAML"),
        DiskKind::Toml => (FileKind::Configuration, "TOML"),
        DiskKind::Json => (FileKind::Configuration, "JSON"),
        DiskKind::Xml => (FileKind::Configuration, "XML"),
        DiskKind::Json5 => (FileKind::Configuration, "JSON5"),
        DiskKind::Ini => (FileKind::Configuration, "INI"),
        DiskKind::Conf => (FileKind::Configuration, "CONF"),
        DiskKind::Hocon => (FileKind::Configuration, "HOCON"),
        DiskKind::Shell => (FileKind::Text, "SH"),
        DiskKind::Batch => (FileKind::Text, "BAT"),
        DiskKind::Text
            if relative
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md")) =>
        {
            (FileKind::Markdown, "Markdown")
        }
        DiskKind::Text => (FileKind::Text, "TXT"),
        DiskKind::Other => crate::extensions::languages::matching(relative)
            .map_or((FileKind::Other, ""), |provider| {
                (FileKind::Text, provider.name())
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::projects::ProjectRepository;
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    struct Area(PathBuf);
    impl Area {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            loop {
                let candidate = std::env::temp_dir().join(format!(
                    "msstudio-workspace-project-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed),
                ));
                match fs::create_dir(&candidate) {
                    Ok(()) => return Self(candidate),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(error) => panic!("{error}"),
                }
            }
        }
    }
    impl Drop for Area {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn pending_budget_and_missing_root_finish_without_false_partial_or_scroll_loss() {
        let area = Area::new();
        let path = area.0.join("server");
        fs::create_dir(&path).unwrap();
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "Server", &path).unwrap();
        let root = &project.roots()[0];
        let mut workspace = Workspace::for_project(&project);
        workspace.append_pending_root(root, Ok(()));
        assert!(workspace.has_pending_roots());
        assert_eq!(workspace.partial_roots(), 0);
        workspace.tree_scroll_by_root.insert(root.id(), [3, 64]);
        assert!(!workspace.set_tree_scroll(root.id(), 0, 0));
        assert_eq!(workspace.tree_scroll(), Some([3, 64]));
        workspace.indexed_nodes = MAX_INDEXED_NODES;
        assert!(!workspace.can_index_root());
        assert!(workspace.complete_pending_root(root.id(), Ok(None)));
        assert_eq!(workspace.root_health(root.id()), Some(RootHealth::Partial));
        assert!(!workspace.has_pending_roots());
        assert_eq!(workspace.partial_roots(), 1);
        assert!(workspace.remove_root(root.id()).is_some());
        assert_eq!(workspace.partial_roots(), 0);
        workspace.append_pending_root(root, Ok(()));
        assert!(workspace.complete_pending_root(
            root.id(),
            Err(ProjectError::Io(std::io::ErrorKind::NotFound))
        ));
        assert_eq!(workspace.root_health(root.id()), Some(RootHealth::Missing));
        assert!(!workspace.has_pending_roots());
        assert!(workspace.remove_root(root.id()).is_some());
        assert_eq!(workspace.partial_roots(), 0);
    }

    #[test]
    fn indexed_files_share_only_their_own_directory_path_and_release_old_snapshots() {
        let area = Area::new();
        let root_path = area.0.join("server");
        for directory in ["alpha/nested", "beta"] {
            fs::create_dir_all(root_path.join(directory)).unwrap();
        }
        for file in [
            "first.yml",
            "second.yml",
            "alpha/first.yml",
            "alpha/second.yml",
            "beta/first.yml",
            "beta/second.yml",
            "alpha/nested/third.yml",
        ] {
            fs::write(root_path.join(file), b"a: 1").unwrap();
        }
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let project = repo.create("Общие родительские пути").unwrap();
        let project = repo.add_root(&project.id(), "Server", &root_path).unwrap();
        let root = &project.roots()[0];
        let scan = || project.scan_root(&root.id()).unwrap();
        let mut workspace = Workspace::for_project(&project);
        workspace.append_root(root, Ok(Some(&scan())), true);

        let verify = |workspace: &Workspace| {
            let directory = |relative: &str| {
                &workspace
                    .files
                    .values()
                    .find(|meta| {
                        meta.source
                            .as_ref()
                            .is_some_and(|source| source.relative_path() == Path::new(relative))
                    })
                    .expect("индексированный файл")
                    .directory
            };
            let root = directory("first.yml");
            let alpha = directory("alpha/first.yml");
            let beta = directory("beta/first.yml");
            let nested = directory("alpha/nested/third.yml");
            assert!(Arc::ptr_eq(root, directory("second.yml")));
            assert!(Arc::ptr_eq(alpha, directory("alpha/second.yml")));
            assert!(Arc::ptr_eq(beta, directory("beta/second.yml")));
            assert!(!Arc::ptr_eq(root, alpha));
            assert!(!Arc::ptr_eq(alpha, beta));
            assert!(!Arc::ptr_eq(alpha, nested));
            assert_eq!(
                root.iter().map(|name| name.as_ref()).collect::<Vec<_>>(),
                ["Server"]
            );
            assert_eq!(
                alpha.iter().map(|name| name.as_ref()).collect::<Vec<_>>(),
                ["Server", "alpha"]
            );
            assert_eq!(
                beta.iter().map(|name| name.as_ref()).collect::<Vec<_>>(),
                ["Server", "beta"]
            );
            assert_eq!(
                nested.iter().map(|name| name.as_ref()).collect::<Vec<_>>(),
                ["Server", "alpha", "nested"]
            );
            Arc::downgrade(alpha)
        };
        let previous_path = verify(&workspace);
        let files = workspace.file_order.clone();
        assert!(workspace.replace_root(root.id(), &scan()));
        assert_eq!(workspace.file_order, files);
        assert!(previous_path.upgrade().is_none());
        assert!(verify(&workspace).upgrade().is_some());
    }

    #[test]
    fn repeated_partial_scans_keep_only_current_index_and_open_tabs() {
        let area = Area::new();
        let root_path = area.0.join("server");
        fs::create_dir(&root_path).unwrap();
        let repo = ProjectRepository::new(area.0.join("metadata"));
        let project = repo.create("Последовательные снимки").unwrap();
        let project = repo.add_root(&project.id(), "Server", &root_path).unwrap();
        let root = &project.roots()[0];
        let keep = root_path.join("opened.yml");
        let removed = root_path.join("removed.yml");
        fs::write(&keep, b"a: open").unwrap();
        fs::write(&removed, b"a: remove").unwrap();

        // Глубина гарантирует partial без зависимости от UID и прав Unix.
        let deep = (0..52).fold(root_path.clone(), |path, _| path.join("nested"));
        fs::create_dir_all(deep).unwrap();
        let scan = || project.scan_root(&root.id()).unwrap();
        let tree = scan();
        assert!(tree.is_partial());
        let mut workspace = Workspace::for_project(&project);
        workspace.append_root(root, Ok(Some(&tree)), true);
        let opened = workspace.file_order[0];
        let stale = workspace.file_order[1];
        assert!(workspace.defer_tab(opened, false));
        fs::remove_file(&keep).unwrap();
        fs::remove_file(&removed).unwrap();

        for i in 0..4 {
            let path = root_path.join(format!("import-{i}.yml"));
            fs::write(&path, b"a: imported").unwrap();
            assert!(workspace.replace_root(root.id(), &scan()));
            assert_eq!(workspace.file_order.len(), 1);
            assert_eq!(workspace.files.len(), 2);
            assert!(workspace.files.contains_key(&opened));
            assert!(workspace.open_files.contains(&opened));
            assert!(!workspace.files.contains_key(&stale));
            assert!(workspace.retained_files.contains(&opened));
            assert!(!workspace.file_order.contains(&opened));
            assert_eq!(
                workspace.indexed_nodes,
                count_nodes(&workspace.server_trees[0].nodes)
            );
            fs::remove_file(path).unwrap();
        }

        fs::write(&keep, b"a: returned").unwrap();
        workspace.replace_root(root.id(), &scan());
        assert_eq!(workspace.file_order, [opened]);
        assert!(!workspace.retained_files.contains(&opened));
        fs::remove_file(keep).unwrap();
        workspace.replace_root(root.id(), &scan());
        assert!(workspace.close(opened));
        assert!(workspace.files.is_empty());
        assert!(workspace.retained_files.is_empty());
    }
}
