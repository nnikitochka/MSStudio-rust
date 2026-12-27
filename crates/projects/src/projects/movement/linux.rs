//! Linux: fd-relative NOREPLACE, pin обоих каталогов и исходника.
use super::{MoveFailure, MoveGuard, ProjectError};
use crate::project_files::safe_open::open_registered_root;
use crate::projects::EntryKind;
use crate::projects::file_entry::platform::{
    FileStamp, Identity, Revision, Source, SourceStamp, check_directory_mounts, fd_stat, identity,
    named_stat, revision,
};
use rustix::{
    fd::OwnedFd,
    fs::{self, RenameFlags},
};
use std::{ffi::OsStr, io, path::Path};

#[derive(Debug)]
pub(in crate::projects) struct MoveStamp {
    pub(in crate::projects) kind: EntryKind,
    pub(in crate::projects) source: FileStamp,
    destination: Identity,
    destination_guard: OwnedFd,
}
impl PartialEq for MoveStamp {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.source == other.source
            && self.destination == other.destination
    }
}
impl Eq for MoveStamp {}
impl MoveStamp {
    pub(super) fn guard<'a>(
        &self,
        source_path: &'a Path,
        destination_path: &'a Path,
    ) -> MoveGuard<'a> {
        let entry = self.source.physical();
        MoveGuard {
            source_path,
            destination_path,
            source_parent: entry.parent,
            destination_parent: self.destination.physical(),
            source_file: entry.file,
            kind: self.kind,
        }
    }
}

fn open_destination(root: &Path, relative: &Path) -> Result<OwnedFd, ProjectError> {
    open_registered_root(&root.join(relative.parent().ok_or(ProjectError::MoveInvalid)?))
        .map_err(|_| ProjectError::MoveInvalid)
}
fn absent(dir: &OwnedFd, name: &OsStr) -> Result<(), ProjectError> {
    match named_stat(dir, name) {
        Ok(_) => Err(ProjectError::MoveDestinationExists),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ProjectError::MoveUnavailable),
    }
}
fn source_open<'a>(
    root: &Path,
    relative: &'a Path,
    kind: EntryKind,
) -> Result<Source<'a>, ProjectError> {
    Source::open_entry(root, relative, kind).map_err(|e| match e {
        ProjectError::DeleteChanged => ProjectError::MoveChanged,
        ProjectError::DeleteInvalidFile => ProjectError::MoveInvalid,
        _ => ProjectError::MoveUnavailable,
    })
}

#[cfg(test)]
pub(super) fn prepare(root: &Path, from: &Path, to: &Path) -> Result<MoveStamp, ProjectError> {
    prepare_kind(root, from, to, EntryKind::File)
}

pub(super) fn prepare_kind(
    root: &Path,
    from: &Path,
    to: &Path,
    kind: EntryKind,
) -> Result<MoveStamp, ProjectError> {
    let source = source_open(root, from, kind)?;
    if kind == EntryKind::Directory {
        check_directory_mounts(&source.path, source.stamp.file.identity)?;
    }
    let destination_guard = open_destination(root, to)?;
    let destination = identity(&destination_guard).map_err(|_| ProjectError::MoveUnavailable)?;
    let target_name = to.file_name().ok_or(ProjectError::MoveInvalid)?;
    let same_parent = source.stamp.parent.physical() == destination.physical();
    if same_parent == (source.name == target_name) {
        return Err(ProjectError::MoveInvalid);
    }
    if from.parent() == to.parent() && source.stamp.parent != destination {
        return Err(ProjectError::MoveChanged);
    }
    if source.stamp.parent.mount != destination.mount {
        return Err(ProjectError::MoveCrossMount);
    }
    absent(&destination_guard, target_name)?;
    if !source.unchanged() {
        return Err(ProjectError::MoveChanged);
    }
    Ok(MoveStamp {
        kind,
        source: FileStamp {
            stamp: source.stamp,
            parent_guard: source.parent,
            file_guard: source.file,
        },
        destination,
        destination_guard,
    })
}

pub(super) fn execute(
    root: &Path,
    from: &Path,
    to: &Path,
    stamp: &MoveStamp,
) -> Result<MoveStamp, MoveFailure> {
    execute_checked(root, from, to, stamp, |from, old, to, new| {
        fs::renameat_with(from, old, to, new, RenameFlags::NOREPLACE)
    })
}

fn execute_checked(
    root: &Path,
    from: &Path,
    to: &Path,
    stamp: &MoveStamp,
    rename: impl FnOnce(&OwnedFd, &OsStr, &OwnedFd, &OsStr) -> rustix::io::Result<()>,
) -> Result<MoveStamp, MoveFailure> {
    let source = source_open(root, from, stamp.kind).map_err(|_| ProjectError::MoveChanged)?;
    let target_name = to.file_name().ok_or(ProjectError::MoveInvalid)?;
    let destination = open_destination(root, to).map_err(|_| ProjectError::MoveChanged)?;
    let dest_current = || {
        open_destination(root, to)
            .ok()
            .and_then(|fd| identity(&fd).ok())
            == Some(stamp.destination)
            && identity(&destination).ok() == Some(stamp.destination)
    };
    if source.stamp != stamp.source.stamp
        || !stamp.source.current()
        || identity(&stamp.destination_guard).ok() != Some(stamp.destination)
        || !source.unchanged()
        || !dest_current()
    {
        return Err(ProjectError::MoveChanged.into());
    }
    absent(&destination, target_name)?;
    if stamp.kind == EntryKind::Directory {
        check_directory_mounts(&source.path, source.stamp.file.identity)?;
    }
    if let Err(e) = rename(&source.parent, source.name, &destination, target_name) {
        // Даже ошибочный syscall может уже изменить имена (NFS/FUSE).
        // Отказ только если подтверждённый исходник всё ещё на месте,
        // обе папки актуальны и назначения нет (или EEXIST без потери).
        if source.unchanged() && dest_current() {
            if absent(&destination, target_name).is_ok() {
                return Err(if e == rustix::io::Errno::XDEV {
                    ProjectError::MoveCrossMount
                } else {
                    ProjectError::MoveUnavailable
                }
                .into());
            }
            if e == rustix::io::Errno::EXIST {
                return Err(ProjectError::MoveDestinationExists.into());
            }
        }
        return Err(MoveFailure::Uncertain);
    }
    let moved = revision(&destination, target_name).ok();
    if stamp.kind == EntryKind::Directory
        && check_directory_mounts(&root.join(to), stamp.source.stamp.file.identity).is_err()
    {
        return Err(MoveFailure::Uncertain);
    }
    let original_absent = || absent(&source.parent, source.name).is_ok();
    let verified = moved.is_some_and(|m| {
        stamp.source.stamp.file.matches_after_move(m)
            && fd_stat(&source.file).is_ok_and(|s| Revision::of(&s) == m)
    }) && source.parent_current()
        && dest_current()
        && original_absent();
    if !verified {
        // Возвращаем только наблюдаемую запись, никогда не затираем
        // новый исходник. При сомнении сохраняем все имеющиеся записи.
        if let Some(moved) = moved
            && moved.identity == stamp.source.stamp.file.identity
            && revision(&destination, target_name).ok() == Some(moved)
            && source.parent_current()
            && original_absent()
            && fs::renameat_with(
                &destination,
                target_name,
                &source.parent,
                source.name,
                RenameFlags::NOREPLACE,
            )
            .is_ok()
            && revision(&source.parent, source.name).is_ok_and(|r| moved.matches_after_move(r))
            && fs::fsync(&source.parent).is_ok()
            && fs::fsync(&destination).is_ok()
            && dest_current()
        {
            return Err(ProjectError::MoveChanged.into());
        }
        return Err(MoveFailure::Uncertain);
    }
    if fs::fsync(&source.parent).is_err() || fs::fsync(&destination).is_err() {
        return Err(MoveFailure::Uncertain);
    }
    let moved = moved.ok_or(MoveFailure::Uncertain)?;
    // Именно проверенный inode/версия после rename, а не новый open по имени.
    Ok(MoveStamp {
        kind: stamp.kind,
        source: FileStamp {
            stamp: SourceStamp {
                parent: stamp.destination,
                file: moved,
            },
            parent_guard: destination,
            file_guard: source.file,
        },
        destination: stamp.source.stamp.parent,
        destination_guard: source.parent,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::tests::TestArea;
    use std::fs as stdfs;

    #[test]
    fn ambiguous_rename_keeps_both_paths_for_manual_check() {
        let area = TestArea::new();
        let root = area.dir("root");
        stdfs::create_dir(root.join("dest")).unwrap();
        stdfs::write(root.join("x"), "bytes").unwrap();
        let from = Path::new("x");
        let to = Path::new("dest/x");
        let stamp = prepare(&root, from, to).unwrap();
        let result = execute_checked(&root, from, to, &stamp, |from, name, to, target| {
            fs::renameat_with(from, name, to, target, RenameFlags::NOREPLACE)?;
            Err(rustix::io::Errno::IO)
        });
        assert_eq!(result, Err(MoveFailure::Uncertain));
        assert_eq!(stdfs::read_to_string(root.join("dest/x")).unwrap(), "bytes");
        assert!(!root.join("x").exists());
    }

    #[test]
    fn last_moment_substitution_or_collision_never_overwrites() {
        let area = TestArea::new();
        let root = area.dir("root");
        stdfs::create_dir(root.join("dest")).unwrap();
        stdfs::write(root.join("x"), "original").unwrap();
        let from = Path::new("x");
        let to = Path::new("dest/x");
        let stamp = prepare(&root, from, to).unwrap();
        let result = execute_checked(&root, from, to, &stamp, |from, name, to, target| {
            stdfs::rename(root.join("x"), root.join("kept")).unwrap();
            stdfs::write(root.join("x"), "new").unwrap();
            fs::renameat_with(from, name, to, target, RenameFlags::NOREPLACE)?;
            stdfs::write(root.join("x"), "third").unwrap();
            Ok(())
        });
        assert_eq!(result, Err(MoveFailure::Uncertain));
        assert_eq!(
            stdfs::read_to_string(root.join("kept")).unwrap(),
            "original"
        );
        assert_eq!(stdfs::read_to_string(root.join("dest/x")).unwrap(), "new");
        assert_eq!(stdfs::read_to_string(root.join("x")).unwrap(), "third");
    }

    #[test]
    fn pinned_file_changed_during_rename_rolls_back_only_into_free_source() {
        let area = TestArea::new();
        let root = area.dir("root");
        stdfs::create_dir(root.join("dest")).unwrap();
        stdfs::write(root.join("x"), "original").unwrap();
        let from = Path::new("x");
        let to = Path::new("dest/x");
        let stamp = prepare(&root, from, to).unwrap();
        let result = execute_checked(&root, from, to, &stamp, |from, name, to, target| {
            stdfs::write(root.join("x"), "different length").unwrap();
            fs::renameat_with(from, name, to, target, RenameFlags::NOREPLACE)
        });
        assert_eq!(result, Err(MoveFailure::Refused(ProjectError::MoveChanged)));
        assert_eq!(
            stdfs::read_to_string(root.join("x")).unwrap(),
            "different length"
        );
        assert!(!root.join("dest/x").exists());
    }
}
