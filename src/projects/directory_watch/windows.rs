//! Windows: event-driven directory notifications, never a polling timer.
use super::super::{BUILD_CACHE_DIR, PluginFileState, logs::log_kind, server_core::is_jar};
use super::{
    WatchDirectory, WatchEvent, WatchScope,
    timing::{Debounce, Recovery, wait_millis},
};
use crate::project_files::safe_open::windows::{PinnedDir, file_identity};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_IO_PENDING, ERROR_NOTIFY_ENUM_DIR, HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Globalization::{CSTR_EQUAL, CompareStringOrdinal},
    Storage::FileSystem::{
        FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
        FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SECURITY, FILE_NOTIFY_CHANGE_SIZE,
        ReadDirectoryChangesW,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Threading::{CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects},
    },
};

// Win32 WaitForMultipleObjects supports at most 64 handles including control.
const MAX_WATCHES: usize = 63;
const WATCH_BUFFER: usize = 4096;

#[derive(Clone, Default)]
struct Desired {
    serial: u64,
    scope: Option<WatchScope>,
}
#[derive(Default)]
struct ControlState {
    desired: Desired,
    stop: bool,
}
struct Shared {
    control: OwnedHandle,
    state: Mutex<ControlState>,
    event: Mutex<Option<(u64, WatchEvent)>>,
    wake: Box<dyn Fn() + Send + Sync>,
}
pub struct DirectoryWatcher {
    shared: Arc<Shared>,
    current: Desired,
}
fn event() -> io::Result<OwnedHandle> {
    // SAFETY: unnamed manual-reset event; caller uniquely owns returned handle.
    let handle = unsafe { CreateEventW(null(), 1, 0, null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}
impl DirectoryWatcher {
    pub fn new(
        directory: WatchDirectory,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::with_arm(directory, wake, Watches::arm)
    }
    fn with_arm(
        directory: WatchDirectory,
        wake: impl Fn() + Send + Sync + 'static,
        arm_once: impl FnMut(&Path, WatchDirectory) -> io::Result<Watches> + Send + 'static,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            control: event()?,
            state: Mutex::new(ControlState::default()),
            event: Mutex::new(None),
            wake: Box::new(wake),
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
            .spawn(move || run(&worker, directory, arm_once))?;
        Ok(Self {
            shared,
            current: Desired::default(),
        })
    }
    pub fn sync(&mut self, scope: Option<WatchScope>) {
        if self.current.scope == scope {
            return;
        }
        self.current = Desired {
            serial: self.current.serial.wrapping_add(1),
            scope,
        };
        let mut state = self.shared.state.lock().unwrap();
        state.desired = self.current.clone();
        // Worker resets under the same mutex; no change can lose the signal.
        let ok = unsafe { SetEvent(self.shared.control.as_raw_handle()) };
        drop(state);
        if ok == 0 {
            publish(&self.shared, &self.current, false, true);
        }
    }
    pub fn take(&self) -> Option<WatchEvent> {
        self.shared
            .event
            .lock()
            .unwrap()
            .take()
            .and_then(|(serial, event)| (serial == self.current.serial).then_some(event))
    }
}
impl Drop for DirectoryWatcher {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock().unwrap();
        state.stop = true;
        // The worker owns and safely cancels its requests; never block egui.
        unsafe { SetEvent(self.shared.control.as_raw_handle()) };
    }
}
fn publish(shared: &Shared, desired: &Desired, available: bool, artifacts: bool) {
    let Some(scope) = desired.scope.clone() else {
        return;
    };
    let mut slot = shared.event.lock().unwrap();
    let wake = slot
        .as_ref()
        .is_none_or(|(serial, _)| *serial != desired.serial);
    let artifacts = artifacts
        || slot
            .as_ref()
            .is_some_and(|(serial, event)| *serial == desired.serial && event.artifacts);
    *slot = Some((
        desired.serial,
        WatchEvent {
            scope,
            available,
            artifacts,
        },
    ));
    drop(slot);
    if wake {
        (shared.wake)();
    }
}

enum Role {
    Ancestor(Vec<u16>),
    Root,
    Logs,
    BuildTree,
    BuildRootJars,
    BuildPluginJars,
}
impl Role {
    fn filter(&self) -> u32 {
        let names = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME;
        let writes = FILE_NOTIFY_CHANGE_ATTRIBUTES
            | FILE_NOTIFY_CHANGE_SECURITY
            | FILE_NOTIFY_CHANGE_LAST_WRITE
            | FILE_NOTIFY_CHANGE_SIZE;
        match self {
            Self::BuildTree => names,
            Self::BuildRootJars | Self::BuildPluginJars => writes,
            Self::Logs => names | writes,
            _ => names | FILE_NOTIFY_CHANGE_ATTRIBUTES | FILE_NOTIFY_CHANGE_SECURITY,
        }
    }

    fn subtree(&self) -> i32 {
        i32::from(matches!(self, Self::BuildTree))
    }

    // dirty, rearm, artifacts; all names are notification data only, never opened.
    fn classify(&self, name: &[u16]) -> (bool, bool, bool) {
        let named = |expected: &str| same_name(&expected.encode_utf16().collect::<Vec<_>>(), name);
        match self {
            Self::Ancestor(expected) => {
                let found = same_name(expected, name);
                (found, found, found)
            }
            Self::Root => {
                let found = named("logs");
                (found, found, found)
            }
            Self::Logs => (
                log_kind(&Path::new("logs").join(OsString::from_wide(name))).is_some(),
                false,
                false,
            ),
            Self::BuildRootJars => {
                let jar = is_jar(Path::new(&OsString::from_wide(name)));
                (jar, false, jar)
            }
            Self::BuildPluginJars => {
                let jar =
                    PluginFileState::from_path(Path::new(&OsString::from_wide(name))).is_some();
                (jar, false, jar)
            }
            Self::BuildTree => {
                let mut parts = name.split(|unit| *unit == b'\\' as u16 || *unit == b'/' as u16);
                let Some(first) = parts.next() else {
                    return (false, false, false);
                };
                if same_name(&BUILD_CACHE_DIR.encode_utf16().collect::<Vec<_>>(), first) {
                    return (false, false, false);
                }
                let plugins = same_name(&"plugins".encode_utf16().collect::<Vec<_>>(), first);
                let second = parts.next();
                let artifacts = match second {
                    None => plugins || is_jar(Path::new(&OsString::from_wide(first))),
                    Some(second) if plugins && parts.next().is_none() => {
                        PluginFileState::from_path(Path::new(&OsString::from_wide(second)))
                            .is_some()
                    }
                    _ => false,
                };
                (true, plugins && second.is_none(), artifacts)
            }
        }
    }
}
fn same_name(a: &[u16], b: &[u16]) -> bool {
    let (Ok(a_len), Ok(b_len)) = (i32::try_from(a.len()), i32::try_from(b.len())) else {
        return false;
    };
    // SAFETY: explicit UTF-16 lengths; no NUL-termination assumption.
    unsafe { CompareStringOrdinal(a.as_ptr(), a_len, b.as_ptr(), b_len, 1) == CSTR_EQUAL }
}

/// The kernel holds buffer/OVERLAPPED pointers until completion; both have
/// stable heap addresses, and Drop cancels then drains any outstanding I/O.
struct Watch {
    file: File,
    signal: OwnedHandle,
    overlapped: Box<OVERLAPPED>,
    buffer: Box<[u32]>,
    pending: bool,
    role: Role,
}
impl Watch {
    fn new(directory: &PinnedDir, role: Role) -> io::Result<Self> {
        let file = directory.reopen_directory_for_watch()?;
        let signal = event()?;
        let mut watch = Self {
            file,
            signal,
            overlapped: Box::new(OVERLAPPED::default()),
            buffer: vec![0; WATCH_BUFFER / 4].into_boxed_slice(),
            pending: false,
            role,
        };
        watch.start()?;
        Ok(watch)
    }
    fn start(&mut self) -> io::Result<()> {
        debug_assert!(!self.pending);
        if unsafe { ResetEvent(self.signal.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        *self.overlapped = OVERLAPPED::default();
        self.overlapped.hEvent = self.signal.as_raw_handle();
        // SAFETY: stable live buffers, no callback. Completion is drained before free/reuse.
        let ok = unsafe {
            ReadDirectoryChangesW(
                self.file.as_raw_handle(),
                self.buffer.as_mut_ptr().cast(),
                WATCH_BUFFER as u32,
                self.role.subtree(),
                self.role.filter(),
                null_mut(),
                &mut *self.overlapped,
                None,
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
        }
        self.pending = true;
        Ok(())
    }
    fn complete(&mut self) -> (bool, bool, bool) {
        let mut bytes = 0;
        // The event belongs exclusively to this OVERLAPPED; the request is complete.
        let ok = unsafe {
            GetOverlappedResult(self.file.as_raw_handle(), &*self.overlapped, &mut bytes, 1)
        };
        self.pending = false;
        let result = if ok == 0 {
            let error = io::Error::last_os_error();
            // Overflow means we must requery the exact scope. Other errors also
            // force rearming; leave this handle inactive until replacement.
            if error.raw_os_error() != Some(ERROR_NOTIFY_ENUM_DIR as i32) {
                return (true, true, true);
            }
            (true, true, true)
        } else if bytes == 0 || bytes as usize > WATCH_BUFFER {
            // Zero bytes on success denotes notification buffer overflow.
            (true, true, true)
        } else {
            // SAFETY: OS reported bounded initialized bytes of the aligned buffer.
            let data = unsafe {
                std::slice::from_raw_parts(self.buffer.as_ptr().cast::<u8>(), bytes as usize)
            };
            parse_notifications(data, &self.role).unwrap_or((true, true, true))
        };
        if self.start().is_err() {
            return (true, true, true);
        }
        result
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        if self.pending {
            let mut bytes = 0;
            // Even when CancelIoEx reports ERROR_NOT_FOUND, the request may
            // already have completed. Wait for the final outcome before drop.
            unsafe {
                CancelIoEx(self.file.as_raw_handle(), &*self.overlapped);
                GetOverlappedResult(self.file.as_raw_handle(), &*self.overlapped, &mut bytes, 1);
            }
        }
    }
}
fn parse_notifications(data: &[u8], role: &Role) -> io::Result<(bool, bool, bool)> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let mut offset = 0;
    let mut result = (false, false, false);
    loop {
        let remaining = data.get(offset..).ok_or_else(invalid)?;
        if remaining.len() < 12 {
            return Err(invalid());
        }
        let next = u32::from_le_bytes(remaining[0..4].try_into().unwrap()) as usize;
        let length = u32::from_le_bytes(remaining[8..12].try_into().unwrap()) as usize;
        let available = if next == 0 { remaining.len() } else { next };
        if available > remaining.len()
            || available < 12
            || length == 0
            || !length.is_multiple_of(2)
            || length > available - 12
            || !next.is_multiple_of(4)
        {
            return Err(invalid());
        }
        let name: Vec<u16> = remaining[12..12 + length]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        let (dirty, rearm, artifacts) = role.classify(&name);
        result.0 |= dirty;
        result.1 |= rearm;
        result.2 |= artifacts;
        if next == 0 {
            break;
        }
        offset += next;
    }
    Ok(result)
}

struct Watches {
    entries: Vec<Watch>,
    available: bool,
}
impl Watches {
    fn add(&mut self, directory: &PinnedDir, role: Role) -> io::Result<()> {
        if self.entries.len() >= MAX_WATCHES {
            return Err(io::ErrorKind::Unsupported.into());
        }
        self.entries.push(Watch::new(directory, role)?);
        Ok(())
    }
    fn check_path(directory: &PinnedDir) -> io::Result<()> {
        // Verify the exact named directory after arming all relevant events.
        let current = PinnedDir::open(directory.path()).map_err(|_| io::ErrorKind::WouldBlock)?;
        if file_identity(current.handle())? != file_identity(directory.handle())? {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(())
    }
    fn arm(path: &Path, kind: WatchDirectory) -> io::Result<Self> {
        let mut ancestors: Vec<&OsStr> = Vec::new();
        let mut head = path;
        while let (Some(parent), Some(name)) = (head.parent(), head.file_name()) {
            if ancestors.len() >= MAX_WATCHES - 2 {
                return Err(io::ErrorKind::Unsupported.into());
            }
            ancestors.push(name);
            head = parent;
        }
        let mut directory = PinnedDir::open(head)?;
        let mut watches = Self {
            entries: Vec::new(),
            available: true,
        };
        // Direct ancestor-name watches also notice relocation of higher
        // ancestors (Windows doesn't report relocation of the watched dir itself).
        for name in ancestors.into_iter().rev() {
            watches.add(&directory, Role::Ancestor(name.encode_wide().collect()))?;
            match directory.child(name) {
                Ok(child) => directory = child,
                Err(error) => {
                    watches.available = matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    );
                    Self::check_path(&directory)?;
                    if directory.child(name).is_ok() {
                        return Err(io::ErrorKind::WouldBlock.into());
                    }
                    return Ok(watches);
                }
            }
        }
        let child_name = match kind {
            WatchDirectory::Logs => {
                watches.add(&directory, Role::Root)?;
                "logs"
            }
            WatchDirectory::Build => {
                // A namespace-only subtree subscription uses one handle regardless
                // of directory count; ordinary world/log writes do not wake it.
                watches.add(&directory, Role::BuildTree)?;
                watches.add(&directory, Role::BuildRootJars)?;
                "plugins"
            }
        };
        let child = match directory.child(child_name.as_ref()) {
            Ok(child) => {
                let role = match kind {
                    WatchDirectory::Logs => Role::Logs,
                    WatchDirectory::Build => Role::BuildPluginJars,
                };
                watches.add(&child, role)?;
                Some(child)
            }
            Err(error) => {
                watches.available = error.kind() == io::ErrorKind::NotFound;
                None
            }
        };
        Self::check_path(&directory)?;
        match child {
            Some(child) => Self::check_path(&child)?,
            None if directory.child(child_name.as_ref()).is_ok() => {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            None => {}
        }
        // Temporary pinned handles drop now; watches only retain share-delete file objects.
        Ok(watches)
    }
}
fn arm(
    desired: &Desired,
    shared: &Shared,
    kind: WatchDirectory,
    watches: &mut Option<Watches>,
    recovery: &mut Recovery,
    arm_once: &mut impl FnMut(&Path, WatchDirectory) -> io::Result<Watches>,
) {
    let Some(scope) = &desired.scope else {
        return;
    };
    let mut retryable = true;
    for _ in 0..4 {
        match arm_once(scope.binding.path(), kind) {
            Ok(next) => {
                let available = next.available;
                // Сначала активируем новую подписку, затем отпускаем старую;
                // полный снимок после arm закрывает интервал перекрытия.
                *watches = Some(next);
                if available {
                    *recovery = Recovery::default();
                    publish(shared, desired, true, kind == WatchDirectory::Build);
                } else if recovery.failed(Instant::now(), true) {
                    // Например, удалось подписаться на родителя, но ACL/блокировка
                    // временно не дали открыть сам наблюдаемый каталог.
                    publish(shared, desired, false, true);
                }
                return;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
            Err(error) => {
                retryable = !matches!(
                    error.kind(),
                    io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
                );
                break;
            }
        }
    }
    // В прежней подписке могут оставаться рабочие ancestor watches. Они
    // продолжают реагировать на имена, но не доказывают полноту наблюдения.
    if let Some(old) = watches {
        old.available = false;
    }
    if recovery.failed(Instant::now(), retryable) {
        publish(shared, desired, false, true);
    }
}

fn run(
    shared: &Shared,
    kind: WatchDirectory,
    mut arm_once: impl FnMut(&Path, WatchDirectory) -> io::Result<Watches>,
) {
    let mut desired = Desired::default();
    let mut watches: Option<Watches> = None;
    let mut dirty = Debounce::default();
    let mut recovery = Recovery::default();
    loop {
        let now = Instant::now();
        let batch = dirty.take_due(now);
        let retry = recovery.deadline();
        let retry_due = retry.is_some_and(|deadline| deadline <= now);
        let rearm_due = retry.is_none() && batch.as_ref().is_some_and(|batch| batch.rearm);
        if retry_due || rearm_due {
            if rearm_due {
                // Новое событие после исчерпания попыток открывает новый бюджет.
                recovery = Recovery::default();
            }
            arm(
                &desired,
                shared,
                kind,
                &mut watches,
                &mut recovery,
                &mut arm_once,
            );
        } else if let (Some(batch), Some(watches)) = (batch, &watches) {
            publish(shared, &desired, watches.available, batch.artifacts);
        }
        let timeout = dirty
            .deadline()
            .into_iter()
            .chain(recovery.deadline())
            .min()
            .map_or(INFINITE, |deadline| {
                wait_millis(deadline, Instant::now()).min((INFINITE - 1) as u128) as u32
            });
        let mut handles: [HANDLE; MAX_WATCHES + 1] = [null_mut(); MAX_WATCHES + 1];
        let mut indices = [0usize; MAX_WATCHES];
        let mut count = 1;
        handles[0] = shared.control.as_raw_handle();
        if let Some(watches) = &watches {
            for (index, watch) in watches.entries.iter().enumerate() {
                if watch.pending {
                    handles[count] = watch.signal.as_raw_handle();
                    indices[count - 1] = index;
                    count += 1;
                }
            }
        }
        // Простой: INFINITE; конечный срок только для фактических событий/отказа.
        let result = unsafe { WaitForMultipleObjects(count as u32, handles.as_ptr(), 0, timeout) };
        if result == WAIT_TIMEOUT {
            continue;
        }
        if result == WAIT_FAILED {
            publish(shared, &desired, false, true);
            break;
        }
        let index = result.wrapping_sub(WAIT_OBJECT_0) as usize;
        if index == 0 {
            let state = shared.state.lock().unwrap();
            unsafe { ResetEvent(shared.control.as_raw_handle()) };
            if state.stop {
                break;
            }
            let next = state.desired.clone();
            drop(state);
            if next.serial != desired.serial {
                desired = next;
                dirty = Debounce::default();
                recovery = Recovery::default();
                watches = None;
                arm(
                    &desired,
                    shared,
                    kind,
                    &mut watches,
                    &mut recovery,
                    &mut arm_once,
                );
            }
            continue;
        }
        if index >= count {
            publish(shared, &desired, false, true);
            break;
        }
        if let Some(watches) = &mut watches {
            let (changed, rearm, artifacts) = watches.entries[indices[index - 1]].complete();
            if changed {
                dirty.push(Instant::now(), rearm, artifacts);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn windows_transient_arm_failure_recovers_without_switching_scope() {
        let area = crate::projects::tests::TestArea::new();
        let root = area.dir("server");
        let repo = area.repo();
        let project = repo.create("Logs").unwrap();
        let project = repo.add_root(&project.id(), "A", &root).unwrap();
        let scope = WatchScope {
            project: project.id(),
            binding: project.roots()[0].binding(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let mut attempt = 0;
        let mut watcher = DirectoryWatcher::with_arm(
            WatchDirectory::Logs,
            move || {
                let _ = tx.send(());
            },
            move |path, kind| {
                attempt += 1;
                if matches!(attempt, 1 | 3) {
                    // Первый arm и переустановка после появления logs.
                    Err(io::ErrorKind::PermissionDenied.into())
                } else {
                    Watches::arm(path, kind)
                }
            },
        )
        .unwrap();
        let wait_until_available = |watcher: &DirectoryWatcher| {
            // Wake coalesces the failure+success if the test thread was descheduled.
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap();
                let result = watcher.take().unwrap();
                assert_eq!(result.scope, scope);
                if result.available {
                    break;
                }
            }
        };
        watcher.sync(Some(scope.clone()));
        wait_until_available(&watcher);
        let logs = root.join("logs");
        std::fs::create_dir(&logs).unwrap();
        wait_until_available(&watcher);
        std::fs::write(logs.join("latest.log"), b"observed after recovery").unwrap();
        wait_until_available(&watcher);
    }

    #[test]
    fn native_create_rotate_delete_missing_root_and_switch_scope() {
        let area = crate::projects::tests::TestArea::new();
        let root = area.dir("server");
        let repo = area.repo();
        let project = repo.create("Logs").unwrap();
        let project = repo.add_root(&project.id(), "A", &root).unwrap();
        let scope = WatchScope {
            project: project.id(),
            binding: project.roots()[0].binding(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = DirectoryWatcher::new(WatchDirectory::Logs, move || {
            let _ = tx.send(());
        })
        .unwrap();
        let wait = |watcher: &DirectoryWatcher| {
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(watcher.take().unwrap().available);
        };
        watcher.sync(Some(scope.clone()));
        wait(&watcher);
        let dir = root.join("logs");
        std::fs::create_dir(&dir).unwrap();
        wait(&watcher);
        std::fs::write(dir.join("ignore.txt"), b"not a log").unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(350)).is_err());
        std::fs::write(dir.join("latest.log"), b"a").unwrap();
        wait(&watcher);
        std::fs::write(dir.join("latest.log"), b"updated").unwrap();
        wait(&watcher);
        std::fs::rename(dir.join("latest.log"), dir.join("old.log")).unwrap();
        wait(&watcher);
        std::fs::remove_file(dir.join("old.log")).unwrap();
        wait(&watcher);
        std::fs::remove_file(dir.join("ignore.txt")).unwrap();
        std::fs::remove_dir(&dir).unwrap();
        wait(&watcher);
        let moved = area.dir("moved");
        // A lasting pin would block this rename. The watcher must not.
        std::fs::rename(&root, moved.join("old-root")).unwrap();
        wait(&watcher);
        std::fs::create_dir(&root).unwrap();
        wait(&watcher);
        std::fs::create_dir(&dir).unwrap();
        wait(&watcher);
        std::fs::write(dir.join("again.log"), b"z").unwrap();
        wait(&watcher);
        watcher.sync(None);
        std::fs::write(dir.join("not-watched.log"), b"ignored").unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(350)).is_err());
    }
}
