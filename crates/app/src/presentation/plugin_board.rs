//! Доска зависимостей: актуальный снимок, одноразовые запросы и срок хранения.

use crate::domain::projects::{BuildArtifacts, ServerRoot, ServerRootId, WatchScope};
use crate::localization::Key;
use msstudio_projects::plugin_graph::{
    DependencyGraph, FocusedBoard, GraphBoard, GraphError, GraphIssueKind, layout::LayoutError,
};
use sha2::{Digest, Sha256};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use super::{Effect, NotificationSource, Presentation};

const MEMORY_TTL: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BoardScope {
    pub watch: WatchScope,
    epoch: u64,
}

#[derive(Clone)]
pub(crate) enum BoardWork {
    Full {
        reuse: Option<ReadyBoard>,
    },
    Focus {
        board: Arc<GraphBoard>,
        center: usize,
    },
}

#[derive(Clone)]
pub struct PluginBoardRequest {
    pub(crate) scope: BoardScope,
    pub(crate) serial: u64,
    pub(crate) source: Arc<BuildArtifacts>,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) work: BoardWork,
}

pub(crate) enum BoardOutcome {
    Full(Result<ReadyBoard, GraphError>),
    Focus(Result<Arc<FocusedBoard>, LayoutError>),
}

pub struct PluginBoardCompleted {
    pub(crate) request: PluginBoardRequest,
    pub(crate) outcome: BoardOutcome,
}

#[derive(Clone)]
pub(crate) struct ReadyBoard {
    pub board: Arc<GraphBoard>,
    pub issues: Arc<PluginBoardIssues>,
}

#[derive(Default)]
pub struct PluginBoardIssues {
    problems: Vec<Option<Key>>,
    pub required_targets: Vec<bool>,
    error_fingerprint: Option<[u8; 32]>,
}

impl PluginBoardIssues {
    fn new(graph: &DependencyGraph) -> Self {
        let mut marks = Self {
            problems: vec![None; graph.relations.len()],
            required_targets: vec![false; graph.nodes.len()],
            error_fingerprint: None,
        };
        // Ограниченный индекс готовится в рабочем запросе, а не в кадре.
        let mut errors = Sha256::new();
        let mut has_error = false;
        for issue in graph.issues() {
            let confirmed_error = matches!(
                issue.kind,
                GraphIssueKind::MissingRequired
                    | GraphIssueKind::DisabledRequired
                    | GraphIssueKind::MissingBootstrapProvider
                    | GraphIssueKind::LegacyHardCycle
            );
            if confirmed_error {
                has_error = true;
                errors.update([
                    issue.kind as u8,
                    issue.phase.map_or(0, |phase| phase as u8 + 1),
                ]);
            }
            let key = match issue.kind {
                GraphIssueKind::MissingRequired => Key::PluginBoardMissingHint,
                GraphIssueKind::DisabledRequired => Key::PluginBoardDisabledHint,
                GraphIssueKind::AmbiguousRequired => Key::PluginBoardAmbiguousHint,
                GraphIssueKind::UnknownRequired => Key::PluginBoardUnknownHint,
                GraphIssueKind::MissingBootstrapProvider => Key::PluginBoardBootstrapHint,
                GraphIssueKind::LegacyHardCycle => Key::PluginBoardCycleHint,
                GraphIssueKind::PaperOrderCycle => Key::PluginBoardPaperCycleHint,
                GraphIssueKind::HardDependencyCycle => Key::PluginBoardPresenceCycleHint,
                GraphIssueKind::PaperOptionalOrderCycle => Key::PluginBoardOptionalCycleHint,
            };
            for index in issue.relations {
                let relation = &graph.relations[index];
                if confirmed_error {
                    // Идентичность ошибки не зависит от индекса карточки
                    // или изменения версии несвязанного плагина.
                    for node in [&graph.nodes[relation.source], &graph.nodes[relation.target]] {
                        let name = node.name.as_bytes();
                        errors.update((name.len() as u64).to_le_bytes());
                        errors.update(name);
                        let path = node
                            .jar
                            .as_ref()
                            .map_or(&[][..], |p| p.as_os_str().as_encoded_bytes());
                        errors.update((path.len() as u64).to_le_bytes());
                        errors.update(path);
                    }
                }
                let key = if relation.reciprocal.is_some() {
                    match key {
                        Key::PluginBoardCycleHint => Key::PluginBoardMutualHint,
                        Key::PluginBoardPaperCycleHint => Key::PluginBoardPaperMutualHint,
                        Key::PluginBoardPresenceCycleHint => Key::PluginBoardMutualPresenceHint,
                        _ => key,
                    }
                } else {
                    key
                };
                let old = marks.problems[index];
                if old.is_none_or(|old| issue_priority(key) > issue_priority(old)) {
                    marks.problems[index] = Some(key);
                }
                if matches!(
                    key,
                    Key::PluginBoardMissingHint
                        | Key::PluginBoardDisabledHint
                        | Key::PluginBoardBootstrapHint
                ) {
                    marks.required_targets[relation.target] = true;
                }
            }
        }
        marks.error_fingerprint = has_error.then(|| errors.finalize().into());
        marks
    }

    pub fn problem(&self, index: usize) -> Option<Key> {
        self.problems.get(index).copied().flatten()
    }

    pub fn red(&self, index: usize) -> bool {
        self.problem(index)
            .is_some_and(|key| issue_priority(key) >= 2)
    }
}

fn issue_priority(key: Key) -> u8 {
    match key {
        Key::PluginBoardMutualHint
        | Key::PluginBoardCycleHint
        | Key::PluginBoardPaperCycleHint
        | Key::PluginBoardPaperMutualHint
        | Key::PluginBoardMissingHint
        | Key::PluginBoardDisabledHint
        | Key::PluginBoardBootstrapHint => 3,
        Key::PluginBoardMutualPresenceHint | Key::PluginBoardPresenceCycleHint => 2,
        _ => 1,
    }
}

impl ReadyBoard {
    pub(crate) fn new(board: GraphBoard) -> Self {
        let issues = Arc::new(PluginBoardIssues::new(&board.graph));
        Self {
            board: Arc::new(board),
            issues,
        }
    }
}

struct Cached {
    scope: BoardScope,
    source: Arc<BuildArtifacts>,
    ready: ReadyBoard,
}

struct Pending {
    serial: u64,
    cancel: Arc<AtomicBool>,
    focus: bool,
}

impl Pending {
    fn cancel(self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct PluginBoard {
    open: Option<BoardScope>,
    cached: Option<Cached>,
    deadline: Option<Instant>,
    confirmed: Option<Arc<BuildArtifacts>>,
    pending: Option<Pending>,
    serial: u64,
    failed: Option<Key>,
    selected: Option<usize>,
    focused: Option<Result<Arc<FocusedBoard>, LayoutError>>,
    reported: Option<(BoardScope, [u8; 32])>,
}

impl PluginBoard {
    fn cancel(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.cancel();
        }
    }

    fn open(&mut self, scope: BoardScope) {
        if self
            .cached
            .as_ref()
            .is_some_and(|cache| cache.scope != scope)
        {
            self.cached = None;
        }
        self.deadline = None;
        self.open = Some(scope);
        self.failed = None;
        self.confirmed = None;
        self.selected = None;
        self.focused = None;
    }

    fn close(&mut self, now: Instant) {
        self.cancel();
        self.open = None;
        self.confirmed = None;
        self.failed = None;
        self.selected = None;
        self.focused = None;
        self.deadline = self.cached.as_ref().map(|_| now + MEMORY_TTL);
    }

    fn expire(&mut self, now: Instant) {
        if self.deadline.is_some_and(|deadline| deadline <= now) {
            self.cached = None;
            self.deadline = None;
        }
    }

    fn update_confirmed(&mut self, source: Option<Arc<BuildArtifacts>>) {
        let same = match (&self.confirmed, &source) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.cancel();
            self.confirmed = source;
            self.failed = None;
        }
    }

    fn ready(&self) -> bool {
        self.cached
            .as_ref()
            .zip(self.confirmed.as_ref())
            .is_some_and(|(cache, source)| Arc::ptr_eq(&cache.source, source))
    }

    fn take_request(&mut self) -> Option<PluginBoardRequest> {
        if self.pending.is_some() || self.failed.is_some() {
            return None;
        }
        let scope = self.open.clone()?;
        let source = self.confirmed.clone()?;
        let work = if !self.ready() {
            BoardWork::Full {
                reuse: self.cached.as_ref().map(|cached| cached.ready.clone()),
            }
        } else {
            let cache = self.cached.as_ref()?;
            if cache.ready.board.layout.is_ok() || self.focused.is_some() {
                return None;
            }
            BoardWork::Focus {
                board: cache.ready.board.clone(),
                center: self.selected?,
            }
        };
        self.serial = self.serial.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.pending = Some(Pending {
            serial: self.serial,
            cancel: cancel.clone(),
            focus: matches!(work, BoardWork::Focus { .. }),
        });
        Some(PluginBoardRequest {
            scope,
            serial: self.serial,
            source,
            cancel,
            work,
        })
    }

    fn accepts(&self, request: &PluginBoardRequest) -> bool {
        self.open.as_ref() == Some(&request.scope)
            && self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.serial == request.serial)
            && self
                .confirmed
                .as_ref()
                .is_some_and(|source| Arc::ptr_eq(source, &request.source))
            && !request.cancel.load(Ordering::Relaxed)
    }

    fn complete(&mut self, result: PluginBoardCompleted) -> bool {
        if !self.accepts(&result.request) {
            return false;
        }
        self.pending = None;
        match result.outcome {
            BoardOutcome::Full(Ok(ready)) => {
                if !self
                    .cached
                    .as_ref()
                    .is_some_and(|cache| cache.ready.board.signature == ready.board.signature)
                {
                    self.selected = None;
                    self.focused = None;
                }
                self.cached = Some(Cached {
                    scope: result.request.scope,
                    source: result.request.source,
                    ready,
                });
                false
            }
            BoardOutcome::Full(Err(error)) => {
                self.failed = Some(match error {
                    GraphError::TooLarge => Key::PluginBoardTooLarge,
                    _ => Key::PluginBoardFailed,
                });
                true
            }
            BoardOutcome::Focus(result) => {
                self.focused = Some(result);
                false
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PluginBoardAction {
    Close,
    Select(Option<usize>),
}

pub struct PluginBoardModel {
    pub root_name: String,
    pub board: Option<Arc<GraphBoard>>,
    pub issues: Option<Arc<PluginBoardIssues>>,
    pub updating: bool,
    pub failure: Option<Key>,
    pub selected: Option<usize>,
    pub focused: Option<Result<Arc<FocusedBoard>, LayoutError>>,
    pub focus_pending: bool,
}

impl Presentation {
    fn board_root(&self, id: ServerRootId) -> Option<&ServerRoot> {
        let binding = self.workspace.root_binding(id)?;
        self.projects
            .active_project()?
            .roots()
            .iter()
            .find(|r| r.matches_binding(binding))
    }

    fn board_scope(&self) -> Option<BoardScope> {
        let binding = self.board_root(self.workspace.active_root()?)?.binding();
        Some(BoardScope {
            watch: WatchScope {
                project: self.workspace.project_id()?,
                binding,
            },
            epoch: self.workspace.epoch(),
        })
    }

    pub fn plugin_board_open(&self) -> bool {
        self.plugin_board.open.is_some()
    }

    pub(super) fn open_plugin_board(&mut self, root: ServerRootId) -> Effect {
        if self.project_busy()
            || self.project_is_modal()
            || self.workspace.active_root() != Some(root)
            || self
                .workspace
                .root_health(root)
                .is_some_and(|health| health.unavailable())
            || self
                .board_root(root)
                .and_then(ServerRoot::artifacts)
                .is_none()
        {
            return Effect::None;
        }
        let Some(scope) = self.board_scope() else {
            return Effect::None;
        };
        self.logs.blur();
        self.close_search();
        self.plugin_board.expire(Instant::now());
        self.plugin_board.open(scope);
        Effect::Changed
    }

    pub fn dispatch_plugin_board(&mut self, action: PluginBoardAction) -> Effect {
        if !self.plugin_board_open() {
            return Effect::None;
        }
        match action {
            PluginBoardAction::Close => {
                self.plugin_board.close(Instant::now());
                Effect::Changed
            }
            PluginBoardAction::Select(selected) => {
                if !self.plugin_board.ready()
                    || selected.is_some_and(|index| {
                        self.plugin_board
                            .cached
                            .as_ref()
                            .is_none_or(|cache| index >= cache.ready.board.graph.nodes.len())
                    })
                    || self.plugin_board.selected == selected
                {
                    return Effect::None;
                }
                if self
                    .plugin_board
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.focus)
                {
                    self.plugin_board.cancel();
                }
                self.plugin_board.selected = selected;
                self.plugin_board.focused = None;
                Effect::Changed
            }
        }
    }

    /// Вызывается после принятия актуального снимка JAR. Не пересчитывает
    /// граф в закрытом состоянии и не опрашивает файловую систему.
    pub fn sync_plugin_board(&mut self, now: Instant) {
        self.plugin_board.expire(now);
        // Переоткрытие или смена сборки не удерживает чужую доску в памяти.
        // В обычном кадре сравниваем заимствованную привязку, без PathBuf clone.
        let current = |scope: &BoardScope| {
            let root = scope.watch.binding.id();
            self.workspace.epoch() == scope.epoch
                && self.workspace.project_id() == Some(scope.watch.project)
                && self.workspace.active_root() == Some(root)
                && self.workspace.root_binding(root) == Some(&scope.watch.binding)
        };
        let cache_changed = self
            .plugin_board
            .cached
            .as_ref()
            .is_some_and(|cache| !current(&cache.scope));
        let open_changed = self
            .plugin_board
            .open
            .as_ref()
            .is_some_and(|scope| !current(scope));
        if cache_changed {
            self.plugin_board.cached = None;
            self.plugin_board.deadline = None;
        }
        if open_changed {
            self.plugin_board.close(now);
            return;
        }
        if let Some(scope) = &self.plugin_board.open {
            let source = self
                .board_root(scope.watch.binding.id())
                .and_then(ServerRoot::confirmed_artifacts_arc);
            let unavailable = self
                .workspace
                .root_health(scope.watch.binding.id())
                .is_some_and(|health| health.unavailable());
            self.plugin_board.update_confirmed(source);
            if unavailable && !self.plugin_board.ready() {
                self.plugin_board.failed = Some(Key::PluginBoardUnavailable);
            }
        }
    }

    pub fn take_plugin_board_request(&mut self) -> Option<PluginBoardRequest> {
        self.plugin_board.take_request()
    }

    pub fn complete_plugin_board(&mut self, result: PluginBoardCompleted) {
        let full = self.plugin_board.accepts(&result.request)
            && matches!(&result.outcome, BoardOutcome::Full(Ok(_)));
        let failed = self.plugin_board.complete(result);
        if failed && let Some(key) = self.plugin_board.failed {
            self.notify_error(NotificationSource::Projects, key);
        }
        if full {
            let current = self.plugin_board.cached.as_ref().and_then(|cached| {
                cached
                    .ready
                    .issues
                    .error_fingerprint
                    .map(|hash| (cached.scope.clone(), hash))
            });
            if current != self.plugin_board.reported {
                let report = current.is_some();
                self.plugin_board.reported = current;
                if report {
                    self.notify_error(
                        NotificationSource::Projects,
                        Key::PluginBoardConfirmedProblems,
                    );
                }
            }
        }
    }

    pub fn plugin_board_deadline(&self, now: Instant) -> Option<Duration> {
        self.plugin_board
            .deadline
            .map(|deadline| deadline.saturating_duration_since(now))
    }

    pub fn plugin_board_model(&self) -> Option<PluginBoardModel> {
        let scope = self.plugin_board.open.as_ref()?;
        let root = self.board_root(scope.watch.binding.id())?;
        let state = &self.plugin_board;
        Some(PluginBoardModel {
            root_name: root.name().to_owned(),
            board: state.cached.as_ref().map(|cache| cache.ready.board.clone()),
            issues: state
                .cached
                .as_ref()
                .map(|cache| cache.ready.issues.clone()),
            updating: !state.ready() && state.failed.is_none(),
            failure: state.failed,
            selected: state.selected,
            focused: state.focused.clone(),
            focus_pending: state.ready()
                && state.selected.is_some()
                && state.focused.is_none()
                && state
                    .cached
                    .as_ref()
                    .is_some_and(|cache| cache.ready.board.layout.is_err()),
        })
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;
    use crate::{presentation::Action, project_io::fixtures::EditingFixture};

    #[test]
    fn board_is_lazy_scoped_cancellable_and_has_one_closed_memory_deadline() {
        let fixture = EditingFixture::config();
        let mut state = fixture.state;
        let root = state.workspace.active_root().unwrap();
        let now = Instant::now();
        state.sync_plugin_board(now);
        assert!(state.take_plugin_board_request().is_none());

        assert_eq!(
            state.dispatch(Action::OpenPluginDependencies(root)),
            Effect::Changed
        );
        state.sync_plugin_board(now);
        let request = state
            .take_plugin_board_request()
            .expect("explicit open requests board");
        assert!(state.take_plugin_board_request().is_none());
        let board = ReadyBoard::new(
            fixture
                .repo
                .plugin_graph_board(&request.scope.watch, &request.source, &request.cancel)
                .unwrap(),
        );
        let weak = Arc::downgrade(&board.board);
        state.complete_plugin_board(PluginBoardCompleted {
            request,
            outcome: BoardOutcome::Full(Ok(board)),
        });
        assert!(state.plugin_board.ready());

        // Закрытый снимок имеет один дедлайн, а повторное открытие того же
        // снимка не запускает ни расчёт, ни чтение дискового кэша.
        state.dispatch_plugin_board(PluginBoardAction::Close);
        let deadline = state.plugin_board.deadline.unwrap();
        state.sync_plugin_board(deadline - Duration::from_secs(1));
        assert_eq!(state.plugin_board.deadline, Some(deadline));
        assert!(weak.upgrade().is_some());
        assert!(state.take_plugin_board_request().is_none());
        state.dispatch(Action::OpenPluginDependencies(root));
        state.sync_plugin_board(now);
        assert!(state.plugin_board.ready());
        assert!(state.take_plugin_board_request().is_none());
        assert!(state.plugin_board.deadline.is_none());

        // Событие изменения JAR отменяет устаревшие запросы, а закрытие
        // не позволит позднему результату воскресить доску.
        state
            .plugin_board
            .update_confirmed(Some(Arc::new(BuildArtifacts::incomplete())));
        let changed = state.take_plugin_board_request().unwrap();
        assert!(matches!(changed.work, BoardWork::Full { reuse: Some(_) }));
        state.dispatch_plugin_board(PluginBoardAction::Close);
        assert!(changed.cancel.load(Ordering::Relaxed));
        state.complete_plugin_board(PluginBoardCompleted {
            request: changed,
            outcome: BoardOutcome::Full(Err(GraphError::InvalidInput)),
        });
        assert!(state.plugin_board.failed.is_none());
        let expires = state.plugin_board.deadline.unwrap();
        state.sync_plugin_board(expires);
        assert!(state.plugin_board.cached.is_none());
        assert!(weak.upgrade().is_none());
        assert!(state.plugin_board_deadline(expires).is_none());
    }
}
