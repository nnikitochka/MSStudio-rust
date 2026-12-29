//! Копирование точного пути строки дерева, без обращения к диску.
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

use crate::{
    domain::projects::ProjectId,
    localization::Key,
    presentation::{Action, ContextCommand, Effect, FilePathKind, Presentation, ProjectMenuEntry},
    workspace::TreeId,
};
use msstudio_projects::keymap::ActionId;

use super::path_display::{display_path, path_text};

/// Привязка выбранной строки для команды из контекстного меню, не из фокуса.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TreePathOwner {
    project: ProjectId,
    epoch: u64,
    revision: u64,
    target: TreeId,
}

struct TreeLocation<'a> {
    owner: TreePathOwner,
    relative: &'a Path,
    absolute: PathBuf,
}

impl TreeLocation<'_> {
    fn path(&self, kind: FilePathKind) -> &OsStr {
        match kind {
            FilePathKind::Name => self
                .relative
                .file_name()
                .unwrap_or(self.relative.as_os_str()),
            FilePathKind::Relative => self.relative.as_os_str(),
            FilePathKind::Absolute => self.absolute.as_os_str(),
        }
    }

    fn menu_entries(&self) -> Vec<ProjectMenuEntry> {
        let choice = |kind, label, shortcut| {
            let path = self.path(kind);
            let mut command =
                ContextCommand::new(label, Action::CopyTreeMenuPath(self.owner, kind))
                    .enabled(path.to_str().is_some());
            if let Some(shortcut) = shortcut {
                command = command.shortcut(shortcut);
            }
            ProjectMenuEntry::Preview {
                command,
                text: display_path(Path::new(path)),
            }
        };
        vec![
            choice(
                FilePathKind::Absolute,
                Key::TreeCopyAbsolutePath,
                Some(ActionId::TreeCopyPath),
            ),
            choice(FilePathKind::Name, Key::TreeCopyName, None),
            ProjectMenuEntry::Separator,
            choice(FilePathKind::Relative, Key::TreeCopyRelativePath, None),
        ]
    }
}

impl Presentation {
    fn tree_location(&self, target: TreeId) -> Option<TreeLocation<'_>> {
        let project = self.projects.active_project()?;
        let root_id = self.workspace.active_root()?;
        let root = project.roots().iter().find(|r| r.id() == root_id)?;
        let binding = self.workspace.root_binding(root_id)?;
        let (source, _) = self.workspace.tree_entry(target)?;
        if source.root_id() != root_id || !root.matches_binding(binding) {
            return None;
        }
        let relative = source.relative_path();
        Some(TreeLocation {
            owner: TreePathOwner {
                project: project.id(),
                epoch: self.workspace.epoch(),
                revision: binding.revision(),
                target,
            },
            relative,
            absolute: root.path().join(relative),
        })
    }

    pub(in crate::presentation) fn tree_path_menu(
        &self,
        target: TreeId,
    ) -> Option<ProjectMenuEntry> {
        if self.project_is_modal() {
            return None;
        }
        let location = self.tree_location(target)?;
        let enabled = !self.project_busy();
        Some(ProjectMenuEntry::Submenu {
            label: Key::TreeCopyPathReference,
            enabled,
            children: if enabled {
                location.menu_entries()
            } else {
                Vec::new()
            },
        })
    }

    pub(in crate::presentation) fn copy_tree_menu_path(
        &mut self,
        owner: TreePathOwner,
        kind: FilePathKind,
    ) -> Effect {
        if self.project_is_modal() || self.project_busy() {
            return Effect::None;
        }
        let Some(location) = self
            .tree_location(owner.target)
            .filter(|location| location.owner == owner)
        else {
            self.projects.notice = Some(Key::ProjectRootBindingChanged);
            return Effect::Changed;
        };
        let text = path_text(location.path(kind)).map(str::to_owned);
        self.copy_tree_path_text(text)
    }

    pub(in crate::presentation) fn copy_tree_path(
        &mut self,
        target: TreeId,
        kind: FilePathKind,
    ) -> Effect {
        if self.project_is_modal() {
            return Effect::None;
        }
        let Some(location) = self.tree_location(target) else {
            return Effect::None;
        };
        let text = path_text(location.path(kind)).map(str::to_owned);
        self.copy_tree_path_text(text)
    }

    fn copy_tree_path_text(&mut self, text: Option<String>) -> Effect {
        let Some(text) = text else {
            self.projects.notice = Some(Key::ProjectPathNotUnicode);
            return Effect::Changed;
        };
        Effect::Clipboard(text)
    }

    /// Только прошедшие общий keyboard ownership guard события дерева.
    pub fn tree_context_shortcuts(&self, absolute: bool, delete: bool) -> Vec<Action> {
        let mut actions = Vec::new();
        if !self.file_keyboard_focus() {
            return actions;
        }
        let panel = self.tree_operation_panel();
        if let Some(target) = self.focused_tree_node() {
            let group = self.tree_selection_group(panel, target);
            if absolute
                && !group
                && !self.project_is_modal()
                && self.tree_location(target).is_some()
            {
                actions.push(match target {
                    TreeId::File(file) => Action::CopyFilePath(file, FilePathKind::Absolute),
                    TreeId::Folder(_) => Action::CopyTreePath(target, FilePathKind::Absolute),
                });
            }
            if delete {
                if let TreeId::File(file) = target
                    && !group
                    && self.delete_available(file)
                {
                    actions.push(Action::PrepareDelete(file));
                } else if let Some(seed) = self.tree_batch_seed(panel, target) {
                    actions.push(Action::PrepareTreeBatch(seed, super::BatchCommand::Delete));
                }
            }
        }
        actions
    }
}
