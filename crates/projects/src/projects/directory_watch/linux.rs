//! Linux: узкая маска namespace отдельно от close-write/metadata архивов.
use super::{
    WatchDirectory,
    native::Signal,
    source::{CLOSE_WRITE, NAMES, Role, Source, indexed_path},
};
use crate::project_files::{file_identity::FileIdentity, safe_open};
use crate::projects::BUILD_CACHE_DIR;
use rustix::{
    fs::{self, AtFlags, Dir, FileType, Mode},
    io::fcntl_dupfd_cloexec,
    process::{Resource, getrlimit},
};
use std::{
    collections::BTreeMap,
    io,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Component, Path, PathBuf},
    rc::Rc,
};

const MAX_WATCHES: usize = 4096;
const MAX_STRUCTURE_WATCHES: usize = MAX_WATCHES - 2;
const MAX_ENTRIES: usize = 20_000;
const MAX_DEPTH: usize = 48;
type ContentIdentity = (FileIdentity, Option<FileIdentity>);
fn retry() -> io::Error {
    io::ErrorKind::WouldBlock.into()
}
fn check(path: &Path, expected: FileIdentity) -> io::Result<()> {
    let current = safe_open::open_registered_root(path).map_err(|_| retry())?;
    if FileIdentity::from_fd(&current)? != expected {
        return Err(retry());
    }
    Ok(())
}

/// Linux notify 9.0.1 identifies each explicit watch by its input path. Its
/// nonrecursive user watches never resolve that path again after synchronous
/// registration (events and removal use the stored descriptor). Use one
/// distinct proc-fd alias for each registration in a fresh source, never
/// reuse the alias number within it. A duplicate exists only during watch().
struct Aliases {
    next: i32,
    count: usize,
    fd_limit: Option<u64>,
}
impl Aliases {
    fn new() -> Self {
        Self {
            next: 0,
            count: 0,
            fd_limit: getrlimit(Resource::Nofile).current,
        }
    }
    fn duplicate(&mut self, fd: &OwnedFd) -> io::Result<OwnedFd> {
        if self.count >= MAX_WATCHES || self.fd_limit.is_some_and(|max| self.next as u64 >= max) {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let duplicate = fcntl_dupfd_cloexec(fd, self.next).map_err(|error| {
            if error == rustix::io::Errno::INVAL {
                io::ErrorKind::FileTooLarge.into()
            } else {
                io::Error::from(error)
            }
        })?;
        let raw = duplicate.as_raw_fd();
        self.next = raw.checked_add(1).ok_or(io::ErrorKind::FileTooLarge)?;
        self.count += 1;
        Ok(duplicate)
    }
    fn add(
        &mut self,
        source: &mut Source,
        fd: &OwnedFd,
        role: Role,
        relative: Option<PathBuf>,
    ) -> io::Result<()> {
        let duplicate = self.duplicate(fd)?;
        let raw = duplicate.as_raw_fd();
        // Dereference only our controlled magiclink, not a filesystem entry
        // from the build. The checked directory fd remains live until reply.
        source.register(
            PathBuf::from(format!("/proc/self/fd/{raw}")),
            role,
            true,
            relative,
        )
    }
}

pub(super) struct Watches {
    // Keep ownership until the new source is fully armed.
    _structure: Source,
    content: Option<Rc<Source>>,
    content_identity: Option<ContentIdentity>,
    hocon_parents: BTreeMap<PathBuf, FileIdentity>,
    pub available: bool,
    pub retryable: bool,
    pub artifacts: bool,
}
struct Structure {
    source: Source,
    aliases: Aliases,
    available: bool,
    retryable: bool,
    retry_failure: bool,
    hocon_parents: BTreeMap<PathBuf, FileIdentity>,
}
impl Structure {
    fn add(&mut self, fd: &OwnedFd, role: Role, relative: Option<PathBuf>) -> io::Result<()> {
        if self.aliases.count + self.hocon_parents.len() >= MAX_STRUCTURE_WATCHES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.aliases.add(&mut self.source, fd, role, relative)
    }
    fn incomplete(&mut self, error: &io::Error) {
        self.available = false;
        // A structural/device/FD ceiling is not a transient permission failure.
        if matches!(
            error.kind(),
            io::ErrorKind::FileTooLarge | io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
        ) {
            self.retryable = false;
        } else {
            self.retry_failure = true;
        }
    }
    fn descendants(
        &mut self,
        dir: &OwnedFd,
        relative: &Path,
        entries: &mut usize,
        depth: usize,
    ) -> io::Result<()> {
        let mut reader = Dir::read_from(dir)?;
        // В корне и plugins уже наблюдаем содержимое для архивов.
        let scripts = self.source.script_inputs();
        let mut parent_registered =
            relative.as_os_str().is_empty() || relative == Path::new("plugins");
        while let Some(entry) = reader.read() {
            if !self.source.current() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..")
                || depth == 0 && name.to_bytes() == BUILD_CACHE_DIR.as_bytes()
            {
                continue;
            }
            *entries += 1;
            if *entries > MAX_ENTRIES || self.aliases.count >= MAX_STRUCTURE_WATCHES {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            let kind = match entry.file_type() {
                FileType::Unknown => match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(stat) => FileType::from_raw_mode(stat.st_mode),
                    Err(rustix::io::Errno::NOENT) => continue,
                    Err(error) => return Err(error.into()),
                },
                kind => kind,
            };
            if kind == FileType::RegularFile
                && !parent_registered
                && indexed_path(
                    relative,
                    Path::new(std::ffi::OsStr::from_bytes(name.to_bytes())),
                    scripts,
                )
            {
                if self.aliases.count + self.hocon_parents.len() >= MAX_STRUCTURE_WATCHES {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                self.hocon_parents
                    .insert(relative.to_owned(), FileIdentity::from_fd(dir)?);
                self.source.hocon_parent(relative);
                parent_registered = true;
            }
            if kind != FileType::Directory {
                continue;
            }
            if depth == MAX_DEPTH {
                self.incomplete(&io::ErrorKind::FileTooLarge.into());
                continue;
            }
            match fs::openat(dir, name, safe_open::OPEN_DIRECTORY, Mode::empty()) {
                Ok(child) => {
                    let role = if depth == 0 && name.to_bytes() == b"plugins" {
                        Role::BuildPlugins
                    } else {
                        Role::Nested
                    };
                    let child_relative =
                        relative.join(std::ffi::OsStr::from_bytes(name.to_bytes()));
                    if let Err(error) = self.add(&child, role, Some(child_relative.clone())) {
                        self.incomplete(&error);
                        if matches!(
                            error.kind(),
                            io::ErrorKind::FileTooLarge | io::ErrorKind::Interrupted
                        ) {
                            return Err(error);
                        }
                        continue;
                    }
                    if let Err(error) =
                        self.descendants(&child, &child_relative, entries, depth + 1)
                    {
                        self.incomplete(&error);
                        if matches!(
                            error.kind(),
                            io::ErrorKind::FileTooLarge | io::ErrorKind::Interrupted
                        ) {
                            return Err(error);
                        }
                    }
                }
                // Changes during enumeration are reported by the pinned parent.
                Err(
                    rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR | rustix::io::Errno::LOOP,
                ) => {}
                Err(error) => self.incomplete(&error.into()),
            }
        }
        Ok(())
    }
    fn finish(
        self,
        content: Option<Rc<Source>>,
        ids: Option<ContentIdentity>,
        artifacts: bool,
    ) -> Watches {
        Watches {
            _structure: self.source,
            content,
            content_identity: ids,
            hocon_parents: self.hocon_parents,
            available: self.available,
            retryable: self.retryable && self.retry_failure,
            artifacts,
        }
    }
}
impl Watches {
    pub fn retains_content(&self, previous: &Self) -> bool {
        self.content
            .as_ref()
            .zip(previous.content.as_ref())
            .is_some_and(|(new, old)| Rc::ptr_eq(new, old))
    }

    pub fn rename_requires_rearm(&self, path: &Path, candidates: &[PathBuf]) -> bool {
        let Ok(root) = safe_open::open_registered_root(path) else {
            return true;
        };
        if self
            .content_identity
            .is_none_or(|(root_id, _)| FileIdentity::from_fd(&root).ok() != Some(root_id))
        {
            return true;
        }
        candidates.iter().any(|relative| {
            if !safe_open::valid_relative_path(relative) {
                return true;
            }
            let mut parent = None;
            let mut parts = relative.iter().peekable();
            while let Some(name) = parts.next() {
                let dir = parent.as_ref().unwrap_or(&root);
                if parts.peek().is_none() {
                    return match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
                        Ok(stat) => FileType::from_raw_mode(stat.st_mode) == FileType::Directory,
                        Err(
                            rustix::io::Errno::NOENT
                            | rustix::io::Errno::NOTDIR
                            | rustix::io::Errno::LOOP,
                        ) => false,
                        Err(_) => true,
                    };
                }
                match fs::openat(dir, name, safe_open::OPEN_DIRECTORY, Mode::empty()) {
                    Ok(next) => parent = Some(next),
                    Err(
                        rustix::io::Errno::NOENT
                        | rustix::io::Errno::NOTDIR
                        | rustix::io::Errno::LOOP,
                    ) => return false,
                    Err(_) => return true,
                }
            }
            true
        })
    }

    pub fn arm(
        path: &Path,
        kind: WatchDirectory,
        signal: &dyn Fn() -> Signal,
        old: Option<&Self>,
        force_artifacts: bool,
    ) -> io::Result<Self> {
        let mut structure = Structure {
            source: Source::new(signal(), NAMES)?,
            aliases: Aliases::new(),
            available: true,
            retryable: true,
            retry_failure: false,
            hocon_parents: BTreeMap::new(),
        };
        let mut parts = path.components();
        if parts.next() != Some(Component::RootDir) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut dir = safe_open::open_registered_root(Path::new("/"))?;
        let mut traversed = PathBuf::from("/");
        let mut chain = Vec::new();
        for part in parts {
            let Component::Normal(name) = part else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            if chain.len() >= MAX_DEPTH {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            let id = FileIdentity::from_fd(&dir)?;
            structure.add(&dir, Role::Ancestor(name.to_owned()), None)?;
            chain.push((traversed.clone(), id));
            match fs::openat(&dir, name, safe_open::OPEN_DIRECTORY, Mode::empty()) {
                Ok(child) => {
                    dir = child;
                    traversed.push(name);
                }
                Err(error) => {
                    // Nearest real ancestor remains monitored after missing root.
                    // Never follow a symlink; re-appearance underneath triggers rearm.
                    for (path, id) in &chain {
                        check(path, *id)?;
                    }
                    if fs::openat(&dir, name, safe_open::OPEN_DIRECTORY, Mode::empty()).is_ok() {
                        return Err(retry());
                    }
                    if !matches!(error, rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) {
                        structure.incomplete(&error.into());
                    }
                    return Ok(structure.finish(None, None, true));
                }
            }
        }
        let root_id = FileIdentity::from_fd(&dir)?;
        chain.push((traversed, root_id));
        let child_name = match kind {
            WatchDirectory::Build => "plugins",
            WatchDirectory::Logs => "logs",
        };
        structure.add(
            &dir,
            match kind {
                WatchDirectory::Build => Role::BuildRoot,
                WatchDirectory::Logs => Role::LogsRoot,
            },
            (kind == WatchDirectory::Build).then(PathBuf::new),
        )?;
        if kind == WatchDirectory::Build
            && let Err(error) = structure.descendants(&dir, Path::new(""), &mut 0, 0)
        {
            if error.kind() == io::ErrorKind::Interrupted {
                return Err(error);
            }
            structure.incomplete(&error);
        }
        if !structure.source.current() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let child = match fs::openat(&dir, child_name, safe_open::OPEN_DIRECTORY, Mode::empty()) {
            Ok(fd) => Some(fd),
            Err(rustix::io::Errno::NOENT) => None,
            Err(error) => {
                structure.incomplete(&error.into());
                None
            }
        };
        let child_id = child.as_ref().map(FileIdentity::from_fd).transpose()?;
        let ids = (root_id, child_id);
        let archives_unchanged = !force_artifacts
            && kind == WatchDirectory::Build
            && old.is_some_and(|old| {
                old.available && old.content_identity == Some(ids) && old.content.is_some()
            });
        let reusable =
            archives_unchanged && old.is_some_and(|o| o.hocon_parents == structure.hocon_parents);
        let content = if reusable {
            old.and_then(|old| old.content.clone())
        } else {
            let mut source = Source::new(signal(), CLOSE_WRITE)?;
            let mut aliases = Aliases::new();
            let content_result = if kind == WatchDirectory::Build {
                aliases
                    .add(&mut source, &dir, Role::RootContent, Some(PathBuf::new()))
                    .and_then(|_| {
                        child.as_ref().map_or(Ok(()), |child| {
                            aliases.add(
                                &mut source,
                                child,
                                Role::PluginContent,
                                Some("plugins".into()),
                            )
                        })
                    })
            } else {
                aliases
                    .add(&mut source, &dir, Role::LogsRoot, None)
                    .and_then(|_| {
                        child.as_ref().map_or(Ok(()), |child| {
                            aliases.add(&mut source, child, Role::Logs, None)
                        })
                    })
            };
            if let Err(error) = content_result {
                structure.incomplete(&error);
            }
            if kind == WatchDirectory::Build {
                // Регистрация — в том же content source, что и JAR. Не ставим
                // широкую маску на каталоги миров или на всю сборку.
                let extra = (|| {
                    for (relative, identity) in &structure.hocon_parents {
                        let location = path.join(relative);
                        let fd = safe_open::open_registered_root(&location)?;
                        if FileIdentity::from_fd(&fd)? != *identity {
                            return Err(retry());
                        }
                        aliases.add(
                            &mut source,
                            &fd,
                            Role::HoconContent,
                            Some(relative.clone()),
                        )?;
                        check(&location, *identity)?;
                    }
                    Ok(())
                })();
                if let Err(error) = extra {
                    if error.kind() == io::ErrorKind::WouldBlock {
                        return Err(error);
                    }
                    structure.incomplete(&error);
                }
            }
            Some(Rc::new(source))
        };
        for (path, id) in &chain {
            check(path, *id)?;
        }
        let fresh = fs::openat(&dir, child_name, safe_open::OPEN_DIRECTORY, Mode::empty());
        match (child_id, fresh) {
            (Some(old), Ok(new)) if FileIdentity::from_fd(&new)? == old => {}
            (None, Err(_)) => {}
            _ => return Err(retry()),
        }
        Ok(structure.finish(content, Some(ids), !archives_unchanged))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::{Config, Event, RecommendedWatcher, RecursiveMode, WatchPathConfig, Watcher};
    use std::time::Duration;
    #[test]
    fn one_inode_under_two_unique_temporary_aliases_keeps_both_roles() {
        let area = crate::projects::tests::TestArea::new();
        let root = area.dir("server");
        let pinned = safe_open::open_registered_root(&root).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut source = RecommendedWatcher::new(
            move |event: notify::Result<Event>| {
                let _ = tx.send(event);
            },
            Config::default().with_event_kinds(NAMES),
        )
        .unwrap();
        let mut aliases = Aliases::new();
        let mut previous = -1;
        for id in [42, 43] {
            let fd = aliases.duplicate(&pinned).unwrap();
            assert!(fd.as_raw_fd() > previous);
            previous = fd.as_raw_fd();
            source
                .watch_with(
                    Path::new(&format!("/proc/self/fd/{previous}")),
                    WatchPathConfig::new(RecursiveMode::NonRecursive).with_user_data(id),
                )
                .unwrap();
            drop(fd);
        }
        // Simulate a low soft FD ceiling without modifying the user's ulimit.
        aliases.fd_limit = Some(aliases.next as u64);
        assert_eq!(
            aliases.duplicate(&pinned).unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
        std::fs::write(root.join("new.yml"), "test").unwrap();
        let mut ids = Vec::new();
        for _ in 0..2 {
            ids.push(
                rx.recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .unwrap()
                    .user_data()
                    .unwrap(),
            );
        }
        ids.sort_unstable();
        assert_eq!(ids, vec![42, 43]);
    }
}
