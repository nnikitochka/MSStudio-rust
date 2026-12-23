use std::collections::BTreeSet;

mod demo;

pub(crate) use demo::{Document, Node, PROJECT_NAME, PROJECT_TREE, document};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum FolderId {
    Project,
    Source,
    Main,
    Kotlin,
    Package,
    Resources,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum FileId {
    Plugin,
    Commands,
    PluginDescriptor,
    ServerProperties,
    BuildScript,
    Readme,
}

impl FileId {
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Plugin => "plugin",
            Self::Commands => "commands",
            Self::PluginDescriptor => "descriptor",
            Self::ServerProperties => "properties",
            Self::BuildScript => "build-script",
            Self::Readme => "readme",
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Workspace {
    open_files: Vec<FileId>,
    active_file: Option<FileId>,
    expanded: BTreeSet<FolderId>,
}

impl Default for Workspace {
    fn default() -> Self {
        Self {
            open_files: vec![
                FileId::Plugin,
                FileId::PluginDescriptor,
                FileId::BuildScript,
            ],
            active_file: Some(FileId::Plugin),
            expanded: BTreeSet::from([
                FolderId::Project,
                FolderId::Source,
                FolderId::Main,
                FolderId::Kotlin,
                FolderId::Package,
                FolderId::Resources,
            ]),
        }
    }
}

impl Workspace {
    pub(crate) fn active_file(&self) -> Option<FileId> {
        self.active_file
    }

    pub(crate) fn open_files(&self) -> &[FileId] {
        &self.open_files
    }

    pub(crate) fn open(&mut self, file: FileId) {
        if !self.open_files.contains(&file) {
            self.open_files.push(file);
        }
        self.active_file = Some(file);
    }

    pub(crate) fn close(&mut self, file: FileId) {
        let Some(index) = self.open_files.iter().position(|&id| id == file) else {
            return;
        };
        self.open_files.remove(index);
        if self.active_file == Some(file) {
            self.active_file = self
                .open_files
                .get(index)
                .or_else(|| self.open_files.last())
                .copied();
        }
    }

    pub(crate) fn next_file(&mut self) {
        if let Some(index) = self
            .open_files
            .iter()
            .position(|&id| Some(id) == self.active_file)
        {
            self.active_file = Some(self.open_files[(index + 1) % self.open_files.len()]);
        }
    }

    pub(crate) fn is_expanded(&self, folder: FolderId) -> bool {
        self.expanded.contains(&folder)
    }

    pub(crate) fn toggle_folder(&mut self, folder: FolderId) {
        if !self.expanded.remove(&folder) {
            self.expanded.insert(folder);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_the_same_document_does_not_duplicate_tabs() {
        let mut workspace = Workspace::default();
        workspace.open(FileId::Commands);
        workspace.open(FileId::Commands);
        assert_eq!(workspace.active_file(), Some(FileId::Commands));
        assert_eq!(workspace.open_files().len(), 4);
    }

    #[test]
    fn closing_the_active_document_selects_an_open_neighbor() {
        let mut workspace = Workspace::default();
        workspace.open(FileId::PluginDescriptor);
        workspace.close(FileId::PluginDescriptor);
        assert_eq!(workspace.active_file(), Some(FileId::BuildScript));
        for file in workspace.open_files().to_vec() {
            workspace.close(file);
        }
        assert_eq!(workspace.active_file(), None);
    }

    #[test]
    fn collapsing_the_tree_does_not_close_documents() {
        let mut workspace = Workspace::default();
        workspace.toggle_folder(FolderId::Source);
        assert!(!workspace.is_expanded(FolderId::Source));
        assert_eq!(workspace.active_file(), Some(FileId::Plugin));
        assert_eq!(workspace.open_files().len(), 3);
    }
}
