//! Windows: native Explorer Recycle Bin in production; isolated same-volume
//! recoverable fixture trash for explicit home_only repositories. Never fall
//! back to irreversible delete.
#[path = "windows_native.rs"]
mod native;
use super::{DeleteFailure, Project, ProjectError, TrashRepository};
use crate::project_files::safe_open::windows::{FileOptions, PinnedDir, rename_file};
use crate::projects::EntryKind;
use crate::projects::file_entry::platform::{
    FileStamp, Source, SourceStamp, identity, metadata_handle, named, revision,
};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

fn choose_base(
    repo: &TrashRepository,
    source: &Source<'_>,
    root: &Path,
    project: &Project,
) -> Result<PathBuf, ProjectError> {
    let home =
        PinnedDir::open(&repo.data_home).map_err(|_| ProjectError::DeleteTrashUnavailable)?;
    let base = if identity(home.handle())?.volume == source.stamp.parent.volume {
        home.path().join("msstudio-trash")
    } else {
        return Err(ProjectError::DeleteTrashUnavailable);
    };
    if project
        .roots()
        .iter()
        .any(|r| r.path().starts_with(&base) || (base.starts_with(r.path()) && r.path() != root))
    {
        return Err(ProjectError::DeleteTrashUnavailable);
    }
    Ok(base)
}
fn ensure_directory(path: &Path) -> Result<PinnedDir, ProjectError> {
    match PinnedDir::open(path) {
        Ok(dir) => Ok(dir),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let parent =
                ensure_directory(path.parent().ok_or(ProjectError::DeleteTrashUnavailable)?)?;
            let name = path
                .file_name()
                .ok_or(ProjectError::DeleteTrashUnavailable)?;
            match parent.create_child(name) {
                Ok(dir) => Ok(dir),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(parent.child(name)?),
                Err(e) => Err(e.into()),
            }
        }
        Err(_) => Err(ProjectError::DeleteTrashUnavailable),
    }
}
fn new_entry(base: &PinnedDir) -> Result<PinnedDir, ProjectError> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ProjectError::DeleteTrashUnavailable)?
        .as_nanos();
    for _ in 0..64 {
        let name = format!(
            "{now}-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        match base.create_child(OsStr::new(&name)) {
            Ok(dir) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(ProjectError::DeleteTrashUnavailable)
}
#[cfg(test)]
pub(super) fn prepare(
    repo: &TrashRepository,
    root: &Path,
    relative: &Path,
    project: &Project,
) -> Result<FileStamp, ProjectError> {
    prepare_kind(repo, root, relative, project, EntryKind::File)
}

pub(super) fn prepare_kind(
    repo: &TrashRepository,
    root: &Path,
    relative: &Path,
    project: &Project,
    kind: EntryKind,
) -> Result<FileStamp, ProjectError> {
    // Native Shell whole-directory recycling is not yet verified on NTFS.
    // Never approximate it with recursion, permanent delete or private trash.
    if repo.volume_trash && kind == EntryKind::Directory {
        return Err(ProjectError::DeleteUnsupported);
    }
    let source = Source::open_entry(root, relative, kind)?;
    if !repo.volume_trash {
        choose_base(repo, &source, root, project)?;
    }
    Ok(source.pin()?)
}
#[cfg(test)]
pub(super) fn move_file(
    repo: &TrashRepository,
    root: &Path,
    relative: &Path,
    expected: &FileStamp,
    project: &Project,
) -> Result<Option<TrashReceipt>, DeleteFailure> {
    move_kind(repo, root, relative, expected, project, EntryKind::File)
}

pub(super) fn move_kind(
    repo: &TrashRepository,
    root: &Path,
    relative: &Path,
    expected: &FileStamp,
    project: &Project,
    kind: EntryKind,
) -> Result<Option<TrashReceipt>, DeleteFailure> {
    if repo.volume_trash && kind == EntryKind::Directory {
        return Err(ProjectError::DeleteUnsupported.into());
    }
    let source =
        Source::open_entry(root, relative, kind).map_err(|_| ProjectError::DeleteChanged)?;
    if source.stamp != expected.stamp || !expected.current() {
        return Err(ProjectError::DeleteChanged.into());
    }
    if repo.volume_trash {
        return match native::recycle(&source) {
            native::Recycle::Verified(path) => {
                let fail = || DeleteFailure::Uncertain {
                    trash_path: path.clone(),
                };
                let entry = PinnedDir::open(path.parent().ok_or_else(fail)?).map_err(|_| fail())?;
                let guard = metadata_handle(&path).map_err(|_| fail())?;
                let moved = revision(&guard).map_err(|_| fail())?;
                if !expected.stamp.file.matches_after_move(moved)
                    || !matches!(named(&source.parent, source.name), Ok(None))
                {
                    return Err(fail());
                }
                Ok(Some(TrashReceipt {
                    kind,
                    before: expected.stamp,
                    original_path: source.path.clone(),
                    trash_path: path.clone(),
                    trash_guard: guard,
                    moved,
                    parent_guard: metadata_handle(source.parent.path()).map_err(|_| fail())?,
                    trash_parent: metadata_handle(entry.path()).map_err(|_| fail())?,
                }))
            }
            native::Recycle::Refused => Err(ProjectError::DeleteTrashUnavailable.into()),
            native::Recycle::Uncertain(Some(trash_path)) => {
                Err(DeleteFailure::Uncertain { trash_path })
            }
            native::Recycle::Uncertain(None) => Err(DeleteFailure::Unknown),
        };
    }
    let base = ensure_directory(&choose_base(repo, &source, root, project)?)?;
    if identity(base.handle())?.volume != source.stamp.parent.volume {
        return Err(ProjectError::DeleteTrashUnavailable.into());
    }
    let entry = new_entry(&base)?;
    let trash_path = entry.path().join("content");
    let uncertain = || DeleteFailure::Uncertain {
        trash_path: trash_path.clone(),
    };
    let mut manifest = entry.open_file(
        OsStr::new("original.json"),
        FileOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(FILE_SHARE_READ),
    )?;
    let info = serde_json::json!({"original_utf16":source.path.as_os_str().encode_wide().collect::<Vec<_>>(),"original":source.path.to_string_lossy(),"file":"content"});
    manifest.write_all(
        &serde_json::to_vec_pretty(&info).map_err(|_| ProjectError::DeleteTrashUnavailable)?,
    )?;
    manifest.sync_all()?;
    let handle = source
        .mutation_handle()
        .map_err(|_| ProjectError::DeleteChanged)?;
    if !source.unchanged() {
        return Err(ProjectError::DeleteChanged.into());
    }
    if rename_file(&handle, &entry, OsStr::new("content"), false).is_err() {
        if source.unchanged() {
            return Err(ProjectError::DeleteTrashUnavailable.into());
        }
        return Err(uncertain());
    }
    let moved = revision(&handle).map_err(|_| uncertain())?;
    if !expected.stamp.file.matches_after_move(moved)
        || named(&entry, OsStr::new("content"))
            .ok()
            .flatten()
            .and_then(|f| revision(&f).ok())
            != Some(moved)
        || !matches!(named(&source.parent, source.name), Ok(None))
    {
        return Err(uncertain());
    }
    let guard = metadata_handle(&trash_path).map_err(|_| uncertain())?;
    let receipt = TrashReceipt {
        kind,
        before: expected.stamp,
        original_path: source.path.clone(),
        trash_path: trash_path.clone(),
        trash_guard: guard,
        moved,
        parent_guard: metadata_handle(source.parent.path()).map_err(|_| uncertain())?,
        trash_parent: metadata_handle(entry.path()).map_err(|_| uncertain())?,
    };
    Ok(Some(receipt))
}
#[derive(Debug)]
pub(in crate::projects) struct TrashReceipt {
    pub(in crate::projects) kind: EntryKind,
    pub before: SourceStamp,
    original_path: PathBuf,
    trash_path: PathBuf,
    trash_guard: File,
    moved: crate::projects::file_entry::platform::Revision,
    parent_guard: File,
    trash_parent: File,
}
impl TrashReceipt {
    pub(in crate::projects) fn path(&self) -> &Path {
        &self.trash_path
    }
    fn restore_target<'a>(
        &self,
        root: &Path,
        relative: &'a Path,
    ) -> Result<(PinnedDir, &'a OsStr), ProjectError> {
        let parent =
            PinnedDir::open(&root.join(relative.parent().ok_or(ProjectError::UndoChanged)?))
                .map_err(|_| ProjectError::UndoChanged)?;
        let name = relative.file_name().ok_or(ProjectError::UndoChanged)?;
        if parent.path().join(name) != self.original_path
            || identity(parent.handle()).ok() != Some(self.before.parent)
            || identity(&self.parent_guard).ok() != Some(self.before.parent)
            || !matches!(named(&parent, name), Ok(None))
        {
            return Err(ProjectError::UndoChanged);
        }
        Ok((parent, name))
    }

    fn restore_source(&self) -> Result<Source<'_>, ProjectError> {
        let directory = self.trash_path.parent().ok_or(ProjectError::UndoChanged)?;
        let name = self
            .trash_path
            .file_name()
            .ok_or(ProjectError::UndoChanged)?;
        let source = Source::open_entry(directory, Path::new(name), self.kind)
            .map_err(|_| ProjectError::UndoChanged)?;
        if source.stamp.file != self.moved
            || identity(&self.trash_parent).ok() != Some(source.stamp.parent)
            || revision(&self.trash_guard).ok() != Some(self.moved)
        {
            return Err(ProjectError::UndoChanged);
        }
        Ok(source)
    }

    pub(in crate::projects) fn validate_restore(
        &self,
        root: &Path,
        relative: &Path,
    ) -> Result<(), ProjectError> {
        let _target = self.restore_target(root, relative)?;
        self.restore_source().map(drop)
    }

    pub(in crate::projects) fn restore(
        &self,
        root: &Path,
        relative: &Path,
    ) -> Result<SourceStamp, DeleteFailure> {
        // Предварительная проверка Undo уже могла отпустить свой дескриптор.
        // Закрепляем вновь проверенный родитель до самого rename, не открывая
        // его повторно по имени между проверкой identity и мутацией.
        let (parent, name) = self.restore_target(root, relative)?;
        let source = self.restore_source()?;
        let handle = source
            .mutation_handle()
            .map_err(|_| ProjectError::UndoChanged)?;
        if !matches!(named(&parent, name), Ok(None)) || !source.unchanged() {
            return Err(ProjectError::UndoChanged.into());
        }
        let uncertain = || DeleteFailure::Uncertain {
            trash_path: self.trash_path.clone(),
        };
        if rename_file(&handle, &parent, name, false).is_err() {
            if source.unchanged() {
                return Err(ProjectError::UndoChanged.into());
            }
            return Err(uncertain());
        }
        let after = revision(&handle).map_err(|_| uncertain())?;
        if !self.moved.matches_after_move(after)
            || named(&parent, name)
                .ok()
                .flatten()
                .and_then(|f| revision(&f).ok())
                != Some(after)
            || !matches!(named(&source.parent, source.name), Ok(None))
        {
            return Err(uncertain());
        }
        // The native Recycle Bin owns its companion metadata. Do not edit or
        // guess its format. The restored content is the exact original inode.
        Ok(SourceStamp {
            parent: self.before.parent,
            file: after,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::tests::TestArea;
    use std::fs;
    #[test]
    fn windows_restore_uses_the_checked_parent_and_refuses_a_replacement() {
        let area = TestArea::new();
        let root = area.dir("root");
        let home = area.dir("home");
        let repo = area.repo();
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "game", &root).unwrap();
        let dir = root.join("sub");
        let moved_dir = root.join("moved");
        let relative = Path::new("sub/x");
        fs::create_dir(&dir).unwrap();
        fs::write(root.join(relative), b"original").unwrap();
        let trash = TrashRepository::home_only(home);
        let prepared = prepare(&trash, &root, relative, &project).unwrap();
        let receipt = move_file(&trash, &root, relative, &prepared, &project)
            .unwrap()
            .unwrap();
        receipt.validate_restore(&root, relative).unwrap();

        // Releasing the proof from Undo may allow a legitimate directory move.
        // The returned mutation target itself must keep the original pinned.
        let (checked, _) = receipt.restore_target(&root, relative).unwrap();
        assert!(fs::rename(&dir, &moved_dir).is_err());
        drop(checked);
        fs::rename(&dir, &moved_dir).unwrap();
        fs::create_dir(&dir).unwrap();
        assert!(matches!(
            receipt.restore(&root, relative),
            Err(DeleteFailure::Refused(ProjectError::UndoChanged))
        ));
        assert!(!root.join(relative).exists());
        assert!(!moved_dir.join("x").exists());
        assert_eq!(fs::read(receipt.path()).unwrap(), b"original");
    }

    #[test]
    fn windows_recoverable_trash_rejects_overwrite_and_restores_exact_bytes() {
        let area = TestArea::new();
        let root = area.dir("root");
        let home = area.dir("home");
        let repo = area.repo();
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "game", &root).unwrap();
        fs::write(root.join("x"), b"original").unwrap();
        let trash = TrashRepository::home_only(home);
        let relative = Path::new("x");
        let prepared = prepare(&trash, &root, relative, &project).unwrap();
        let receipt = move_file(&trash, &root, relative, &prepared, &project)
            .unwrap()
            .unwrap();
        assert!(!root.join(relative).exists());
        assert_eq!(fs::read(receipt.path()).unwrap(), b"original");
        fs::write(root.join(relative), b"collision").unwrap();
        assert!(receipt.restore(&root, relative).is_err());
        assert_eq!(fs::read(root.join(relative)).unwrap(), b"collision");
        fs::remove_file(root.join(relative)).unwrap();
        receipt.restore(&root, relative).unwrap();
        assert_eq!(fs::read(root.join(relative)).unwrap(), b"original");
        assert!(!receipt.path().exists());
    }
}

#[cfg(test)]
#[test]
#[ignore = "Использует настоящую системную корзину только для уникального синтетического файла; при отказе восстановления элемент может остаться в корзине."]
fn windows_native_recycle_roundtrip() {
    use crate::projects::tests::TestArea;
    let area = TestArea::new();
    let root = area.dir("root");
    let repo = area.repo();
    let project = repo.create("synthetic recycle probe").unwrap();
    let project = repo.add_root(&project.id(), "game", &root).unwrap();
    let name = Path::new("msstudio-recycle-fixture.txt");
    let path = root.join(name);
    std::fs::write(&path, b"MS Studio synthetic Recycle Bin roundtrip").unwrap();
    let trash = TrashRepository::default_local().unwrap();
    let prepared = prepare(&trash, &root, name, &project).unwrap();
    let receipt = move_file(&trash, &root, name, &prepared, &project)
        .expect("synthetic recycle failed")
        .expect("verified receipt");
    assert!(!path.exists());
    assert_eq!(
        std::fs::read(receipt.path()).unwrap(),
        b"MS Studio synthetic Recycle Bin roundtrip"
    );
    receipt
        .restore(&root, name)
        .expect("synthetic restore failed; file remains in system Recycle Bin");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"MS Studio synthetic Recycle Bin roundtrip"
    );
    assert!(!receipt.path().exists());
}
