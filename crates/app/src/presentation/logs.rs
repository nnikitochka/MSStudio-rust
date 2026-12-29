//! Scoped, event-driven Logs list and bounded read-only viewer.
use super::{Effect, FocusTarget, LargePageAction, PanelId, Presentation};
use crate::domain::projects::{
    DURATION_BATCH, LARGE_WINDOW_KEEP_BYTES, LargeWindowPosition, LogAnalysis, LogAnalysisResult,
    LogEntry, LogError, LogHit, LogIdentity, LogListing, LogScope, LogSearchResult, LoggerProfile,
    MAX_QUERY_CHARS, OpenLog, WatchEvent,
};
use crate::localization::Key;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

mod display;
pub use display::{DisplayLogPage, LogByteMap, severity_style};

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
const DURATION_QUIET: Duration = Duration::from_millis(600);

#[derive(Clone, Copy)]
enum DurationOutcome {
    Verified(LogAnalysis),
    // A changed/missing/unreadable file is not a verified negative.
    // Suppress repeated demands only until the next list revision/reopen.
    Unverified,
}
type Durations = HashMap<LogIdentity, DurationOutcome>;

#[derive(Debug)]
pub enum LogOperation {
    List(LogScope),
    Duration {
        scope: LogScope,
        entries: Vec<LogEntry>,
    },
    Search {
        scope: LogScope,
        listing: Arc<LogListing>,
        query: Arc<str>,
    },
    Open {
        scope: LogScope,
        relative: std::path::PathBuf,
        previous: Option<Arc<OpenLog>>,
        profile: Option<Arc<LoggerProfile>>,
        hit: Option<Box<LogHit>>,
    },
    Page {
        handle: Arc<OpenLog>,
        profile: Arc<LoggerProfile>,
        position: LargeWindowPosition,
    },
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    List,
    Duration,
    Search,
    Open,
    Page,
}
impl LogOperation {
    fn kind(&self) -> Kind {
        match self {
            Self::List(_) => Kind::List,
            Self::Duration { .. } => Kind::Duration,
            Self::Search { .. } => Kind::Search,
            Self::Open { .. } => Kind::Open,
            Self::Page { .. } => Kind::Page,
        }
    }
}
#[derive(Debug)]
pub struct LogRequest {
    pub serial: u64,
    pub cancel: Arc<AtomicBool>,
    pub operation: LogOperation,
}
pub enum LogResult {
    List(LogListing),
    Duration(Vec<LogAnalysisResult>),
    Search(LogSearchResult),
    Open(Arc<OpenLog>, DisplayLogPage),
    Page(DisplayLogPage),
    Failed(LogError),
}
pub struct LogQueryEdit {
    pub scope_generation: u64,
    pub text: String,
}

#[derive(Clone)]
pub struct LogsModel {
    pub generation: u64,
    pub scope_generation: u64,
    pub listing: Option<Arc<LogListing>>,
    durations: Arc<Durations>,
    duration_quiet: Arc<HashSet<LogIdentity>>,
    duration_available: bool,
    pub profile: Option<Arc<LoggerProfile>>,
    pub selected: Option<usize>,
    pub query: Arc<str>,
    pub content: Option<Arc<LogSearchResult>>,
    pub search_pending: bool,
    pub search_stale: bool,
    pub search_error: bool,
    pub busy: bool,
    pub notice: Option<Key>,
    pub watch_available: Option<bool>,
    pub active: bool,
    pub has_scope: bool,
}
impl LogsModel {
    #[cfg(any(test, feature = "test-support"))]
    pub fn ui_lab_fixture(query: &str, empty: bool, run_root: &std::path::Path) -> Self {
        let mut model = LogsState::default().model(true);
        model.has_scope = true;
        model.query = Arc::from(query);
        model.selected = (!empty).then_some(0);
        if empty {
            model.listing = Some(Arc::new(LogListing {
                rows: Vec::new(),
                missing: false,
                limited: false,
            }));
            return model;
        }
        // Real repository listing and severity/duration analysis on isolated generated files.
        // One fixture per runner process, never read the owner's project or profile.
        static SAMPLE: std::sync::OnceLock<(Arc<LogListing>, Arc<Durations>)> =
            std::sync::OnceLock::new();
        let (listing, durations) = SAMPLE.get_or_init(|| {
            use crate::domain::projects::{LogsRepository, ProjectRepository};
            use flate2::{Compression, write::GzEncoder};
            use std::{fs, io::Write};
            let dir = run_root.join("fixture-logs");
            fs::create_dir(&dir).unwrap();
            let root = dir.join("server");
            fs::create_dir_all(root.join("logs")).unwrap();
            let repo = ProjectRepository::new(dir.join("metadata"));
            let project = repo.create("UI Lab Logs").unwrap();
            let project = repo.add_root(&project.id(), "Fixture", &root).unwrap();
            let scope = LogScope { project: project.id(), binding: project.roots()[0].binding() };
            let logs = LogsRepository::new(&repo);
            let cancel = AtomicBool::new(false);
            for i in 0..24 {
                let mut body = String::from("[00:00:00 INFO]: start\n");
                let warnings = if i == 2 { 873 } else { i * 7 };
                for _ in 0..warnings { body.push_str("[00:00:01 WARN]: fixture warning\n"); }
                for _ in 0..(i % 4) { body.push_str("[00:00:02 ERROR]: fixture error\n"); }
                body.push_str(&format!("[{:02}:05:06 INFO]: stop\n", i % 24));
                let path = root.join("logs").join(if i == 0 { "latest.log".to_owned() } else { format!("2026-12-{:02}-1.log.gz", 27 - i) });
                let mut file = fs::File::options().write(true).create_new(true).open(path).unwrap();
                if i == 0 {
                    file.write_all(body.as_bytes()).unwrap();
                } else {
                    let mut gzip = GzEncoder::new(&mut file, Compression::fast());
                    gzip.write_all(body.as_bytes()).unwrap();
                    gzip.finish().unwrap();
                }
                file.set_times(fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_000 - i as u64 * 86_400))).unwrap();
            }
            let listing = logs.list(&scope, &cancel).unwrap();
            let durations: Durations = listing.rows.iter().map(|row| {
                let identity = row.identity.clone().expect("fixture file stamp");
                let analysis = logs.analyze(&scope, row, &cancel).unwrap();
                assert!(analysis.duration.is_some() && analysis.counts.is_some());
                (identity, DurationOutcome::Verified(analysis))
            }).collect();
            assert_eq!(listing.rows.len(), 24);
            assert!(durations.values().any(|outcome| matches!(outcome, DurationOutcome::Verified(a) if a.counts.is_some_and(|c| c.warnings == 873))));
            (Arc::new(listing), Arc::new(durations))
        });
        model.listing = Some(listing.clone());
        model.durations = durations.clone();
        model
    }

    pub fn analysis(&self, row: usize) -> Option<LogAnalysis> {
        let identity = self.listing.as_ref()?.rows.get(row)?.identity.as_ref()?;
        match self.durations.get(identity)? {
            DurationOutcome::Verified(analysis) => Some(*analysis),
            DurationOutcome::Unverified => None,
        }
    }
    pub fn wants_duration(&self, row: usize) -> bool {
        self.duration_available
            && self
                .listing
                .as_ref()
                .and_then(|list| list.rows.get(row))
                .and_then(|entry| entry.identity.as_ref())
                .is_some_and(|identity| {
                    !self.durations.contains_key(identity)
                        && !self.duration_quiet.contains(identity)
                })
    }
    pub fn hit(&self, row: usize) -> Option<&LogHit> {
        let entry = self.listing.as_ref()?.rows.get(row)?;
        self.content
            .as_ref()?
            .hits
            .binary_search_by(|h| h.relative().cmp(&entry.relative))
            .ok()
            .and_then(|index| self.content.as_ref()?.hits.get(index))
            .filter(|h| h.matches_entry(entry))
    }
    pub fn name_rows(&self, query: &str) -> Vec<usize> {
        let Some(listing) = &self.listing else {
            return Vec::new();
        };
        let lower = query.to_lowercase();
        listing
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| lower.is_empty() || row.name.to_lowercase().contains(&lower))
            .map(|(i, _)| i)
            .collect()
    }
    pub fn filtered_rows(&self) -> Vec<usize> {
        let Some(listing) = &self.listing else {
            return Vec::new();
        };
        if self.query.is_empty() {
            return (0..listing.rows.len()).collect();
        }
        let lower = self.query.to_lowercase();
        let mut names = Vec::new();
        let mut contents = Vec::new();
        // Name hits first; each group preserves list order.
        for (i, row) in listing.rows.iter().enumerate() {
            if row.name.to_lowercase().contains(&lower) {
                names.push(i);
            } else if self.hit(i).is_some() {
                contents.push(i);
            }
        }
        names.extend(contents);
        names
    }
}
#[derive(Clone)]
pub struct LogViewerModel {
    pub id: u64,
    pub name: Arc<str>,
    pub active: bool,
    pub page: Option<DisplayLogPage>,
    pub busy: bool,
    pub notice: Option<Key>,
    pub seed_query: Option<Arc<str>>,
}
struct Viewer {
    id: u64,
    name: Arc<str>,
    active: bool,
    handle: Option<Arc<OpenLog>>,
    page: Option<DisplayLogPage>,
    anchor: u64,
    loading: bool,
    notice: Option<Key>,
    seed_query: Option<Arc<str>>,
}
struct Pending {
    serial: u64,
    cancel: Arc<AtomicBool>,
    kind: Kind,
    duration_identities: Vec<LogIdentity>,
}

#[derive(Default)]
pub(super) struct LogsState {
    scope: Option<LogScope>,
    shown: bool,
    generation: u64,
    scope_generation: u64,
    serial: u64,
    selected: Option<usize>,
    listing: Option<Arc<LogListing>>,
    durations: Arc<Durations>,
    duration_quiet: Arc<HashSet<LogIdentity>>,
    duration_due: Option<Instant>,
    notice: Option<Key>,
    viewer: Option<Viewer>,
    /// A single current-scope profile survives closing/hiding the viewer.
    /// Only the worker validates its physical evidence before re-use.
    profile_cache: Option<Arc<LoggerProfile>>,
    queued: Option<LogRequest>,
    inflight: Option<Pending>,
    list_dirty: bool,
    watch_available: Option<bool>,
    query: Arc<str>,
    content: Option<Arc<LogSearchResult>>,
    search_due: Option<Instant>,
    search_stale: bool,
    search_error: bool,
}
impl Drop for LogsState {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl LogsState {
    fn cancel(&mut self) {
        if let Some(pending) = self.inflight.take() {
            pending.cancel.store(true, Ordering::Relaxed);
        }
        self.queued = None;
    }
    fn cancel_background(&mut self) {
        match self.inflight.as_ref().map(|p| p.kind) {
            Some(Kind::Duration) => self.cancel(),
            Some(Kind::List) => {
                self.cancel();
                self.list_dirty = true;
            }
            Some(Kind::Search) => {
                self.cancel();
                if !self.query.is_empty() {
                    self.search_due = Some(Instant::now());
                }
            }
            _ => {}
        }
    }
    fn request(&mut self, operation: LogOperation) {
        debug_assert!(self.inflight.is_none());
        self.serial = self.serial.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.inflight = Some(Pending {
            serial: self.serial,
            cancel: cancel.clone(),
            kind: operation.kind(),
            duration_identities: match &operation {
                LogOperation::Duration { entries, .. } => entries
                    .iter()
                    .filter_map(|entry| entry.identity.clone())
                    .collect(),
                _ => Vec::new(),
            },
        });
        self.queued = Some(LogRequest {
            serial: self.serial,
            cancel,
            operation,
        });
    }
    fn clear_list(&mut self) {
        self.listing = None;
        self.duration_due = None;
        self.duration_quiet = Arc::default();
        Arc::make_mut(&mut self.durations)
            .retain(|_, result| matches!(result, DurationOutcome::Verified(_)));
        self.selected = None;
        self.notice = None;
        self.watch_available = None;
        self.query = "".into();
        self.content = None;
        self.search_due = None;
        self.search_stale = false;
        self.search_error = false;
        self.list_dirty = false;
        self.generation = self.generation.wrapping_add(1);
        self.scope_generation = self.scope_generation.wrapping_add(1);
    }
    fn sync(&mut self, scope: Option<LogScope>, shown: bool) -> bool {
        let changed = self.scope != scope;
        let newly_shown = shown && !self.shown;
        if changed {
            self.cancel();
            self.scope = scope;
            self.viewer = None;
            self.profile_cache = None;
            self.durations = Arc::default();
            self.clear_list();
        } else if !shown && self.shown {
            self.cancel_background();
            self.clear_list();
        }
        self.shown = shown;
        if shown && (changed || newly_shown) {
            self.list_dirty = true;
        }
        self.tick(Instant::now());
        changed || newly_shown
    }
    fn tick(&mut self, now: Instant) {
        if self.duration_due.is_some_and(|due| due <= now) {
            self.duration_due = None;
            self.duration_quiet = Arc::default();
        }
        if !self.shown || self.inflight.is_some() {
            return;
        }
        // User-due content search gets priority once a listing exists;
        // continuous rotations/close-writes may not starve it.
        if self.search_due.is_some_and(|due| due <= now)
            && !self.query.is_empty()
            && let Some(scope) = self.scope.clone()
            && let Some(listing) = self.listing.clone()
        {
            self.search_due = None;
            self.request(LogOperation::Search {
                scope,
                listing,
                query: self.query.clone(),
            });
        } else if self.list_dirty
            && let Some(scope) = self.scope.clone()
        {
            self.list_dirty = false;
            self.notice = None;
            self.request(LogOperation::List(scope));
        }
    }
    fn deadline(&self) -> Option<Duration> {
        if !self.shown || self.inflight.is_some() || self.listing.is_none() {
            return None;
        }
        self.search_due
            .into_iter()
            .chain(self.duration_due)
            .min()
            .map(|due| due.saturating_duration_since(Instant::now()))
    }
    fn query(&mut self, edit: LogQueryEdit) -> bool {
        if !self.shown || edit.scope_generation != self.scope_generation {
            return false;
        }
        let text: String = edit
            .text
            .chars()
            .take(MAX_QUERY_CHARS)
            .filter(|c| !matches!(c, '\0' | '\n' | '\r'))
            .collect();
        if self.query.as_ref() == text {
            return false;
        }
        if self
            .inflight
            .as_ref()
            .is_some_and(|p| matches!(p.kind, Kind::Search | Kind::Duration))
        {
            self.cancel();
        }
        self.query = text.into();
        self.selected = None;
        self.content = None;
        self.search_stale = false;
        self.search_error = false;
        self.search_due = (!self.query.is_empty()).then(|| Instant::now() + SEARCH_DEBOUNCE);
        true
    }
    fn search_now(&mut self) -> bool {
        if !self.shown
            || self.query.is_empty()
            || self
                .inflight
                .as_ref()
                .is_some_and(|p| p.kind == Kind::Search)
        {
            return false;
        }
        if self
            .inflight
            .as_ref()
            .is_some_and(|p| p.kind == Kind::Duration)
        {
            self.cancel();
        }
        self.search_due = Some(Instant::now());
        self.search_error = false;
        self.tick(Instant::now());
        true
    }
    fn watch(&mut self, event: WatchEvent) -> bool {
        if !self.shown || self.scope.as_ref() != Some(&event.scope) {
            return false;
        }
        let changed = self.watch_available != Some(event.available);
        self.watch_available = Some(event.available);
        // Initial watcher-ready notification closes race with first listing;
        // structural bursts coalesce while a viewer page/search is in flight.
        self.list_dirty = true;
        if self
            .inflight
            .as_ref()
            .is_some_and(|p| p.kind == Kind::Duration)
        {
            self.cancel();
        }
        self.tick(Instant::now());
        changed || self.inflight.as_ref().is_some_and(|p| p.kind == Kind::List)
    }
    fn duration_available(&self) -> bool {
        self.shown && self.inflight.is_none() && self.search_due.is_none() && !self.list_dirty
    }
    fn measure_durations(&mut self, generation: u64, rows: &[usize]) -> bool {
        if !self.duration_available() {
            return false;
        }
        let Some(scope) = self.scope.clone() else {
            return false;
        };
        let mut entries: Vec<LogEntry> = Vec::new();
        for &row in rows.iter().take(DURATION_BATCH) {
            let Some(entry) = self.entry(generation, row) else {
                continue;
            };
            if entry.identity.as_ref().is_none_or(|id| {
                self.durations.contains_key(id)
                    || self.duration_quiet.contains(id)
                    || entries
                        .iter()
                        .any(|entry| entry.identity.as_ref() == Some(id))
            }) {
                continue;
            }
            entries.push(entry.clone());
        }
        if entries.is_empty() {
            return false;
        }
        self.request(LogOperation::Duration { scope, entries });
        true
    }
    fn entry(&self, generation: u64, row: usize) -> Option<&LogEntry> {
        (generation == self.generation && self.shown)
            .then(|| self.listing.as_ref()?.rows.get(row))
            .flatten()
    }
    fn content_hit(&self, entry: &LogEntry) -> Option<LogHit> {
        self.content
            .as_ref()?
            .hits
            .iter()
            .find(|h| h.matches_entry(entry))
            .cloned()
    }
    fn open(&mut self, generation: u64, row: usize) -> bool {
        let Some(entry) = self.entry(generation, row).cloned() else {
            return false;
        };
        let Some(scope) = self.scope.clone() else {
            return false;
        };
        if self.inflight.as_ref().is_some_and(|p| p.kind == Kind::Open) {
            return false;
        }
        if self.inflight.as_ref().is_some_and(|p| p.kind == Kind::Page) {
            self.cancel();
        }
        self.cancel_background();
        self.selected = Some(row);
        let hit = self.content_hit(&entry);
        let seed_query = hit.as_ref().map(|hit| hit.query().clone());
        let previous = self.viewer.as_ref().and_then(|v| v.handle.clone());
        self.request(LogOperation::Open {
            scope,
            relative: entry.relative.clone(),
            previous,
            profile: self.profile_cache.clone(),
            hit: hit.map(Box::new),
        });
        self.viewer = Some(Viewer {
            id: self.serial,
            name: entry.name,
            active: true,
            handle: None,
            page: None,
            anchor: 0,
            loading: true,
            notice: None,
            seed_query,
        });
        true
    }
    fn page(&mut self, id: u64, action: LargePageAction) -> bool {
        let Some(viewer) = &mut self.viewer else {
            return false;
        };
        if !viewer.active || viewer.id != id || viewer.notice.is_some() {
            return false;
        }
        let (Some(handle), Some(page)) = (viewer.handle.clone(), viewer.page.as_ref()) else {
            return false;
        };
        let current = |generation, start, len| {
            generation == id && page.offset == start && page.end - page.offset == u64::from(len)
        };
        let position = match action {
            LargePageAction::Remember {
                generation,
                window_start,
                window_len,
                anchor,
            } if current(generation, window_start, window_len) && anchor <= window_len => {
                viewer.anchor = window_start + u64::from(anchor);
                return false; // no I/O, no layout change or timer
            }
            LargePageAction::Seek {
                generation,
                byte,
                passive,
            } if generation == id && byte <= page.total && (!passive || !viewer.loading) => {
                LargeWindowPosition::Seek(byte)
            }
            LargePageAction::Shift {
                generation,
                window_start,
                window_len,
                anchor,
                keep_start,
                keep_end,
                forward,
            } if !viewer.loading
                && current(generation, window_start, window_len)
                && keep_start <= anchor
                && anchor <= keep_end
                && keep_end <= window_len
                && usize::from(keep_end - keep_start) <= LARGE_WINDOW_KEEP_BYTES
                && (if forward {
                    keep_end == window_len && page.end < page.total
                } else {
                    keep_start == 0 && page.offset > 0
                }) =>
            {
                LargeWindowPosition::Shift {
                    anchor: window_start + u64::from(anchor),
                    keep_start: window_start + u64::from(keep_start),
                    keep_end: window_start + u64::from(keep_end),
                    forward,
                }
            }
            _ => return false,
        };
        let profile = page.profile.clone();
        viewer.loading = true;
        // A newer explicit seek replaces the previous queued/in-flight
        // request; ProjectIo still permits only one actual worker.
        if self.inflight.as_ref().is_some_and(|p| p.kind == Kind::Page) {
            self.cancel();
        }
        self.cancel_background();
        self.request(LogOperation::Page {
            handle,
            profile,
            position,
        });
        true
    }
    fn complete(&mut self, serial: u64, result: LogResult) -> bool {
        let Some(p) = self.inflight.as_ref().filter(|p| p.serial == serial) else {
            return false;
        };
        let kind = p.kind;
        let duration_identities = p.duration_identities.clone();
        self.inflight = None;
        match result {
            LogResult::List(listing) => {
                let changed = self.listing.as_ref().is_none_or(|old| {
                    old.rows != listing.rows
                        || old.missing != listing.missing
                        || old.limited != listing.limited
                });
                if changed {
                    let identities: HashSet<_> = listing
                        .rows
                        .iter()
                        .filter_map(|row| row.identity.as_ref())
                        .collect();
                    if let Some(old) = &self.listing {
                        // Debounce changed physical identities only. An active
                        // latest.log must not starve unchanged archive rows.
                        let previous: HashSet<_> = old
                            .rows
                            .iter()
                            .filter_map(|row| row.identity.as_ref())
                            .collect();
                        let quiet: HashSet<_> = identities
                            .difference(&previous)
                            .map(|id| (*id).clone())
                            .collect();
                        self.duration_due =
                            (!quiet.is_empty()).then(|| Instant::now() + DURATION_QUIET);
                        self.duration_quiet = Arc::new(quiet);
                    }
                    Arc::make_mut(&mut self.durations).retain(|id, result| {
                        identities.contains(id) && matches!(result, DurationOutcome::Verified(_))
                    });
                    let selected = self
                        .selected
                        .and_then(|i| self.listing.as_ref()?.rows.get(i))
                        .map(|row| row.relative.clone());
                    self.selected = selected
                        .and_then(|path| listing.rows.iter().position(|row| row.relative == path));
                    self.generation = self.generation.wrapping_add(1);
                    if let Some(content) = &self.content {
                        let hits = content
                            .hits
                            .iter()
                            .filter(|hit| listing.rows.iter().any(|row| hit.matches_entry(row)))
                            .cloned()
                            .collect();
                        self.content = Some(Arc::new(LogSearchResult {
                            hits,
                            searched: content.searched,
                            failed: content.failed,
                            limited: content.limited,
                        }));
                        self.search_stale = !self.query.is_empty();
                    }
                    self.listing = Some(Arc::new(listing));
                }
            }
            LogResult::Duration(results) => {
                let outcomes = Arc::make_mut(&mut self.durations);
                for (identity, result) in results {
                    if !duration_identities.contains(&identity) {
                        continue;
                    }
                    match result {
                        Ok(duration) => {
                            outcomes.insert(identity, DurationOutcome::Verified(duration));
                        }
                        Err(LogError::Cancelled) => {}
                        Err(_) => {
                            outcomes.insert(identity, DurationOutcome::Unverified);
                        }
                    }
                }
            }
            LogResult::Search(result) => {
                self.content = Some(Arc::new(result));
                self.search_stale = false;
                self.search_error = false;
            }
            LogResult::Open(handle, page) => {
                if let Some(viewer) = &mut self.viewer {
                    viewer.handle = Some(handle);
                    self.profile_cache = Some(page.profile.clone());
                    viewer.anchor = page.anchor;
                    viewer.page = Some(page);
                    viewer.loading = false;
                }
            }
            LogResult::Page(page) => {
                if let Some(viewer) = &mut self.viewer {
                    viewer.loading = false;
                    // Passive prefetch must not yank a user who reversed
                    // direction while I/O was in flight outside the overlap.
                    if page.seek || (page.offset..=page.end).contains(&viewer.anchor) {
                        if page.seek {
                            viewer.anchor = page.anchor;
                        }
                        self.profile_cache = Some(page.profile.clone());
                        viewer.page = Some(page);
                    }
                }
            }
            LogResult::Failed(error) => match kind {
                Kind::Duration => {
                    if error != LogError::Cancelled {
                        let outcomes = Arc::make_mut(&mut self.durations);
                        for identity in duration_identities {
                            outcomes.insert(identity, DurationOutcome::Unverified);
                        }
                    }
                }
                Kind::Search => self.search_error = true,
                Kind::Open | Kind::Page => {
                    if let Some(viewer) = &mut self.viewer {
                        viewer.loading = false;
                        viewer.notice = Some(error_key(error));
                    }
                }
                Kind::List => {
                    self.notice = Some(error_key(error));
                    self.listing = None;
                    self.selected = None;
                    self.generation = self.generation.wrapping_add(1);
                    self.content = None;
                    self.search_due = None;
                    self.search_error = !self.query.is_empty();
                }
            },
        }
        self.tick(Instant::now());
        true
    }
    pub(super) fn active(&self) -> bool {
        self.viewer.as_ref().is_some_and(|v| v.active)
    }
    pub(super) fn active_viewer_id(&self) -> Option<u64> {
        self.viewer
            .as_ref()
            .filter(|viewer| viewer.active)
            .map(|viewer| viewer.id)
    }
    pub(super) fn viewer_id(&self) -> Option<u64> {
        self.viewer.as_ref().map(|viewer| viewer.id)
    }
    pub(super) fn blur(&mut self) -> bool {
        let changed = self
            .viewer
            .as_mut()
            .is_some_and(|v| std::mem::replace(&mut v.active, false));
        if changed && self.inflight.as_ref().is_some_and(|p| p.kind == Kind::Page) {
            self.cancel();
            if let Some(viewer) = &mut self.viewer {
                viewer.loading = false;
            }
        }
        changed
    }
    pub(super) fn close(&mut self) -> bool {
        if self.viewer.as_ref().is_some_and(|v| v.loading) {
            self.cancel();
        }
        self.viewer.take().is_some()
    }
    pub(super) fn model(&self, active: bool) -> LogsModel {
        let pending = self.inflight.as_ref().map(|p| p.kind);
        LogsModel {
            generation: self.generation,
            scope_generation: self.scope_generation,
            listing: self.listing.clone(),
            durations: self.durations.clone(),
            duration_quiet: self.duration_quiet.clone(),
            duration_available: self.duration_available(),
            profile: self.profile_cache.clone(),
            selected: self.selected,
            query: self.query.clone(),
            content: self.content.clone(),
            search_pending: self.search_due.is_some() || pending == Some(Kind::Search),
            search_stale: self.search_stale,
            search_error: self.search_error,
            busy: matches!(pending, Some(Kind::Open))
                || (self.listing.is_none() && pending == Some(Kind::List)),
            notice: self.notice,
            watch_available: self.watch_available,
            active,
            has_scope: self.scope.is_some(),
        }
    }
    pub(super) fn viewer_model(&self) -> Option<LogViewerModel> {
        self.viewer.as_ref().map(|viewer| LogViewerModel {
            id: viewer.id,
            name: viewer.name.clone(),
            active: viewer.active,
            page: if viewer.active {
                viewer.page.clone().map(|mut page| {
                    page.anchor = viewer.anchor;
                    page
                })
            } else {
                None
            },
            busy: viewer.loading,
            notice: viewer.notice,
            seed_query: viewer.seed_query.clone(),
        })
    }
}
fn error_key(error: LogError) -> Key {
    match error {
        LogError::Changed => Key::LogsChanged,
        LogError::Archive => Key::LogsInvalidArchive,
        LogError::Limit => Key::LogsArchiveLimit,
        _ => Key::LogsError,
    }
}
impl Presentation {
    fn log_scope(&self) -> Option<LogScope> {
        let project = self.workspace.project_id()?;
        let root = self.workspace.active_root()?;
        Some(LogScope {
            project,
            binding: self.workspace.root_binding(root)?.clone(),
        })
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn ui_lab_seed_registered_logs(
        &mut self,
        repo: &crate::domain::projects::ProjectRepository,
    ) {
        // Precompute all generated log analyses so the frozen visual fixture
        // cannot dispatch more asynchronous demands to the disabled worker.
        self.sync_logs();
        let scope = self.log_scope().expect("registered fixture scope");
        let repo = crate::domain::projects::LogsRepository::new(repo);
        let cancel = AtomicBool::new(false);
        let listing = repo.list(&scope, &cancel).unwrap();
        let durations: Durations = listing
            .rows
            .iter()
            .filter_map(|row| {
                row.identity.clone().map(|id| {
                    (
                        id,
                        match repo.analyze(&scope, row, &cancel) {
                            Ok(analysis) => DurationOutcome::Verified(analysis),
                            Err(_) => DurationOutcome::Unverified,
                        },
                    )
                })
            })
            .collect();
        self.logs.cancel();
        self.logs.list_dirty = false;
        self.logs.notice = None;
        self.logs.generation = self.logs.generation.wrapping_add(1);
        self.logs.selected = listing
            .rows
            .iter()
            .position(|row| row.name.as_ref() == "latest.log");
        self.logs.listing = Some(Arc::new(listing));
        self.logs.durations = Arc::new(durations);
    }

    pub fn sync_logs(&mut self) -> bool {
        let shown = self.panel_visible(PanelId::Logs);
        if !shown
            && self.logs.viewer.is_none()
            && self.logs.profile_cache.is_none()
            && self.logs.durations.is_empty()
        {
            return self.logs.sync(None, false);
        }
        let scope = self.log_scope();
        self.logs.sync(scope, shown)
    }
    pub fn logs_watch_scope(&self) -> Option<LogScope> {
        self.panel_visible(PanelId::Logs)
            .then(|| self.logs.scope.clone())
            .flatten()
    }
    pub fn logs_watch_event(&mut self, event: WatchEvent) -> bool {
        self.sync_logs();
        self.logs.watch(event)
    }
    pub fn logs_search_deadline(&self) -> Option<Duration> {
        self.logs.deadline()
    }
    pub fn edit_log_query(&mut self, edit: LogQueryEdit) -> bool {
        self.sync_logs();
        self.logs.query(edit)
    }
    pub fn take_log_request(&mut self) -> Option<LogRequest> {
        self.logs.tick(Instant::now());
        self.logs.queued.take()
    }
    pub fn complete_log(&mut self, serial: u64, result: LogResult) -> bool {
        self.sync_logs();
        self.logs.complete(serial, result)
    }
    pub(crate) fn log_active(&self) -> bool {
        self.logs.active()
    }
    pub(super) fn refresh_logs_search(&mut self) -> Effect {
        self.sync_logs();
        if self.logs.search_now() {
            Effect::Changed
        } else {
            Effect::None
        }
    }
    pub(super) fn measure_log_durations(&mut self, generation: u64, rows: &[usize]) -> Effect {
        self.sync_logs();
        if self.logs.measure_durations(generation, rows) {
            Effect::Changed
        } else {
            Effect::None
        }
    }
    pub(super) fn select_log(&mut self, generation: u64, row: usize, open: bool) -> Effect {
        self.sync_logs();
        if open {
            if self.logs.open(generation, row) {
                self.blur_plugin_board();
                self.close_search();
                self.switcher = None;
                self.maximized_panel = None;
                self.set_focus(FocusTarget::Editor);
                Effect::Changed
            } else {
                Effect::None
            }
        } else if self.logs.entry(generation, row).is_some() {
            self.logs.selected = Some(row);
            self.focus_panel(PanelId::Logs);
            Effect::Changed
        } else {
            Effect::None
        }
    }
    pub(super) fn activate_log(&mut self, id: u64) -> bool {
        if let Some(viewer) = &mut self.logs.viewer
            && viewer.id == id
        {
            viewer.active = true;
            self.blur_plugin_board();
            self.set_focus(FocusTarget::Editor);
            true
        } else {
            false
        }
    }
    pub(super) fn close_log(&mut self, id: u64) -> bool {
        if self.logs.viewer.as_ref().is_some_and(|v| v.id == id) {
            self.logs.close()
        } else {
            false
        }
    }
    pub(super) fn page_log(&mut self, id: u64, action: LargePageAction) -> bool {
        self.logs.page(id, action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::projects::ProjectRepository;
    use crate::{localization::Localization, presentation::Action, workspace::Workspace};
    use std::{fs, time::SystemTime};

    #[cfg(target_os = "linux")]
    #[test]
    fn rolling_log_rejects_reversed_prefetch_and_only_latest_seek_can_publish() {
        use crate::domain::projects::{LoggerProfile, LogsRepository};
        let dir = std::env::temp_dir().join(format!("msstudio-rolling-log-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());
        let repo = ProjectRepository::new(dir.join("metadata"));
        let root = dir.join("server");
        fs::create_dir_all(root.join("logs")).unwrap();
        let project = repo.create("Rolling").unwrap();
        let project = repo.add_root(&project.id(), "A", &root).unwrap();
        let scope = LogScope {
            project: project.id(),
            binding: project.roots()[0].binding(),
        };
        let logs = LogsRepository::new(&repo);
        let source = "&a[INFO] ".to_owned() + &"x".repeat(90) + "\n";
        fs::write(root.join("logs/a.log"), source.repeat(1000)).unwrap();
        let cancel = AtomicBool::new(false);
        let profile = Arc::new(LoggerProfile::fallback());
        let mut state = LogsState::default();
        state.sync(Some(scope.clone()), true);
        let list = state.queued.take().unwrap();
        assert!(state.complete(
            list.serial,
            LogResult::List(logs.list(&scope, &cancel).unwrap())
        ));
        assert!(state.open(state.generation, 0));
        let req = state.queued.take().unwrap();
        let (handle, window) = logs
            .open_window_hit(scope, "logs/a.log".into(), None, None, &cancel)
            .unwrap();
        assert!(state.complete(
            req.serial,
            LogResult::Open(
                handle.clone(),
                DisplayLogPage::from_window(window, profile.clone())
            )
        ));
        let first = state.viewer.as_ref().unwrap();
        let id = first.id;
        let page = first.page.as_ref().unwrap();
        let (start, end) = (page.offset, page.end);
        let len = (end - start) as u16;
        let keep = len - 8000;
        let remember = |anchor| LargePageAction::Remember {
            generation: id,
            window_start: start,
            window_len: len,
            anchor,
        };
        state.page(id, remember(keep));
        assert!(state.page(
            id,
            LargePageAction::Shift {
                generation: id,
                window_start: start,
                window_len: len,
                anchor: keep,
                keep_start: keep,
                keep_end: len,
                forward: true
            }
        ));
        let shift = state.queued.take().unwrap();
        let LogOperation::Page { position, .. } = shift.operation else {
            panic!("window")
        };
        // Reverse while the worker is in flight.
        state.page(id, remember(0));
        let shifted = logs.window(&handle, position, &cancel).unwrap();
        assert!(shifted.offset > start);
        assert!(state.complete(
            shift.serial,
            LogResult::Page(DisplayLogPage::from_window(shifted, profile.clone()))
        ));
        assert_eq!(
            state.viewer.as_ref().unwrap().page.as_ref().unwrap().offset,
            start
        );
        assert!(!state.viewer.as_ref().unwrap().loading);
        let seek = |byte| LargePageAction::Seek {
            generation: id,
            byte,
            passive: false,
        };
        assert!(state.page(id, seek(35_000)));
        let old = state.queued.take().unwrap();
        assert!(state.page(id, seek(65_000)));
        assert!(old.cancel.load(Ordering::Relaxed));
        let latest = state.queued.take().unwrap();
        assert!(!state.complete(old.serial, LogResult::Failed(LogError::Changed)));
        let LogOperation::Page { position, .. } = latest.operation else {
            panic!("window")
        };
        let window = logs.window(&handle, position, &cancel).unwrap();
        let expected = window.anchor;
        assert!(state.complete(
            latest.serial,
            LogResult::Page(DisplayLogPage::from_window(window, profile))
        ));
        assert_eq!(state.viewer.as_ref().unwrap().anchor, expected);
        assert!(state.viewer.as_ref().unwrap().notice.is_none());
        assert!(state.page(id, seek(0)));
        let pending = state.queued.take().unwrap();
        assert!(state.blur());
        assert!(pending.cancel.load(Ordering::Relaxed));
        assert!(!state.complete(pending.serial, LogResult::Failed(LogError::Changed)));
        assert!(state.viewer_model().unwrap().page.is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn duration_is_visible_demand_low_priority_stamped_and_scope_bound() {
        use crate::domain::projects::LogsRepository;
        let dir = std::env::temp_dir().join(format!(
            "msstudio-log-duration-model-{}",
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());
        let repo = ProjectRepository::new(dir.join("metadata"));
        let root = dir.join("server");
        fs::create_dir_all(root.join("logs")).unwrap();
        let project = repo.create("Duration").unwrap();
        let project = repo.add_root(&project.id(), "A", &root).unwrap();
        let scope = LogScope {
            project: project.id(),
            binding: project.roots()[0].binding(),
        };
        let logs = LogsRepository::new(&repo);
        let cancel = AtomicBool::new(false);
        let a = root.join("logs/a.log");
        let b = root.join("logs/b.log");
        fs::write(&a, "one").unwrap();
        fs::write(&b, "two").unwrap();
        fs::write(root.join("logs/c.log.gz"), "unknown archive").unwrap();
        let mut state = LogsState::default();
        state.sync(Some(scope.clone()), true);
        let list = state.queued.take().unwrap();
        let listing = logs.list(&scope, &cancel).unwrap();
        assert!(state.complete(list.serial, LogResult::List(listing)));
        let row = |state: &LogsState, name: &str| {
            state
                .listing
                .as_ref()
                .unwrap()
                .rows
                .iter()
                .position(|row| row.name.as_ref() == name)
                .unwrap()
        };
        let row_a = row(&state, "a.log");
        let row_b = row(&state, "b.log");
        let generation = state.generation;
        assert!(state.queued.is_none()); // Listing itself never starts a scan.
        assert!(state.model(true).wants_duration(row_a));
        assert!(state.measure_durations(generation, &[row_a]));
        let duration = state.queued.take().unwrap();
        assert!(matches!(duration.operation, LogOperation::Duration { .. }));
        let observed = |request: &LogRequest, value| {
            let LogOperation::Duration { entries, .. } = &request.operation else {
                panic!("duration")
            };
            LogResult::Duration(vec![(
                entries[0].identity.clone().unwrap(),
                Ok(LogAnalysis {
                    duration: value,
                    counts: value.map(|_| crate::domain::projects::LogSeverityCounts {
                        warnings: 2,
                        errors: 1,
                    }),
                }),
            )])
        };
        assert!(!state.model(true).busy);
        assert!(!state.measure_durations(generation, &[row_b]));
        assert!(state.query(LogQueryEdit {
            scope_generation: state.scope_generation,
            text: "query".into()
        }));
        assert!(duration.cancel.load(Ordering::Relaxed));
        assert!(!state.complete(
            duration.serial,
            observed(&duration, Some(Duration::from_secs(2)))
        ));
        assert!(state.query(LogQueryEdit {
            scope_generation: state.scope_generation,
            text: "".into()
        }));
        assert!(state.measure_durations(generation, &[row_a]));
        let duration = state.queued.take().unwrap();
        state.selected = Some(row_b);
        assert!(state.complete(
            duration.serial,
            observed(&duration, Some(Duration::from_secs(60)))
        ));
        assert_eq!(state.generation, generation);
        assert_eq!(state.selected, Some(row_b));
        assert_eq!(
            state.model(true).analysis(row_a).and_then(|a| a.duration),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            state.model(true).analysis(row_a).unwrap().counts,
            Some(crate::domain::projects::LogSeverityCounts {
                warnings: 2,
                errors: 1
            })
        );
        assert!(!state.model(true).wants_duration(row_a));
        assert!(state.measure_durations(generation, &[row_b]));
        let duration = state.queued.take().unwrap();
        assert!(state.complete(duration.serial, observed(&duration, None)));
        assert!(!state.model(true).wants_duration(row_b));
        // Both positive and proved negative survive hide/reopen of same scope.
        state.sync(Some(scope.clone()), false);
        state.sync(Some(scope.clone()), true);
        let list = state.queued.take().unwrap();
        assert!(state.complete(
            list.serial,
            LogResult::List(logs.list(&scope, &cancel).unwrap())
        ));
        assert_eq!(
            state
                .model(true)
                .analysis(row(&state, "a.log"))
                .and_then(|a| a.duration),
            Some(Duration::from_secs(60))
        );
        assert!(!state.model(true).wants_duration(row(&state, "b.log")));
        // A new physical stamp invalidates only its entry. Watch refresh wins;
        // a quiet-delay prevents repeated scans on a writing latest.log.
        fs::write(&a, "changed").unwrap();
        state.watch(WatchEvent {
            hocon_only: false,
            hocon: Default::default(),
            artifacts: false,
            scope: scope.clone(),
            available: true,
        });
        let list = state.queued.take().unwrap();
        assert!(state.complete(
            list.serial,
            LogResult::List(logs.list(&scope, &cancel).unwrap())
        ));
        assert_eq!(
            state
                .model(true)
                .analysis(row(&state, "a.log"))
                .and_then(|a| a.duration),
            None
        );
        assert!(!state.model(true).wants_duration(row(&state, "a.log")));
        assert!(state.model(true).wants_duration(row(&state, "c.log.gz")));
        // Another changed stamp while quiet cannot starve the same archive.
        fs::write(&a, "changed again").unwrap();
        state.watch(WatchEvent {
            hocon_only: false,
            hocon: Default::default(),
            artifacts: false,
            scope: scope.clone(),
            available: true,
        });
        let list = state.queued.take().unwrap();
        assert!(state.complete(
            list.serial,
            LogResult::List(logs.list(&scope, &cancel).unwrap())
        ));
        assert!(state.model(true).wants_duration(row(&state, "c.log.gz")));
        assert!(!state.model(true).wants_duration(row(&state, "a.log")));
        state.tick(Instant::now() + DURATION_QUIET);
        assert!(state.model(true).wants_duration(row(&state, "a.log")));
        assert!(!state.model(true).wants_duration(row(&state, "b.log")));
        assert!(state.measure_durations(state.generation, &[row(&state, "a.log")]));
        let duration = state.queued.take().unwrap();
        assert!(state.open(state.generation, row(&state, "b.log")));
        assert!(duration.cancel.load(Ordering::Relaxed));
        assert!(!state.complete(
            duration.serial,
            observed(&duration, Some(Duration::from_secs(3)))
        ));
        let open = state.queued.take().unwrap();
        state.sync(None, false);
        assert!(open.cancel.load(Ordering::Relaxed));
        assert!(state.durations.is_empty());
    }

    #[test]
    fn due_search_is_not_starved_and_live_listing_keeps_query_and_selection() {
        let path =
            std::env::temp_dir().join(format!("msstudio-logs-live-model-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(path.clone());
        let root = path.join("server");
        fs::create_dir(&root).unwrap();
        let repo = ProjectRepository::new(path.join("metadata"));
        let project = repo.create("Live").unwrap();
        let project = repo.add_root(&project.id(), "A", &root).unwrap();
        let scope = LogScope {
            project: project.id(),
            binding: project.roots()[0].binding(),
        };
        let entry = |name: &str| LogEntry {
            relative: std::path::Path::new("logs").join(name),
            name: name.into(),
            archive: false,
            modified: SystemTime::UNIX_EPOCH,
            size: 1,
            identity: None,
            date: None,
            sequence: None,
        };
        let a = entry("a.log");
        let b = entry("b.log");
        let mut state = LogsState::default();
        state.scope = Some(scope.clone());
        state.shown = true;
        state.listing = Some(Arc::new(LogListing {
            rows: vec![a.clone(), b.clone()],
            missing: false,
            limited: false,
        }));
        let generation = state.scope_generation;
        assert!(state.query(LogQueryEdit {
            scope_generation: generation,
            text: "alpha".into()
        }));
        state.search_due = Some(Instant::now());
        state.list_dirty = true;
        state.tick(Instant::now());
        let old = state.queued.take().unwrap();
        assert!(matches!(old.operation, LogOperation::Search { .. }));
        assert!(state.query(LogQueryEdit {
            scope_generation: generation,
            text: "beta".into()
        }));
        assert!(old.cancel.load(Ordering::Relaxed));
        assert!(!state.complete(old.serial, LogResult::Failed(LogError::Cancelled)));
        state.search_due = Some(Instant::now());
        state.tick(Instant::now());
        let query = state.queued.take().unwrap();
        assert!(
            matches!(&query.operation,LogOperation::Search{query,..} if query.as_ref()=="beta")
        );
        state.selected = Some(0);
        assert!(state.complete(
            query.serial,
            LogResult::Search(LogSearchResult {
                hits: vec![],
                searched: 2,
                failed: 0,
                limited: false
            })
        ));
        let list = state.queued.take().unwrap();
        assert!(matches!(list.operation, LogOperation::List(_)));
        assert!(state.complete(
            list.serial,
            LogResult::List(LogListing {
                rows: vec![b, a],
                missing: false,
                limited: false
            })
        ));
        assert_eq!(state.query.as_ref(), "beta");
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.scope_generation, generation);
        assert!(state.search_stale);
        assert!(state.inflight.is_none());
        assert!(state.search_due.is_none());
    }

    #[test]
    fn old_list_completion_after_root_switch_does_not_replace_new_scope() {
        let path =
            std::env::temp_dir().join(format!("msstudio-logs-presentation-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(path.clone());
        let repo = ProjectRepository::new(path.join("metadata"));
        let a = path.join("a");
        let b = path.join("b");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let project = repo.create("Logs scope").unwrap();
        let project = repo.add_root(&project.id(), "A", &a).unwrap();
        let project = repo.add_root(&project.id(), "B", &b).unwrap();
        let mut state = Presentation::new(Localization::russian());
        state.workspace = Workspace::for_project(&project);
        for root in project.roots() {
            let tree = project.scan_root(&root.id()).unwrap();
            state.workspace.append_root(root, Ok(Some(&tree)), false);
        }
        assert_eq!(
            state.dispatch(Action::TogglePanel(PanelId::Logs)),
            Effect::Changed
        );
        state.sync_logs();
        let request_a = state.take_log_request().unwrap();
        let scope_a = match &request_a.operation {
            LogOperation::List(scope) => scope,
            _ => panic!("list"),
        };
        assert_eq!(scope_a.binding.id(), project.roots()[0].id());
        // A root replacement may arrive as a normal worker completion in the
        // same tick as the old list. complete_log itself syncs before accepting.
        state.workspace.select_root(project.roots()[1].id());
        let entry = LogEntry {
            relative: "logs/old.log".into(),
            name: "old.log".into(),
            archive: false,
            modified: SystemTime::UNIX_EPOCH,
            size: 1,
            identity: None,
            date: None,
            sequence: None,
        };
        assert!(!state.complete_log(
            request_a.serial,
            LogResult::List(LogListing {
                rows: vec![entry.clone()],
                missing: false,
                limited: false
            })
        ));
        assert!(request_a.cancel.load(Ordering::Relaxed));
        let request_b = state.take_log_request().unwrap();
        assert_ne!(request_a.serial, request_b.serial);
        assert!(state.complete_log(
            request_b.serial,
            LogResult::List(LogListing {
                rows: vec![entry.clone()],
                missing: false,
                limited: false
            })
        ));
        let cached = Arc::new(LoggerProfile::fallback());
        state.logs.profile_cache = Some(cached.clone());
        let generation = state.logs.model(true).generation;
        assert_eq!(
            state.dispatch(Action::OpenLog(generation, 0)),
            Effect::Changed
        );
        assert!(state.log_active());
        assert!(state.editor_input_target().is_none());
        let open = state.take_log_request().unwrap();
        assert!(
            matches!(&open.operation, LogOperation::Open { profile: Some(profile), .. } if Arc::ptr_eq(profile, &cached))
        );
        let scope = state.logs.scope.clone().unwrap();
        state.logs_watch_event(WatchEvent {
            hocon_only: false,
            hocon: Default::default(),
            artifacts: false,
            scope,
            available: true,
        });
        assert!(!open.cancel.load(Ordering::Relaxed));
        assert!(state.take_log_request().is_none());
        assert_eq!(state.dispatch(Action::CloseFocusedContent), Effect::Changed);
        assert!(!state.log_active());
        assert!(open.cancel.load(Ordering::Relaxed));
        assert!(!state.complete_log(open.serial, LogResult::Failed(LogError::Invalid)));
        // Hiding the list releases its rows, not the one stamped profile.
        state.dispatch(Action::HidePanel(PanelId::Logs));
        state.sync_logs();
        assert!(state.logs.listing.is_none());
        assert!(Arc::ptr_eq(
            state.logs.profile_cache.as_ref().unwrap(),
            &cached
        ));
        state.dispatch(Action::TogglePanel(PanelId::Logs));
        state.sync_logs();
        let list = state.take_log_request().unwrap();
        assert!(state.complete_log(
            list.serial,
            LogResult::List(LogListing {
                rows: vec![entry],
                missing: false,
                limited: false,
            })
        ));
        let generation = state.logs.model(true).generation;
        assert_eq!(
            state.dispatch(Action::OpenLog(generation, 0)),
            Effect::Changed
        );
        let reopened = state.take_log_request().unwrap();
        assert!(
            matches!(&reopened.operation, LogOperation::Open { profile: Some(profile), .. } if Arc::ptr_eq(profile, &cached))
        );
        state.workspace.select_root(project.roots()[0].id());
        state.sync_logs();
        assert!(state.logs.profile_cache.is_none());
        assert!(reopened.cancel.load(Ordering::Relaxed));
    }
}
