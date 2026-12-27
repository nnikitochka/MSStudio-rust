//! Windows namespace changes: all parents pinned, names created exclusively.
use super::{EntryKind, NameFailure, NameIntent, NameRequest, PrefixChange};
use crate::project_files::safe_open::windows::{FileOptions, PinnedDir, rename_file};
use crate::projects::{
    Project, ProjectError, ProjectFileId,
    file_entry::{
        PhysicalFile,
        platform::{
            FileStamp, Identity, SHARE_ALL, Source, SourceStamp, actual_name, identity,
            metadata_handle, named, revision,
        },
        same_name,
    },
};
use std::{
    ffi::OsStr,
    fs::File,
    io,
    path::{Component, Path, PathBuf},
};

#[derive(Debug)]
pub(super) struct NameProof {
    parent: Identity,
    parent_guard: File,
    pub(super) source: Option<FileStamp>,
}
impl PartialEq for NameProof {
    fn eq(&self, other: &Self) -> bool {
        self.parent == other.parent && self.source == other.source
    }
}
impl Eq for NameProof {}
fn open_parent(root: &Path, parent: &Path) -> Result<PinnedDir, ProjectError> {
    PinnedDir::open(&root.join(parent)).map_err(|_| ProjectError::NameChanged)
}
fn source_open<'a>(
    root: &Path,
    relative: &'a Path,
    kind: EntryKind,
) -> Result<Source<'a>, ProjectError> {
    match kind {
        EntryKind::File => Source::open(root, relative),
        EntryKind::Directory => Source::open_directory(root, relative),
    }
    .map_err(|_| ProjectError::NameChanged)
}
impl NameProof {
    pub(super) fn prepare(root: &Path, intent: &NameIntent) -> Result<Self, ProjectError> {
        let dir = open_parent(root, intent.parent())?;
        let parent = identity(dir.handle())?;
        let source = intent
            .source()
            .map(|source| {
                let opened = source_open(root, source.relative_path(), intent.kind())?;
                if opened.stamp.parent != parent || !opened.unchanged() {
                    return Err(ProjectError::NameChanged);
                }
                Ok(opened.pin()?)
            })
            .transpose()?;
        Ok(Self {
            parent,
            parent_guard: metadata_handle(dir.path())?,
            source,
        })
    }
    pub(super) fn check(&self, root: &Path, intent: &NameIntent) -> Result<(), ProjectError> {
        if identity(&self.parent_guard).ok() != Some(self.parent)
            || identity(open_parent(root, intent.parent())?.handle()).ok() != Some(self.parent)
        {
            return Err(ProjectError::NameChanged);
        }
        if let (Some(source), Some(stamp)) = (intent.source(), &self.source) {
            let current = source_open(root, source.relative_path(), intent.kind())?;
            if current.stamp != stamp.stamp || !stamp.current() || !current.unchanged() {
                return Err(ProjectError::NameChanged);
            }
        }
        Ok(())
    }
}
pub(in crate::projects) struct NameGuard {
    source: Option<PathBuf>,
    destination: PathBuf,
    source_parent: PhysicalFile,
    destination_parent: PhysicalFile,
    source_directory: Option<PhysicalFile>,
}
impl NameGuard {
    pub(super) fn new(
        root: &Path,
        proof: &NameProof,
        intent: &NameIntent,
        destination: &Path,
    ) -> Self {
        Self {
            source: intent
                .source()
                .map(|source| root.join(source.relative_path())),
            destination: root.join(destination),
            source_parent: proof.parent.physical(),
            destination_parent: proof.parent.physical(),
            source_directory: (intent.kind() == EntryKind::Directory)
                .then(|| proof.source.as_ref().map(|stamp| stamp.physical().file))
                .flatten(),
        }
    }

    fn from_file_move(source: &Path, destination: &Path, parent: PhysicalFile) -> Self {
        Self {
            source: Some(source.into()),
            destination: destination.into(),
            source_parent: parent,
            destination_parent: parent,
            source_directory: None,
        }
    }

    /// Two separately pinned namespace slots and the directory object.
    /// The same guard protects a move, delete (same slot twice), or restore.
    pub(in crate::projects) fn directory(
        source: &Path,
        destination: &Path,
        source_parent: PhysicalFile,
        destination_parent: PhysicalFile,
        directory: PhysicalFile,
    ) -> Self {
        Self {
            source: Some(source.into()),
            destination: destination.into(),
            source_parent,
            destination_parent,
            source_directory: Some(directory),
        }
    }

    fn slot_matches(&self, current: PhysicalFile, name: &OsStr) -> bool {
        (current == self.source_parent
            && self
                .source
                .as_ref()
                .and_then(|path| path.file_name())
                .is_some_and(|n| same_name(n, name)))
            || (current == self.destination_parent
                && self
                    .destination
                    .file_name()
                    .is_some_and(|n| same_name(n, name)))
    }

    /// Проверяем только известные имена из каталога/журнала/вкладок.
    /// До попытки открыть компонент проверяем слот по физическому parent,
    /// поэтому даже отсутствующий путь под новым именем защищён.
    pub(in crate::projects) fn affects(
        &self,
        path: &Path,
        last_directory: bool,
    ) -> Result<bool, ProjectError> {
        if self
            .source
            .as_ref()
            .is_some_and(|source| path.starts_with(source))
            || path.starts_with(&self.destination)
        {
            return Ok(true);
        }
        let mut components = path.components().peekable();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(ProjectError::NameUnverifiable);
        };
        if components.next() != Some(Component::RootDir) {
            return Err(ProjectError::NameUnverifiable);
        }
        let mut top = PathBuf::from(prefix.as_os_str());
        top.push("\\");
        let mut directory = PinnedDir::open(&top).map_err(|_| ProjectError::NameUnverifiable)?;
        while let Some(component) = components.next() {
            let Component::Normal(name) = component else {
                return Err(ProjectError::NameUnverifiable);
            };
            let current = identity(directory.handle())
                .map_err(|_| ProjectError::NameUnverifiable)?
                .physical();
            if self.source_directory == Some(current) || self.slot_matches(current, name) {
                return Ok(true);
            }
            if components.peek().is_none() && !last_directory {
                return Ok(false);
            }
            directory = match directory.child(name) {
                Ok(fd) => fd,
                // До отсутствующего компонента проверен именно физический слот.
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(_) => return Err(ProjectError::NameUnverifiable),
            };
        }
        Ok(self.source_directory
            == Some(
                identity(directory.handle())
                    .map_err(|_| ProjectError::NameUnverifiable)?
                    .physical(),
            ))
    }
    pub(in crate::projects) fn protect_roots(
        &self,
        projects: &[Project],
    ) -> Result<(), ProjectError> {
        for root in projects.iter().flat_map(Project::roots) {
            if self.affects(root.path(), true)? {
                return Err(ProjectError::NameRegisteredRoot);
            }
        }
        Ok(())
    }

    pub(in crate::projects) fn protect_storages(
        &self,
        storages: [&Path; 2],
        mutation_parent: &Path,
    ) -> Result<(), ProjectError> {
        let _parent = PinnedDir::open(mutation_parent)?;
        for storage in storages {
            if self.affects(storage, true)? || mutation_parent.starts_with(storage) {
                return Err(ProjectError::NamePrivateStorage);
            }
            let storage_fd = match PinnedDir::open(storage) {
                Ok(fd) => fd,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => return Err(ProjectError::NameUnverifiable),
            };
            let protected = identity(storage_fd.handle())?;
            for ancestor in mutation_parent.ancestors().filter(|p| p.is_absolute()) {
                if identity(PinnedDir::open(ancestor)?.handle())?.physical() == protected.physical()
                {
                    return Err(ProjectError::NamePrivateStorage);
                }
            }
        }
        Ok(())
    }

    pub(super) fn aliases(
        &self,
        project: &Project,
        request: &NameRequest,
        dest: &ProjectFileId,
        candidates: &[ProjectFileId],
    ) -> Result<Vec<PrefixChange>, ProjectError> {
        let mut aliases = Vec::new();
        let old_name = request
            .intent
            .source()
            .and_then(|source| source.relative_path().file_name());
        let new_name = dest
            .relative_path()
            .file_name()
            .ok_or(ProjectError::NameInvalid)?;
        let make_alias = |id: &ProjectFileId| -> Result<PrefixChange, ProjectError> {
            let parent = id
                .relative_path()
                .parent()
                .ok_or(ProjectError::NameInvalid)?;
            Ok(PrefixChange {
                source: old_name.map(|old| ProjectFileId::new(id.root_id(), parent.join(old))),
                destination: ProjectFileId::new(id.root_id(), parent.join(new_name)),
            })
        };
        for alias in project.file_aliases(dest)? {
            aliases.push(make_alias(&alias)?);
        }
        for candidate in candidates {
            let name = candidate
                .relative_path()
                .file_name()
                .ok_or(ProjectError::NameInvalid)?;
            if !same_name(name, new_name) && !old_name.is_some_and(|old| same_name(name, old)) {
                continue;
            }
            let parent = match PinnedDir::open(
                &project.edit_root(candidate)?.join(
                    candidate
                        .relative_path()
                        .parent()
                        .ok_or(ProjectError::NameInvalid)?,
                ),
            ) {
                Ok(parent) => parent,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => return Err(ProjectError::NameUnverifiable),
            };
            if identity(parent.handle())?.physical() != self.source_parent {
                continue;
            }
            // Не подменяем независимый mount над одноимённой записью.
            if let (Some(old), Some(source)) = (old_name, self.source_directory)
                && named(&parent, old)
                    .ok()
                    .flatten()
                    .and_then(|f| revision(&f).ok())
                    .map(|r| r.identity.physical())
                    != Some(source)
            {
                return Err(ProjectError::NameUnverifiable);
            }
            let same_slot = old_name.is_some_and(|old| old != new_name && same_name(old, new_name))
                && self.source_directory.is_some_and(|source| {
                    named(&parent, new_name)
                        .ok()
                        .flatten()
                        .and_then(|f| identity(&f).ok())
                        .is_some_and(|id| id.physical() == source)
                });
            if !same_slot {
                absent(&parent, new_name)?;
            }
            let alias = make_alias(candidate)?;
            if !aliases.contains(&alias) {
                aliases.push(alias);
            }
        }
        Ok(aliases)
    }
}

pub(in crate::projects) fn protect_rename_roots(
    projects: &[Project],
    source: &Path,
    destination: &Path,
    parent: PhysicalFile,
    storage: [&Path; 2],
) -> Result<(), ProjectError> {
    let guard = NameGuard::from_file_move(source, destination, parent);
    guard.protect_roots(projects)?;
    let parent_path = source.parent().ok_or(ProjectError::NameInvalid)?;
    guard.protect_storages(storage, parent_path)
}

fn absent(dir: &PinnedDir, name: &OsStr) -> Result<(), ProjectError> {
    match named(dir, name) {
        Ok(None) => Ok(()),
        Ok(Some(_)) => Err(ProjectError::NameExists),
        Err(_) => Err(ProjectError::NameUnavailable),
    }
}
fn create_error(error: io::Error, parent: &PinnedDir, name: &OsStr) -> NameFailure {
    if error.kind() == io::ErrorKind::AlreadyExists || matches!(named(parent, name), Ok(Some(_))) {
        ProjectError::NameExists.into()
    } else if matches!(named(parent, name), Ok(None)) {
        ProjectError::NameUnavailable.into()
    } else {
        NameFailure::Uncertain
    }
}
pub(super) fn execute(
    root: &Path,
    proof: &NameProof,
    intent: &NameIntent,
    destination: &Path,
) -> Result<Option<FileStamp>, NameFailure> {
    proof.check(root, intent)?;
    let parent = open_parent(root, intent.parent())?;
    let name = destination.file_name().ok_or(ProjectError::NameInvalid)?;
    if identity(parent.handle()).ok() != Some(proof.parent) {
        return Err(ProjectError::NameChanged.into());
    }
    match intent {
        NameIntent::Rename {
            source,
            kind: EntryKind::Directory,
        } => {
            let original = source_open(root, source.relative_path(), EntryKind::Directory)?;
            let expected = proof.source.as_ref().ok_or(ProjectError::NameChanged)?;
            if original.stamp != expected.stamp || !expected.current() {
                return Err(ProjectError::NameChanged.into());
            }
            let handle = original
                .mutation_handle()
                .map_err(|_| ProjectError::NameChanged)?;
            let case_only = original.name != name
                && same_name(original.name, name)
                && original.stamp.parent == proof.parent
                && named(&parent, name)
                    .ok()
                    .flatten()
                    .and_then(|f| revision(&f).ok())
                    == Some(original.stamp.file)
                && actual_name(&handle).is_ok_and(|actual| actual == original.name);
            if !case_only {
                absent(&parent, name)?;
            }
            if let Err(error) = rename_file(&handle, &parent, name, false) {
                if original.unchanged() {
                    if case_only && actual_name(&handle).is_ok_and(|actual| actual == original.name)
                    {
                        return Err(ProjectError::NameUnavailable.into());
                    }
                    return Err(create_error(error, &parent, name));
                }
                return Err(NameFailure::Uncertain);
            }
            let current = revision(&handle).map_err(|_| NameFailure::Uncertain)?;
            if !expected.stamp.file.matches_after_move(current)
                || named(&parent, name)
                    .ok()
                    .flatten()
                    .and_then(|f| revision(&f).ok())
                    != Some(current)
                || if case_only {
                    actual_name(&handle)
                        .ok()
                        .is_none_or(|actual| actual != name)
                } else {
                    !matches!(named(&parent, original.name), Ok(None))
                }
            {
                return Err(NameFailure::Uncertain);
            }
            Ok(None)
        }
        NameIntent::Create {
            kind: EntryKind::Directory,
            ..
        } => {
            absent(&parent, name)?;
            let dir = parent
                .create_child(name)
                .map_err(|e| create_error(e, &parent, name))?;
            let actual = identity(dir.handle()).map_err(|_| NameFailure::Uncertain)?;
            if named(&parent, name)
                .ok()
                .flatten()
                .and_then(|f| identity(&f).ok())
                != Some(actual)
            {
                return Err(NameFailure::Uncertain);
            }
            Ok(None)
        }
        NameIntent::Create {
            kind: EntryKind::File,
            ..
        } => {
            absent(&parent, name)?;
            let file = parent
                .open_file(
                    name,
                    FileOptions::new()
                        .write(true)
                        .create_new(true)
                        .share_mode(SHARE_ALL),
                )
                .map_err(|e| create_error(e, &parent, name))?;
            file.sync_all().map_err(|_| NameFailure::Uncertain)?;
            let pinned = revision(&file).map_err(|_| NameFailure::Uncertain)?;
            if pinned.links != 1
                || pinned.size != 0
                || named(&parent, name)
                    .ok()
                    .flatten()
                    .and_then(|f| revision(&f).ok())
                    != Some(pinned)
            {
                return Err(NameFailure::Uncertain);
            }
            Ok(Some(FileStamp {
                stamp: SourceStamp {
                    parent: proof.parent,
                    file: pinned,
                },
                parent_guard: metadata_handle(parent.path()).map_err(|_| NameFailure::Uncertain)?,
                file_guard: metadata_handle(&parent.path().join(name))
                    .map_err(|_| NameFailure::Uncertain)?,
            }))
        }
        NameIntent::Rename {
            kind: EntryKind::File,
            ..
        } => unreachable!("file rename via FileMovement"),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::tests::TestArea;
    use std::fs;
    #[test]
    fn windows_create_and_directory_rename_are_exclusive() {
        let area = TestArea::new();
        let root = area.dir("root");
        let repo = area.repo();
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "game", &root).unwrap();
        let id = project.roots()[0].id();
        let file = NameIntent::Create {
            parent: PathBuf::new(),
            kind: EntryKind::File,
        };
        let proof = NameProof::prepare(&root, &file).unwrap();
        let stamp = execute(&root, &proof, &file, Path::new("note.txt"))
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(root.join("note.txt")).unwrap(), b"");
        assert!(stamp.current());
        assert!(execute(&root, &proof, &file, Path::new("NOTE.txt")).is_err());
        let dir = NameIntent::Create {
            parent: PathBuf::new(),
            kind: EntryKind::Directory,
        };
        let proof = NameProof::prepare(&root, &dir).unwrap();
        execute(&root, &proof, &dir, Path::new("folder")).unwrap();
        fs::write(root.join("folder/inside"), b"keep").unwrap();
        let rename = NameIntent::Rename {
            source: ProjectFileId::new(id, "folder".into()),
            kind: EntryKind::Directory,
        };
        let proof = NameProof::prepare(&root, &rename).unwrap();
        execute(&root, &proof, &rename, Path::new("other")).unwrap();
        assert_eq!(fs::read(root.join("other/inside")).unwrap(), b"keep");
        assert!(!root.join("folder").exists());
        let rename = NameIntent::Rename {
            source: ProjectFileId::new(id, "other".into()),
            kind: EntryKind::Directory,
        };
        let proof = NameProof::prepare(&root, &rename).unwrap();
        execute(&root, &proof, &rename, Path::new("Other")).unwrap();
        assert!(
            fs::read_dir(&root)
                .unwrap()
                .any(|entry| entry.unwrap().file_name() == "Other")
        );
        assert_eq!(fs::read(root.join("Other/inside")).unwrap(), b"keep");
    }
}
