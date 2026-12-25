//! Windows staged import: never overwrite an unconfirmed file. A confirmed
//! replacement retains the exact original as a backup until batch completion.
use super::{ImportConflicts, ImportMode, ProjectError, numbered_name};
use crate::project_files::safe_open::windows::{
    FileOptions, PinnedDir, remove_file, rename_file, valid_name,
};
use crate::projects::edit::windows::{check_shape, security::SecuritySnapshot};
use crate::projects::file_entry::platform::{
    self as entry, identity, metadata_handle, named, revision,
};
use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
const DELETE: u32 = 0x10000;
const GENERIC_READ: u32 = 0x80000000;
const GENERIC_WRITE: u32 = 0x40000000;
pub(super) use entry::Identity;
pub(in crate::projects) use entry::Revision as Stamp;
fn open_target(root: &Path, target: Option<&Path>) -> Result<PinnedDir, ProjectError> {
    PinnedDir::open(&root.join(target.unwrap_or(Path::new(""))))
        .map_err(|_| ProjectError::ImportTargetInvalid)
}
fn existing(dir: &PinnedDir, name: &OsStr) -> Result<Option<Stamp>, ProjectError> {
    named(dir, name)
        .map_err(|_| ProjectError::ImportDestinationInvalid)?
        .map(|f| {
            let stamp = revision(&f)?;
            if !f.metadata()?.is_file() || stamp.links != 1 {
                return Err(ProjectError::ImportDestinationInvalid);
            }
            Ok(stamp)
        })
        .transpose()
}
fn key(n: &OsStr) -> String {
    n.to_string_lossy().to_uppercase()
}
fn check_names(names: &[&OsStr]) -> Result<(), ProjectError> {
    if names.iter().any(|n| !valid_name(n))
        || names.iter().map(|n| key(n)).collect::<HashSet<_>>().len() != names.len()
    {
        Err(ProjectError::ImportSourceInvalid)
    } else {
        Ok(())
    }
}
pub(super) fn open_source(path: &Path) -> Result<(File, Stamp), ProjectError> {
    let parent = PinnedDir::open(path.parent().ok_or(ProjectError::ImportSourceInvalid)?)
        .map_err(|_| ProjectError::ImportSourceInvalid)?;
    let name = path.file_name().ok_or(ProjectError::ImportSourceInvalid)?;
    let file = parent
        .open_file(
            name,
            FileOptions::new().read(true).share_mode(FILE_SHARE_READ),
        )
        .map_err(|_| ProjectError::ImportSourceInvalid)?;
    let stamp = revision(&file)?;
    Ok((file, stamp))
}
pub(super) fn conflicts(
    root: &Path,
    target: Option<&Path>,
    sources: &[PathBuf],
    names: &[&OsStr],
) -> Result<ImportConflicts, ProjectError> {
    check_names(names)?;
    let dir = open_target(root, target)?;
    let mut entries = HashMap::new();
    for (source, &name) in sources.iter().zip(names) {
        let (_file, stamp) = open_source(source)?;
        if let Some(old) = existing(&dir, name)? {
            if old.identity == stamp.identity {
                return Err(ProjectError::ImportSourceInvalid);
            }
            entries.insert(name.to_owned(), old);
        }
    }
    Ok(ImportConflicts {
        directory: identity(dir.handle())?,
        entries,
    })
}
fn temporary(prefix: &str) -> OsString {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    OsString::from(format!(
        ".msstudio-{prefix}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}
struct Backup {
    file: File,
    stamp: Stamp,
}
pub(in crate::projects) struct StagedFile<'a> {
    dir: &'a PinnedDir,
    file: File,
    staged: Stamp,
    published: bool,
    preserve: bool,
    backup: Option<Backup>,
}
impl<'a> StagedFile<'a> {
    pub(in crate::projects) fn copy(
        dir: &'a PinnedDir,
        input: &mut File,
        expected: &Stamp,
    ) -> Result<Self, ProjectError> {
        let file = loop {
            let name = temporary("import");
            match dir.open_file(
                &name,
                FileOptions::new()
                    .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
                    .share_mode(FILE_SHARE_READ)
                    .create_new(true),
            ) {
                Ok(f) => break f,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        };
        let initial = revision(&file)?;
        let mut staged = Self {
            dir,
            file,
            staged: initial,
            published: false,
            preserve: false,
            backup: None,
        };
        io::copy(input, &mut staged.file)?;
        if revision(input)? != *expected {
            return Err(ProjectError::ImportSourceInvalid);
        }
        staged.file.sync_all()?;
        staged.staged = revision(&staged.file)?;
        Ok(staged)
    }
    pub(in crate::projects) fn install(
        &mut self,
        name: &OsStr,
        previous: Option<Stamp>,
    ) -> Result<(), ProjectError> {
        if existing(self.dir, name)? != previous || revision(&self.file)? != self.staged {
            return Err(ProjectError::ImportDestinationChanged);
        }
        if let Some(old) = previous {
            let old_handle = self
                .dir
                .open_file(
                    name,
                    FileOptions::new()
                        .access_mode(GENERIC_READ | DELETE)
                        .share_mode(FILE_SHARE_READ),
                )
                .map_err(|_| ProjectError::ImportDestinationChanged)?;
            if revision(&old_handle)? != old {
                return Err(ProjectError::ImportDestinationChanged);
            }
            // Replacing a file must not discard ADS/EAs, special attributes,
            // hard-link aliases or explicit security metadata. Compare against
            // the actual staged file, whose ACL is inherited from this parent.
            check_shape(&old_handle).map_err(|_| ProjectError::ImportDestinationInvalid)?;
            check_shape(&self.file).map_err(|_| ProjectError::ImportDestinationInvalid)?;
            let original_security = SecuritySnapshot::read(&old_handle)
                .map_err(|_| ProjectError::ImportDestinationInvalid)?;
            let staged_security = SecuritySnapshot::read(&self.file)
                .map_err(|_| ProjectError::ImportDestinationInvalid)?;
            if original_security != staged_security || revision(&old_handle)? != old {
                return Err(ProjectError::ImportDestinationInvalid);
            }
            let backup_name = temporary("backup");
            // No replacement of backup or destination, even if a concurrent process
            // creates a name during staging. Keep original bytes if rollback fails.
            rename_file(&old_handle, self.dir, &backup_name, false)?;
            let moved = revision(&old_handle).map_err(|_| ProjectError::ImportRollbackFailed)?;
            if !old.matches_after_move(moved) {
                return Err(ProjectError::ImportRollbackFailed);
            }
            self.backup = Some(Backup {
                file: old_handle,
                stamp: moved,
            });
        }
        if rename_file(&self.file, self.dir, name, false).is_err() {
            if let Some(backup) = self.backup.take() {
                if revision(&backup.file).ok() != Some(backup.stamp)
                    || rename_file(&backup.file, self.dir, name, false).is_err()
                {
                    self.preserve = true;
                    return Err(ProjectError::ImportRollbackFailed);
                }
            }
            return Err(ProjectError::ImportDestinationChanged);
        }
        self.published = true;
        let after = revision(&self.file).map_err(|_| ProjectError::ImportRollbackFailed)?;
        if !self.staged.matches_after_move(after)
            || existing(self.dir, name).ok().flatten() != Some(after)
        {
            self.preserve = true;
            return Err(ProjectError::ImportRollbackFailed);
        }
        self.staged = after;
        Ok(())
    }
    pub(in crate::projects) fn published_stamp(&self) -> Stamp {
        self.staged
    }
    pub(in crate::projects) fn published_guard(&self, name: &OsStr) -> Result<File, ProjectError> {
        let guard = metadata_handle(&self.dir.path().join(name))?;
        if revision(&guard)? != self.staged {
            return Err(ProjectError::ImportRollbackFailed);
        }
        Ok(guard)
    }
    fn rollback(&mut self, name: &OsStr) -> bool {
        if !self.published
            || self.preserve
            || revision(&self.file).ok() != Some(self.staged)
            || existing(self.dir, name).ok().flatten() != Some(self.staged)
        {
            self.preserve = true;
            return false;
        }
        let stage_name = temporary("rollback");
        if rename_file(&self.file, self.dir, &stage_name, false).is_err() {
            self.preserve = true;
            return false;
        }
        self.published = false;
        if let Some(backup) = self.backup.take() {
            if revision(&backup.file).ok() != Some(backup.stamp)
                || rename_file(&backup.file, self.dir, name, false).is_err()
            {
                self.preserve = true;
                return false;
            }
        }
        true
    }
    fn finish(&mut self) -> Result<(), ProjectError> {
        if let Some(backup) = self.backup.take() {
            remove_file(&backup.file).map_err(|_| ProjectError::ImportRollbackFailed)?;
        }
        Ok(())
    }
}
impl Drop for StagedFile<'_> {
    fn drop(&mut self) {
        if !self.published && !self.preserve {
            let _ = remove_file(&self.file);
        }
    }
}
pub(super) fn copy_files(
    root: &Path,
    target: Option<&Path>,
    sources: &[PathBuf],
    originals: &[&OsStr],
    mode: ImportMode,
) -> Result<Vec<OsString>, ProjectError> {
    check_names(originals)?;
    let dir = open_target(root, target)?;
    let confirmed = match &mode {
        ImportMode::Replace(c) if c.directory != identity(dir.handle())? => {
            return Err(ProjectError::ImportDestinationChanged);
        }
        ImportMode::Replace(c) => Some(&c.entries),
        _ => None,
    };
    let reserved: HashSet<_> = originals.iter().map(|n| key(n)).collect();
    let mut planned = HashSet::new();
    let mut plan = Vec::new();
    for (path, &original) in sources.iter().zip(originals) {
        let (mut input, stat) = open_source(path)?;
        let present = existing(&dir, original)?;
        if present.is_some_and(|p| p.identity == stat.identity) {
            return Err(ProjectError::ImportSourceInvalid);
        }
        let previous = confirmed.and_then(|m| m.get(original)).copied();
        let name = if mode == ImportMode::Rename && present.is_some() {
            let mut n = 1;
            loop {
                let candidate = numbered_name(original, n);
                if !reserved.contains(&key(&candidate))
                    && !planned.contains(&key(&candidate))
                    && existing(&dir, &candidate)?.is_none()
                {
                    break candidate;
                }
                n += 1;
            }
        } else {
            if present != previous {
                return Err(ProjectError::ImportDestinationChanged);
            }
            original.to_owned()
        };
        planned.insert(key(&name));
        plan.push((name, previous, StagedFile::copy(&dir, &mut input, &stat)?));
    }
    for index in 0..plan.len() {
        let (name, old, staged) = &mut plan[index];
        if let Err(error) = staged.install(name, *old) {
            let mut restored = true;
            for (name, _, staged) in plan[..index].iter_mut().rev() {
                restored &= staged.rollback(name);
            }
            return Err(if restored {
                error
            } else {
                ProjectError::ImportRollbackFailed
            });
        }
    }
    for (_, _, staged) in &mut plan {
        staged.finish()?;
    }
    Ok(plan.into_iter().map(|(name, _, _)| name).collect())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::tests::TestArea;
    use std::fs;
    #[test]
    fn windows_staged_import_conflict_replace_and_rename() {
        let area = TestArea::new();
        let root = area.dir("root");
        let input = area.dir("input").join("x.txt");
        fs::write(&input, b"new").unwrap();
        let names = [OsStr::new("x.txt")];
        let files = [input.clone()];
        copy_files(&root, None, &files, &names, ImportMode::NoReplace).unwrap();
        assert_eq!(fs::read(root.join("x.txt")).unwrap(), b"new");
        fs::write(&input, b"updated").unwrap();
        let conflicts = conflicts(&root, None, &files, &names).unwrap();
        assert_eq!(conflicts.count(), 1);
        assert!(copy_files(&root, None, &files, &names, ImportMode::NoReplace).is_err());
        assert_eq!(fs::read(root.join("x.txt")).unwrap(), b"new");
        copy_files(&root, None, &files, &names, ImportMode::Replace(conflicts)).unwrap();
        assert_eq!(fs::read(root.join("x.txt")).unwrap(), b"updated");
        fs::write(&input, b"third").unwrap();
        copy_files(&root, None, &files, &names, ImportMode::Rename).unwrap();
        assert_eq!(fs::read(root.join("x (1).txt")).unwrap(), b"third");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    }
    #[test]
    fn windows_replace_refuses_target_with_alternate_stream() {
        let area = TestArea::new();
        let root = area.dir("root");
        let source = area.dir("input").join("x.txt");
        let target = root.join("x.txt");
        fs::write(&source, b"new").unwrap();
        fs::write(&target, b"keep").unwrap();
        let stream = root.join("x.txt:private");
        fs::write(&stream, b"metadata").unwrap();
        let names = [OsStr::new("x.txt")];
        let files = [source];
        let before = conflicts(&root, None, &files, &names).unwrap();
        assert_eq!(
            copy_files(&root, None, &files, &names, ImportMode::Replace(before)),
            Err(ProjectError::ImportDestinationInvalid)
        );
        assert_eq!(fs::read(&target).unwrap(), b"keep");
        assert_eq!(fs::read(&stream).unwrap(), b"metadata");
    }
}
