//! macOS FSEvents: path-based hints, checked against ordinary directory fds.
use super::{
    WatchDirectory,
    native::Signal,
    source::{CONTENT, Role, Source},
};
use crate::project_files::safe_open;
use std::{
    fs::File,
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const MAX_ANCESTORS: usize = 48;

struct CheckedDirectory {
    requested: PathBuf,
    path: PathBuf,
    file: File,
}
impl CheckedDirectory {
    fn open(path: &Path) -> io::Result<Self> {
        let file = File::from(safe_open::open_registered_root(path)?);
        let canonical = path.canonicalize()?;
        let result = Self {
            requested: path.to_owned(),
            path: canonical,
            file,
        };
        result.check()?;
        Ok(result)
    }
    fn check(&self) -> io::Result<()> {
        // FSEvents cannot subscribe by fd. Require the precise canonical spelling
        // and ordinary inode of both the requested and canonical paths before
        // and after the synchronous call (including case aliases on APFS).
        let expected = self.file.metadata()?;
        for path in [&self.requested, &self.path] {
            let current = File::from(
                safe_open::open_registered_root(path).map_err(|_| io::ErrorKind::WouldBlock)?,
            );
            let actual = current.metadata()?;
            if expected.dev() != actual.dev() || expected.ino() != actual.ino() {
                return Err(io::ErrorKind::WouldBlock.into());
            }
        }
        if self.requested.canonicalize().ok().as_ref() != Some(&self.path) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(())
    }
    fn add(&self, source: &mut Source, role: Role) -> io::Result<()> {
        self.check()?;
        // FSEvents' WatchPathConfig still canonicalizes its input; neither the
        // callback nor any subsequent file operation uses this registered path
        // as proof of identity. An observed mismatch rejects the subscription.
        source.register(self.path.clone(), role, false, None)?;
        self.check()
    }
}

pub(super) struct Watches {
    _source: Source,
    pub available: bool,
    pub retryable: bool,
    pub artifacts: bool,
}
impl Watches {
    fn nearest_ancestor(path: &Path, mut source: Source, error: io::Error) -> io::Result<Self> {
        let mut missing = path;
        let mut last_error = error;
        for _ in 0..MAX_ANCESTORS {
            let parent = missing.parent().ok_or(io::ErrorKind::NotFound)?;
            let name = missing.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            // FSEvents watches subtrees at the service level even for a
            // nonrecursive subscription. Never observe a whole disk just
            // because a registered server or its ancestors disappeared.
            if parent == Path::new("/") {
                return Err(io::ErrorKind::Unsupported.into());
            }
            match CheckedDirectory::open(parent) {
                Ok(directory) => {
                    directory.add(&mut source, Role::Ancestor(name.to_owned()))?;
                    if CheckedDirectory::open(missing).is_ok() {
                        return Err(io::ErrorKind::WouldBlock.into());
                    }
                    directory.check()?;
                    let available = matches!(
                        last_error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    );
                    return Ok(Self {
                        _source: source,
                        available,
                        retryable: !available,
                        artifacts: true,
                    });
                }
                Err(error) => {
                    last_error = error;
                    missing = parent;
                }
            }
        }
        Err(io::ErrorKind::Unsupported.into())
    }
    pub fn arm(
        path: &Path,
        kind: WatchDirectory,
        signal: &dyn Fn() -> Signal,
        _old: Option<&Self>,
        _force_artifacts: bool,
    ) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // Explicit root coverage only when accessible. WatchRoot notifies us
        // when the watched directory (or an ancestor) is moved/removed.
        let mut source = Source::new(signal(), CONTENT)?;
        let root = match CheckedDirectory::open(path) {
            Ok(root) => root,
            Err(error) => return Self::nearest_ancestor(path, source, error),
        };
        let mut available = true;
        match kind {
            WatchDirectory::Build => root.add(&mut source, Role::BuildTree)?,
            WatchDirectory::Logs => {
                root.add(&mut source, Role::LogsRoot)?;
                let logs = path.join("logs");
                match CheckedDirectory::open(&logs) {
                    Ok(child) => child.add(&mut source, Role::Logs)?,
                    Err(error) => {
                        available = error.kind() == io::ErrorKind::NotFound;
                        if CheckedDirectory::open(&logs).is_ok() {
                            return Err(io::ErrorKind::WouldBlock.into());
                        }
                    }
                }
            }
        }
        root.check()?;
        Ok(Self {
            _source: source,
            available,
            retryable: !available,
            artifacts: kind == WatchDirectory::Build,
        })
    }
}
