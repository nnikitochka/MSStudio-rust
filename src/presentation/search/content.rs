//! Состояние вкладки поиска по содержимому. Здесь нет отрисовки или доступа к диску.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use msstudio::{
    config_search::{SearchCompletion, SearchRequestId, SearchScope, SearchWorker},
    projects::Project,
};

use crate::{localization::Key, workspace::Workspace};

use super::{Action, SearchEntry};

#[derive(Clone)]
pub(crate) struct ContentRow {
    pub line: usize,
    pub column: usize,
    pub snippet: String,
    pub highlight: Range<usize>,
}

#[derive(Clone, Copy)]
pub(crate) struct ContentSummary {
    pub found: usize,
    pub skipped_files: usize,
    pub incomplete_roots: usize,
    pub limited: bool,
}

impl ContentSummary {
    pub(crate) fn partial(self) -> bool {
        self.skipped_files != 0 || self.incomplete_roots != 0 || self.limited
    }
}

#[derive(Default)]
enum Activity {
    #[default]
    Idle,
    NoProject,
    WaitingIndex,
    Searching(SearchRequestId),
    Failed,
    Stale,
    Finished(ContentSummary),
}

#[derive(Default)]
pub(super) struct TextSearch {
    scope: Option<SearchScope>,
    activity: Activity,
}

impl TextSearch {
    pub(super) fn restart(
        &mut self,
        worker: &mut SearchWorker,
        is_text: bool,
        query: &str,
        project: Option<&Project>,
        workspace: &Workspace,
    ) {
        // Отмена и новый запрос используют один worker на всё приложение.
        worker.cancel();
        self.activity = Activity::Idle;
        if !is_text {
            return;
        }
        let Some(project) = project.filter(|project| workspace.project_id() == Some(project.id()))
        else {
            self.activity = Activity::NoProject;
            return;
        };
        if query.trim().is_empty() {
            return;
        }
        if workspace.has_pending_roots() {
            self.scope = None;
            self.activity = Activity::WaitingIndex;
            return;
        }
        let scope = self.scope.get_or_insert_with(|| {
            SearchScope::from_sources(
                project.clone(),
                workspace
                    .file_ids()
                    .iter()
                    .filter_map(|&id| workspace.file(id)?.source.as_ref()),
                workspace.partial_roots(),
            )
        });
        self.activity = worker
            .submit(scope.clone(), query.to_owned())
            .map_or(Activity::Failed, Activity::Searching);
    }

    pub(super) fn reset_scope(&mut self) {
        self.scope = None;
    }

    pub(super) fn complete(
        &mut self,
        completion: SearchCompletion,
        workspace: &Workspace,
    ) -> Option<Vec<SearchEntry>> {
        if !matches!(self.activity, Activity::Searching(id) if id == completion.request)
            || workspace.project_id() != Some(completion.project)
        {
            return None;
        }

        let report = match completion.report {
            Ok(report) => report,
            Err(msstudio::projects::ProjectError::RootBindingChanged) => {
                self.activity = Activity::Stale;
                return Some(Vec::new());
            }
            Err(_) => {
                self.activity = Activity::Failed;
                return Some(Vec::new());
            }
        };

        // Ищем локальные FileId только для найденных путей. Не копируем карту
        // всех файлов и не проходим всё дерево отдельно для каждого совпадения.
        let sources = report
            .hits
            .iter()
            .map(|hit| &hit.file)
            .collect::<HashSet<_>>();
        let by_source = workspace
            .file_ids()
            .iter()
            .filter_map(|&id| {
                let source = workspace.file(id)?.source.as_ref()?;
                sources.contains(source).then_some((source, id))
            })
            .collect::<HashMap<_, _>>();
        let missing_files = sources
            .iter()
            .filter(|source| !by_source.contains_key(*source))
            .count();
        let summary = ContentSummary {
            found: report.hits.len(),
            skipped_files: report.skipped_files + missing_files,
            incomplete_roots: report.incomplete_roots,
            limited: report.limit_reached,
        };
        let rows = report
            .hits
            .into_iter()
            .filter_map(|hit| {
                let &file = by_source.get(&hit.file)?;
                let mut row = SearchEntry::file(workspace, file)?;
                row.action = Action::OpenFileAt(file, hit.line, hit.column);
                row.content = Some(ContentRow {
                    line: hit.line,
                    column: hit.column,
                    snippet: hit.snippet,
                    highlight: hit.snippet_range,
                });
                Some(row)
            })
            .collect::<Vec<_>>();
        self.activity = Activity::Finished(ContentSummary {
            found: rows.len(),
            ..summary
        });
        Some(rows)
    }

    pub(super) fn empty(&self) -> Key {
        match self.activity {
            Activity::Idle => Key::SearchTextEnterQuery,
            Activity::NoProject => Key::SearchTextNoProject,
            Activity::WaitingIndex => Key::SearchIndexing,
            Activity::Searching(_) => Key::SearchTextSearching,
            Activity::Failed => Key::SearchTextFailed,
            Activity::Stale => Key::SearchTextBindingChanged,
            Activity::Finished(summary) if summary.partial() => Key::SearchTextPartialEmpty,
            Activity::Finished(_) => Key::SearchNoResults,
        }
    }

    pub(super) fn summary(&self) -> Option<ContentSummary> {
        match self.activity {
            Activity::Finished(summary) => Some(summary),
            _ => None,
        }
    }
}
