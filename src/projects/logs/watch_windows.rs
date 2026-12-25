//! Windows: event-driven directory notifications, never a polling timer.
use super::super::{LogScope, log_kind};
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
    time::{Duration, Instant},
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

const QUIET: Duration = Duration::from_millis(180);
const MAX_DELAY: Duration = Duration::from_millis(800);
// Win32 WaitForMultipleObjects supports at most 64 handles including control.
const MAX_WATCHES: usize = 63;
const WATCH_BUFFER: usize = 4096;

#[derive(Clone, Debug)]
pub struct WatchEvent {
    pub scope: LogScope,
    pub available: bool,
}
#[derive(Clone, Default)]
struct Desired {
    serial: u64,
    scope: Option<LogScope>,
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
pub struct LogWatcher {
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
impl LogWatcher {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            control: event()?,
            state: Mutex::new(ControlState::default()),
            event: Mutex::new(None),
            wake: Box::new(wake),
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("msstudio-logs-watch".into())
            .spawn(move || run(&worker))?;
        Ok(Self {
            shared,
            current: Desired::default(),
        })
    }
    pub fn sync(&mut self, scope: Option<LogScope>) {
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
            publish(&self.shared, &self.current, false);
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
impl Drop for LogWatcher {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock().unwrap();
        state.stop = true;
        // The worker owns and safely cancels its requests; never block egui.
        unsafe { SetEvent(self.shared.control.as_raw_handle()) };
    }
}
fn publish(shared: &Shared, desired: &Desired, available: bool) {
    let Some(scope) = desired.scope.clone() else {
        return;
    };
    let mut slot = shared.event.lock().unwrap();
    let wake = slot
        .as_ref()
        .is_none_or(|(serial, _)| *serial != desired.serial);
    *slot = Some((desired.serial, WatchEvent { scope, available }));
    drop(slot);
    if wake {
        (shared.wake)();
    }
}

enum Role {
    Ancestor(Vec<u16>),
    Root,
    Logs,
}
impl Role {
    fn filter(&self) -> u32 {
        let base = FILE_NOTIFY_CHANGE_FILE_NAME
            | FILE_NOTIFY_CHANGE_DIR_NAME
            | FILE_NOTIFY_CHANGE_ATTRIBUTES
            | FILE_NOTIFY_CHANGE_SECURITY;
        match self {
            Role::Logs => base | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE,
            _ => base,
        }
    }
    fn matches(&self, name: &[u16]) -> bool {
        match self {
            Role::Ancestor(expected) => same_name(expected, name),
            Role::Root => same_name(&[b'l' as u16, b'o' as u16, b'g' as u16, b's' as u16], name),
            Role::Logs => log_kind(&Path::new("logs").join(OsString::from_wide(name))).is_some(),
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
                0,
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
    fn complete(&mut self) -> (bool, bool) {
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
                return (true, true);
            }
            (true, true)
        } else if bytes == 0 || bytes as usize > WATCH_BUFFER {
            // Zero bytes on success denotes notification buffer overflow.
            (true, true)
        } else {
            // SAFETY: OS reported bounded initialized bytes of the aligned buffer.
            let data = unsafe {
                std::slice::from_raw_parts(self.buffer.as_ptr().cast::<u8>(), bytes as usize)
            };
            match parse_notifications(data, &self.role) {
                Ok(value) => value,
                Err(_) => (true, true),
            }
        };
        if self.start().is_err() {
            return (true, true);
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
fn parse_notifications(data: &[u8], role: &Role) -> io::Result<(bool, bool)> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let mut offset = 0;
    let mut dirty = false;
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
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        dirty |= role.matches(&name);
        if next == 0 {
            break;
        }
        offset += next;
    }
    Ok((dirty, dirty && !matches!(role, Role::Logs)))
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
    fn arm(path: &Path) -> io::Result<Self> {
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
        watches.add(&directory, Role::Root)?;
        let logs = match directory.child("logs".as_ref()) {
            Ok(logs) => {
                watches.add(&logs, Role::Logs)?;
                Some(logs)
            }
            Err(error) => {
                watches.available = error.kind() == io::ErrorKind::NotFound;
                None
            }
        };
        Self::check_path(&directory)?;
        match logs {
            Some(logs) => Self::check_path(&logs)?,
            None if directory.child("logs".as_ref()).is_ok() => {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            None => {}
        }
        // Temporary pinned handles drop now; watches only retain share-delete file objects.
        Ok(watches)
    }
}
fn arm(desired: &Desired, shared: &Shared) -> Option<Watches> {
    let scope = desired.scope.as_ref()?;
    for _ in 0..4 {
        match Watches::arm(scope.binding.path()) {
            Ok(watches) => {
                publish(shared, desired, watches.available);
                return Some(watches);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
            Err(_) => break,
        }
    }
    publish(shared, desired, false);
    None
}
fn run(shared: &Shared) {
    let mut desired = Desired::default();
    let mut watches: Option<Watches> = None;
    let mut dirty: Option<(Instant, Instant, bool)> = None;
    loop {
        if let Some((first, last, rearm)) = dirty
            && Instant::now() >= (last + QUIET).min(first + MAX_DELAY)
        {
            dirty = None;
            if rearm {
                watches = arm(&desired, shared);
            } else if let Some(watches) = &watches {
                publish(shared, &desired, watches.available);
            }
        }
        let timeout = dirty.map_or(INFINITE, |(first, last, _)| {
            let ms = (last + QUIET)
                .min(first + MAX_DELAY)
                .saturating_duration_since(Instant::now())
                .as_millis();
            ms.clamp(1, u32::MAX as u128 - 1) as u32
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
        // Zero overhead during idle: INFINITE unless there is an actual pending debounce.
        let result = unsafe { WaitForMultipleObjects(count as u32, handles.as_ptr(), 0, timeout) };
        if result == WAIT_TIMEOUT {
            continue;
        }
        if result == WAIT_FAILED {
            publish(shared, &desired, false);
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
                dirty = None;
                watches = arm(&desired, shared);
            }
            continue;
        }
        if index >= count {
            publish(shared, &desired, false);
            break;
        }
        if let Some(watches) = &mut watches {
            let (changed, rearm) = watches.entries[indices[index - 1]].complete();
            if changed {
                let now = Instant::now();
                dirty = Some(dirty.map_or((now, now, rearm), |(first, _, old)| {
                    (first, now, old || rearm)
                }));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_create_rotate_delete_missing_root_and_switch_scope() {
        let area = crate::projects::tests::TestArea::new();
        let root = area.dir("server");
        let repo = area.repo();
        let project = repo.create("Logs").unwrap();
        let project = repo.add_root(&project.id(), "A", &root).unwrap();
        let scope = LogScope {
            project: project.id(),
            binding: project.roots()[0].binding(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = LogWatcher::new(move || {
            let _ = tx.send(());
        })
        .unwrap();
        let wait = |watcher: &LogWatcher| {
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
