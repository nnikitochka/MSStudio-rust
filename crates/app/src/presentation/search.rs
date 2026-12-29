//! Поиск в имеющемся рабочем пространстве, без индексов и зависимости от UI.

use crate::domain::{
    config_search::{SearchCompletion, SearchWorker},
    projects::Project,
};
use std::{collections::HashSet, sync::Arc};

mod content;
use content::TextSearch;
pub use content::{ContentRow, ContentSummary};

use crate::{
    localization::{Key, Localization},
    workspace::{FileId, Workspace},
};

use super::{Action, FileKind, Icon, Presentation, panels::workbench_menu};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchTab {
    All,
    Files,
    Actions,
    Text,
}

impl SearchTab {
    pub const ALL: [Self; 4] = [Self::All, Self::Files, Self::Actions, Self::Text];

    pub const fn label(self) -> Key {
        match self {
            Self::All => Key::SearchAll,
            Self::Files => Key::SearchFiles,
            Self::Actions => Key::SearchActions,
            Self::Text => Key::SearchText,
        }
    }

    fn adjacent(self, forward: bool) -> Self {
        let index = Self::ALL.iter().position(|tab| *tab == self).unwrap();
        let delta = if forward { 1 } else { Self::ALL.len() - 1 };
        Self::ALL[(index + delta) % Self::ALL.len()]
    }
}

pub enum SearchAction {
    EditQuery(String),
    SetTab(SearchTab),
    MoveTab { forward: bool },
    MoveSelection { forward: bool },
    Confirm,
    Choose(Action),
    Dismiss,
}

#[derive(Clone, Copy)]
pub enum SearchIcon {
    File(FileKind),
    Command(Icon),
}

#[derive(Clone)]
pub struct SearchEntry {
    pub name: Arc<str>,
    pub directory: Arc<[Arc<str>]>,
    pub shortcut: Option<msstudio_projects::keymap::ActionId>,
    pub icon: SearchIcon,
    pub action: Action,
    pub content: Option<ContentRow>,
}

impl SearchEntry {
    fn file(workspace: &Workspace, file: FileId) -> Option<Self> {
        let doc = workspace.file(file)?;
        Some(Self {
            name: doc.name.clone(),
            directory: doc.directory.clone(),
            shortcut: None,
            icon: SearchIcon::File(doc.kind),
            action: Action::OpenFile(file),
            content: None,
        })
    }
}

fn rank_entry(entry: &SearchEntry, query: &str) -> Option<usize> {
    let name = entry.name.to_lowercase();
    if name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if name.contains(query) {
        Some(2)
    } else {
        let path = if entry.directory.is_empty() {
            String::new()
        } else {
            format!("{}/{}", entry.directory.join("/").to_lowercase(), name)
        };
        query
            .split_whitespace()
            .all(|word| name.contains(word) || path.contains(word))
            .then_some(3)
    }
}

pub struct SearchModel<'a> {
    pub tab: SearchTab,
    pub query: &'a str,
    pub rows: &'a [SearchEntry],
    pub selected: usize,
    pub selection_revision: usize,
    pub heading: Option<Key>,
    pub hint: Key,
    pub empty: Key,
    pub footer: Key,
    pub content_summary: Option<ContentSummary>,
}

pub(super) struct SearchSession {
    commands: Vec<SearchEntry>,
    text: TextSearch,
    tab: SearchTab,
    query: String,
    rows: Vec<SearchEntry>,
    selected: usize,
    selection_revision: usize,
    waiting_index: bool,
    partial_index: bool,
}

impl SearchSession {
    pub(super) fn new(state: &Presentation, localization: Localization) -> Self {
        // При открытии окна не создаём строки поиска для всего дерева:
        // список всех имён понадобится только при непустом поисковом запросе.
        let commands = workbench_menu(state)
            .items
            .into_iter()
            .filter(|item| item.control.enabled)
            .map(|item| SearchEntry {
                name: localization.text(item.control.label).into(),
                directory: Arc::from([]),
                shortcut: item.shortcut,
                icon: SearchIcon::Command(item.control.icon),
                action: item.control.action,
                content: None,
            })
            .collect();
        let mut session = Self {
            commands,
            text: TextSearch::default(),
            tab: SearchTab::All,
            query: String::new(),
            rows: Vec::new(),
            selected: 0,
            selection_revision: 0,
            waiting_index: false,
            partial_index: false,
        };
        session.filter(&state.workspace);
        session
    }

    pub(super) fn model(&self) -> SearchModel<'_> {
        SearchModel {
            tab: self.tab,
            query: &self.query,
            rows: &self.rows,
            selected: self.selected,
            selection_revision: self.selection_revision,
            heading: (self.query.trim().is_empty()
                && matches!(self.tab, SearchTab::All | SearchTab::Files)
                && !self.rows.is_empty())
            .then_some(Key::SearchRecentFiles),
            hint: if self.tab == SearchTab::Text {
                Key::SearchTextInput
            } else {
                Key::SearchInput
            },
            empty: if self.waiting_index {
                Key::SearchIndexing
            } else if self.tab == SearchTab::Text {
                self.text.empty()
            } else if self.partial_index {
                Key::SearchIndexPartialEmpty
            } else {
                Key::SearchNoResults
            },
            footer: if self.waiting_index {
                Key::SearchIndexing
            } else if self.partial_index && self.tab != SearchTab::Text {
                Key::SearchIndexPartial
            } else {
                Key::SearchFooter
            },
            content_summary: if self.tab == SearchTab::Text {
                self.text.summary()
            } else {
                None
            },
        }
    }

    pub(super) fn set_query(&mut self, query: String, workspace: &Workspace) -> bool {
        if self.query == query {
            return false;
        }
        self.query = query;
        self.filter(workspace);
        true
    }

    pub(super) fn change_tab(&mut self, forward: bool, workspace: &Workspace) -> bool {
        self.set_tab(self.tab.adjacent(forward), workspace)
    }

    pub(super) fn set_tab(&mut self, tab: SearchTab, workspace: &Workspace) -> bool {
        if self.tab == tab {
            return false;
        }
        self.tab = tab;
        self.filter(workspace);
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

    pub(super) fn restart_content(
        &mut self,
        worker: &mut SearchWorker,
        project: Option<&Project>,
        workspace: &Workspace,
    ) {
        self.text.restart(
            worker,
            self.tab == SearchTab::Text,
            &self.query,
            project,
            workspace,
        );
    }

    pub(super) fn complete_content(
        &mut self,
        completion: SearchCompletion,
        workspace: &Workspace,
    ) -> bool {
        if self.tab != SearchTab::Text {
            return false;
        }
        let Some(rows) = self.text.complete(completion, workspace) else {
            return false;
        };
        self.replace_rows(rows);
        true
    }

    fn replace_rows(&mut self, rows: Vec<SearchEntry>) {
        self.rows = rows;
        self.selected = 0;
        self.selection_revision = self.selection_revision.wrapping_add(1);
    }

    pub(super) fn needs_index(&self) -> bool {
        self.waiting_index
    }

    pub(super) fn index_ready(&mut self, workspace: &Workspace) -> bool {
        if !self.waiting_index || workspace.has_pending_roots() {
            return false;
        }
        self.text.reset_scope();
        self.filter(workspace);
        true
    }

    pub(super) fn tree_changed(&mut self, workspace: &Workspace) -> bool {
        if self.query.trim().is_empty() || self.tab == SearchTab::Actions {
            return false;
        }
        let selected = self.selected();
        self.text.reset_scope();
        self.filter(workspace);
        if let Some(action) = selected
            && let Some(index) = self.rows.iter().position(|row| row.action == action)
        {
            self.selected = index;
        }
        true
    }

    fn filter(&mut self, workspace: &Workspace) {
        let file_query = self.tab != SearchTab::Actions && !self.query.trim().is_empty();
        self.waiting_index = file_query && workspace.has_pending_roots();
        self.partial_index = file_query && workspace.partial_roots() != 0;
        if self.tab == SearchTab::Text {
            self.replace_rows(Vec::new());
            return;
        }
        let query = self.query.trim().to_lowercase();
        let mut ranked: [Vec<SearchEntry>; 4] = std::array::from_fn(|_| Vec::new());
        let mut add = |entry| {
            let rank = if query.is_empty() {
                Some(0)
            } else {
                rank_entry(&entry, &query)
            };
            if let Some(rank) = rank {
                ranked[rank].push(entry);
            }
        };
        if self.tab != SearchTab::Actions && !self.waiting_index {
            // Недавние файлы первыми, затем всё дерево, включая свёрнутые папки.
            let recent = workspace.recent_files();
            for entry in recent
                .iter()
                .filter_map(|&id| SearchEntry::file(workspace, id))
            {
                add(entry);
            }
            if !query.is_empty() {
                let visited = recent.iter().copied().collect::<HashSet<_>>();
                for entry in workspace
                    .file_ids()
                    .iter()
                    .copied()
                    .filter(|id| !visited.contains(id))
                    .filter_map(|id| SearchEntry::file(workspace, id))
                {
                    add(entry);
                }
            }
        }
        if self.tab == SearchTab::Actions || (self.tab == SearchTab::All && !query.is_empty()) {
            self.commands.iter().cloned().for_each(add);
        }
        self.replace_rows(ranked.into_iter().flatten().collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{presentation::Effect, workspace::FolderId};

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn opening_disk_match_accounts_for_bom_only_in_a_decoded_first_line() {
        use crate::project_io::fixtures::{EditingFixture, action};

        for (text, expected) in [
            ("\u{feff}й: match\r\nnext match\r\n", 4),
            ("\u{feff}й: match\nnext match\n", 4),
            ("\u{feff}й: match\r\nnext match\n", 5),
            ("й: match\nnext match\n", 4),
        ] {
            let mut fixture = EditingFixture::for_file("config.yml", text);
            let first_line = text.lines().next().unwrap();
            let raw_column = first_line[..first_line.find("match").unwrap()]
                .chars()
                .count()
                + 1;
            let file = fixture.file;
            action(
                &mut fixture.state,
                &fixture.repo,
                Action::OpenFileAt(file, 1, raw_column),
            );
            let doc = fixture.state.model().editor.document.unwrap();
            assert_eq!(doc.caret, (1, expected));
            assert_eq!(doc.document.line(0).chars().nth(doc.caret.1 - 1), Some('m'));

            action(
                &mut fixture.state,
                &fixture.repo,
                Action::OpenFileAt(file, 2, 6),
            );
            let doc = fixture.state.model().editor.document.unwrap();
            assert_eq!(doc.caret, (2, 6));
        }
    }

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
        assert_eq!(state.search_model().unwrap().tab, SearchTab::Text);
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

    #[test]
    fn text_search_reads_both_roots_and_refreshes_open_preview_before_jump() {
        use crate::domain::projects::ProjectRepository;
        use crate::{
            presentation::{ProjectAction, ProjectCompletion, ProjectOperation},
            workspace::LoadedDocument,
        };
        use std::{
            fs,
            path::PathBuf,
            sync::{
                atomic::{AtomicU64, Ordering},
                mpsc,
            },
            time::Duration,
        };

        // Полностью отдельный пользовательский проект с двумя одноимёнными
        // конфигами и изменением открытого файла уже после первого чтения.
        struct Area(PathBuf);
        impl Drop for Area {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let area = loop {
            let path = std::env::temp_dir().join(format!(
                "msstudio-search-ui-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => break Area(fs::canonicalize(path).unwrap()),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => panic!("{err}"),
            }
        };
        let repo = ProjectRepository::new(area.0.join("registry"));
        let mut project = repo.create("Сборка").unwrap();
        let game = area.0.join("game");
        let proxy = area.0.join("proxy");
        fs::create_dir(&game).unwrap();
        fs::create_dir(&proxy).unwrap();
        fs::write(game.join("config.yml"), "старое значение").unwrap();
        fs::write(proxy.join("config.yml"), "МИР").unwrap();
        project = repo.add_root(&project.id(), "Игровой", &game).unwrap();
        project = repo.add_root(&project.id(), "Прокси", &proxy).unwrap();
        let mut workspace = Workspace::for_project(&project);
        for root in project.roots() {
            workspace.append_root(
                root,
                Ok(Some(&project.scan_root(&root.id()).unwrap())),
                false,
            );
        }
        let game_id = workspace.file_ids()[0];
        let mut state = Presentation::new(Localization::russian());
        let (wake, ready) = mpsc::sync_channel(4);
        state.configure_search_wake(Ok(repo.clone()), move || {
            let _ = wake.try_send(());
        });
        state.open_project_manager();
        state.complete_project(ProjectCompletion::Listed(Ok(vec![project.clone()])));
        assert!(matches!(
            state.dispatch_project(ProjectAction::Open(project.id())),
            Effect::Project(ProjectOperation::Open { .. })
        ));
        state.complete_project(ProjectCompletion::Opened(Ok((project.clone(), workspace))));

        let Effect::Project(ProjectOperation::ReadFile {
            project: id,
            source,
            id: file,
            ..
        }) = state.dispatch(Action::OpenFile(game_id))
        else {
            panic!("first preview must read actual file")
        };
        state.complete_project(ProjectCompletion::ReadFile {
            reference: None,
            project: id,
            id: file,
            result: project
                .read_text(&source)
                .map(|text| LoadedDocument::new(text, Ok(None), source.relative_path()))
                .map(Box::new)
                .map(crate::workspace::LoadedFile::Text)
                .map_err(crate::domain::image_preview::ImagePreviewError::Project),
        });
        let original = state.workspace.document(game_id).unwrap();
        assert_eq!(original.line_count(), 1);
        assert!(original.analysis().is_some());
        fs::write(
            game.join("config.yml"),
            format!("пусто\n{}название: МиР\n", "строка\n".repeat(300)),
        )
        .unwrap();

        let root = project.roots()[1].id();
        assert!(matches!(
            state.dispatch(Action::SelectRoot(root)),
            Effect::Project(ProjectOperation::ProbeRoot { .. })
        ));
        state.complete_project(ProjectCompletion::RootProbed {
            root,
            result: project.check_root(&root),
        });
        state.dispatch(Action::OpenSearch);
        state.dispatch_search(SearchAction::SetTab(SearchTab::Text));
        state.dispatch_search(SearchAction::EditQuery("мир".into()));
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(state.poll_search());
        let model = state.search_model().unwrap();
        assert_eq!(model.rows.len(), 2);
        let game_hit = model
            .rows
            .iter()
            .find(|row| row.directory[0].as_ref() == "Игровой")
            .unwrap();
        let content = game_hit.content.as_ref().unwrap();
        assert_eq!(content.line, 302);
        assert_eq!(content.column, 11);
        assert_eq!(&content.snippet[content.highlight.clone()], "МиР");
        let selected = game_hit.action;

        let Effect::Project(ProjectOperation::ReadFile {
            project: id,
            source,
            id: file,
            ..
        }) = state.dispatch_search(SearchAction::Choose(selected))
        else {
            panic!("search result must refresh even an already open file")
        };
        assert_eq!(file, game_id);
        state.complete_project(ProjectCompletion::ReadFile {
            reference: None,
            project: id,
            id: file,
            result: project
                .read_text(&source)
                .map(|text| LoadedDocument::new(text, Ok(None), source.relative_path()))
                .map(Box::new)
                .map(crate::workspace::LoadedFile::Text)
                .map_err(crate::domain::image_preview::ImagePreviewError::Project),
        });
        assert!(state.search_model().is_none());
        assert_eq!(
            state.model().project.unwrap().root,
            Some(project.roots()[0].id())
        );
        assert!(state.model().project.unwrap().rows[0].selected);
        let editor = state.model().editor.document.unwrap();
        assert_eq!(editor.caret, (302, 11));
        assert_eq!(editor.document.line(301), "название: МиР");
        assert!(editor.document.analysis().is_some());
        assert!(!std::ptr::eq(
            original.analysis().unwrap(),
            editor.document.analysis().unwrap()
        ));
        assert!(editor.reveal_caret);
        state.dispatch(Action::CaretRevealHandled(game_id));
        assert!(!state.model().editor.document.unwrap().reveal_caret);

        state.dispatch(Action::OpenSearch);
        state.dispatch_search(SearchAction::SetTab(SearchTab::Text));
        state.dispatch_search(SearchAction::EditQuery("мир".into()));
        state.dispatch_search(SearchAction::SetTab(SearchTab::Files));
        assert!(ready.recv_timeout(Duration::from_millis(330)).is_err());
        assert!(!state.poll_search());
        assert_eq!(state.search_model().unwrap().tab, SearchTab::Files);
    }
}
