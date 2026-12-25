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
pub(in crate::projects) struct Stamp {
    identity: Identity,
    size: i64,
    permissions: Mode,
    #[allow(clippy::unnecessary_cast)] // Типы Stat отличаются между Linux и macOS.
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    #[allow(clippy::unnecessary_cast)]
    pub(in crate::projects) fn of(stat: &Stat) -> Self {
        Self {
            identity: Identity::of(stat),
            size: stat.st_size as i64,
            permissions: Mode::from_bits_truncate(stat.st_mode as _)
                & Mode::RWXU.union(Mode::RWXG).union(Mode::RWXO),
            modified: (stat.st_mtime as i64, stat.st_mtime_nsec as i64),
            changed: (stat.st_ctime as i64, stat.st_ctime_nsec as i64),
        }
    }

    #[cfg(target_os = "linux")]
    pub(in crate::projects) fn permissions(self) -> Mode {
        self.permissions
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

/// Файл staging принадлежит нам; резервная копия может оставаться
/// открытой у другого процесса и удаляется только без внешних правок.
enum Temporary {
    Staged(Identity),
    Backup(Stamp),
    Absent,
    Preserve,
}

pub(in crate::projects) struct StagedFile<'a> {
    dir: &'a OwnedFd,
    temporary: OsString,
    cleanup: Temporary,
    staged: Stamp,
    published: Option<Stamp>,
}

impl<'a> StagedFile<'a> {
    pub(in crate::projects) fn copy(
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
                Mode::RUSR | Mode::WUSR,
            ) {
                Ok(fd) => fd,
                Err(Errno::EXIST) => continue,
                Err(error) => return Err(io::Error::from(error).into()),
            };
            let mut output = File::from(fd);
            let initial = Stamp::of(&fs::fstat(&output).map_err(io::Error::from)?);
            let mut staged = Self {
                dir,
                temporary,
                cleanup: Temporary::Staged(initial.identity),
                staged: initial,
                published: None,
            };
            // Даже ограничительный umask не мешает снова открыть собственный
            // staging-файл. Права источника/назначения появятся при публикации.
            fs::fchmod(&output, Mode::RUSR | Mode::WUSR).map_err(io::Error::from)?;
            io::copy(input, &mut output)?;
            if Stamp::of(stat) != Stamp::of(&fs::fstat(input).map_err(io::Error::from)?) {
                return Err(ProjectError::ImportSourceInvalid);
            }
            output.sync_all()?;
            staged.staged = Stamp::of(&fs::fstat(&output).map_err(io::Error::from)?);
            return Ok(staged);
        }
    }

    pub(in crate::projects) fn install(
        &mut self,
        name: &OsStr,
        previous: Option<Stamp>,
        permissions: Mode,
    ) -> Result<(), ProjectError> {
        self.install_pinned(name, previous, permissions).map(drop)
    }

    pub(in crate::projects) fn install_pinned(
        &mut self,
        name: &OsStr,
        previous: Option<Stamp>,
        permissions: Mode,
    ) -> Result<OwnedFd, ProjectError> {
        let fd = fs::openat(
            self.dir,
            &self.temporary,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?;
        if Stamp::of(&fs::fstat(&fd).map_err(io::Error::from)?) != self.staged
            || stamp_at(self.dir, &self.temporary)? != Some(self.staged)
        {
            return Err(ProjectError::ImportDestinationChanged);
        }
        // Перед заменой проверяем согласованный снимок, а после EXCHANGE —
        // фактический перемещённый оригинал (системный rename меняет ctime).
        if let Some(previous) = previous {
            if stamp_at(self.dir, name)? != Some(previous) {
                return Err(ProjectError::ImportDestinationChanged);
            }
            self.rename(&self.temporary, name, RenameFlags::EXCHANGE)?;
            self.cleanup = Temporary::Preserve;
        } else {
            if let Err(error) = self.rename(&self.temporary, name, RenameFlags::NOREPLACE) {
                return Err(self.noreplace_failure(name, &fd, error));
            }
            self.cleanup = Temporary::Absent;
        }

        // Не принимаем чужие изменения за собственную публикацию. Проверка
        // fd и имени защищает от подмены, но не делает rename условным по
        // метаданным: при замеченной гонке сохраняем и файл, и резервную копию.
        let moved = fs::fstat(&fd).map_err(|_| ProjectError::ImportRollbackFailed)?;
        if !self.staged.matches_after_rename(&moved)
            || stamp_at(self.dir, name).ok().flatten() != Some(Stamp::of(&moved))
        {
            return Err(ProjectError::ImportRollbackFailed);
        }
        self.published = Some(Stamp::of(&moved));

        if let Some(previous) = previous {
            let backup = stat_at(self.dir, &self.temporary).ok().flatten();
            let Some(backup) = backup.filter(regular) else {
                return Err(ProjectError::ImportRollbackFailed);
            };
            self.cleanup = Temporary::Backup(Stamp::of(&backup));
            if !previous.matches_after_rename(&backup) {
                return Err(self.fail_install(name, ProjectError::ImportDestinationChanged));
            }
        }

        // У staging inode по-прежнему 0600. Только опубликованная копия
        // получает обычные биты режима, без setuid/setgid/sticky.
        if permissions != self.staged.permissions {
            if let Err(error) = fs::fchmod(&fd, permissions) {
                return Err(self.fail_install(name, io::Error::from(error).into()));
            }
            let changed = fs::fstat(&fd).map_err(|_| {
                if previous.is_some() {
                    self.cleanup = Temporary::Preserve;
                }
                ProjectError::ImportRollbackFailed
            })?;
            let expected = Stamp {
                permissions,
                ..self.staged
            };
            if !expected.matches_after_rename(&changed)
                || stamp_at(self.dir, name).ok().flatten() != Some(Stamp::of(&changed))
            {
                if previous.is_some() {
                    self.cleanup = Temporary::Preserve;
                }
                return Err(ProjectError::ImportRollbackFailed);
            }
            self.published = Some(Stamp::of(&changed));
        }
        Ok(fd)
    }

    #[cfg(target_os = "linux")]
    pub(in crate::projects) fn published_current(&self, name: &OsStr, fd: &OwnedFd) -> bool {
        self.published.is_some_and(|stamp| {
            fs::fstat(fd)
                .ok()
                .is_some_and(|stat| Stamp::of(&stat) == stamp)
                && stamp_at(self.dir, name).ok().flatten() == Some(stamp)
        })
    }

    /// Даже error от NOREPLACE не доказывает отсутствие публикации
    /// (например NFS/FUSE). Обычный отказ — только при сохранённом
    /// staging inode и доказанном состоянии имени назначения.
    fn noreplace_failure(
        &mut self,
        name: &OsStr,
        fd: &OwnedFd,
        error: ProjectError,
    ) -> ProjectError {
        let intact = fs::fstat(fd)
            .ok()
            .is_some_and(|stat| Stamp::of(&stat) == self.staged)
            && stamp_at(self.dir, &self.temporary).ok().flatten() == Some(self.staged);
        let destination = stat_at(self.dir, name);
        let exists_error = error == ProjectError::Io(io::ErrorKind::AlreadyExists);
        if intact
            && (matches!(destination, Ok(None))
                || (exists_error && matches!(destination, Ok(Some(_)))))
        {
            if exists_error {
                ProjectError::ImportDestinationChanged
            } else {
                error
            }
        } else {
            // Не удаляем staging и не объявляем гарантированный отказ.
            self.cleanup = Temporary::Preserve;
            ProjectError::ImportRollbackFailed
        }
    }

    fn fail_install(&mut self, name: &OsStr, error: ProjectError) -> ProjectError {
        if self.rollback(name) {
            error
        } else {
            ProjectError::ImportRollbackFailed
        }
    }

    fn rename(&self, from: &OsStr, to: &OsStr, flags: RenameFlags) -> Result<(), ProjectError> {
        fs::renameat_with(self.dir, from, self.dir, to, flags)
            .map_err(|error| io::Error::from(error).into())
    }

    pub(super) fn rollback(&mut self, name: &OsStr) -> bool {
        let Some(published) = self.published else {
            return false;
        };
        let backup = match self.cleanup {
            Temporary::Backup(original) => Some(original),
            Temporary::Absent => None,
            _ => return false,
        };
        // Не откатываем изменённый в том же inode файл и не трогаем
        // появившуюся на его месте запись. Для новых файлов тоже переносим
        // в собственное staging-имя, а не безусловно удаляем назначение.
        if stamp_at(self.dir, name).ok().flatten() != Some(published)
            || stamp_at(self.dir, &self.temporary).ok() != Some(backup)
        {
            self.cleanup = Temporary::Preserve;
            return false;
        }
        let flags = if backup.is_some() {
            RenameFlags::EXCHANGE
        } else {
            RenameFlags::NOREPLACE
        };
        if self.rename(name, &self.temporary, flags).is_err() {
            self.cleanup = Temporary::Preserve;
            return false;
        }
        let moved = stat_at(self.dir, &self.temporary).ok().flatten();
        let destination_matches = match (backup, stat_at(self.dir, name)) {
            (Some(expected), Ok(Some(stat))) => expected.matches_after_rename(&stat),
            (None, Ok(None)) => true,
            _ => false,
        };
        if destination_matches
            && let Some(moved) = moved.filter(|stat| published.matches_after_rename(stat))
        {
            self.cleanup = Temporary::Backup(Stamp::of(&moved));
            self.published = None;
            return true;
        }

        // Имя поменялось между проверкой и rename. Возвращаем именно
        // перемещённые данные, только если имя назначения ещё наше/пусто.
        self.cleanup = Temporary::Preserve;
        if destination_matches && self.rename(&self.temporary, name, flags).is_ok() {
            self.cleanup = match backup {
                Some(_) => Temporary::Preserve,
                None => Temporary::Absent,
            };
        }
        false
    }
}

fn stamp_at(dir: &OwnedFd, name: &OsStr) -> Result<Option<Stamp>, ProjectError> {
    stat_at(dir, name).map(|stat| stat.as_ref().filter(|stat| regular(stat)).map(Stamp::of))
}

impl Drop for StagedFile<'_> {
    fn drop(&mut self) {
        let ours = match self.cleanup {
            Temporary::Staged(identity) => matches!(
                stat_at(self.dir, &self.temporary),
                Ok(Some(stat)) if regular(&stat) && Identity::of(&stat) == identity
            ),
            Temporary::Backup(stamp) => {
                stamp_at(self.dir, &self.temporary).ok().flatten() == Some(stamp)
            }
            Temporary::Absent | Temporary::Preserve => false,
        };
        if ours {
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
            previous.unwrap_or_else(|| Stamp::of(&stat)).permissions,
            StagedFile::copy(&dir, &mut { input }, &stat)?,
        ));
    }
    // Не публиковать в каталог, который успели переместить/подменить за время копирования.
    let current = open_target(root, target)?;
    if Identity::of(&fs::fstat(&current).map_err(io::Error::from)?) != identity {
        return Err(ProjectError::ImportTargetInvalid);
    }
    install_batch(&mut plan)?;
    Ok(plan.into_iter().map(|(name, _, _, _)| name).collect())
}

pub(super) fn install_batch(
    plan: &mut [(OsString, Option<Stamp>, Mode, StagedFile<'_>)],
) -> Result<(), ProjectError> {
    for index in 0..plan.len() {
        let (name, previous, permissions, file) = &mut plan[index];
        if let Err(error) = file.install(name, *previous, *permissions) {
            let mut restored = true;
            for (name, _, _, file) in plan[..index].iter_mut().rev() {
                restored &= file.rollback(name);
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

#[cfg(all(test, target_os = "linux"))]
mod publication_tests {
    use super::*;
    use crate::projects::tests::TestArea;

    #[test]
    fn ambiguous_noreplace_error_preserves_published_copy_and_reports_uncertain() {
        let area = TestArea::new();
        let directory = area.dir("target");
        let source = area.dir("source").join("x");
        std::fs::write(&source, "bytes").unwrap();
        let (mut input, stat) = open_source(&source).unwrap();
        let dir = open_target(&directory, None).unwrap();
        let mut staged = StagedFile::copy(&dir, &mut input, &stat).unwrap();
        let fd = fs::openat(
            &dir,
            &staged.temporary,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();
        // Rename happened but the caller observes an I/O failure.
        fs::renameat_with(&dir, &staged.temporary, &dir, "x", RenameFlags::NOREPLACE).unwrap();
        assert_eq!(
            staged.noreplace_failure(OsStr::new("x"), &fd, ProjectError::Io(io::ErrorKind::Other)),
            ProjectError::ImportRollbackFailed
        );
        drop(staged);
        assert_eq!(
            std::fs::read_to_string(directory.join("x")).unwrap(),
            "bytes"
        );
        assert_eq!(std::fs::read_to_string(source).unwrap(), "bytes");
    }
}
