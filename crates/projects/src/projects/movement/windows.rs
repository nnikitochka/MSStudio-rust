//! Windows: rename the verified file handle, with no destination replacement.
use super::{MoveFailure, MoveGuard, ProjectError};
use crate::project_files::safe_open::windows::{PinnedDir, rename_file};
use crate::projects::EntryKind;
use crate::projects::file_entry::platform::{
    FileStamp, Identity, Source, SourceStamp, actual_name, identity, identity_guard,
    metadata_handle, named, revision,
};
use crate::projects::file_entry::same_name;
use std::{ffi::OsStr, fs::File, io, path::Path};

#[derive(Debug)]
pub(in crate::projects) struct MoveStamp {
    pub(in crate::projects) kind: EntryKind,
    pub source: FileStamp,
    destination: Identity,
    destination_guard: File,
    case_only: bool,
}
impl PartialEq for MoveStamp {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.source == other.source
            && self.destination == other.destination
            && self.case_only == other.case_only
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
fn open_destination(root: &Path, to: &Path) -> Result<PinnedDir, ProjectError> {
    PinnedDir::open(&root.join(to.parent().ok_or(ProjectError::MoveInvalid)?))
        .map_err(|_| ProjectError::MoveInvalid)
}
fn target_state(source: &Source<'_>, dir: &PinnedDir, name: &OsStr) -> Result<bool, ProjectError> {
    match named(dir, name) {
        Ok(None) => Ok(false),
        Ok(Some(file))
            if source.name != name
                && same_name(source.name, name)
                && identity(dir.handle()).ok() == Some(source.stamp.parent)
                && revision(&file).ok() == Some(source.stamp.file)
                && actual_name(&source.file).is_ok_and(|actual| actual == source.name) =>
        {
            Ok(true)
        }
        Ok(Some(_)) => Err(ProjectError::MoveDestinationExists),
        Err(_) => Err(ProjectError::MoveUnavailable),
    }
}
fn source_open<'a>(
    root: &Path,
    from: &'a Path,
    kind: EntryKind,
) -> Result<Source<'a>, ProjectError> {
    Source::open_entry(root, from, kind).map_err(|_| ProjectError::MoveInvalid)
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
    let dest = open_destination(root, to)?;
    let destination = identity(dest.handle())?;
    if source.stamp.parent.volume != destination.volume {
        return Err(ProjectError::MoveCrossMount);
    }
    let name = to.file_name().ok_or(ProjectError::MoveInvalid)?;
    let case_only = target_state(&source, &dest, name)?;
    if !source.unchanged() {
        return Err(ProjectError::MoveChanged);
    }
    Ok(MoveStamp {
        kind,
        source: source.pin()?,
        destination,
        destination_guard: metadata_handle(dest.path())?,
        case_only,
    })
}
pub(super) fn execute(
    root: &Path,
    from: &Path,
    to: &Path,
    stamp: &MoveStamp,
) -> Result<MoveStamp, MoveFailure> {
    let source = source_open(root, from, stamp.kind).map_err(|_| ProjectError::MoveChanged)?;
    let dest = open_destination(root, to).map_err(|_| ProjectError::MoveChanged)?;
    let name = to.file_name().ok_or(ProjectError::MoveInvalid)?;
    if source.stamp != stamp.source.stamp
        || !stamp.source.current()
        || identity(dest.handle()).ok() != Some(stamp.destination)
        || identity(&stamp.destination_guard).ok() != Some(stamp.destination)
    {
        return Err(ProjectError::MoveChanged.into());
    }
    let handle = source
        .mutation_handle()
        .map_err(|_| ProjectError::MoveChanged)?;
    if target_state(&source, &dest, name)? != stamp.case_only {
        return Err(ProjectError::MoveChanged.into());
    }
    if !source.unchanged() {
        return Err(ProjectError::MoveChanged.into());
    }
    if let Err(error) = rename_file(&handle, &dest, name, false) {
        if source.unchanged() {
            if stamp.case_only && actual_name(&handle).is_ok_and(|actual| actual == source.name) {
                return Err(ProjectError::MoveUnavailable.into());
            }
            if error.kind() == io::ErrorKind::AlreadyExists
                || matches!(named(&dest, name), Ok(Some(_)))
            {
                return Err(ProjectError::MoveDestinationExists.into());
            }
            if matches!(named(&dest, name), Ok(None)) {
                return Err(ProjectError::MoveUnavailable.into());
            }
        }
        return Err(MoveFailure::Uncertain);
    }
    let moved = revision(&handle).map_err(|_| MoveFailure::Uncertain)?;
    if !stamp.source.stamp.file.matches_after_move(moved)
        || named(&dest, name)
            .ok()
            .flatten()
            .and_then(|f| revision(&f).ok())
            != Some(moved)
        || if stamp.case_only {
            actual_name(&handle)
                .ok()
                .is_none_or(|actual| actual != name)
        } else {
            !matches!(named(&source.parent, source.name), Ok(None))
        }
    {
        return Err(MoveFailure::Uncertain);
    }
    let parent_guard = metadata_handle(dest.path()).map_err(|_| MoveFailure::Uncertain)?;
    let file_guard = identity_guard(&handle).map_err(|_| MoveFailure::Uncertain)?;
    let destination_guard =
        metadata_handle(source.parent.path()).map_err(|_| MoveFailure::Uncertain)?;
    Ok(MoveStamp {
        kind: stamp.kind,
        source: FileStamp {
            stamp: SourceStamp {
                parent: stamp.destination,
                file: moved,
            },
            parent_guard,
            file_guard,
        },
        destination: stamp.source.stamp.parent,
        destination_guard,
        case_only: stamp.case_only,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::tests::TestArea;
    use std::fs;
    #[test]
    fn windows_move_and_reverse_preserve_identity_and_bytes() {
        let area = TestArea::new();
        let root = area.dir("root");
        fs::create_dir(root.join("dest")).unwrap();
        fs::write(root.join("x"), b"bytes").unwrap();
        let from = Path::new("x");
        let to = Path::new("dest/x");
        let forward = prepare(&root, from, to).unwrap();
        let reverse = execute(&root, from, to, &forward).unwrap();
        assert_eq!(fs::read(root.join(to)).unwrap(), b"bytes");
        assert!(!root.join(from).exists());
        execute(&root, to, from, &reverse).unwrap();
        assert_eq!(fs::read(root.join(from)).unwrap(), b"bytes");
        assert!(!root.join(to).exists());
    }
    #[test]
    fn windows_case_only_file_rename_and_undo_verify_spelling() {
        let area = TestArea::new();
        let root = area.dir("root");
        fs::write(root.join("lower.txt"), b"safe").unwrap();
        let from = Path::new("lower.txt");
        let to = Path::new("Lower.txt");
        let forward = prepare(&root, from, to).unwrap();
        let reverse = execute(&root, from, to, &forward).unwrap();
        assert_eq!(
            fs::read_dir(&root)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .file_name(),
            "Lower.txt"
        );
        execute(&root, to, from, &reverse).unwrap();
        assert_eq!(
            fs::read_dir(&root)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .file_name(),
            "lower.txt"
        );
        assert_eq!(fs::read(root.join(from)).unwrap(), b"safe");
    }
    #[test]
    fn windows_move_rejects_late_collision_and_hardlink() {
        let area = TestArea::new();
        let root = area.dir("root");
        fs::create_dir(root.join("dest")).unwrap();
        fs::write(root.join("x"), b"original").unwrap();
        let from = Path::new("x");
        let to = Path::new("dest/x");
        let forward = prepare(&root, from, to).unwrap();
        fs::write(root.join(to), b"racer").unwrap();
        assert!(execute(&root, from, to, &forward).is_err());
        assert_eq!(fs::read(root.join(from)).unwrap(), b"original");
        assert_eq!(fs::read(root.join(to)).unwrap(), b"racer");
        fs::hard_link(root.join(from), root.join("link")).unwrap();
        assert!(prepare(&root, from, Path::new("y")).is_err());
    }
}
