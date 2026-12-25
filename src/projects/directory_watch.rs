//! Нативное наблюдение за панелями сборки: блокирующее ожидание событий ОС.
//! Нет read/fs-операций в egui и нет фонового таймера в простое.
use super::{ProjectId, RootBinding};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WatchScope {
    pub project: ProjectId,
    pub binding: RootBinding,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WatchDirectory {
    Logs,
    Plugins,
}

#[derive(Clone, Debug)]
pub struct WatchEvent {
    pub scope: WatchScope,
    pub available: bool,
    /// Помимо дерева нужно повторно проверить метаданные JAR.
    pub artifacts: bool,
}

#[cfg(target_os = "linux")]
mod linux {
    use super::super::{PluginFileState, logs::log_kind, server_core::is_jar};
    use super::{WatchDirectory, WatchEvent, WatchScope};
    use crate::project_files::safe_open;
    use rustix::fs::{self, AtFlags, Dir, FileType, Mode};
    use std::{
        collections::HashMap,
        ffi::{CString, OsString},
        fs::File,
        io::{self, Read, Write},
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::{ffi::OsStrExt, net::UnixStream},
        },
        path::Path,
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    const QUIET: Duration = Duration::from_millis(180);
    const MAX_DELAY: Duration = Duration::from_millis(800);
    const MASK: u32 = libc::IN_CREATE
        | libc::IN_DELETE
        | libc::IN_MOVED_FROM
        | libc::IN_MOVED_TO
        | libc::IN_CLOSE_WRITE
        | libc::IN_ATTRIB
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF
        | libc::IN_ONLYDIR;
    const SELF_EVENTS: u32 =
        libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_IGNORED | libc::IN_Q_OVERFLOW;
    #[derive(Clone, Default)]
    struct Desired {
        serial: u64,
        scope: Option<WatchScope>,
    }
    struct Shared {
        desired: Mutex<Desired>,
        event: Mutex<Option<(u64, WatchEvent)>>,
        wake: Box<dyn Fn() + Send + Sync>,
    }
    pub struct DirectoryWatcher {
        control: UnixStream,
        shared: Arc<Shared>,
        current: Desired,
    }

    impl DirectoryWatcher {
        pub fn new(
            directory: WatchDirectory,
            wake: impl Fn() + Send + Sync + 'static,
        ) -> io::Result<Self> {
            let (control, reader) = UnixStream::pair()?;
            control.set_nonblocking(true)?;
            reader.set_nonblocking(true)?;
            let shared = Arc::new(Shared {
                desired: Mutex::new(Desired::default()),
                event: Mutex::new(None),
                wake: Box::new(wake),
            });
            let worker = shared.clone();
            std::thread::Builder::new()
                .name(
                    match directory {
                        WatchDirectory::Logs => "msstudio-logs-watch",
                        WatchDirectory::Plugins => "msstudio-plugins-watch",
                    }
                    .into(),
                )
                .spawn(move || run(reader, &worker, directory))?;
            Ok(Self {
                control,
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
            *self.shared.desired.lock().unwrap() = self.current.clone();
            match self.control.write(&[1]) {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {} // already wakeable
                Err(_) => publish(&self.shared, &self.current, false, true),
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
            let _ = self.control.shutdown(std::net::Shutdown::Both);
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
        Ancestor(OsString),
        Root,
        Child,
        Nested,
    }
    struct Watches {
        file: File,
        roles: HashMap<i32, Vec<Role>>,
        available: bool,
    }
    impl Watches {
        fn new() -> io::Result<Self> {
            // SAFETY: inotify_init1 returns a newly owned descriptor or -1.
            let raw = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
            if raw < 0 {
                return Err(io::Error::last_os_error());
            }
            let file = File::from(unsafe { OwnedFd::from_raw_fd(raw) });
            Ok(Self {
                file,
                roles: HashMap::new(),
                available: true,
            })
        }
        fn add(&mut self, dir: &OwnedFd, role: Role) -> io::Result<()> {
            // The verified no-follow directory descriptor pins the exact inode.
            // /proc/self/fd is our own handle, not a path from an untrusted log.
            let path = CString::new(format!("/proc/self/fd/{}", dir.as_raw_fd()))
                .map_err(io::Error::other)?;
            // SAFETY: const mask, valid inotify fd, live NUL-terminated pointer.
            let wd = unsafe { libc::inotify_add_watch(self.file.as_raw_fd(), path.as_ptr(), MASK) };
            if wd < 0 {
                return Err(io::Error::last_os_error());
            }
            self.roles.entry(wd).or_default().push(role);
            Ok(())
        }
        fn same_directory(fd: &OwnedFd, path: &Path) -> bool {
            let Ok(current) = safe_open::open_registered_root(path) else {
                return false;
            };
            let (Ok(a), Ok(b)) = (fs::fstat(fd), fs::fstat(&current)) else {
                return false;
            };
            a.st_dev == b.st_dev && a.st_ino == b.st_ino
        }
        fn retry() -> io::Error {
            io::Error::from(io::ErrorKind::WouldBlock)
        }
        fn add_plugin_descendants(
            &mut self,
            parent: &OwnedFd,
            entries: &mut usize,
            depth: usize,
        ) -> io::Result<()> {
            let mut reader = Dir::read_from(parent)?;
            while let Some(entry) = reader.read() {
                let entry = entry?;
                let name = entry.file_name();
                if matches!(name.to_bytes(), b"." | b"..") {
                    continue;
                }
                // Те же конечные бюджеты, что у снимка дерева, и отдельный
                // предел watch descriptors. Никогда не спускаемся по ссылкам.
                *entries += 1;
                if *entries > 20_000 || self.roles.len() >= 4096 {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                let kind = match entry.file_type() {
                    FileType::Unknown => FileType::from_raw_mode(
                        fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?.st_mode,
                    ),
                    kind => kind,
                };
                if kind != FileType::Directory {
                    continue;
                }
                if depth == 48 {
                    self.available = false;
                    continue;
                }
                match fs::openat(parent, name, safe_open::OPEN_DIRECTORY, Mode::empty()) {
                    Ok(child) => {
                        if self.add(&child, Role::Nested).is_err() {
                            self.available = false;
                            continue;
                        }
                        if let Err(error) = self.add_plugin_descendants(&child, entries, depth + 1)
                        {
                            self.available = false;
                            if error.kind() == io::ErrorKind::FileTooLarge {
                                return Err(error);
                            }
                        }
                    }
                    // Изменение дерева во время обхода придёт от родителя.
                    Err(
                        rustix::io::Errno::NOENT
                        | rustix::io::Errno::NOTDIR
                        | rustix::io::Errno::LOOP,
                    ) => {}
                    Err(_) => self.available = false,
                }
            }
            Ok(())
        }

        fn arm(path: &Path, directory: WatchDirectory) -> io::Result<Self> {
            let child_name = directory.child_name();
            let mut watches = Self::new()?;
            match safe_open::open_registered_root(path) {
                Ok(root) => {
                    let parent =
                        if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                            if let Ok(dir) = safe_open::open_registered_root(parent) {
                                watches.add(&dir, Role::Ancestor(name.to_owned()))?;
                                Some((dir, parent))
                            } else {
                                watches.available = false;
                                None
                            }
                        } else {
                            None
                        };
                    watches.add(&root, Role::Root)?;
                    let child = match fs::openat(
                        &root,
                        child_name,
                        safe_open::OPEN_DIRECTORY,
                        Mode::empty(),
                    ) {
                        Ok(child) => {
                            watches.add(&child, Role::Child)?;
                            if directory == WatchDirectory::Plugins
                                && watches.add_plugin_descendants(&child, &mut 0, 0).is_err()
                            {
                                watches.available = false;
                            }
                            Some(child)
                        }
                        Err(rustix::io::Errno::NOENT) => None,
                        Err(_) => {
                            watches.available = false;
                            None
                        }
                    };
                    // Ensure the inode we armed is still the actual path and
                    // that a missing logs dir did not materialize before arm.
                    if !Self::same_directory(&root, path)
                        || parent
                            .as_ref()
                            .is_some_and(|(fd, path)| !Self::same_directory(fd, path))
                    {
                        return Err(Self::retry());
                    }
                    let fresh =
                        fs::openat(&root, child_name, safe_open::OPEN_DIRECTORY, Mode::empty());
                    match (child, fresh) {
                        (Some(old), Ok(new)) => {
                            let a = fs::fstat(&old).map_err(io::Error::from)?;
                            let b = fs::fstat(&new).map_err(io::Error::from)?;
                            if a.st_dev != b.st_dev || a.st_ino != b.st_ino {
                                return Err(Self::retry());
                            }
                        }
                        (None, Err(_)) => {}
                        _ => return Err(Self::retry()),
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    let mut next = path.to_owned();
                    loop {
                        let parent = next
                            .parent()
                            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
                        let name = next
                            .file_name()
                            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?
                            .to_owned();
                        match safe_open::open_registered_root(parent) {
                            Ok(dir) => {
                                watches.add(&dir, Role::Ancestor(name))?;
                                if !Self::same_directory(&dir, parent)
                                    || safe_open::open_registered_root(&next).is_ok()
                                {
                                    return Err(Self::retry());
                                }
                                break;
                            }
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                                ) =>
                            {
                                next = parent.to_owned()
                            }
                            Err(error) => return Err(error),
                        }
                    }
                }
                Err(error) => return Err(error),
            }
            Ok(watches)
        }
        fn events(&mut self, directory: WatchDirectory) -> io::Result<(bool, bool, bool)> {
            let mut buf = [0u8; 16 * 1024];
            let n = match self.file.read(&mut buf) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => n,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    return Ok((false, false, false));
                }
                Err(error) => return Err(error),
            };
            let mut offset = 0;
            let mut dirty = false;
            let mut rearm = false;
            let mut artifacts = false;
            while offset + 16 <= n {
                let wd = i32::from_ne_bytes(buf[offset..offset + 4].try_into().unwrap());
                let mask = u32::from_ne_bytes(buf[offset + 4..offset + 8].try_into().unwrap());
                let len =
                    u32::from_ne_bytes(buf[offset + 12..offset + 16].try_into().unwrap()) as usize;
                offset += 16;
                if len > n - offset {
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
                let name = &buf[offset..offset + len];
                let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
                let name = std::ffi::OsStr::from_bytes(&name[..end]);
                offset += len;
                if mask & SELF_EVENTS != 0 {
                    dirty = true;
                    rearm = true;
                    artifacts = true;
                    continue;
                }
                let namespace = mask
                    & (libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVED_FROM | libc::IN_MOVED_TO)
                    != 0;
                let directory_changed =
                    (namespace || mask & libc::IN_ATTRIB != 0) && mask & libc::IN_ISDIR != 0;
                for role in self.roles.get(&wd).into_iter().flatten() {
                    match role {
                        Role::Ancestor(expected) if expected == name => {
                            dirty = true;
                            rearm = true;
                            artifacts = true;
                        }
                        Role::Root if name == directory.child_name() => {
                            dirty = true;
                            rearm = true;
                            artifacts = true;
                        }
                        Role::Root
                            if directory == WatchDirectory::Plugins && is_jar(Path::new(name)) =>
                        {
                            dirty = true;
                            artifacts = true;
                        }
                        Role::Child
                            if directory == WatchDirectory::Logs
                                && log_kind(&Path::new("logs").join(name)).is_some() =>
                        {
                            dirty = true;
                        }
                        Role::Child if directory == WatchDirectory::Plugins => {
                            let jar = PluginFileState::from_path(Path::new(name)).is_some();
                            dirty |= namespace || directory_changed || jar;
                            rearm |= directory_changed;
                            artifacts |= jar;
                        }
                        Role::Nested if directory == WatchDirectory::Plugins => {
                            dirty |= namespace || directory_changed;
                            rearm |= directory_changed;
                        }
                        _ => {}
                    }
                }
            }
            Ok((dirty, rearm, artifacts))
        }
    }
    fn arm(desired: &Desired, shared: &Shared, directory: WatchDirectory) -> Option<Watches> {
        let scope = desired.scope.as_ref()?;
        for _ in 0..4 {
            match Watches::arm(scope.binding.path(), directory) {
                Ok(watches) => {
                    publish(shared, desired, watches.available, true);
                    return Some(watches);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                Err(_) => break,
            }
        }
        publish(shared, desired, false, true);
        None
    }

    fn run(mut control: UnixStream, shared: &Shared, directory: WatchDirectory) {
        let mut desired = Desired::default();
        let mut watches: Option<Watches> = None;
        let mut dirty: Option<(Instant, Instant, bool, bool)> = None;
        loop {
            if let Some((first, last, rearm, artifacts)) = dirty
                && Instant::now() >= (last + QUIET).min(first + MAX_DELAY)
            {
                dirty = None;
                if rearm {
                    watches = arm(&desired, shared, directory);
                } else if let Some(watches) = &watches {
                    publish(shared, &desired, watches.available, artifacts);
                }
            }
            let timeout = dirty.map_or(-1, |(first, last, _, _)| {
                let ms = (last + QUIET)
                    .min(first + MAX_DELAY)
                    .saturating_duration_since(Instant::now())
                    .as_millis();
                ms.clamp(1, i32::MAX as u128) as i32
            });
            let fd = watches.as_ref().map_or(-1, |w| w.file.as_raw_fd());
            let mut poll = [
                libc::pollfd {
                    fd: control.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // SAFETY: two initialized pollfd structs valid for this call.
            let ready = unsafe { libc::poll(poll.as_mut_ptr(), poll.len() as _, timeout) };
            if ready < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                publish(shared, &desired, false, true);
                break;
            }
            if poll[0].revents != 0 {
                let mut bytes = [0u8; 64];
                match control.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(_) => break,
                }
                let next = shared.desired.lock().unwrap().clone();
                if next.serial != desired.serial {
                    desired = next;
                    dirty = None;
                    watches = arm(&desired, shared, directory);
                }
                // Priority to switching scope; the old descriptor is dropped.
                continue;
            }
            if poll[1].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                watches = None;
                dirty = None;
                publish(shared, &desired, false, true);
                continue;
            }
            if poll[1].revents != 0
                && let Some(watches_now) = &mut watches
            {
                match watches_now.events(directory) {
                    Ok((true, rearm, artifacts)) => {
                        let now = Instant::now();
                        dirty = Some(dirty.map_or(
                            (now, now, rearm, artifacts),
                            |(first, _, old_rearm, old_artifacts)| {
                                (first, now, old_rearm || rearm, old_artifacts || artifacts)
                            },
                        ));
                    }
                    Ok(_) => {}
                    Err(_) => {
                        watches = None;
                        dirty = None;
                        publish(shared, &desired, false, true);
                    }
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn create_rotate_delete_and_missing_dir_rearm() {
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
                rx.recv_timeout(Duration::from_secs(3)).unwrap();
                assert!(watcher.take().unwrap().available);
            };
            watcher.sync(Some(scope.clone()));
            wait(&watcher);
            let dir = root.join("logs");
            std::fs::create_dir(&dir).unwrap();
            wait(&watcher);
            std::fs::write(dir.join("latest.log"), "a").unwrap();
            wait(&watcher);
            std::fs::rename(dir.join("latest.log"), dir.join("old.log")).unwrap();
            wait(&watcher);
            std::fs::remove_file(dir.join("old.log")).unwrap();
            wait(&watcher);
            std::fs::remove_dir(&dir).unwrap();
            wait(&watcher);
            let moved = area.dir("moved");
            std::fs::rename(&root, moved.join("old-root")).unwrap();
            wait(&watcher);
            std::fs::create_dir(&root).unwrap();
            wait(&watcher);
            std::fs::create_dir(&dir).unwrap();
            wait(&watcher);
            std::fs::write(dir.join("again.log"), "z").unwrap();
            wait(&watcher);
            watcher.sync(None);
            assert!(rx.recv_timeout(Duration::from_millis(350)).is_err());
        }
    }
}
#[cfg(target_os = "linux")]
pub use linux::DirectoryWatcher;

#[cfg(target_os = "linux")]
impl WatchDirectory {
    fn child_name(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Plugins => "plugins",
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub struct DirectoryWatcher;
#[cfg(not(target_os = "linux"))]
impl DirectoryWatcher {
    pub fn new(
        _directory: WatchDirectory,
        _wake: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    pub fn sync(&mut self, _scope: Option<WatchScope>) {}
    pub fn take(&self) -> Option<WatchEvent> {
        None
    }
}
