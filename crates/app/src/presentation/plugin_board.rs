//! Доска зависимостей: актуальный снимок, одноразовые запросы и срок хранения.

use crate::domain::projects::{BuildArtifacts, ServerRoot, ServerRootId, WatchScope};
use crate::localization::Key;
use msstudio_projects::plugin_graph::{
    DependencyGraph, FocusedBoard, GraphBoard, GraphError, GraphIssueKind, GraphSignature,
    layout::LayoutError,
};
use sha2::{Digest, Sha256};
use std::{
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use super::{Effect, FocusTarget, NotificationSource, Presentation};
use crate::workspace::TabGroup;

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
    issue_count: usize,
}

impl PluginBoardIssues {
    fn new(graph: &DependencyGraph) -> Self {
        let mut marks = Self {
            problems: vec![None; graph.relations.len()],
            required_targets: vec![false; graph.nodes.len()],
            error_fingerprint: None,
            issue_count: 0,
        };
        // Ограниченный индекс готовится в рабочем запросе, а не в кадре.
        let mut errors = Sha256::new();
        let mut has_error = false;
        for issue in graph.issues() {
            marks.issue_count += 1;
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

    /// Число проблем полного снимка, включая невидимые ограничения порядка.
    pub fn count(&self) -> usize {
        self.issue_count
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
    // Идентичность инвентаря не требует владения старым снимком JAR.
    source: Weak<BuildArtifacts>,
    ready: ReadyBoard,
}

struct Pending {
    serial: u64,
    cancel: Arc<AtomicBool>,
    derived: bool,
}

impl Pending {
    fn cancel(self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct PluginBoard {
    open: Option<BoardScope>,
    active: bool,
    return_to_log: Option<u64>,
    cached: Option<Cached>,
    signature: Option<GraphSignature>,
    deadline: Option<Instant>,
    confirmed: Option<Arc<BuildArtifacts>>,
    pending: Option<Pending>,
    serial: u64,
    failed: Option<Key>,
    selected: Option<usize>,
    selected_edge: Option<usize>,
    chain_active: bool,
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
        if self.open.as_ref() == Some(&scope) {
            return;
        }
        self.cancel();
        if self
            .cached
            .as_ref()
            .is_none_or(|cache| cache.scope != scope)
        {
            self.cached = None;
        }
        self.deadline = None;
        self.open = Some(scope);
        self.signature = self
            .cached
            .as_ref()
            .map(|cache| cache.ready.board.signature);
        self.active = false;
        self.return_to_log = None;
        self.failed = None;
        self.confirmed = None;
        self.selected = None;
        self.selected_edge = None;
        self.chain_active = false;
        self.focused = None;
    }

    fn blur(&mut self, now: Instant) -> bool {
        if !std::mem::replace(&mut self.active, false) {
            return false;
        }
        self.cancel();
        self.confirmed = None;
        self.failed = None;
        // Вкладка под другим редактором так же не требует резидентной карты.
        self.deadline = self.cached.as_ref().map(|_| now + MEMORY_TTL);
        true
    }

    fn close(&mut self, now: Instant) -> bool {
        if self.open.take().is_none() {
            return false;
        }
        self.blur(now);
        self.return_to_log = None;
        self.selected = None;
        self.selected_edge = None;
        self.chain_active = false;
        self.focused = None;
        self.deadline = self
            .cached
            .as_ref()
            .map(|_| self.deadline.unwrap_or(now + MEMORY_TTL));
        true
    }

    fn expire(&mut self, now: Instant) {
        if self.deadline.is_some_and(|deadline| deadline <= now) {
            self.cached = None;
            self.focused = None;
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
            .is_some_and(|(cache, source)| cache.source.as_ptr() == Arc::as_ptr(source))
    }

    fn take_request(&mut self) -> Option<PluginBoardRequest> {
        if !self.active || self.pending.is_some() || self.failed.is_some() {
            return None;
        }
        let scope = self.open.clone()?;
        let source = self.confirmed.clone()?;
        let work = if !self.ready() {
            BoardWork::Full {
                reuse: self.cached.as_ref().map(|cached| cached.ready.clone()),
            }
        } else {
            // Обзор уже входит в подтверждённый снимок: отдельное
            // вычисление геометрии скрытых плагинов не требуется.
            let cache = self.cached.as_ref()?;
            if !self.chain_active || self.focused.is_some() {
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
            derived: !matches!(work, BoardWork::Full { .. }),
        });
        Some(PluginBoardRequest {
            scope,
            serial: self.serial,
            source,
            cancel,
            work,
        })
    }

    fn cancel_derived(&mut self) {
        if self.pending.as_ref().is_some_and(|pending| pending.derived) {
            self.cancel();
        }
    }

    fn back_to_overview(&mut self) -> bool {
        if !self.chain_active {
            return false;
        }
        self.cancel_derived();
        self.chain_active = false;
        self.focused = None;
        self.selected_edge = None;
        true
    }

    fn select(&mut self, selected: Option<usize>) -> bool {
        let Some(node) = selected else {
            let back = self.back_to_overview();
            let edge = self.selected_edge.take().is_some();
            let node = self.selected.take().is_some();
            return back || edge || node;
        };
        let edge = self.selected_edge.take().is_some();
        if self.chain_active && self.selected == Some(node) {
            return edge;
        }
        self.cancel_derived();
        self.selected = Some(node);
        self.chain_active = true;
        self.focused = None;
        true
    }

    fn visible_relations(&self) -> Option<&[usize]> {
        if self.chain_active {
            return self
                .focused
                .as_ref()?
                .as_ref()
                .ok()
                .map(|view| view.relations.as_slice());
        }
        let board = &self.cached.as_ref()?.ready.board;
        board.overview.layout.as_ref().ok()?;
        Some(&board.overview.relations)
    }

    fn accepts(&self, request: &PluginBoardRequest) -> bool {
        self.active
            && self.open.as_ref() == Some(&request.scope)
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
                if self.signature != Some(ready.board.signature) {
                    self.selected = None;
                    self.selected_edge = None;
                    self.chain_active = false;
                    self.focused = None;
                }
                self.signature = Some(ready.board.signature);
                self.cached = Some(Cached {
                    scope: result.request.scope,
                    source: Arc::downgrade(&result.request.source),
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

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PluginBoardAction {
    Activate,
    Close,
    CloseGroup(TabGroup),
    Select(Option<usize>),
    BackToOverview,
    SelectEdge(Option<usize>),
    ClearSelection,
}

pub struct PluginBoardModel {
    pub root_name: String,
    pub board: Option<Arc<GraphBoard>>,
    pub issues: Option<Arc<PluginBoardIssues>>,
    pub updating: bool,
    pub failure: Option<Key>,
    pub selected: Option<usize>,
    pub selected_edge: Option<usize>,
    pub chain_active: bool,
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

    pub fn plugin_board_active(&self) -> bool {
        self.plugin_board.active && self.plugin_board_open()
    }

    pub(super) fn virtual_editor_active(&self) -> bool {
        self.log_active() || self.plugin_board_active()
    }

    pub(super) fn plugin_board_root(&self) -> Option<ServerRootId> {
        self.plugin_board
            .open
            .as_ref()
            .map(|scope| scope.watch.binding.id())
    }

    pub(super) fn blur_plugin_board(&mut self) -> bool {
        self.plugin_board.blur(Instant::now())
    }

    pub(super) fn close_plugin_board(&mut self) -> bool {
        let log = self
            .plugin_board
            .active
            .then_some(self.plugin_board.return_to_log)
            .flatten();
        let changed = self.plugin_board.close(Instant::now());
        if let Some(log) = log {
            self.activate_log(log);
        }
        changed
    }

    fn activate_plugin_board_tab(&mut self) -> bool {
        let Some(scope) = self.board_scope() else {
            return false;
        };
        if self.plugin_board.open.as_ref() != Some(&scope) {
            return false;
        }
        let changed = !self.plugin_board.active;
        self.plugin_board.expire(Instant::now());
        self.plugin_board.deadline = None;
        if changed {
            self.plugin_board.return_to_log = self.logs.active_viewer_id();
        }
        self.logs.blur();
        self.close_search();
        self.switcher = None;
        self.maximized_panel = None;
        self.workspace.end_editor_typing();
        self.plugin_board.active = true;
        self.set_focus(FocusTarget::Editor) || changed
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
        self.plugin_board.expire(Instant::now());
        self.plugin_board.open(scope);
        self.activate_plugin_board_tab();
        Effect::Changed
    }

    pub(super) fn clear_plugin_board_selection(&mut self) -> bool {
        let state = &mut self.plugin_board;
        if state.selected_edge.take().is_some() {
            return true;
        }
        state.back_to_overview() || state.selected.take().is_some()
    }

    pub fn dispatch_plugin_board(&mut self, action: PluginBoardAction) -> Effect {
        if !self.plugin_board_open() {
            return Effect::None;
        }
        let changed = match action {
            PluginBoardAction::Activate => self.activate_plugin_board_tab(),
            PluginBoardAction::Close => self.close_plugin_board(),
            PluginBoardAction::CloseGroup(group) => {
                if group == TabGroup::Right
                    || self
                        .workspace
                        .open_files()
                        .iter()
                        .any(|&id| self.workspace.nbt_pending(id))
                {
                    return Effect::None;
                }
                let files = self.workspace.open_files().to_vec();
                let mut changed = self.logs.close();
                for file in files {
                    changed |= self.workspace.close(file);
                }
                if group == TabGroup::All {
                    changed |= self.close_plugin_board();
                } else {
                    changed |= self.activate_plugin_board_tab();
                }
                changed
            }
            PluginBoardAction::ClearSelection if self.plugin_board_active() => {
                self.clear_plugin_board_selection()
            }
            PluginBoardAction::Select(selected) if self.plugin_board_active() => {
                if !self.plugin_board.ready()
                    || selected.is_some_and(|index| {
                        self.plugin_board.cached.as_ref().is_none_or(|cache| {
                            cache
                                .ready
                                .board
                                .overview
                                .nodes
                                .binary_search(&index)
                                .is_err()
                        })
                    })
                {
                    return Effect::None;
                }
                self.plugin_board.select(selected)
            }
            PluginBoardAction::BackToOverview if self.plugin_board_active() => {
                self.plugin_board.back_to_overview()
            }
            PluginBoardAction::SelectEdge(edge) if self.plugin_board_active() => {
                if !self.plugin_board.ready() {
                    return Effect::None;
                }
                let visible = self.plugin_board.visible_relations();
                if edge.is_some_and(|index| visible.is_none_or(|visible| !visible.contains(&index)))
                {
                    return Effect::None;
                }
                let changed = self.plugin_board.selected_edge != edge;
                self.plugin_board.selected_edge = edge;
                if edge.is_some() && !self.plugin_board.chain_active {
                    self.plugin_board.selected = None;
                }
                changed
            }
            _ => false,
        };
        if changed {
            Effect::Changed
        } else {
            Effect::None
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
            self.plugin_board.focused = None;
            self.plugin_board.deadline = None;
        }
        if open_changed {
            self.plugin_board.close(now);
            return;
        }
        if self.plugin_board.active
            && let Some(scope) = &self.plugin_board.open
        {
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
        if !self.plugin_board_active() {
            return None;
        }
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
            selected_edge: state.selected_edge,
            chain_active: state.chain_active,
            focused: state.focused.clone(),
            focus_pending: state.ready() && state.chain_active && state.focused.is_none(),
        })
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;
    use crate::{presentation::Action, project_io::fixtures::EditingFixture};

    fn finish_focus(state: &mut Presentation, request: PluginBoardRequest) {
        let cancelled = || request.cancel.load(Ordering::Relaxed);
        let outcome = match &request.work {
            BoardWork::Focus { board, center } => {
                BoardOutcome::Focus(board.dependency_chain(*center, cancelled).map(Arc::new))
            }
            BoardWork::Full { .. } => panic!("ожидалась цепочка готового графа"),
        };
        state.complete_plugin_board(PluginBoardCompleted { request, outcome });
    }

    fn chain_fixture_board() -> GraphBoard {
        use msstudio_projects::plugin_graph::{
            GraphNode, GraphRelation, NodeStatus, RelationKind, Strength,
        };
        let nodes = ["Alpha", "Beta", "Optional", "Caller", "Required"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| GraphNode {
                name: name.into(),
                version: None,
                status: if matches!(i, 2 | 4) {
                    NodeStatus::Missing
                } else {
                    NodeStatus::Present
                },
                aliases: Vec::new(),
                jar: (!matches!(i, 2 | 4)).then(|| format!("plugins/{name}.jar").into()),
                platforms: Vec::new(),
                candidates: Vec::new(),
                bootstrapper: false,
            })
            .collect();
        let relations = [
            (0, 1, Strength::Soft),
            (1, 2, Strength::Soft),
            (1, 4, Strength::Hard),
            (3, 0, Strength::Hard),
        ]
        .into_iter()
        .map(|(source, target, strength)| GraphRelation {
            source,
            target,
            strength,
            kind: RelationKind::Dependency,
            declarations: Vec::new(),
            cyclic: false,
            cycle_phases: Vec::new(),
            optional_order_cycle_phases: Vec::new(),
            hard_presence_cycle: false,
            reciprocal: None,
        })
        .collect();
        let graph = DependencyGraph {
            self_provided: Default::default(),
            nodes,
            relations,
            displayed: vec![0, 1, 2, 3],
            complete: true,
            runtime_known: true,
            paper_loader: false,
            legacy_paper: false,
        };
        let overview = graph.installed_projection(|| false).unwrap();
        GraphBoard {
            signature: GraphSignature([17; 32]),
            graph,
            overview,
            cache_hit: false,
        }
    }

    #[test]
    fn installed_overview_and_chain_reuse_snapshot_and_reject_hidden_optional() {
        let fixture = EditingFixture::config();
        let mut state = fixture.state;
        let root = state.workspace.active_root().unwrap();
        let file = state.workspace.active_file().unwrap();
        let now = Instant::now();
        state.dispatch(Action::OpenPluginDependencies(root));
        state.sync_plugin_board(now);
        let request = state.take_plugin_board_request().unwrap();
        let ready = ReadyBoard::new(chain_fixture_board());
        let original = ready.board.clone();
        state.complete_plugin_board(PluginBoardCompleted {
            request,
            outcome: BoardOutcome::Full(Ok(ready)),
        });

        // Никакой второй раскладки: карта уже в подтверждённом снимке.
        assert_eq!(original.overview.nodes, [0, 1, 3, 4]);
        assert_eq!(original.overview.relations, [0, 2, 3]);
        assert_eq!(state.plugin_board.visible_relations(), Some(&[0, 2, 3][..]));
        assert!(state.take_plugin_board_request().is_none());
        assert_eq!(
            state.dispatch_plugin_board(PluginBoardAction::Select(Some(2))),
            Effect::None
        );
        assert_eq!(
            state.dispatch_plugin_board(PluginBoardAction::SelectEdge(Some(1))),
            Effect::None
        );

        // Видимую необязательную зависимость сохраняем, отсутствующую
        // необязательную не показываем, обязательная ошибка остаётся.
        assert_eq!(
            state.dispatch_plugin_board(PluginBoardAction::Select(Some(0))),
            Effect::Changed
        );
        let obsolete = state.take_plugin_board_request().unwrap();
        assert_eq!(
            state.dispatch_plugin_board(PluginBoardAction::Select(Some(1))),
            Effect::Changed
        );
        assert!(obsolete.cancel.load(Ordering::Relaxed));
        finish_focus(&mut state, obsolete);
        assert!(state.plugin_board.focused.is_none());
        let request = state.take_plugin_board_request().unwrap();
        finish_focus(&mut state, request);
        assert_eq!(
            state.dispatch_plugin_board(PluginBoardAction::Select(Some(0))),
            Effect::Changed
        );
        let request = state.take_plugin_board_request().unwrap();
        finish_focus(&mut state, request);
        let model = state.plugin_board_model().unwrap();
        let focus = model.focused.unwrap().unwrap();
        assert!(model.chain_active);
        assert_eq!(focus.nodes, [0, 1, 4]);
        assert_eq!(focus.relations, [0, 2]);
        assert!(Arc::ptr_eq(model.board.as_ref().unwrap(), &original));
        for hidden in [1, 3] {
            assert_eq!(
                state.dispatch_plugin_board(PluginBoardAction::SelectEdge(Some(hidden))),
                Effect::None
            );
        }
        assert_eq!(
            state.dispatch_plugin_board(PluginBoardAction::SelectEdge(Some(2))),
            Effect::Changed
        );
        assert_eq!(state.plugin_board.selected, Some(0));
        assert!(state.clear_plugin_board_selection());
        assert!(state.plugin_board.chain_active);
        assert!(state.clear_plugin_board_selection());
        assert!(!state.plugin_board.chain_active);
        assert_eq!(state.plugin_board.selected, Some(0));
        assert!(Arc::ptr_eq(
            state.plugin_board_model().unwrap().board.as_ref().unwrap(),
            &original
        ));
        assert_eq!(state.plugin_board.visible_relations(), Some(&[0, 2, 3][..]));
        assert!(state.take_plugin_board_request().is_none());

        // Смена вкладки отменяет только вычисление цепочки. Полный индекс
        // деклараций сохранён для инспектора и диагностического слоя.
        assert_eq!(
            state.dispatch_plugin_board(PluginBoardAction::Select(Some(0))),
            Effect::Changed
        );
        let pending = state.take_plugin_board_request().unwrap();
        state.dispatch(Action::OpenFile(file));
        assert!(pending.cancel.load(Ordering::Relaxed));
        finish_focus(&mut state, pending);
        assert!(state.plugin_board.focused.is_none());
        assert!(state.take_plugin_board_request().is_none());
        assert_eq!(original.graph.displayed, [0, 1, 2, 3]);
    }

    #[test]
    fn board_tab_switches_without_mutating_or_closing_hidden_file() {
        let fixture = EditingFixture::config();
        let mut state = fixture.state;
        let root = state.workspace.active_root().unwrap();
        let file = state.workspace.active_file().unwrap();
        let now = Instant::now();
        let old_caret = state.workspace.caret(file);
        let token = state.editor_input_target().unwrap().0;
        assert_eq!(
            state.dispatch(Action::OpenPluginDependencies(root)),
            Effect::Changed
        );
        state.sync_plugin_board(now);
        let model = state.model();
        assert!(model.editor.plugin_board.as_ref().unwrap().selected);
        assert!(model.editor.plugin_board.as_ref().unwrap().model.is_some());
        assert!(model.editor.tabs.iter().all(|tab| !tab.selected));
        assert!(model.editor.document.is_none());
        assert!(model.status.caret.is_none() && model.status.language.is_none());
        assert!(state.visible_dialog_window_kind().is_none());
        assert!(state.editor_input_target().is_none());
        assert!(!state.apply_editor_batch(token, now).changed);
        assert_eq!(state.dispatch(Action::SetCaret(file, 2, 1)), Effect::None);
        assert_eq!(state.workspace.caret(file), old_caret);
        let request = state.take_plugin_board_request().unwrap();

        // Открытая, но неактивная вкладка остаётся в ленте; запрос отменён.
        assert_eq!(state.dispatch(Action::OpenFile(file)), Effect::Changed);
        assert!(request.cancel.load(Ordering::Relaxed));
        state.sync_plugin_board(now);
        assert!(state.take_plugin_board_request().is_none());
        let model = state.model();
        assert!(!model.editor.plugin_board.as_ref().unwrap().selected);
        assert!(model.editor.plugin_board.as_ref().unwrap().model.is_none());
        assert_eq!(model.editor.document.as_ref().unwrap().id, file);
        assert!(state.editor_input_target().is_some());

        assert_eq!(
            state.dispatch(Action::PluginBoard(root, PluginBoardAction::Activate)),
            Effect::Changed
        );
        assert!(state.plugin_board_active());
        assert_eq!(state.dispatch(Action::NextFile), Effect::Changed);
        assert!(!state.plugin_board_active());
        assert_eq!(state.dispatch(Action::PreviousFile), Effect::Changed);
        assert!(state.plugin_board_active());
        assert_eq!(state.dispatch(Action::CloseFocusedContent), Effect::Changed);
        assert!(!state.plugin_board_open());
        assert!(state.workspace.open_files().contains(&file));
        assert_eq!(state.workspace.active_file(), Some(file));
    }

    #[test]
    fn inactive_tab_releases_board_at_deadline_and_cancels_deadline_on_return() {
        let fixture = EditingFixture::config();
        let mut state = fixture.state;
        let root = state.workspace.active_root().unwrap();
        let file = state.workspace.active_file().unwrap();
        let now = Instant::now();
        state.dispatch(Action::OpenPluginDependencies(root));
        state.sync_plugin_board(now);
        let request = state.take_plugin_board_request().unwrap();
        let board = ReadyBoard::new(
            fixture
                .repo
                .plugin_graph_board(&request.scope.watch, &request.source, &request.cancel)
                .unwrap(),
        );
        let signature = board.board.signature;
        let weak = Arc::downgrade(&board.board);
        state.complete_plugin_board(PluginBoardCompleted {
            request,
            outcome: BoardOutcome::Full(Ok(board)),
        });
        state.dispatch(Action::OpenFile(file));
        let expires = state.plugin_board.deadline.unwrap();
        state.sync_plugin_board(expires - Duration::from_secs(1));
        assert!(weak.upgrade().is_some());
        assert!(state.take_plugin_board_request().is_none());
        assert!(state.plugin_board_open() && !state.plugin_board_active());
        state.dispatch(Action::PluginBoard(root, PluginBoardAction::Activate));
        state.sync_plugin_board(now);
        assert!(state.plugin_board.ready());
        assert!(state.plugin_board.deadline.is_none());
        state.dispatch(Action::OpenFile(file));
        let expires = state.plugin_board.deadline.unwrap();
        state.sync_plugin_board(expires);
        assert!(weak.upgrade().is_none());
        assert!(state.plugin_board_open() && !state.plugin_board_active());
        assert!(state.plugin_board.focused.is_none());
        assert_eq!(state.plugin_board.signature, Some(signature));
        assert!(state.take_plugin_board_request().is_none());
        state.dispatch(Action::PluginBoard(root, PluginBoardAction::Activate));
        state.sync_plugin_board(now);
        assert!(state.take_plugin_board_request().is_some());
    }

    #[test]
    fn board_cache_does_not_own_replaced_artifact_snapshot() {
        let fixture = EditingFixture::config();
        let mut state = fixture.state;
        let root = state.workspace.active_root().unwrap();
        let now = Instant::now();
        state.dispatch(Action::OpenPluginDependencies(root));
        let source = Arc::new(BuildArtifacts::incomplete());
        let weak_source = Arc::downgrade(&source);
        state.plugin_board.update_confirmed(Some(source.clone()));
        let request = state.take_plugin_board_request().unwrap();
        let board = ReadyBoard::new(
            fixture
                .repo
                .plugin_graph_board(&request.scope.watch, &source, &request.cancel)
                .unwrap(),
        );
        let weak_board = Arc::downgrade(&board.board);
        state.complete_plugin_board(PluginBoardCompleted {
            request,
            outcome: BoardOutcome::Full(Ok(board)),
        });
        drop(source);
        assert!(weak_source.upgrade().is_some());
        state.dispatch_plugin_board(PluginBoardAction::Close);
        assert!(weak_source.upgrade().is_none());
        assert!(weak_board.upgrade().is_some());
        state.sync_plugin_board(now);
        assert!(state.take_plugin_board_request().is_none());
    }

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
        assert!(state.take_plugin_board_request().is_none());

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
