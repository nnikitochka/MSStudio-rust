//! Пути для кэша извлекаются из уже построенного дерева. Без HOCON
//! нет подписки, задания, списка путей или файла кэша ради этого индекса.
use super::*;
use crate::domain::projects::{HoconChanges, WatchScope};
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Default)]
pub(super) struct Inventory {
    pub(super) files: Vec<FileId>,
    pub(super) generation: u64,
    pub(super) dirty: Option<Changes>,
}

pub(super) enum Changes {
    Inventory,
    Paths(BTreeSet<PathBuf>),
}

impl Inventory {
    pub(super) fn set(&mut self, files: Vec<FileId>) -> bool {
        if files == self.files {
            return false;
        }
        self.generation = self.generation.wrapping_add(1);
        self.files = files;
        self.dirty = Some(Changes::Inventory);
        true
    }

    pub(super) fn watch(
        &mut self,
        changes: &HoconChanges,
        accepts: impl Fn(&std::path::Path) -> bool,
    ) -> bool {
        match changes {
            HoconChanges::None => return false,
            HoconChanges::Rescan if self.files.is_empty() => return false,
            HoconChanges::Rescan => self.dirty = Some(Changes::Inventory),
            HoconChanges::Paths(paths) | HoconChanges::GraphRescan(paths) => {
                let mut filtered = paths.iter().filter(|p| accepts(p)).peekable();
                if filtered.peek().is_none() {
                    return false;
                }
                if let Changes::Paths(known) = self
                    .dirty
                    .get_or_insert_with(|| Changes::Paths(BTreeSet::new()))
                {
                    known.extend(filtered.cloned());
                    // Не накапливать очередь при шквале изменений одного каталога.
                    if known.len() > 512 {
                        self.dirty = Some(Changes::Inventory);
                    }
                }
            }
        }
        self.generation = self.generation.wrapping_add(1);
        true
    }
}

pub(crate) struct IndexRequest {
    pub(crate) scope: WatchScope,
    pub(crate) epoch: u64,
    pub(crate) paths: Vec<PathBuf>,
    /// Some: полный переданный инвентарь; true только если дерево доступно целиком.
    pub(crate) inventory: Option<bool>,
}

impl Workspace {
    pub(crate) fn hocon_inventory_revision(&self, root: ServerRootId) -> Option<(u64, RootHealth)> {
        let tree = self.server_trees.iter().find(|tree| tree.id == root)?;
        Some((tree.hocon.generation, tree.health))
    }

    pub(crate) fn hocon_usage_inventory(&self, root: ServerRootId) -> (Vec<PathBuf>, bool) {
        const MAX_CANDIDATES: usize = 512;
        let Some(tree) = self.server_trees.iter().find(|tree| tree.id == root) else {
            return (Vec::new(), false);
        };
        let paths: Vec<_> = tree
            .hocon
            .files
            .iter()
            .take(MAX_CANDIDATES)
            .filter_map(|id| {
                self.files
                    .get(id)?
                    .source
                    .as_ref()
                    .map(|source| source.relative_path().to_owned())
            })
            .collect();
        let complete = tree.health == RootHealth::Ready && paths.len() == tree.hocon.files.len();
        (paths, complete)
    }

    pub(crate) fn hocon_cache_watch(&mut self, scope: &WatchScope, changes: &HoconChanges) {
        if self.project_id() == Some(scope.project)
            && let Some(root) = self
                .server_trees
                .iter_mut()
                .find(|tree| tree.binding == scope.binding)
        {
            self.hocon_index_pending |= root.hocon.watch(changes, |p| {
                crate::domain::project_files::FileKind::from_path(p)
                    == crate::domain::project_files::FileKind::Hocon
            });
            if let Some(scripts) = &mut root.scripts {
                scripts.watch(
                    changes,
                    crate::domain::projects::document_index::is_enabled_skript,
                );
            }
        }
    }

    pub(crate) fn take_hocon_index(&mut self) -> Option<IndexRequest> {
        if !self.hocon_index_pending {
            return None;
        }
        let project = self.project_id()?;
        let epoch = self.epoch();
        let Some(tree) = self
            .server_trees
            .iter_mut()
            .find(|tree| tree.hocon.dirty.is_some())
        else {
            self.hocon_index_pending = false;
            return None;
        };
        let (paths, inventory) = match tree.hocon.dirty.take()? {
            Changes::Paths(paths) => (paths.into_iter().collect(), None),
            Changes::Inventory => (
                tree.hocon
                    .files
                    .iter()
                    .filter_map(|id| {
                        self.files
                            .get(id)?
                            .source
                            .as_ref()
                            .map(|s| s.relative_path().to_owned())
                    })
                    .collect(),
                Some(tree.health == RootHealth::Ready),
            ),
        };
        Some(IndexRequest {
            scope: WatchScope {
                project,
                binding: tree.binding.clone(),
            },
            epoch,
            paths,
            inventory,
        })
    }
}
