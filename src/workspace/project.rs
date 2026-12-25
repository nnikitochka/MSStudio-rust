use std::{
    collections::HashMap,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use msstudio::{
    project_files::{FileKind as DiskKind, NodeKind, ProjectNode, ProjectTree},
    projects::{Project, ServerRoot},
};

use super::*;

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
            self.forget_edit(id);
            self.cache.forget(id);
            if self.open_files.contains(&id) {
                self.defer_tab(id, false);
            }
        }
    }

    pub(crate) fn for_project(project: &Project) -> Self {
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
    pub(crate) fn append_root(
        &mut self,
        root: &ServerRoot,
        tree: Option<&ProjectTree>,
        select: bool,
    ) {
        if self.server_trees.iter().any(|tree| tree.id == root.id()) {
            return;
        }
        let mut partial = tree.is_none_or(ProjectTree::is_partial);
        let directory = vec![Arc::<str>::from(root.name())];
        let children = tree.map_or_else(Vec::new, |tree| {
            self.convert_nodes(
                root.id(),
                tree.entries(),
                &directory,
                &mut partial,
                &mut HashMap::new(),
                &mut HashMap::new(),
            )
        });
        if partial {
            self.partial_roots += 1;
        }
        self.server_trees.push(ServerTree {
            id: root.id(),
            name: root.name().into(),
            nodes: children,
            partial,
        });
        if select || self.active_root.is_none() {
            self.select_root(root.id());
        }
    }

    pub(crate) fn replace_root(
        &mut self,
        root_id: msstudio::projects::ServerRootId,
        tree: &ProjectTree,
    ) -> bool {
        let Some(index) = self.server_trees.iter().position(|tree| tree.id == root_id) else {
            return false;
        };
        let mut files_by_source: HashMap<_, _> = self
            .files
            .iter()
            .filter_map(|(&id, meta)| {
                let source = meta.source.as_ref()?;
                (source.root_id() == root_id).then(|| (source.clone(), id))
            })
            .collect();
        let mut folders_by_source: HashMap<_, _> = self
            .folders
            .iter()
            .filter(|(_, source)| source.root_id() == root_id)
            .map(|(&id, source)| (source.clone(), id))
            .collect();
        let old_node_count = count_nodes(&self.server_trees[index].nodes);
        self.indexed_nodes = self.indexed_nodes.saturating_sub(old_node_count);
        let mut partial = tree.is_partial();
        let was_partial = self.server_trees[index].partial;
        let nodes = self.convert_nodes(
            root_id,
            tree.entries(),
            &[self.server_trees[index].name.clone()],
            &mut partial,
            &mut files_by_source,
            &mut folders_by_source,
        );
        let removed_files: Vec<_> = files_by_source
            .into_values()
            .filter(|&id| !partial && !self.tab_has_pending_data(id))
            .collect();
        for id in removed_files {
            self.close(id);
            self.files.remove(&id);
            self.previews.remove(&id);
            self.images.remove(&id);
            self.forget_edit(id);
            self.carets.remove(&id);
            self.cache.forget(id);
        }
        if !partial {
            self.file_order.retain(|id| self.files.contains_key(id));
            self.recent_files.retain(|id| self.files.contains_key(id));
            for id in folders_by_source.into_values() {
                self.folders.remove(&id);
                self.expanded.remove(&id);
            }
        }
        if self.selected_node.is_some_and(|node| match node {
            TreeId::File(id) => !self.files.contains_key(&id),
            TreeId::Folder(id) => !self.folders.contains_key(&id),
        }) {
            self.selected_node = None;
        }
        self.server_trees[index].nodes = nodes;
        self.server_trees[index].partial = partial;
        if partial && !was_partial {
            self.partial_roots += 1;
        } else if !partial && was_partial {
            self.partial_roots = self.partial_roots.saturating_sub(1);
        }
        true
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
        root_id: msstudio::projects::ServerRootId,
        nodes: &[ProjectNode],
        directory: &[Arc<str>],
        partial: &mut bool,
        files_by_source: &mut HashMap<ProjectFileId, FileId>,
        folders_by_source: &mut HashMap<ProjectFileId, FolderId>,
    ) -> Vec<Node> {
        let mut result = Vec::new();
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
                        let id = folders_by_source
                            .remove(&source)
                            .unwrap_or_else(|| FolderId::Live(self.allocate_id()));
                        self.folders.insert(id, source);
                        let mut path = directory.to_vec();
                        path.push(name.clone());
                        let children = self.convert_nodes(
                            root_id,
                            children,
                            &path,
                            partial,
                            files_by_source,
                            folders_by_source,
                        );
                        Node::Folder {
                            id,
                            name,
                            kind: FolderKind::Directory,
                            children,
                        }
                    }
                    NodeKind::File(disk_kind) => {
                        let source = ProjectFileId::new(root_id, node.relative_path().into());
                        let id = files_by_source.remove(&source).unwrap_or_else(|| {
                            let id = FileId::Live(self.allocate_id());
                            self.file_order.push(id);
                            id
                        });
                        let (kind, language) = file_presentation(*disk_kind, node.relative_path());
                        self.files.insert(
                            id,
                            FileMetadata {
                                name,
                                directory: directory.into(),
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
    if msstudio::image_preview::is_image_path(relative) {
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
        DiskKind::Text
            if relative
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md")) =>
        {
            (FileKind::Markdown, "Markdown")
        }
        DiskKind::Text => (FileKind::Text, "TXT"),
        DiskKind::Other => (FileKind::Other, ""),
    }
}
