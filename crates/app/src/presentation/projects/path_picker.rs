//! Точный выбор текстового пути строки дерева. Не обращается к диску.
use crate::domain::projects::{ProjectId, RootBinding};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

use super::path_display::{display_path, path_text};
use crate::{
    localization::Key,
    presentation::{Action, Effect, FilePathKind, Presentation},
    workspace::TreeId,
};

#[derive(Clone, Debug, Eq, PartialEq)]
struct TreeLocation {
    project: ProjectId,
    epoch: u64,
    binding: RootBinding,
    target: TreeId,
    relative: PathBuf,
    absolute: PathBuf,
}

impl TreeLocation {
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
}

pub struct TreePathChoice {
    pub label: Key,
    pub preview: String,
    pub enabled: bool,
    pub shortcut: Option<msstudio_projects::keymap::ActionId>,
    pub action: Action,
}

pub struct TreePathPicker {
    location: TreeLocation,
    pub choices: [TreePathChoice; 3],
}

impl TreePathPicker {
    fn new(location: TreeLocation) -> Self {
        let choices = [
            (
                FilePathKind::Absolute,
                Key::TreeCopyAbsolutePath,
                Some(msstudio_projects::keymap::ActionId::TreeCopyPath),
            ),
            (FilePathKind::Name, Key::TreeCopyName, None),
            (FilePathKind::Relative, Key::TreeCopyRelativePath, None),
        ]
        .map(|(kind, label, shortcut)| {
            let path = location.path(kind);
            TreePathChoice {
                label,
                preview: display_path(Path::new(path)),
                enabled: path.to_str().is_some(),
                shortcut,
                action: Action::ChooseTreePath(kind),
            }
        });
        Self { location, choices }
    }
}

impl Presentation {
    fn tree_location(&self, target: TreeId) -> Option<TreeLocation> {
        let project = self.projects.active_project()?;
        let root_id = self.workspace.active_root()?;
        let root = project.roots().iter().find(|r| r.id() == root_id)?;
        let binding = root.binding();
        if self.workspace.root_binding(root_id) != Some(&binding) {
            return None;
        }
        let relative = match target {
            TreeId::File(file) => {
                let (_, actual_root, source) = self.registered_file(file)?;
                if actual_root.id() != root_id {
                    return None;
                }
                source.relative_path().to_path_buf()
            }
            TreeId::Folder(folder) => self.workspace.folder_path(root_id, folder)?,
        };
        let absolute = root.path().join(&relative);
        Some(TreeLocation {
            project: project.id(),
            epoch: self.workspace.epoch(),
            binding,
            target,
            relative,
            absolute,
        })
    }

    pub(in crate::presentation) fn tree_path_available(&self, target: TreeId) -> bool {
        self.tree_location(target).is_some() && !self.project_is_modal()
    }

    pub(in crate::presentation) fn open_tree_path_picker(&mut self, target: TreeId) -> Effect {
        if self.project_is_modal() || self.project_busy() {
            return Effect::None;
        }
        let Some(location) = self.tree_location(target) else {
            return Effect::None;
        };
        self.close_search();
        self.switcher = None;
        self.show_menu = false;
        self.tree_path_picker = Some(TreePathPicker::new(location));
        Effect::Changed
    }

    pub fn tree_path_picker_model(&self) -> Option<&TreePathPicker> {
        self.tree_path_picker.as_ref()
    }

    pub(in crate::presentation) fn resolve_tree_path_picker(
        &mut self,
        kind: Option<FilePathKind>,
    ) -> Effect {
        let Some(picker) = self.tree_path_picker.take() else {
            return Effect::None;
        };
        let Some(kind) = kind else {
            return Effect::Changed;
        };
        if self.tree_location(picker.location.target).as_ref() != Some(&picker.location) {
            self.projects.notice = Some(Key::ProjectRootBindingChanged);
            return Effect::Changed;
        }
        self.copy_tree_location(&picker.location, kind)
    }

    fn copy_tree_location(&mut self, location: &TreeLocation, kind: FilePathKind) -> Effect {
        let Some(path) = path_text(location.path(kind)) else {
            self.projects.notice = Some(Key::ProjectPathNotUnicode);
            return Effect::Changed;
        };
        Effect::Clipboard(path.to_owned())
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
        self.copy_tree_location(&location, kind)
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
            if absolute && !group && self.tree_path_available(target) {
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
