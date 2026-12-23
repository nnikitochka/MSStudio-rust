use std::{
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use msstudio::{
    project_files::{FileKind as DiskKind, NodeKind, ProjectNode, ProjectTree},
    projects::{Project, ServerRoot},
};

use super::*;

impl Workspace {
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
            self.convert_nodes(root, tree.entries(), &directory, &mut partial)
        });
        if partial {
            self.partial_roots += 1;
        }
        self.server_trees.push(ServerTree {
            id: root.id(),
            name: root.name().into(),
            nodes: children,
        });
        if select || self.active_root.is_none() {
            self.select_root(root.id());
        }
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
        root: &ServerRoot,
        nodes: &[ProjectNode],
        directory: &[Arc<str>],
        partial: &mut bool,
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
                        let id = FolderId::Live(self.allocate_id());
                        self.folders.insert(
                            id,
                            ProjectFileId::new(root.id(), node.relative_path().into()),
                        );
                        let mut path = directory.to_vec();
                        path.push(name.clone());
                        let children = self.convert_nodes(root, children, &path, partial);
                        Node::Folder {
                            id,
                            name,
                            kind: FolderKind::Directory,
                            children,
                        }
                    }
                    NodeKind::File(disk_kind) => {
                        let id = FileId::Live(self.allocate_id());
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
                                source: Some(ProjectFileId::new(
                                    root.id(),
                                    node.relative_path().into(),
                                )),
                            },
                        );
                        self.file_order.push(id);
                        Node::File(id)
                    }
                }
            };
            result.push(value);
        }
        result
    }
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
