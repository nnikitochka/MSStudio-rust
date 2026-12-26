//! Windows: extended native Notify backend, no legacy metadata fallback.
use super::{
    WatchDirectory,
    native::Signal,
    source::{CONTENT, Role, Source},
};
use crate::project_files::safe_open::windows::{PinnedDir, file_identity};
use std::{ffi::OsStr, io, path::Path};

const MAX_ANCESTORS: usize = 60;
pub(super) struct Watches {
    _source: Source,
    pub available: bool,
    pub retryable: bool,
    pub artifacts: bool,
}
impl Watches {
    fn check_path(directory: &PinnedDir) -> io::Result<()> {
        let current =
            PinnedDir::open_for_spawn(directory.path()).map_err(|_| io::ErrorKind::WouldBlock)?;
        if file_identity(current.handle())? != file_identity(directory.handle())? {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(())
    }
    fn add(source: &mut Source, directory: &PinnedDir, role: Role) -> io::Result<()> {
        // The entire chain is pinned denying write/delete during synchronous
        // path-based registration. Notify never receives an unchecked pathname.
        Self::check_path(directory)?;
        source.register(directory.path().to_owned(), role, false, None)?;
        Self::check_path(directory)
    }
    pub fn arm(
        path: &Path,
        kind: WatchDirectory,
        signal: &dyn Fn() -> Signal,
        _old: Option<&Self>,
        _force_artifacts: bool,
    ) -> io::Result<Self> {
        let mut ancestors: Vec<&OsStr> = Vec::new();
        let mut head = path;
        while let (Some(parent), Some(name)) = (head.parent(), head.file_name()) {
            if ancestors.len() >= MAX_ANCESTORS {
                return Err(io::ErrorKind::Unsupported.into());
            }
            ancestors.push(name);
            head = parent;
        }
        let mut directory = PinnedDir::open_for_spawn(head)?;
        let mut source = Source::new(signal(), CONTENT)?;
        for name in ancestors.into_iter().rev() {
            Self::add(&mut source, &directory, Role::Ancestor(name.to_owned()))?;
            match directory.child(name) {
                Ok(child) => directory = child,
                Err(error) => {
                    let available = matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    );
                    Self::check_path(&directory)?;
                    if directory.child(name).is_ok() {
                        return Err(io::ErrorKind::WouldBlock.into());
                    }
                    return Ok(Self {
                        _source: source,
                        available,
                        retryable: !available,
                        artifacts: true,
                    });
                }
            }
        }
        let mut available = true;
        match kind {
            WatchDirectory::Build => {
                // Recursive *kernel* notification, not user-space traversal.
                // Domain filter ignores world writes and root .msstudio.
                Self::add(&mut source, &directory, Role::BuildTree)?;
            }
            WatchDirectory::Logs => {
                Self::add(&mut source, &directory, Role::LogsRoot)?;
                match directory.child(OsStr::new("logs")) {
                    Ok(child) => Self::add(&mut source, &child, Role::Logs)?,
                    Err(error) => {
                        available = error.kind() == io::ErrorKind::NotFound;
                        if directory.child(OsStr::new("logs")).is_ok() {
                            return Err(io::ErrorKind::WouldBlock.into());
                        }
                    }
                }
            }
        }
        Self::check_path(&directory)?;
        Ok(Self {
            _source: source,
            available,
            retryable: !available,
            artifacts: kind == WatchDirectory::Build,
        })
    }
}
