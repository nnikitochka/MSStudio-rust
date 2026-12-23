//! Поиск в имеющемся рабочем пространстве, без индексов и зависимости от UI.

use crate::{
    localization::{Key, Localization},
    workspace::{FileId, Node, PROJECT_TREE, document},
};

use super::{Action, FileKind, Icon, Presentation, panels::workbench_menu};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SearchTab {
    All,
    Files,
    Actions,
}

impl SearchTab {
    pub(crate) const ALL: [Self; 3] = [Self::All, Self::Files, Self::Actions];

    pub(crate) const fn label(self) -> Key {
        match self {
            Self::All => Key::SearchAll,
            Self::Files => Key::SearchFiles,
            Self::Actions => Key::SearchActions,
        }
    }

    fn adjacent(self, forward: bool) -> Self {
        match (self, forward) {
            (Self::All, true) | (Self::Actions, false) => Self::Files,
            (Self::Files, true) | (Self::All, false) => Self::Actions,
            _ => Self::All,
        }
    }
}

pub(crate) enum SearchAction {
    EditQuery(String),
    SetTab(SearchTab),
    MoveTab { forward: bool },
    MoveSelection { forward: bool },
    Confirm,
    Choose(Action),
    Dismiss,
}

#[derive(Clone, Copy)]
pub(crate) enum SearchIcon {
    File(FileKind),
    Command(Icon),
}

#[derive(Clone, Copy)]
pub(crate) struct SearchEntry {
    pub name: &'static str,
    pub directory: &'static [&'static str],
    pub shortcut: &'static str,
    pub icon: SearchIcon,
    pub action: Action,
}

impl SearchEntry {
    fn file(file: FileId) -> Self {
        let doc = document(file);
        Self {
            name: doc.name,
            directory: doc.directory,
            shortcut: "",
            icon: SearchIcon::File(file.into()),
            action: Action::OpenFile(file),
        }
    }
}

struct Candidate {
    entry: SearchEntry,
    name: String,
    path: String,
}

impl Candidate {
    fn new(entry: SearchEntry) -> Self {
        let name = entry.name.to_lowercase();
        let path = if entry.directory.is_empty() {
            String::new()
        } else {
            format!("{}/{}", entry.directory.join("/").to_lowercase(), name)
        };
        Self { entry, name, path }
    }

    fn rank(&self, query: &str) -> Option<u8> {
        if self.name == query {
            Some(0)
        } else if self.name.starts_with(query) {
            Some(1)
        } else if self.name.contains(query) {
            Some(2)
        } else if query
            .split_whitespace()
            .all(|word| self.name.contains(word) || self.path.contains(word))
        {
            Some(3)
        } else {
            None
        }
    }
}

pub(crate) struct SearchModel<'a> {
    pub tab: SearchTab,
    pub query: &'a str,
    pub rows: &'a [SearchEntry],
    pub selected: usize,
    pub selection_revision: usize,
    pub heading: Option<Key>,
    pub hint: Key,
    pub empty: Key,
    pub footer: Key,
}

pub(super) struct SearchSession {
    candidates: Vec<Candidate>,
    recent_count: usize,
    tab: SearchTab,
    query: String,
    rows: Vec<SearchEntry>,
    selected: usize,
    selection_revision: usize,
}

impl SearchSession {
    pub(super) fn new(state: &Presentation, localization: Localization) -> Self {
        // Недавние файлы первыми, затем всё дерево (даже свёрнутые и не открывавшиеся файлы).
        let recent = state.workspace.recent_files();
        let mut candidates = recent
            .iter()
            .map(|&file| Candidate::new(SearchEntry::file(file)))
            .collect::<Vec<_>>();
        collect_files(PROJECT_TREE, recent, &mut candidates);
        candidates.extend(
            workbench_menu(state)
                .items
                .into_iter()
                .filter(|item| item.control.enabled)
                .map(|item| {
                    Candidate::new(SearchEntry {
                        name: localization.text(item.control.label),
                        directory: &[],
                        shortcut: item.shortcut,
                        icon: SearchIcon::Command(item.control.icon),
                        action: item.control.action,
                    })
                }),
        );
        let mut state = Self {
            candidates,
            recent_count: recent.len(),
            tab: SearchTab::All,
            query: String::new(),
            rows: Vec::new(),
            selected: 0,
            selection_revision: 0,
        };
        state.filter();
        state
    }

    pub(super) fn model(&self) -> SearchModel<'_> {
        SearchModel {
            tab: self.tab,
            query: &self.query,
            rows: &self.rows,
            selected: self.selected,
            selection_revision: self.selection_revision,
            heading: (self.query.trim().is_empty()
                && self.tab != SearchTab::Actions
                && !self.rows.is_empty())
            .then_some(Key::SearchRecentFiles),
            hint: Key::SearchInput,
            empty: Key::SearchNoResults,
            footer: Key::SearchFooter,
        }
    }

    pub(super) fn set_query(&mut self, query: String) -> bool {
        if self.query == query {
            return false;
        }
        self.query = query;
        self.filter();
        true
    }

    pub(super) fn change_tab(&mut self, forward: bool) -> bool {
        self.set_tab(self.tab.adjacent(forward))
    }

    pub(super) fn set_tab(&mut self, tab: SearchTab) -> bool {
        if self.tab == tab {
            return false;
        }
        self.tab = tab;
        self.filter();
        true
    }

    pub(super) fn move_selection(&mut self, forward: bool) -> bool {
        let last = self.rows.len().saturating_sub(1);
        let selected = match (forward, self.selected) {
            (true, index) if index < last => index + 1,
            (true, _) => 0,
            (false, 0) => last,
            (false, index) => index - 1,
        };
        let changed = self.selected != selected;
        self.selected = selected;
        if changed {
            self.selection_revision = self.selection_revision.wrapping_add(1);
        }
        changed
    }

    pub(super) fn selected(&self) -> Option<Action> {
        self.rows.get(self.selected).map(|entry| entry.action)
    }

    pub(super) fn contains(&self, action: Action) -> bool {
        self.rows.iter().any(|entry| entry.action == action)
    }

    fn filter(&mut self) {
        let query = self.query.trim().to_lowercase();
        let mut matches = self
            .candidates
            .iter()
            .enumerate()
            .filter_map(|(index, candidate)| {
                let file = matches!(candidate.entry.icon, SearchIcon::File(_));
                if (self.tab == SearchTab::Files && !file)
                    || (self.tab == SearchTab::Actions && file)
                {
                    return None;
                }
                let rank = if query.is_empty() {
                    // Как в IDEA: пустой общий запрос предлагает недавние файлы.
                    if file && index >= self.recent_count || !file && self.tab == SearchTab::All {
                        return None;
                    }
                    0
                } else {
                    candidate.rank(&query)?
                };
                Some((rank, candidate.entry))
            })
            .collect::<Vec<_>>();
        matches.sort_by_key(|(rank, _)| *rank);
        self.rows.clear();
        self.rows
            .extend(matches.into_iter().map(|(_, entry)| entry));
        self.selected = 0;
        self.selection_revision = self.selection_revision.wrapping_add(1);
    }
}

fn collect_files(nodes: &[Node], recent: &[FileId], candidates: &mut Vec<Candidate>) {
    for node in nodes {
        match node {
            Node::Folder { children, .. } => collect_files(children, recent, candidates),
            Node::File(file) if !recent.contains(file) => {
                candidates.push(Candidate::new(SearchEntry::file(*file)));
            }
            Node::File(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{presentation::Effect, workspace::FolderId};

    #[test]
    fn search_includes_unopened_files_even_if_the_tree_is_folded() {
        let mut state = Presentation::default();
        state.dispatch(Action::ToggleFolder(FolderId::Project));
        assert_eq!(state.dispatch(Action::OpenSearch), Effect::Changed);
        assert!(
            state
                .search_model()
                .unwrap()
                .rows
                .iter()
                .all(|row| row.action != Action::OpenFile(FileId::Commands))
        );
        state.dispatch_search(SearchAction::EditQuery("resources/paper-plugin.yml".into()));
        let search = state.search_model().unwrap();
        assert_eq!(search.rows.len(), 1);
        assert_eq!(
            search.rows[0].action,
            Action::OpenFile(FileId::PluginDescriptor)
        );
        state.dispatch_search(SearchAction::EditQuery("KOTLIN ServerCommands".into()));
        let search = state.search_model().unwrap();
        assert_eq!(search.rows.len(), 1);
        assert_eq!(
            search.rows[search.selected].action,
            Action::OpenFile(FileId::Commands)
        );
        state.dispatch_search(SearchAction::Confirm);
        assert!(state.search_model().is_none());
        assert_eq!(state.workspace.active_file(), Some(FileId::Commands));
    }

    #[test]
    fn tabs_only_expose_real_results_and_move_selection() {
        let mut state = Presentation::default();
        state.dispatch(Action::OpenSearch);
        state.dispatch_search(SearchAction::MoveTab { forward: false });
        assert_eq!(state.search_model().unwrap().tab, SearchTab::Actions);
        state.dispatch_search(SearchAction::EditQuery("ПАНЕЛИ".into()));
        let search = state.search_model().unwrap();
        assert_eq!(search.rows.len(), 1);
        assert_eq!(search.rows[0].action, Action::ToggleAllPanels);
        state.dispatch_search(SearchAction::Choose(Action::Unavailable));
        assert!(state.search_model().is_some());
        state.dispatch_search(SearchAction::Confirm);
        assert!(state.search_model().is_none());
        assert!(state.model().project.is_none());
        assert!(state.model().terminal.is_none());

        state.dispatch(Action::OpenSearch);
        state.dispatch_search(SearchAction::MoveSelection { forward: false });
        let search = state.search_model().unwrap();
        assert_eq!(search.selected, search.rows.len() - 1);
        state.dispatch_search(SearchAction::MoveSelection { forward: true });
        assert_eq!(state.search_model().unwrap().selected, 0);
        state.dispatch_search(SearchAction::SetTab(SearchTab::Files));
        state.dispatch_search(SearchAction::EditQuery("Панели".into()));
        assert!(state.search_model().unwrap().rows.is_empty());
        assert_eq!(state.dispatch_search(SearchAction::Confirm), Effect::None);
    }
}
