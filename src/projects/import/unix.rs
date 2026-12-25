use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use rustix::{
    fd::OwnedFd,
    fs::{self, AtFlags, FileType, Mode, OFlags, RenameFlags, Stat},
    io::Errno,
};

use crate::project_files::safe_open::{OPEN_DIRECTORY, open_registered_root};

use super::{ImportConflicts, ImportMode, ProjectError, numbered_name};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Identity {
    device: u64,
    inode: u64,
}

impl Identity {
    fn of(stat: &Stat) -> Self {
        Self {
            device: stat.st_dev as _,
            inode: stat.st_ino as _,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Stamp {
    identity: Identity,
    size: i64,
    #[allow(clippy::unnecessary_cast)] // Типы Stat отличаются между Linux и macOS.
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    #[allow(clippy::unnecessary_cast)]
    fn of(stat: &Stat) -> Self {
        Self {
            identity: Identity::of(stat),
            size: stat.st_size as i64,
            modified: (stat.st_mtime as i64, stat.st_mtime_nsec as i64),
            changed: (stat.st_ctime as i64, stat.st_ctime_nsec as i64),
        }
    }

    fn matches_after_rename(self, stat: &Stat) -> bool {
        Self {
            changed: Self::of(stat).changed,
            ..self
        } == Self::of(stat)
            && FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
    }
}

fn open_target(root: &Path, target: Option<&Path>) -> Result<OwnedFd, ProjectError> {
    let open = || {
        let mut fd = open_registered_root(root)?;
        if let Some(target) = target {
            for part in target {
                fd = fs::openat(&fd, part, OPEN_DIRECTORY, Mode::empty())?;
            }
        }
        Ok::<_, io::Error>(fd)
    };
    open().map_err(|_| ProjectError::ImportTargetInvalid)
}

fn stat_at(dir: &OwnedFd, name: &OsStr) -> Result<Option<Stat>, ProjectError> {
    match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(stat)),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(io::Error::from(error).into()),
    }
}

fn regular(stat: &Stat) -> bool {
    FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
}

pub(super) fn conflicts(
    root: &Path,
    target: Option<&Path>,
    sources: &[PathBuf],
    names: &[&OsStr],
) -> Result<ImportConflicts, ProjectError> {
    let dir = open_target(root, target)?;
    let mut entries = HashMap::new();
    for (source, &name) in sources.iter().zip(names) {
        let input = open_source(source)?;
        if let Some(stat) = stat_at(&dir, name)? {
            if !regular(&stat) {
                return Err(ProjectError::ImportDestinationInvalid);
            }
            // В том числе drop того же пути из файлового менеджера.
            if Identity::of(&stat) == Identity::of(&input.1) {
                return Err(ProjectError::ImportSourceInvalid);
            }
            entries.insert(name.to_owned(), Stamp::of(&stat));
        }
    }
    // Одно решение «Заменить» не может записать два файла по одному имени.
    if names.iter().copied().collect::<HashSet<_>>().len() != names.len() {
        return Err(ProjectError::ImportSourceInvalid);
    }
    Ok(ImportConflicts {
        directory: Identity::of(&fs::fstat(&dir).map_err(io::Error::from)?),
        entries,
    })
}

pub(super) fn open_source(path: &Path) -> Result<(File, Stat), ProjectError> {
    let open = || {
        let parent = path.parent().ok_or(Errno::INVAL)?;
        let name = path.file_name().ok_or(Errno::INVAL)?;
        let dir = open_registered_root(parent).map_err(|_| Errno::INVAL)?;
        let before = fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if !regular(&before) {
            return Err(Errno::INVAL);
        }
        let fd = fs::openat(
            &dir,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let after = fs::fstat(&fd)?;
        if !regular(&after) || Identity::of(&before) != Identity::of(&after) {
            return Err(Errno::INVAL);
        }
        Ok((File::from(fd), after))
    };
    open().map_err(|_| ProjectError::ImportSourceInvalid)
}

pub(super) struct StagedFile<'a> {
    dir: &'a OwnedFd,
    temporary: OsString,
    identity: Identity,
    // При неудачном откате замены оставляем оригинал во временном файле.
    keep_temporary: bool,
}

impl<'a> StagedFile<'a> {
    pub(super) fn copy(
        dir: &'a OwnedFd,
        input: &mut File,
        stat: &Stat,
    ) -> Result<Self, ProjectError> {
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        loop {
            let temporary = OsString::from(format!(
                ".msstudio-import-{}-{}.tmp",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            let fd = match fs::openat(
                dir,
                &temporary,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::from_bits_truncate(0o666),
            ) {
                Ok(fd) => fd,
                Err(Errno::EXIST) => continue,
                Err(error) => return Err(io::Error::from(error).into()),
            };
            let mut output = File::from(fd);
            let mut staged = Self {
                dir,
                temporary,
                identity: Identity::of(stat),
                keep_temporary: false,
            };
            staged.identity = Identity::of(&fs::fstat(&output).map_err(io::Error::from)?);
            io::copy(input, &mut output)?;
            if Stamp::of(stat) != Stamp::of(&fs::fstat(input).map_err(io::Error::from)?) {
                return Err(ProjectError::ImportSourceInvalid);
            }
            output.sync_all()?;
            return Ok(staged);
        }
    }

    fn install(&mut self, name: &OsStr, previous: Option<Stamp>) -> Result<(), ProjectError> {
        if !self.is_installed_at(&self.temporary) {
            return Err(ProjectError::ImportDestinationChanged);
        }
        if let Some(previous) = previous {
            if stat_at(self.dir, name)?.as_ref().map(Stamp::of) != Some(previous) {
                return Err(ProjectError::ImportDestinationChanged);
            }
            self.rename(&self.temporary, name, RenameFlags::EXCHANGE)?;
            if !matches!(stat_at(self.dir, &self.temporary), Ok(Some(stat)) if previous.matches_after_rename(&stat))
            {
                return Err(if self.restore(name) {
                    ProjectError::ImportDestinationChanged
                } else {
                    ProjectError::ImportRollbackFailed
                });
            }
        } else {
            self.rename(&self.temporary, name, RenameFlags::NOREPLACE)
                .map_err(|error| match error {
                    ProjectError::Io(io::ErrorKind::AlreadyExists) => {
                        ProjectError::ImportDestinationChanged
                    }
                    error => error,
                })?;
        }
        Ok(())
    }

    fn rename(&self, from: &OsStr, to: &OsStr, flags: RenameFlags) -> Result<(), ProjectError> {
        fs::renameat_with(self.dir, from, self.dir, to, flags)
            .map_err(|error| io::Error::from(error).into())
    }

    fn is_installed_at(&self, name: &OsStr) -> bool {
        matches!(stat_at(self.dir, name), Ok(Some(stat)) if Identity::of(&stat) == self.identity)
    }

    fn restore(&mut self, name: &OsStr) -> bool {
        let ok = self.is_installed_at(name)
            && self
                .rename(&self.temporary, name, RenameFlags::EXCHANGE)
                .is_ok();
        self.keep_temporary = !ok;
        ok
    }
}

impl Drop for StagedFile<'_> {
    fn drop(&mut self) {
        if !self.keep_temporary {
            let _ = fs::unlinkat(self.dir, &self.temporary, AtFlags::empty());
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
    let dir = open_target(root, target)?;
    let identity = Identity::of(&fs::fstat(&dir).map_err(io::Error::from)?);
    let confirmed = match &mode {
        ImportMode::Replace(conflicts) if conflicts.directory != identity => {
            return Err(ProjectError::ImportDestinationChanged);
        }
        ImportMode::Replace(conflicts) => Some(&conflicts.entries),
        _ => None,
    };
    let reserved: HashSet<_> = originals.iter().copied().collect();
    if reserved.len() != originals.len() {
        return Err(ProjectError::ImportSourceInvalid);
    }
    let mut planned = HashSet::with_capacity(originals.len());
    let mut plan = Vec::with_capacity(originals.len());
    for (path, &original) in sources.iter().zip(originals) {
        let (input, stat) = open_source(path)?;
        let present = stat_at(&dir, original)?;
        if present.as_ref().is_some_and(|file| !regular(file)) {
            return Err(ProjectError::ImportDestinationInvalid);
        }
        if present
            .as_ref()
            .is_some_and(|file| Identity::of(file) == Identity::of(&stat))
        {
            return Err(ProjectError::ImportSourceInvalid);
        }
        let previous = confirmed
            .and_then(|conflicts| conflicts.get(original))
            .copied();
        let name = if mode == ImportMode::Rename && present.is_some() {
            let mut number = 1;
            loop {
                let name = numbered_name(original, number);
                if !reserved.contains(name.as_os_str())
                    && !planned.contains(&name)
                    && stat_at(&dir, &name)?.is_none()
                {
                    break name;
                }
                number += 1;
            }
        } else {
            if present.as_ref().map(Stamp::of) != previous {
                return Err(ProjectError::ImportDestinationChanged);
            }
            original.to_owned()
        };
        planned.insert(name.clone());
        // Открытый источник хранится только во время копирования; все файлы
        // должны быть готовы до первой публикации.
        plan.push((
            name,
            previous,
            StagedFile::copy(&dir, &mut { input }, &stat)?,
        ));
    }
    // Не публиковать в каталог, который успели переместить/подменить за время копирования.
    let current = open_target(root, target)?;
    if Identity::of(&fs::fstat(&current).map_err(io::Error::from)?) != identity {
        return Err(ProjectError::ImportTargetInvalid);
    }
    install_batch(&mut plan)?;
    Ok(plan.into_iter().map(|(name, _, _)| name).collect())
}

pub(super) fn install_batch(
    plan: &mut [(OsString, Option<Stamp>, StagedFile<'_>)],
) -> Result<(), ProjectError> {
    for index in 0..plan.len() {
        let (name, previous, file) = &mut plan[index];
        if let Err(error) = file.install(name, *previous) {
            let mut restored = true;
            for (name, previous, file) in plan[..index].iter_mut().rev() {
                restored &= if previous.is_some() {
                    file.restore(name)
                } else if file.is_installed_at(name.as_os_str()) {
                    fs::unlinkat(file.dir, &*name, AtFlags::empty()).is_ok()
                } else {
                    false
                };
            }
            return Err(if restored {
                error
            } else {
                ProjectError::ImportRollbackFailed
            });
        }
    }
    Ok(())
}
