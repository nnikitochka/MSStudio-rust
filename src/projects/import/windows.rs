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
    os::windows::ffi::OsStrExt,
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
fn validate_copy_source(file: &File) -> Result<(), ProjectError> {
    // Копируем только основной поток. Не теряем ADS (в том числе
    // Zone.Identifier), EA и непроверяемые данные при создании нового файла.
    check_shape(file).map_err(|_| ProjectError::CopySourceUnsupported)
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
        let (file, stamp) = open_source(source)?;
        validate_copy_source(&file)?;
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
fn backup_name(original: &OsStr) -> OsString {
    let prefix = temporary("import-backup");
    let mut name = prefix.clone();
    name.push("-");
    name.push(original);
    // Keep the original basename in the recovery filename when it fits NTFS.
    if name.encode_wide().count() <= 255 && valid_name(&name) {
        name
    } else {
        prefix
    }
}
struct Backup {
    file: File,
    name: OsString,
    original: Stamp,
    verified: Option<Stamp>,
}
impl Backup {
    fn current(&self, dir: &PinnedDir) -> Option<Stamp> {
        let current = revision(&self.file).ok()?;
        let expected = match self.verified {
            Some(verified) => verified == current,
            None => self.original.matches_after_move(current),
        };
        (expected && existing(dir, &self.name).ok().flatten() == Some(current)).then_some(current)
    }
}
#[derive(Clone, Copy, Eq, PartialEq)]
enum InstallPoint {
    BackupMoved,
    Published,
}
pub(in crate::projects) struct StagedFile<'a> {
    dir: &'a PinnedDir,
    file: File,
    stage_name: OsString,
    staged: Stamp,
    published: bool,
    published_verified: bool,
    preserve: bool,
    backup: Option<Backup>,
}
impl<'a> StagedFile<'a> {
    pub(in crate::projects) fn copy(
        dir: &'a PinnedDir,
        input: &mut File,
        expected: &Stamp,
    ) -> Result<Self, ProjectError> {
        // Повторная проверка нужна даже после preflight: внешние источники
        // могли измениться, а Ctrl+V использует staging напрямую.
        validate_copy_source(input)?;
        let (file, stage_name) = loop {
            let name = temporary("import");
            match dir.open_file(
                &name,
                FileOptions::new()
                    .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
                    .share_mode(FILE_SHARE_READ)
                    .create_new(true),
            ) {
                Ok(f) => break (f, name),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        };
        let initial = match revision(&file) {
            Ok(initial) => initial,
            Err(error) => {
                // The just-created exact handle belongs exclusively to this operation.
                let _ = remove_file(&file);
                return Err(error.into());
            }
        };
        let mut staged = Self {
            dir,
            file,
            stage_name,
            staged: initial,
            published: false,
            published_verified: false,
            preserve: false,
            backup: None,
        };
        io::copy(input, &mut staged.file)?;
        validate_copy_source(input)?;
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
        self.install_with(name, previous, |_| Ok(()))
    }
    fn install_with(
        &mut self,
        name: &OsStr,
        previous: Option<Stamp>,
        mut checkpoint: impl FnMut(InstallPoint) -> Result<(), ProjectError>,
    ) -> Result<(), ProjectError> {
        let result = (|| {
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
                // Refuse to discard ADS/EAs, special attributes, or explicit ACLs.
                check_shape(&old_handle).map_err(|_| ProjectError::ImportDestinationInvalid)?;
                check_shape(&self.file).map_err(|_| ProjectError::ImportDestinationInvalid)?;
                let original_security = SecuritySnapshot::read(&old_handle)
                    .map_err(|_| ProjectError::ImportDestinationInvalid)?;
                let staged_security = SecuritySnapshot::read(&self.file)
                    .map_err(|_| ProjectError::ImportDestinationInvalid)?;
                if original_security != staged_security || revision(&old_handle)? != old {
                    return Err(ProjectError::ImportDestinationInvalid);
                }
                let backup_name = backup_name(name);
                let renamed = rename_file(&old_handle, self.dir, &backup_name, false);
                if let Err(error) = &renamed {
                    // A plain refused syscall that left the original in place needs
                    // no rollback. Otherwise retain the handle to resolve ambiguity.
                    if revision(&old_handle).ok() == Some(old)
                        && existing(self.dir, name).ok().flatten() == Some(old)
                    {
                        return Err(ProjectError::Io(error.kind()));
                    }
                }
                // Capture ownership/location immediately, before any fallible query.
                self.backup = Some(Backup {
                    file: old_handle,
                    name: backup_name,
                    original: old,
                    verified: None,
                });
                if renamed.is_err() {
                    return Err(ProjectError::ImportDestinationChanged);
                }
                checkpoint(InstallPoint::BackupMoved)?;
                let backup = self
                    .backup
                    .as_mut()
                    .expect("backup recorded before verification");
                let moved = backup
                    .current(self.dir)
                    .ok_or(ProjectError::ImportDestinationChanged)?;
                backup.verified = Some(moved);
            }
            if rename_file(&self.file, self.dir, name, false).is_err() {
                // If a remote/filesystem error was ambiguous, never delete an
                // unverified publication or assume the staging name still owns it.
                if existing(self.dir, name)
                    .ok()
                    .flatten()
                    .is_some_and(|s| s.identity == self.staged.identity)
                {
                    self.published = true;
                } else if existing(self.dir, &self.stage_name).ok().flatten() != Some(self.staged) {
                    self.preserve = true;
                }
                return Err(ProjectError::ImportDestinationChanged);
            }
            self.published = true;
            checkpoint(InstallPoint::Published)?;
            let after = revision(&self.file).map_err(|_| ProjectError::ImportDestinationChanged)?;
            if !self.staged.matches_after_move(after)
                || existing(self.dir, name).ok().flatten() != Some(after)
            {
                return Err(ProjectError::ImportDestinationChanged);
            }
            self.staged = after;
            self.published_verified = true;
            Ok(())
        })();
        match result {
            Ok(()) => Ok(()),
            Err(error) if self.rollback(name) => Err(error),
            Err(_) => Err(ProjectError::ImportRollbackFailed),
        }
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
        if self.published {
            let current = revision(&self.file).ok();
            let verified = current.is_some_and(|current| {
                let matches = if self.published_verified {
                    current == self.staged
                } else {
                    self.staged.matches_after_move(current)
                };
                matches && existing(self.dir, name).ok().flatten() == Some(current)
            });
            if !verified {
                self.preserve = true;
                self.report_backup(name);
                return false;
            }
            let stage_name = temporary("import-rollback");
            if rename_file(&self.file, self.dir, &stage_name, false).is_err() {
                self.preserve = true;
                self.report_backup(name);
                return false;
            }
            self.published = false;
            self.stage_name = stage_name;
            // Even on verification failure, the old backup may be restored if
            // the destination is proven absent. Preserve the staged copy then.
            if !current.is_some_and(|before| {
                revision(&self.file).ok().is_some_and(|after| {
                    before.matches_after_move(after)
                        && existing(self.dir, &self.stage_name).ok().flatten() == Some(after)
                })
            }) {
                self.preserve = true;
            }
        }
        if let Some(backup) = self.backup.as_mut() {
            let current = backup.current(self.dir);
            if current.is_none()
                || !matches!(existing(self.dir, name), Ok(None))
                || rename_file(&backup.file, self.dir, name, false).is_err()
            {
                self.preserve = true;
                self.report_backup(name);
                return false;
            }
            // The owned original moved back. Capture its current location before
            // checking metadata; if verification fails we still preserve it.
            backup.name = name.to_owned();
            if !current.is_some_and(|before| {
                revision(&backup.file).ok().is_some_and(|after| {
                    before.matches_after_move(after)
                        && existing(self.dir, name).ok().flatten() == Some(after)
                })
            }) {
                self.preserve = true;
                self.report_backup(name);
                return false;
            }
            self.backup = None;
        }
        !self.preserve
    }
    fn report_backup(&self, original: &OsStr) {
        if let Some(backup) = &self.backup {
            // Local process diagnostic only; UI names the target folder and
            // .msstudio-import-* recovery files after rescanning the tree.
            eprintln!(
                "MS Studio: не удалось проверить откат {}. Проверьте резервный файл {}",
                self.dir.path().join(original).display(),
                self.dir.path().join(&backup.name).display()
            );
        }
    }
    fn finish(&mut self, original: &OsStr) -> Result<(), ProjectError> {
        if let Some(backup) = &self.backup {
            if backup.current(self.dir).is_none() || remove_file(&backup.file).is_err() {
                self.report_backup(original);
                return Err(ProjectError::ImportRollbackFailed);
            }
            self.backup = None;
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
            // install() already tried to restore the current element, including
            // failures between the syscall and its verification. Reverse prior
            // successful elements independently, even if the current one is uncertain.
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
    for (name, _, staged) in &mut plan {
        staged.finish(name)?;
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
    fn windows_current_import_rollback_after_each_namespace_change() {
        for failure in [InstallPoint::BackupMoved, InstallPoint::Published] {
            let area = TestArea::new();
            let root = area.dir("root");
            let source = area.dir("input").join("x.txt");
            let target = root.join("x.txt");
            fs::write(&source, b"new").unwrap();
            fs::write(&target, b"original").unwrap();
            let dir = PinnedDir::open(&root).unwrap();
            let name = OsStr::new("x.txt");
            let previous = existing(&dir, name).unwrap();
            let (mut input, stamp) = open_source(&source).unwrap();
            let mut staged = StagedFile::copy(&dir, &mut input, &stamp).unwrap();
            assert_eq!(
                staged.install_with(name, previous, |step| if step == failure {
                    Err(ProjectError::ImportDestinationChanged)
                } else {
                    Ok(())
                }),
                Err(ProjectError::ImportDestinationChanged)
            );
            drop(staged);
            assert_eq!(fs::read(&target).unwrap(), b"original");
            assert_eq!(fs::read(&source).unwrap(), b"new");
            assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        }
    }
    #[test]
    fn windows_current_import_rollback_preserves_late_collision_and_original() {
        let area = TestArea::new();
        let root = area.dir("root");
        let source = area.dir("input").join("x.txt");
        let target = root.join("x.txt");
        fs::write(&source, b"new").unwrap();
        fs::write(&target, b"original").unwrap();
        let dir = PinnedDir::open(&root).unwrap();
        let name = OsStr::new("x.txt");
        let previous = existing(&dir, name).unwrap();
        let (mut input, stamp) = open_source(&source).unwrap();
        let mut staged = StagedFile::copy(&dir, &mut input, &stamp).unwrap();
        assert_eq!(
            staged.install_with(name, previous, |step| {
                if step == InstallPoint::BackupMoved {
                    fs::write(&target, b"racer").unwrap();
                }
                Ok(())
            }),
            Err(ProjectError::ImportRollbackFailed)
        );
        let backup = dir.path().join(&staged.backup.as_ref().unwrap().name);
        drop(staged);
        assert_eq!(fs::read(&target).unwrap(), b"racer");
        assert_eq!(fs::read(&backup).unwrap(), b"original");
        assert!(
            backup
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".msstudio-import-backup-")
        );
    }
    #[test]
    fn windows_current_import_rollback_does_not_remove_changed_publication() {
        use std::io::{Seek, SeekFrom, Write};
        let area = TestArea::new();
        let root = area.dir("root");
        let source = area.dir("input").join("x.txt");
        let target = root.join("x.txt");
        fs::write(&source, b"new").unwrap();
        fs::write(&target, b"original").unwrap();
        let dir = PinnedDir::open(&root).unwrap();
        let name = OsStr::new("x.txt");
        let previous = existing(&dir, name).unwrap();
        let (mut input, stamp) = open_source(&source).unwrap();
        let mut staged = StagedFile::copy(&dir, &mut input, &stamp).unwrap();
        let mut changed = staged.file.try_clone().unwrap();
        assert_eq!(
            staged.install_with(name, previous, |step| {
                if step == InstallPoint::Published {
                    changed.seek(SeekFrom::Start(0)).unwrap();
                    changed.write_all(b"changed publication").unwrap();
                    changed.sync_all().unwrap();
                    return Err(ProjectError::ImportDestinationChanged);
                }
                Ok(())
            }),
            Err(ProjectError::ImportRollbackFailed)
        );
        let backup = dir.path().join(&staged.backup.as_ref().unwrap().name);
        drop(changed);
        drop(staged);
        assert_eq!(fs::read(&target).unwrap(), b"changed publication");
        assert_eq!(fs::read(&backup).unwrap(), b"original");
    }
    #[test]
    fn windows_import_refuses_named_source_streams_without_partial_publication() {
        let area = TestArea::new();
        let root = area.dir("root");
        let input = area.dir("input");
        let plain = input.join("plain.txt");
        let source = input.join("marked.jar");
        fs::write(&plain, b"plain").unwrap();
        fs::write(&source, b"fixture").unwrap();
        let files = [plain, source.clone()];
        let names = [OsStr::new("plain.txt"), OsStr::new("marked.jar")];
        for stream in ["marked.jar:Zone.Identifier", "marked.jar:extra"] {
            let stream = input.join(stream);
            let data = b"[ZoneTransfer]\r\nZoneId=3\r\n";
            fs::write(&stream, data).unwrap();
            assert_eq!(
                conflicts(&root, None, &files, &names),
                Err(ProjectError::CopySourceUnsupported)
            );
            assert_eq!(
                copy_files(&root, None, &files, &names, ImportMode::NoReplace),
                Err(ProjectError::CopySourceUnsupported)
            );
            assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
            assert_eq!(fs::read(&source).unwrap(), b"fixture");
            assert_eq!(fs::read(&stream).unwrap(), data);
            fs::remove_file(&stream).unwrap();
        }
    }

    #[test]
    fn windows_replace_rechecks_source_streams_after_preflight() {
        let area = TestArea::new();
        let root = area.dir("root");
        let input = area.dir("input");
        let source = input.join("x.txt");
        let target = root.join("x.txt");
        fs::write(&source, b"new").unwrap();
        fs::write(&target, b"keep").unwrap();
        let names = [OsStr::new("x.txt")];
        let files = [source];
        let before = conflicts(&root, None, &files, &names).unwrap();
        let stream = input.join("x.txt:Zone.Identifier");
        fs::write(&stream, b"[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        assert_eq!(
            copy_files(&root, None, &files, &names, ImportMode::Replace(before)),
            Err(ProjectError::CopySourceUnsupported)
        );
        assert_eq!(fs::read(&target).unwrap(), b"keep");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        assert_eq!(
            fs::read(&stream).unwrap(),
            b"[ZoneTransfer]\r\nZoneId=3\r\n"
        );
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
