//! Атомарное сохранение существующих обычных файлов без следования по ссылкам.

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
    use crate::projects::{ProjectError, artifact_stamp::FileStamp};
    use sha2::{Digest, Sha256};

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

    fn same_contents_and_attrs(left: &Stat, right: &Stat) -> bool {
        same_inode(left, right)
            && left.st_mode == right.st_mode
            && left.st_uid == right.st_uid
            && left.st_gid == right.st_gid
            && left.st_nlink == right.st_nlink
            && left.st_size == right.st_size
            && left.st_mtime == right.st_mtime
            && left.st_mtime_nsec == right.st_mtime_nsec
    }

    fn same_revision(left: &Stat, right: &Stat) -> bool {
        same_contents_and_attrs(left, right)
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

    #[derive(Clone, Copy)]
    enum Expected<'a> {
        Text(&'a [u8]),
        Binary {
            stamp: &'a FileStamp,
            digest: &'a [u8; 32],
        },
    }

    fn check_bytes(file: &File, expected: Expected<'_>) -> Result<Stat, ProjectError> {
        let before = fs::fstat(file).map_err(io::Error::from)?;
        let len = match expected {
            Expected::Text(bytes) => bytes.len() as u64,
            Expected::Binary { stamp, .. } => {
                if FileStamp::for_stat(&before).as_ref() != Some(stamp) {
                    return Err(ProjectError::SaveConflict);
                }
                stamp.len()
            }
        };
        if u64::try_from(before.st_size).ok() != Some(len) {
            return Err(ProjectError::SaveConflict);
        }
        let mut reader = file;
        let mut buffer = [0u8; 64 * 1024];
        let read = |reader: &mut &File, buffer: &mut [u8]| {
            reader.read_exact(buffer).map_err(|error| {
                if error.kind() == io::ErrorKind::UnexpectedEof {
                    ProjectError::SaveConflict
                } else {
                    error.into()
                }
            })
        };
        match expected {
            Expected::Text(bytes) => {
                // Проверяем существующий текстовый буфер без копии файла.
                for chunk in bytes.chunks(buffer.len()) {
                    read(&mut reader, &mut buffer[..chunk.len()])?;
                    if buffer[..chunk.len()] != *chunk {
                        return Err(ProjectError::SaveConflict);
                    }
                }
            }
            Expected::Binary { digest, .. } => {
                // NBT хранит только хеш исходных физических байтов; сжатая копия
                // файла в памяти не нужна. Чтение ограничено точным размером.
                let mut hasher = Sha256::new();
                let mut remaining = len;
                while remaining > 0 {
                    let count = remaining.min(buffer.len() as u64) as usize;
                    read(&mut reader, &mut buffer[..count])?;
                    hasher.update(&buffer[..count]);
                    remaining -= count as u64;
                }
                let actual: [u8; 32] = hasher.finalize().into();
                if &actual != digest {
                    return Err(ProjectError::SaveConflict);
                }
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
        expected: Expected<'_>,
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
        replace_checked(
            root,
            relative,
            Expected::Text(expected.as_bytes()),
            (expected != updated).then_some(updated.as_bytes()),
            None,
        )?;
        Ok(())
    }

    /// Повторная сверка опубликованных байтов NBT и inode. Сохранение без
    /// изменений всё равно проверяет внешний файл и не перекодирует архив.
    pub(in crate::projects) fn replace_nbt(
        root: &Path,
        relative: &Path,
        stamp: &FileStamp,
        digest: &[u8; 32],
        updated: Option<&[u8]>,
        updated_digest: &[u8; 32],
    ) -> Result<FileStamp, ProjectError> {
        replace_checked(
            root,
            relative,
            Expected::Binary { stamp, digest },
            updated,
            Some(updated_digest),
        )?
        .ok_or(ProjectError::SaveConflict)
    }

    fn replace_checked(
        root: &Path,
        relative: &Path,
        expected: Expected<'_>,
        updated: Option<&[u8]>,
        published_digest: Option<&[u8; 32]>,
    ) -> Result<Option<FileStamp>, ProjectError> {
        let (dir, name) = parent(root, relative).map_err(destination_error)?;
        let original = regular_at(&dir, name, OFlags::RDWR).map_err(destination_error)?;
        // Сериализует редакторы, открывшие один inode; не блокирует UI в ожидании
        // чужого advisory lock, который может держаться сколько угодно.
        original
            .try_lock()
            .map_err(|_| ProjectError::SaveConflict)?;
        let revision = check_bytes(&original, expected)?;
        let Some(updated) = updated else {
            original.sync_all()?;
            fs::fsync(&dir).map_err(io::Error::from)?;
            verify_destination(root, relative, &dir, &revision, expected, false)?;
            return Ok(published_digest.and_then(|_| FileStamp::for_stat(&revision)));
        };
        check_writable_shape(&original, &revision)?;

        let mut temporary = TemporaryFile::create(&dir)?;
        temporary.file.write_all(updated)?;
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
        if published_digest.is_some() {
            // Продолжаем удерживать advisory lock и на новом inode до сверки.
            temporary
                .file
                .try_lock()
                .map_err(|_| ProjectError::SaveConflict)?;
        }
        temporary.seal()?;

        verify_destination(root, relative, &dir, &revision, expected, true)?;
        if let Some(digest) = published_digest {
            // После rename имя уже может изменить другая программа. Не выдаём
            // такой результат за актуальную базу и не повторяем замену.
            temporary.publish(name)?;
            let published = fs::fstat(&temporary.file).map_err(io::Error::from)?;
            // Rename может обновить ctime, но не режим, владельца, содержимое
            // и физическую идентичность запечатанного временного файла.
            if !temporary
                .sealed
                .is_some_and(|sealed| same_contents_and_attrs(&sealed, &published))
            {
                return Err(ProjectError::SaveConflict);
            }
            let stamp = FileStamp::for_stat(&published).ok_or(ProjectError::SaveConflict)?;
            verify_destination(
                root,
                relative,
                &dir,
                &published,
                Expected::Binary {
                    stamp: &stamp,
                    digest,
                },
                true,
            )?;
            return Ok(Some(stamp));
        }
        temporary.replace(name)?;
        Ok(None)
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
            self.publish(name)
        }

        fn publish(&mut self, name: &OsStr) -> io::Result<()> {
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
