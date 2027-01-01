//! Одна логическая подписка, ограниченное накопление сигналов и единый worker.
#[cfg(target_os = "linux")]
use super::linux::Watches;
#[cfg(target_os = "macos")]
use super::macos::Watches;
#[cfg(windows)]
use super::windows::Watches;
use super::{
    HoconChanges, WatchDirectory, WatchEvent, WatchScope,
    timing::{Debounce, Recovery},
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::Instant,
};

#[derive(Clone, Default)]
struct Desired {
    serial: u64,
    scope: Option<WatchScope>,
}
#[derive(Default)]
struct Pending {
    id: u64,
    timing: Debounce,
    renames: Vec<PathBuf>,
    hocon: HoconChanges,
    tree: bool,
}
#[derive(Default)]
struct State {
    desired: Desired,
    stop: bool,
    event: Option<(u64, WatchEvent)>,
    next_source: u64,
    sources: Vec<Pending>,
}
impl State {
    fn pending(&self) -> Debounce {
        let mut batch = Debounce::default();
        for source in &self.sources {
            batch.merge(&source.timing);
        }
        batch
    }
    fn take_candidates(&mut self) -> (Vec<PathBuf>, HoconChanges, bool) {
        let mut candidates = Vec::new();
        let mut changes = HoconChanges::None;
        let mut tree = false;
        for pending in &mut self.sources {
            pending.timing = Debounce::default();
            candidates.append(&mut pending.renames);
            changes.merge(std::mem::take(&mut pending.hocon));
            tree |= std::mem::take(&mut pending.tree);
        }
        (candidates, changes, tree)
    }
}
pub(super) struct Shared {
    hocon_inputs: AtomicBool,
    script_inputs: AtomicBool,
    state: Mutex<State>,
    signal: SyncSender<()>,
    wake: Box<dyn Fn() + Send + Sync>,
    #[cfg(test)]
    idle: Mutex<Option<mpsc::Sender<u64>>>,
}

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub(super) struct Hint {
    pub dirty: bool,
    pub rearm: bool,
    pub artifacts: bool,
    pub failure: bool,
}
impl Hint {
    pub const FULL: Self = Self {
        dirty: true,
        rearm: true,
        artifacts: true,
        failure: false,
    };
    pub const FAILED: Self = Self {
        failure: true,
        ..Self::FULL
    };
    pub fn merge(&mut self, other: Self) {
        self.dirty |= other.dirty;
        self.rearm |= other.rearm;
        self.artifacts |= other.artifacts;
        self.failure |= other.failure;
    }
}

/// Each source owns a unique token. Callbacks arriving after shutdown, replacement
/// or a scope change cannot affect the current subscription.
#[derive(Clone)]
pub(super) struct Signal {
    shared: Arc<Shared>,
    serial: u64,
    id: u64,
}
impl Signal {
    pub fn script_inputs(&self) -> bool {
        self.shared.script_inputs.load(Ordering::Acquire)
    }

    pub fn hocon_inputs(&self) -> bool {
        self.shared.hocon_inputs.load(Ordering::Relaxed)
    }

    fn register(shared: &Arc<Shared>, serial: u64) -> Self {
        let mut state = shared.state.lock().unwrap();
        let id = state.next_source;
        state.next_source = state.next_source.wrapping_add(1);
        if !state.stop && state.desired.serial == serial {
            state.sources.push(Pending {
                id,
                ..Default::default()
            });
        }
        Self {
            shared: shared.clone(),
            serial,
            id,
        }
    }
    #[cfg(test)]
    pub fn send(&self, hint: Hint) {
        self.queue(hint, Vec::new(), HoconChanges::Rescan);
    }
    pub fn queue(&self, mut hint: Hint, renames: Vec<PathBuf>, changes: HoconChanges) {
        if !hint.dirty && matches!(changes, HoconChanges::None) {
            return;
        }
        let mut state = self.shared.state.lock().unwrap();
        if state.stop || state.desired.serial != self.serial {
            return;
        }
        let was_empty = state.sources.iter().all(|p| p.timing.deadline().is_none());
        let Some(pending) = state.sources.iter_mut().find(|p| p.id == self.id) else {
            return;
        };
        const MAX_RENAMES: usize = 128;
        pending.hocon.merge(changes);
        pending.tree |= hint.dirty;
        let candidates = &mut pending.renames;
        for name in renames {
            if candidates.contains(&name) {
                continue;
            }
            if candidates.len() >= MAX_RENAMES {
                hint.rearm = true;
                break;
            }
            candidates.push(name);
        }
        pending
            .timing
            .push(Instant::now(), hint.rearm, hint.artifacts, hint.failure);
        // A nonempty batch can only move its deadline later. No token storm.
        if was_empty {
            let _ = self.shared.signal.try_send(());
        }
    }
    pub fn current(&self) -> bool {
        let state = self.shared.state.lock().unwrap();
        !state.stop
            && state.desired.serial == self.serial
            && state.sources.iter().any(|p| p.id == self.id)
    }
    pub fn close(&self) {
        let mut state = self.shared.state.lock().unwrap();
        state.sources.retain(|p| p.id != self.id);
    }
}

pub struct DirectoryWatcher {
    shared: Arc<Shared>,
}
impl DirectoryWatcher {
    pub fn new(
        directory: WatchDirectory,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::with_arm(directory, wake, Watches::arm)
    }
    pub(super) fn with_arm(
        directory: WatchDirectory,
        wake: impl Fn() + Send + Sync + 'static,
        arm_once: impl FnMut(
            &Path,
            WatchDirectory,
            &dyn Fn() -> Signal,
            Option<&Watches>,
            bool,
        ) -> io::Result<Watches>
        + Send
        + 'static,
    ) -> io::Result<Self> {
        let (signal, receiver) = mpsc::sync_channel(1);
        let shared = Arc::new(Shared {
            hocon_inputs: AtomicBool::new(false),
            script_inputs: AtomicBool::new(false),
            state: Mutex::new(State::default()),
            signal,
            wake: Box::new(wake),
            #[cfg(test)]
            idle: Mutex::new(None),
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name(
                match directory {
                    WatchDirectory::Logs => "msstudio-logs-watch",
                    WatchDirectory::Build => "msstudio-build-watch",
                }
                .into(),
            )
            .spawn(move || run(&worker, receiver, directory, arm_once))?;
        Ok(Self { shared })
    }
    #[cfg(test)]
    pub(super) fn observe_idle(&self) -> Receiver<u64> {
        let (sender, receiver) = mpsc::channel();
        *self.shared.idle.lock().unwrap() = Some(sender);
        receiver
    }

    /// Перед первым sync: разрешение observe-каталогов только для установленного
    /// поколения с поддержкой межфайловых скриптов, а не для любого .sk.
    pub fn enable_script_inputs(&mut self) {
        self.shared.script_inputs.store(true, Ordering::Release);
    }

    /// Это только фильтр существующих событий, а не новая подписка.
    pub fn set_hocon_inputs(&self, enabled: bool) {
        if self.shared.hocon_inputs.load(Ordering::Relaxed) != enabled {
            self.shared.hocon_inputs.store(enabled, Ordering::Relaxed);
        }
    }

    pub fn sync(&mut self, scope: Option<WatchScope>) {
        let mut state = self.shared.state.lock().unwrap();
        if state.desired.scope == scope {
            return;
        }
        state.desired.serial = state.desired.serial.wrapping_add(1);
        state.desired.scope = scope;
        state.event = None;
        state.sources.clear();
        let _ = self.shared.signal.try_send(());
    }
    pub fn take(&self) -> Option<WatchEvent> {
        let mut state = self.shared.state.lock().unwrap();
        let serial = state.desired.serial;
        state
            .event
            .take()
            .and_then(|(owner, event)| (owner == serial).then_some(event))
    }
}
impl Drop for DirectoryWatcher {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock().unwrap();
        state.stop = true;
        state.sources.clear();
        let _ = self.shared.signal.try_send(());
    }
}

fn publish(
    shared: &Shared,
    desired: &Desired,
    available: bool,
    artifacts: bool,
    mut hocon: HoconChanges,
    mut hocon_only: bool,
) {
    let Some(scope) = desired.scope.clone() else {
        return;
    };
    let mut state = shared.state.lock().unwrap();
    if state.stop || state.desired.serial != desired.serial {
        return;
    }
    let wake = state.event.is_none();
    let mut artifacts = artifacts;
    if let Some((_, prev)) = state.event.take() {
        artifacts |= prev.artifacts;
        hocon.merge(prev.hocon);
        hocon_only &= prev.hocon_only;
    }
    state.event = Some((
        desired.serial,
        WatchEvent {
            scope,
            available,
            artifacts,
            hocon,
            hocon_only,
        },
    ));
    drop(state);
    if wake {
        (shared.wake)();
    }
}

fn arm(
    shared: &Arc<Shared>,
    desired: &Desired,
    kind: WatchDirectory,
    watches: &mut Option<Watches>,
    recovery: &mut Recovery,
    refresh: (bool, HoconChanges),
    arm_once: &mut impl FnMut(
        &Path,
        WatchDirectory,
        &dyn Fn() -> Signal,
        Option<&Watches>,
        bool,
    ) -> io::Result<Watches>,
) {
    let Some(scope) = &desired.scope else {
        return;
    };
    let (force_artifacts, changes) = refresh;
    let mut retryable = true;
    let make_signal = || Signal::register(shared, desired.serial);
    for _ in 0..4 {
        // Avoid several lengthy retries while another root is already selected.
        {
            let state = shared.state.lock().unwrap();
            if state.stop || state.desired.serial != desired.serial {
                return;
            }
        }
        match arm_once(
            scope.binding.path(),
            kind,
            &make_signal,
            watches.as_ref(),
            force_artifacts,
        ) {
            Ok(next) => {
                let available = next.available;
                let artifacts =
                    kind == WatchDirectory::Build && (force_artifacts || next.artifacts);
                retryable = next.retryable;
                // При замене content stream событие могло ещё находиться в очереди
                // старого backend. Не объявляем сохранённый дисковый индекс точным.
                #[cfg(target_os = "linux")]
                let contiguous = watches
                    .as_ref()
                    .is_some_and(|old| next.retains_content(old));
                #[cfg(not(target_os = "linux"))]
                let contiguous = false;
                let changes = if !contiguous && kind == WatchDirectory::Build {
                    HoconChanges::Rescan
                } else {
                    changes
                };
                // New notifications overlap the old. Content subscriptions on Linux can
                // be retained unchanged for a directory-name-only rearm.
                *watches = Some(next);
                if available {
                    recovery.installed(Instant::now());
                    publish(shared, desired, true, artifacts, changes, false);
                } else if recovery.failed(Instant::now(), retryable) {
                    publish(
                        shared,
                        desired,
                        false,
                        kind == WatchDirectory::Build,
                        HoconChanges::Rescan,
                        false,
                    );
                }
                return;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
            Err(error) => {
                retryable = !matches!(
                    error.kind(),
                    io::ErrorKind::Unsupported
                        | io::ErrorKind::InvalidInput
                        | io::ErrorKind::FileTooLarge
                );
                break;
            }
        }
    }
    if let Some(old) = watches {
        old.available = false;
    }
    if recovery.failed(Instant::now(), retryable) {
        publish(
            shared,
            desired,
            false,
            kind == WatchDirectory::Build,
            HoconChanges::Rescan,
            false,
        );
    }
}

fn run(
    shared: &Arc<Shared>,
    receiver: Receiver<()>,
    kind: WatchDirectory,
    mut arm_once: impl FnMut(
        &Path,
        WatchDirectory,
        &dyn Fn() -> Signal,
        Option<&Watches>,
        bool,
    ) -> io::Result<Watches>,
) {
    let mut desired = Desired::default();
    let mut watches = None;
    let mut recovery = Recovery::default();
    loop {
        let mut state = shared.state.lock().unwrap();
        if state.stop {
            break;
        }
        if state.desired.serial != desired.serial {
            desired = state.desired.clone();
            recovery = Recovery::default();
            drop(state);
            watches = None;
            arm(
                shared,
                &desired,
                kind,
                &mut watches,
                &mut recovery,
                (true, HoconChanges::Rescan),
                &mut arm_once,
            );
            continue;
        }
        let now = Instant::now();
        let mut pending = state.pending();
        let mut batch = pending.take_due(now);
        let (candidates, mut changes, tree) = if batch.is_some() {
            state.take_candidates()
        } else {
            Default::default()
        };
        drop(state);
        if let Some(batch) = &mut batch
            && !batch.rearm
            && !candidates.is_empty()
        {
            #[cfg(target_os = "linux")]
            {
                batch.rearm = candidates.len() > 128
                    || watches.as_ref().is_none_or(|w| {
                        desired.scope.as_ref().is_none_or(|scope| {
                            w.rename_requires_rearm(scope.binding.path(), &candidates)
                        })
                    });
            }
            #[cfg(any(windows, target_os = "macos"))]
            {
                batch.rearm = true;
            }
            if batch.rearm {
                changes = HoconChanges::Rescan;
            }
        }
        let retry = recovery.deadline();
        let retry_due = retry.is_some_and(|deadline| deadline <= now);
        if batch.as_ref().is_some_and(|b| b.failure) && retry.is_none() {
            // Errors can be delivered after a successful synchronous watch call.
            // They use the same finite budget; success alone does not reset it.
            let was_available = watches
                .as_mut()
                .is_some_and(|w| std::mem::replace(&mut w.available, false));
            let first = recovery.failed(now, true);
            if first || was_available {
                publish(
                    shared,
                    &desired,
                    false,
                    kind == WatchDirectory::Build,
                    HoconChanges::Rescan,
                    false,
                );
            }
            continue;
        }
        let rearm_due = batch.as_ref().is_some_and(|b| b.rearm) && retry.is_none();
        if retry_due || rearm_due {
            if rearm_due {
                recovery = Recovery::default();
            }
            let refresh_all = retry_due || batch.is_some_and(|b| b.artifacts);
            if retry_due || matches!(changes, HoconChanges::None) {
                changes = HoconChanges::Rescan;
            }
            arm(
                shared,
                &desired,
                kind,
                &mut watches,
                &mut recovery,
                (refresh_all, changes),
                &mut arm_once,
            );
            continue;
        }
        if let (Some(batch), Some(watches)) = (batch, watches.as_ref()) {
            if watches.available && !batch.failure {
                recovery = Recovery::default();
            }
            publish(
                shared,
                &desired,
                watches.available,
                kind == WatchDirectory::Build && batch.artifacts,
                changes,
                !tree,
            );
            continue;
        }
        let deadline = pending
            .deadline()
            .into_iter()
            .chain(recovery.deadline())
            .min();
        if let Some(deadline) = deadline {
            let _ = receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        } else {
            // Tests can observe the real indefinite wait, rather than sleep
            // longer than every possible recovery delay. No observer in release.
            #[cfg(test)]
            if let Some(observer) = &*shared.idle.lock().unwrap() {
                let _ = observer.send(desired.serial);
            }
            if receiver.recv().is_err() {
                break;
            }
        }
    }
}
