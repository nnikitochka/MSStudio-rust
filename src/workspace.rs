use std::collections::{BTreeSet, HashMap};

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

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum TreeId {
    Folder(FolderId),
    File(FileId),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum TreeMovement {
    Previous,
    Next,
    First,
    Last,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum TabGroup {
    Others,
    Left,
    Right,
    All,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Workspace {
    open_files: Vec<FileId>,
    active_file: Option<FileId>,
    // Порядок обращения к файлам, а не физический порядок вкладок.
    recent_files: Vec<FileId>,
    expanded: BTreeSet<FolderId>,
    selected_node: Option<TreeId>,
    carets: HashMap<FileId, (usize, usize)>,
}

impl Default for Workspace {
    fn default() -> Self {
        let open_files = vec![
            FileId::Plugin,
            FileId::PluginDescriptor,
            FileId::BuildScript,
        ];
        Self {
            recent_files: open_files.clone(),
            open_files,
            active_file: Some(FileId::Plugin),
            expanded: BTreeSet::from([
                FolderId::Project,
                FolderId::Source,
                FolderId::Main,
                FolderId::Kotlin,
                FolderId::Package,
                FolderId::Resources,
            ]),
            selected_node: Some(TreeId::File(FileId::Plugin)),
            carets: HashMap::new(),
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

    pub(crate) fn recent_files(&self) -> &[FileId] {
        &self.recent_files
    }

    fn set_active(&mut self, file: Option<FileId>) {
        self.active_file = file;
        if let Some(file) = file {
            self.recent_files.retain(|&id| id != file);
            self.recent_files.insert(0, file);
        }
    }

    pub(crate) fn open(&mut self, file: FileId) -> bool {
        let changed = self.active_file != Some(file);
        if !self.open_files.contains(&file) {
            self.open_files.push(file);
        }
        self.set_active(Some(file));
        changed
    }

    pub(crate) fn close(&mut self, file: FileId) -> bool {
        let Some(index) = self.open_files.iter().position(|&id| id == file) else {
            return false;
        };
        self.open_files.remove(index);
        if self.active_file == Some(file) {
            // EditorWindow: по умолчанию сосед слева, иначе первая оставшаяся.
            let neighbor = self.open_files.get(index.saturating_sub(1)).copied();
            self.set_active(neighbor);
        }
        true
    }

    pub(crate) fn close_group(&mut self, file: FileId, group: TabGroup) -> bool {
        let Some(index) = self.open_files.iter().position(|&id| id == file) else {
            return false;
        };
        let original_len = self.open_files.len();
        match group {
            TabGroup::Others => self.open_files.retain(|&id| id == file),
            TabGroup::Left => {
                self.open_files.drain(..index);
            }
            TabGroup::Right => self.open_files.truncate(index + 1),
            TabGroup::All => self.open_files.clear(),
        }
        if self
            .active_file
            .is_some_and(|id| !self.open_files.contains(&id))
        {
            self.set_active(self.open_files.contains(&file).then_some(file));
        }
        original_len != self.open_files.len()
    }

    pub(crate) fn adjacent_file(&mut self, forward: bool) -> bool {
        let Some(index) = self
            .open_files
            .iter()
            .position(|&id| Some(id) == self.active_file)
        else {
            return false;
        };
        let count = self.open_files.len();
        let next = if forward {
            (index + 1) % count
        } else {
            (index + count - 1) % count
        };
        self.open(self.open_files[next])
    }

    pub(crate) fn caret(&self, file: FileId) -> (usize, usize) {
        self.carets.get(&file).copied().unwrap_or((1, 1))
    }

    pub(crate) fn set_caret(&mut self, file: FileId, line: usize, column: usize) -> bool {
        if self.active_file != Some(file) {
            return false;
        }
        let count = document(file).text.lines().count().max(1);
        let line = line.clamp(1, count);
        let width = document(file)
            .text
            .lines()
            .nth(line - 1)
            .map_or(0, |text| text.chars().count());
        let target = (line, column.clamp(1, width + 1));
        if target == self.caret(file) {
            return false;
        }
        self.carets.insert(file, target);
        true
    }

    pub(crate) fn selected_node(&self) -> Option<TreeId> {
        self.selected_node
    }

    pub(crate) fn select_node(&mut self, node: TreeId) -> bool {
        if self.selected_node != Some(node)
            && self.visible_nodes().iter().any(|&(id, _)| id == node)
        {
            self.selected_node = Some(node);
            true
        } else {
            false
        }
    }

    pub(crate) fn is_expanded(&self, folder: FolderId) -> bool {
        self.expanded.contains(&folder)
    }

    pub(crate) fn toggle_folder(&mut self, folder: FolderId) {
        if self.expanded.remove(&folder) {
            if let Some(selected) = self.selected_node
                && !self.visible_nodes().iter().any(|&(id, _)| id == selected)
            {
                self.selected_node = Some(TreeId::Folder(folder));
            }
        } else {
            self.expanded.insert(folder);
        }
    }

    pub(crate) fn move_tree_selection(&mut self, movement: TreeMovement) -> bool {
        let visible = self.visible_nodes();
        let index = visible
            .iter()
            .position(|&(id, _)| Some(id) == self.selected_node);
        let target = match (movement, index) {
            (TreeMovement::First, _) | (_, None) => visible.first().map(|&(id, _)| id),
            (TreeMovement::Last, _) => visible.last().map(|&(id, _)| id),
            (TreeMovement::Previous, Some(index)) => index.checked_sub(1).map(|i| visible[i].0),
            (TreeMovement::Next, Some(index)) => visible.get(index + 1).map(|&(id, _)| id),
            (TreeMovement::Left, Some(index)) => {
                if let TreeId::Folder(folder) = visible[index].0
                    && self.is_expanded(folder)
                {
                    self.toggle_folder(folder);
                    return true;
                }
                visible[index].1.map(TreeId::Folder)
            }
            (TreeMovement::Right, Some(index)) => {
                if let TreeId::Folder(folder) = visible[index].0
                    && !self.is_expanded(folder)
                {
                    self.toggle_folder(folder);
                    return true;
                }
                visible.get(index + 1).map(|&(id, _)| id)
            }
        };
        target.is_some_and(|node| self.select_node(node))
    }

    pub(crate) fn reveal_file(&mut self, file: FileId) -> bool {
        let mut path = Vec::new();
        if !find_file_path(PROJECT_TREE, file, &mut path) {
            return false;
        }
        let mut changed = false;
        for folder in path {
            changed |= self.expanded.insert(folder);
        }
        self.select_node(TreeId::File(file)) || changed
    }

    fn visible_nodes(&self) -> Vec<(TreeId, Option<FolderId>)> {
        fn collect(
            workspace: &Workspace,
            nodes: &[Node],
            parent: Option<FolderId>,
            result: &mut Vec<(TreeId, Option<FolderId>)>,
        ) {
            for node in nodes {
                match node {
                    Node::Folder { id, children, .. } => {
                        result.push((TreeId::Folder(*id), parent));
                        if workspace.is_expanded(*id) {
                            collect(workspace, children, Some(*id), result);
                        }
                    }
                    Node::File(id) => result.push((TreeId::File(*id), parent)),
                }
            }
        }
        let mut result = Vec::new();
        collect(self, PROJECT_TREE, None, &mut result);
        result
    }
}

fn find_file_path(nodes: &[Node], file: FileId, path: &mut Vec<FolderId>) -> bool {
    for node in nodes {
        match node {
            Node::File(id) if *id == file => return true,
            Node::Folder { id, children, .. } => {
                path.push(*id);
                if find_file_path(children, file, path) {
                    return true;
                }
                path.pop();
            }
            _ => {}
        }
    }
    false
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
        assert_eq!(workspace.recent_files()[0], FileId::Commands);
    }

    #[test]
    fn closing_active_document_prefers_left_and_inactive_keeps_active() {
        let mut workspace = Workspace::default();
        workspace.open(FileId::PluginDescriptor);
        workspace.close(FileId::PluginDescriptor);
        assert_eq!(workspace.active_file(), Some(FileId::Plugin));
        assert_eq!(
            workspace.open_files(),
            &[FileId::Plugin, FileId::BuildScript]
        );
        workspace.close(FileId::BuildScript);
        assert_eq!(workspace.active_file(), Some(FileId::Plugin));
        workspace.close(FileId::Plugin);
        assert_eq!(workspace.active_file(), None);
    }

    #[test]
    fn selection_is_independent_of_active_editor_and_follows_visible_tree() {
        let mut workspace = Workspace::default();
        workspace.select_node(TreeId::File(FileId::Commands));
        assert_eq!(workspace.active_file(), Some(FileId::Plugin));
        workspace.move_tree_selection(TreeMovement::Left);
        assert_eq!(
            workspace.selected_node(),
            Some(TreeId::Folder(FolderId::Package))
        );
        workspace.move_tree_selection(TreeMovement::Left);
        assert!(!workspace.is_expanded(FolderId::Package));
        workspace.move_tree_selection(TreeMovement::Right);
        assert!(workspace.is_expanded(FolderId::Package));
        workspace.move_tree_selection(TreeMovement::Right);
        assert_eq!(
            workspace.selected_node(),
            Some(TreeId::File(FileId::Plugin))
        );
        workspace.move_tree_selection(TreeMovement::Next);
        assert_eq!(
            workspace.selected_node(),
            Some(TreeId::File(FileId::Commands))
        );
        workspace.toggle_folder(FolderId::Source);
        assert_eq!(
            workspace.selected_node(),
            Some(TreeId::Folder(FolderId::Source))
        );
        assert_eq!(workspace.open_files().len(), 3);
        workspace.reveal_file(FileId::Commands);
        assert_eq!(
            workspace.selected_node(),
            Some(TreeId::File(FileId::Commands))
        );
        assert!(workspace.is_expanded(FolderId::Source));
    }

    #[test]
    fn read_only_caret_is_per_file_and_clamped_to_document() {
        let mut workspace = Workspace::default();
        assert_eq!(workspace.caret(FileId::Plugin), (1, 1));
        assert!(workspace.set_caret(FileId::Plugin, 2, 20));
        assert_eq!(workspace.caret(FileId::Plugin), (2, 1));
        workspace.open(FileId::Commands);
        assert!(workspace.set_caret(FileId::Commands, 3, 5));
        assert_eq!(workspace.caret(FileId::Commands), (3, 5));
        workspace.open(FileId::Plugin);
        assert_eq!(workspace.caret(FileId::Plugin), (2, 1));
    }

    #[test]
    fn context_close_groups_keep_an_existing_active_file() {
        let mut workspace = Workspace::default();
        workspace.close_group(FileId::PluginDescriptor, TabGroup::Others);
        assert_eq!(workspace.open_files(), &[FileId::PluginDescriptor]);
        assert_eq!(workspace.active_file(), Some(FileId::PluginDescriptor));
        workspace.close_group(FileId::PluginDescriptor, TabGroup::All);
        assert_eq!(workspace.active_file(), None);
    }
}
