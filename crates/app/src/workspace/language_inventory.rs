//! Пути берутся из обычного дерева сборки, события — из общей подписки.
//! Без единого подходящего скрипта у корня нет дополнительного контейнера.
use super::{
    hocon_inventory::{Changes, Inventory},
    *,
};
use crate::domain::projects::{ProjectId, RootBinding, document_index::is_enabled_skript};
use std::path::PathBuf;

pub(crate) const MAX_FILES: usize = 1024;

pub(super) fn from_files(files: Vec<FileId>) -> Option<Box<Inventory>> {
    if files.is_empty() {
        return None;
    }
    let mut inventory = Box::<Inventory>::default();
    inventory.set(files);
    Some(inventory)
}

pub(super) fn replace(current: &mut Option<Box<Inventory>>, files: Vec<FileId>) {
    if files.is_empty() {
        *current = None;
    } else if let Some(inventory) = current {
        inventory.set(files);
    } else {
        *current = from_files(files);
    }
}

pub(super) fn watch(
    scripts: &mut Inventory,
    changes: &crate::domain::projects::HoconChanges,
    files: &HashMap<FileId, FileMetadata>,
) {
    #[cfg(windows)]
    use crate::domain::projects::HoconChanges;
    #[cfg(windows)]
    if let HoconChanges::Paths(paths) | HoconChanges::GraphRescan(paths) = changes {
        // Modify::Any в Notify не отличает изменение атрибутов директории
        // от записи в обычный файл. Разворачиваем лишь известные потомки;
        // соседний служебный файл не меняет поколение индекса.
        let mut expanded = Vec::new();
        for id in scripts.files.iter().take(MAX_FILES) {
            let Some(file) = files
                .get(id)
                .and_then(|f| f.source.as_ref())
                .map(|s| s.relative_path())
            else {
                continue;
            };
            if paths.iter().any(|prefix| {
                let mut file_parts = file.iter();
                prefix.iter().all(|part| {
                    file_parts
                        .next()
                        .is_some_and(|p| crate::domain::projects::same_entry_name(p, part))
                })
            }) {
                if expanded.len() == 512 {
                    scripts.watch(&HoconChanges::Rescan, is_enabled_skript);
                    return;
                }
                expanded.push(file.to_owned());
            }
        }
        scripts.watch(&HoconChanges::Paths(expanded), is_enabled_skript);
        return;
    }
    #[cfg(not(windows))]
    let _ = files;
    scripts.watch(changes, is_enabled_skript);
}

pub(crate) struct DiskChanges {
    pub paths: Vec<PathBuf>,
    /// Some: пересверить инвентарь; true: допустима очистка отсутствующих.
    pub inventory: Option<bool>,
}

impl Workspace {
    pub(crate) fn script_scope(
        &self,
        root: ServerRootId,
    ) -> Option<(ProjectId, &RootBinding, u64, RootHealth)> {
        let tree = self.server_trees.iter().find(|tree| tree.id == root)?;
        let inventory = tree.scripts.as_ref()?;
        Some((
            self.project_id()?,
            &tree.binding,
            inventory.generation,
            tree.health,
        ))
    }

    pub(crate) fn take_script_changes(
        &mut self,
        root: ServerRootId,
        force: bool,
    ) -> Option<DiskChanges> {
        let tree = self.server_trees.iter_mut().find(|tree| tree.id == root)?;
        let inventory = tree.scripts.as_mut()?;
        let change = inventory.dirty.take();
        if force
            || matches!(change, Some(Changes::Inventory))
            || inventory.files.len() > MAX_FILES && change.is_some()
        {
            let paths: Vec<_> = inventory
                .files
                .iter()
                .take(MAX_FILES)
                .filter_map(|id| {
                    Some(
                        self.files
                            .get(id)?
                            .source
                            .as_ref()?
                            .relative_path()
                            .to_owned(),
                    )
                })
                .collect();
            let complete = tree.health == RootHealth::Ready && paths.len() == inventory.files.len();
            return Some(DiskChanges {
                paths,
                inventory: Some(complete),
            });
        }
        let Changes::Paths(paths) = change? else {
            return None;
        };
        Some(DiskChanges {
            paths: paths
                .into_iter()
                .filter(|path| {
                    crate::extensions::languages::matching(path)
                        .is_some_and(|provider| provider.supports_workspace())
                })
                .collect(),
            inventory: None,
        })
    }

    /// Буфер заменяет дисковый документ целиком, не добавляется рядом с ним.
    /// На кадре без правок проверяются только токены открытых вкладок.
    pub(crate) fn script_pins(
        &self,
        root: ServerRootId,
    ) -> impl Iterator<Item = (FileId, HoconDependencyVersion)> + '_ {
        self.open_files().iter().copied().filter_map(move |id| {
            let source = self.file(id)?.source.as_ref()?;
            if source.root_id() != root || !is_enabled_skript(source.relative_path()) {
                return None;
            }
            let revision = self.editor_buffer_view(id)?.revision;
            Some((
                id,
                HoconDependencyVersion::Open {
                    id,
                    generation: self.edit_generation(id),
                    revision,
                },
            ))
        })
    }

    pub(crate) fn script_overlays(
        &self,
        root: ServerRootId,
    ) -> Vec<(FileId, PathBuf, HoconDependencyVersion, TextSource)> {
        self.script_pins(root)
            .take(MAX_FILES)
            .filter_map(|(id, version)| {
                let path = self.file(id)?.source.as_ref()?.relative_path().to_owned();
                let doc = self.document(id)?;
                let HoconDependencyVersion::Open { revision, .. } = version else {
                    return None;
                };
                if !matches!(&doc.text, TextSource::Buffer(buffer) if buffer.revision()==revision) {
                    return None;
                }
                Some((id, path, version, doc.text))
            })
            .collect()
    }
}
