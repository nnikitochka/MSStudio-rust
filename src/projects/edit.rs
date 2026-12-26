//! Сохранение существующего текстового файла без следования по ссылкам.

use std::path::Path;

use super::{
    FULL_EDIT_SUPPORTED, Project, ProjectError, ProjectFileId, validate_edit_text, validate_text,
};
use crate::project_files::safe_open;

impl Project {
    /// Сравнивает текущие байты с исходным снимком перед атомарной заменой.
    /// Вызывать только в файловом worker после сохранения recovery-черновика.
    pub fn save_text(
        &self,
        id: &ProjectFileId,
        expected: &str,
        updated: &str,
    ) -> Result<(), ProjectError> {
        let root = self.edit_root(id)?;
        // Полная запись и соответствующий журнал должны поддерживаться вместе.
        // Windows сохраняет прежний предел v1; Linux допускает снимки v2.
        let validate: fn(&str) -> Result<(), ProjectError> = if FULL_EDIT_SUPPORTED {
            validate_edit_text
        } else {
            validate_text
        };
        validate(expected)?;
        validate(updated)?;
        #[cfg(target_os = "linux")]
        {
            linux::replace_text(root, id.relative_path(), expected, updated)
        }
        #[cfg(windows)]
        {
            windows::replace_text(root, id.relative_path(), expected, updated)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = root;
            Err(ProjectError::SaveUnsupported)
        }
    }

    pub(super) fn edit_root(&self, id: &ProjectFileId) -> Result<&Path, ProjectError> {
        let root = self.root(&id.root_id)?;
        if !safe_open::valid_relative_path(id.relative_path()) {
            return Err(ProjectError::InvalidFilePath);
        }
        Ok(root.path())
    }
}

#[cfg(target_os = "linux")]
pub(super) mod linux {
    use std::ffi::{OsStr, OsString};
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    use rustix::fd::OwnedFd;
    use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, Stat};

    use crate::project_files::safe_open::{OPEN_DIRECTORY, open_registered_root};
    use crate::projects::ProjectError;

    const NOFOLLOW: AtFlags = AtFlags::SYMLINK_NOFOLLOW;
    const FILE_FLAGS: OFlags = OFlags::NOFOLLOW
        .union(OFlags::CLOEXEC)
        .union(OFlags::NONBLOCK);

    fn parent<'a>(root: &Path, relative: &'a Path) -> io::Result<(OwnedFd, &'a OsStr)> {
        let directory = open_registered_root(root)?;
        let mut directory = directory;
        let mut parts = relative.iter().peekable();
        while let Some(name) = parts.next() {
            if parts.peek().is_none() {
                return Ok((directory, name));
            }
            directory = fs::openat(&directory, name, OPEN_DIRECTORY, Mode::empty())?;
        }
        Err(io::Error::from(io::ErrorKind::InvalidInput))
    }

    pub(in crate::projects) fn regular_at(
        dir: &OwnedFd,
        name: &OsStr,
        access: OFlags,
    ) -> io::Result<File> {
        let before = fs::statat(dir, name, NOFOLLOW)?;
        if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let fd = fs::openat(dir, name, access | FILE_FLAGS, Mode::empty())?;
        let after = fs::fstat(&fd)?;
        if FileType::from_raw_mode(after.st_mode) != FileType::RegularFile
            || !same_inode(&before, &after)
        {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        Ok(File::from(fd))
    }

    fn same_inode(left: &Stat, right: &Stat) -> bool {
        left.st_dev == right.st_dev && left.st_ino == right.st_ino
    }

    fn same_revision(left: &Stat, right: &Stat) -> bool {
        same_inode(left, right)
            && left.st_mode == right.st_mode
            && left.st_uid == right.st_uid
            && left.st_gid == right.st_gid
            && left.st_nlink == right.st_nlink
            && left.st_size == right.st_size
            && left.st_mtime == right.st_mtime
            && left.st_mtime_nsec == right.st_mtime_nsec
            && left.st_ctime == right.st_ctime
            && left.st_ctime_nsec == right.st_ctime_nsec
    }

    fn destination_error(error: io::Error) -> ProjectError {
        match error.kind() {
            io::ErrorKind::NotFound
            | io::ErrorKind::NotADirectory
            | io::ErrorKind::InvalidInput => ProjectError::SaveConflict,
            _ if error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) => {
                ProjectError::SaveConflict
            }
            _ => error.into(),
        }
    }

    fn check_bytes(file: &File, expected: &str) -> Result<Stat, ProjectError> {
        let before = fs::fstat(file).map_err(io::Error::from)?;
        if before.st_size as u64 != expected.len() as u64 {
            return Err(ProjectError::SaveConflict);
        }
        // The editor already owns the exact expected bytes. Compare in place
        // without allocating a second full-file snapshot (up to 20 MiB).
        let mut reader = file;
        let mut buffer = [0u8; 64 * 1024];
        for chunk in expected.as_bytes().chunks(buffer.len()) {
            if let Err(error) = reader.read_exact(&mut buffer[..chunk.len()]) {
                return Err(if error.kind() == io::ErrorKind::UnexpectedEof {
                    ProjectError::SaveConflict
                } else {
                    error.into()
                });
            }
            if buffer[..chunk.len()] != *chunk {
                return Err(ProjectError::SaveConflict);
            }
        }
        if reader.read(&mut buffer[..1])? != 0 {
            return Err(ProjectError::SaveConflict);
        }
        let after = fs::fstat(file).map_err(io::Error::from)?;
        if !same_revision(&before, &after) {
            return Err(ProjectError::SaveConflict);
        }
        Ok(after)
    }

    fn plain_attributes(file: &File) -> Result<(), ProjectError> {
        // Не теряем ACL, xattr и служебные security-атрибуты при замене inode.
        match fs::flistxattr_query(file) {
            Ok(0) | Err(rustix::io::Errno::NOTSUP) => Ok(()),
            Ok(_) => Err(ProjectError::SaveUnsupported),
            Err(error) => Err(io::Error::from(error).into()),
        }
    }

    fn check_writable_shape(file: &File, info: &Stat) -> Result<(), ProjectError> {
        // Сохранение одного имени не должно неожиданно разделять hard links
        // или создавать новый исполняемый файл с повышенными привилегиями.
        if info.st_nlink != 1 || info.st_mode & 0o7000 != 0 {
            return Err(ProjectError::SaveUnsupported);
        }
        plain_attributes(file)
    }

    fn verify_destination(
        root: &Path,
        relative: &Path,
        dir: &OwnedFd,
        revision: &Stat,
        expected: &str,
        replacing: bool,
    ) -> Result<(), ProjectError> {
        // Проверяем заново весь путь от зарегистрированного корня, затем inode,
        // актуальные байты и форму файла непосредственно перед renameat.
        let (current_dir, name) = parent(root, relative).map_err(destination_error)?;
        if !same_inode(
            &fs::fstat(dir).map_err(io::Error::from)?,
            &fs::fstat(&current_dir).map_err(io::Error::from)?,
        ) {
            return Err(ProjectError::SaveConflict);
        }
        let current = regular_at(&current_dir, name, OFlags::RDWR).map_err(destination_error)?;
        let current_revision = check_bytes(&current, expected)?;
        if !same_revision(revision, &current_revision) {
            return Err(ProjectError::SaveConflict);
        }
        if replacing {
            check_writable_shape(&current, &current_revision)?;
        }
        if !same_revision(
            &current_revision,
            &fs::statat(&current_dir, name, NOFOLLOW)
                .map_err(io::Error::from)
                .map_err(destination_error)?,
        ) {
            return Err(ProjectError::SaveConflict);
        }
        Ok(())
    }

    pub(super) fn replace_text(
        root: &Path,
        relative: &Path,
        expected: &str,
        updated: &str,
    ) -> Result<(), ProjectError> {
        let (dir, name) = parent(root, relative).map_err(destination_error)?;
        let original = regular_at(&dir, name, OFlags::RDWR).map_err(destination_error)?;
        // Сериализует редакторы, открывшие один inode; не блокирует UI в ожидании
        // чужого advisory lock, который может держаться сколько угодно.
        original
            .try_lock()
            .map_err(|_| ProjectError::SaveConflict)?;
        let revision = check_bytes(&original, expected)?;
        if expected == updated {
            original.sync_all()?;
            fs::fsync(&dir).map_err(io::Error::from)?;
            return verify_destination(root, relative, &dir, &revision, expected, false);
        }
        check_writable_shape(&original, &revision)?;

        let mut temporary = TemporaryFile::create(&dir)?;
        temporary.file.write_all(updated.as_bytes())?;
        let info = fs::fstat(&temporary.file).map_err(io::Error::from)?;
        if info.st_uid != revision.st_uid || info.st_gid != revision.st_gid {
            fs::fchown(
                &temporary.file,
                Some(fs::Uid::from_raw(revision.st_uid)),
                Some(fs::Gid::from_raw(revision.st_gid)),
            )
            .map_err(io::Error::from)?;
        }
        fs::fchmod(
            &temporary.file,
            Mode::from_bits_truncate(revision.st_mode & 0o777),
        )
        .map_err(io::Error::from)?;
        plain_attributes(&temporary.file)?;
        temporary.seal()?;

        verify_destination(root, relative, &dir, &revision, expected, true)?;
        temporary.replace(name)?;
        Ok(())
    }

    /// Временный файл, который принадлежит операции и удаляется при отказе.
    pub(in crate::projects) struct TemporaryFile<'a> {
        dir: &'a OwnedFd,
        name: OsString,
        pub(in crate::projects) file: File,
        sealed: Option<Stat>,
        replaced: bool,
    }

    impl<'a> TemporaryFile<'a> {
        pub(in crate::projects) fn create(dir: &'a OwnedFd) -> io::Result<Self> {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            for _ in 0..64 {
                let name = OsString::from(format!(
                    ".msstudio-write-{}-{}.tmp",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed),
                ));
                match fs::openat(
                    dir,
                    &name,
                    FILE_FLAGS | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
                    Mode::RUSR | Mode::WUSR,
                ) {
                    Ok(fd) => {
                        return Ok(Self {
                            dir,
                            name,
                            file: File::from(fd),
                            sealed: None,
                            replaced: false,
                        });
                    }
                    Err(rustix::io::Errno::EXIST) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Err(io::Error::from(io::ErrorKind::AlreadyExists))
        }

        fn owns_name(&self) -> bool {
            match (
                fs::fstat(&self.file),
                fs::statat(self.dir, &self.name, NOFOLLOW),
            ) {
                (Ok(file), Ok(name)) => same_inode(&file, &name),
                _ => false,
            }
        }

        pub(in crate::projects) fn seal(&mut self) -> io::Result<()> {
            let before = fs::fstat(&self.file)?;
            self.file.sync_all()?;
            let after = fs::fstat(&self.file)?;
            if !same_revision(&before, &after) {
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
            self.sealed = Some(after);
            Ok(())
        }

        pub(in crate::projects) fn replace(mut self, name: &OsStr) -> io::Result<()> {
            if !self.owns_name()
                || !self.sealed.is_some_and(|sealed| {
                    fs::statat(self.dir, &self.name, NOFOLLOW)
                        .is_ok_and(|current| same_revision(&sealed, &current))
                })
            {
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
            fs::renameat(self.dir, &self.name, self.dir, name)?;
            self.replaced = true;
            // После rename файл уже виден. Если sync каталога вернёт ошибку,
            // recovery-черновик сохранится для безопасной сверки при повторе.
            fs::fsync(self.dir)?;
            Ok(())
        }
    }

    impl Drop for TemporaryFile<'_> {
        fn drop(&mut self) {
            if !self.replaced && self.owns_name() {
                let _ = fs::unlinkat(self.dir, &self.name, AtFlags::empty());
            }
        }
    }
}

#[cfg(windows)]
pub(super) mod windows;
