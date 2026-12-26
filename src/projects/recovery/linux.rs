use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};

use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
use serde::{Deserialize, Serialize};

use super::{Project, ProjectError, ProjectFileId, RecoveryDraft, RecoveryRepository};
use crate::project_files::safe_open::OPEN_DIRECTORY;
use crate::projects::edit::linux::{TemporaryFile, regular_at};
use crate::projects::{
    MAX_FILE_BYTES, ProjectId, stored_path, validate_edit_text, validate_large_editor_shape,
};

mod format;
use format::{DraftFile, Encoded};

const MAX_DRAFTS: usize = 32;
const MAX_ENTRIES: usize = 128;
const MAX_STORAGE_BYTES: u64 = 64 * 1024 * 1024;
const NOFOLLOW: AtFlags = AtFlags::SYMLINK_NOFOLLOW;
const LOCK: &str = "recovery.lock";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    project: ProjectId,
    file: ProjectFileId,
    #[serde(with = "stored_path")]
    root: PathBuf,
}

impl Identity {
    fn new(project: &Project, id: &ProjectFileId) -> Result<Self, ProjectError> {
        Ok(Self {
            project: project.id(),
            file: id.clone(),
            root: project.edit_root(id)?.to_path_buf(),
        })
    }

    fn name(&self) -> Result<OsString, ProjectError> {
        let bytes = serde_json::to_vec(self).map_err(|_| ProjectError::InvalidMetadata)?;
        // Стабильный компактный ключ имени. Это не проверка содержимого:
        // сама запись всегда сверяется по полной Identity, коллизия = отказ.
        let hash = bytes.iter().fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        });
        Ok(format!("p{}-{hash:016x}.draft", self.project.0).into())
    }
}

impl RecoveryRepository {
    /// В том числе черновики файлов, вкладки которых не успели сохраниться
    /// в общей сессии. Перечисление ограничено размером частного репозитория.
    pub fn list(&self, project: &Project) -> Result<Vec<ProjectFileId>, ProjectError> {
        let Some(storage) = self.locked_storage(project, false)? else {
            return Ok(Vec::new());
        };
        let mut files = Vec::new();
        let prefix = format!("p{}-", project.id().0);
        for (name, _) in storage.entries()? {
            if name
                .to_str()
                .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".draft"))
                && let Some(draft) = storage.read(&name)?
            {
                if draft.identity.project != project.id() {
                    return Err(ProjectError::InvalidMetadata);
                }
                files.push(draft.identity.file);
            }
        }
        files.sort();
        files.dedup();
        Ok(files)
    }

    /// Снимок валидированных привязок всех записей журнала. Не проверяем
    /// серверные файлы под lock журнала и не отдаём содержимое черновиков.
    /// Вызывающий use-case держит соответствующую каталожную транзакцию.
    pub(in crate::projects) fn draft_locations(
        &self,
        project: &Project,
    ) -> Result<Vec<super::DraftLocation>, ProjectError> {
        let Some(storage) = self.locked_storage(project, false)? else {
            return Ok(Vec::new());
        };
        let mut result = Vec::new();
        for (name, _) in storage.entries()? {
            if name.to_str().is_some_and(|name| name.ends_with(".draft"))
                && let Some(draft) = storage.read(&name)?
            {
                result.push(super::DraftLocation {
                    project: draft.identity.project,
                    file: draft.identity.file,
                    root: draft.identity.root,
                });
            }
        }
        Ok(result)
    }

    /// Сверяет черновик с текущим файлом. После завершившегося rename и сбоя
    /// до удаления черновика повторно синхронизируем уже равный оригинал.
    pub fn recover(
        &self,
        project: &Project,
        id: &ProjectFileId,
        disk: Option<&str>,
    ) -> Result<Option<RecoveryDraft>, ProjectError> {
        let identity = Identity::new(project, id)?;
        let Some(storage) = self.locked_storage(project, false)? else {
            return Ok(None);
        };
        let name = identity.name()?;
        let Some(mut draft) = storage.read_matching(&identity, &name)? else {
            return Ok(None);
        };
        if let Some(disk) = disk
            && draft.same_current(disk)?
        {
            project.save_text(id, disk, disk)?;
            storage.remove(&name)?;
            return Ok(None);
        }
        Ok(Some(draft.recover()?))
    }

    /// Запись в журнал, в том числе если оригинал уже изменён извне.
    /// previous — последний подтверждённый текст этого worker, не чужой draft.
    pub fn record_draft(
        &self,
        project: &Project,
        id: &ProjectFileId,
        baseline: &str,
        text: &str,
        previous: Option<&str>,
    ) -> Result<(), ProjectError> {
        validate_edit_text(baseline)?;
        validate_edit_text(text)?;
        for snapshot in [baseline, text] {
            if snapshot.len() as u64 > MAX_FILE_BYTES {
                validate_large_editor_shape(snapshot)?;
            }
        }
        let identity = Identity::new(project, id)?;
        let storage = self
            .locked_storage(project, true)?
            .ok_or(ProjectError::StorageUnavailable)?;
        let name = identity.name()?;
        if let Some(old) = storage.read_matching(&identity, &name)? {
            let comparison = old.compare(baseline, text, previous)?;
            if !comparison.baseline {
                return Err(ProjectError::RecoveryConflict);
            }
            if comparison.text {
                // На случай сбоя синхронизации после уже видимой записи.
                fs::fsync(&storage.dir).map_err(io::Error::from)?;
                return Ok(());
            }
            if !comparison.previous {
                return Err(ProjectError::RecoveryConflict);
            }
        }
        let encoded = Encoded::new(&identity, baseline, text)?;
        storage.replace(&name, &encoded)
    }

    /// Метаданные сохранённой записи; v2 не читает большой текст для проверки
    /// допустимости открытия вкладки. При recover тело проверяется полностью.
    pub fn draft_lengths(
        &self,
        project: &Project,
        id: &ProjectFileId,
    ) -> Result<Option<(usize, usize)>, ProjectError> {
        let identity = Identity::new(project, id)?;
        let Some(storage) = self.locked_storage(project, false)? else {
            return Ok(None);
        };
        Ok(storage
            .read_matching(&identity, &identity.name()?)?
            .map(|draft| draft.lengths()))
    }

    /// Предварительная проверка свободного пространства журнала под большой
    /// снимок. Подготавливает только приватный каталог/lock, не резервирует
    /// место и не создаёт draft; Record под lock снова проверит фактический
    /// размер и сохранит исходный черновик при отказе.
    pub fn check_full_edit_capacity(
        &self,
        project: &Project,
        id: &ProjectFileId,
        baseline_len: usize,
        future_limit: usize,
    ) -> Result<(), ProjectError> {
        let identity = Identity::new(project, id)?;
        let size = format::projected_size(&identity, baseline_len, future_limit)?;
        if size > MAX_STORAGE_BYTES {
            return Err(ProjectError::RecoveryLimit);
        }
        let storage = self
            .locked_storage(project, true)?
            .ok_or(ProjectError::StorageUnavailable)?;
        let info = fs::fstat(&storage.dir).map_err(io::Error::from)?;
        if info.st_mode & 0o300 != 0o300 {
            return Err(ProjectError::StorageUnavailable);
        }
        fs::accessat(
            &storage.dir,
            ".",
            fs::Access::WRITE_OK | fs::Access::EXEC_OK,
            AtFlags::EACCESS,
        )
        .map_err(io::Error::from)?;
        let name = identity.name()?;
        // Нельзя считать чужую запись свободным пространством при коллизии.
        storage.read_matching(&identity, &name)?;
        storage.check_capacity(&name, size)
    }

    /// Переносит в оригинал только точно подтверждённую ревизию журнала.
    /// При любом отказе сохраняет черновик. Удаление выполняется после sync.
    pub fn commit_draft(
        &self,
        project: &Project,
        id: &ProjectFileId,
        baseline: &str,
        text: &str,
    ) -> Result<(), ProjectError> {
        validate_edit_text(baseline)?;
        validate_edit_text(text)?;
        let identity = Identity::new(project, id)?;
        let storage = self
            .locked_storage(project, false)?
            .ok_or(ProjectError::RecoveryConflict)?;
        let name = identity.name()?;
        let draft = storage
            .read_matching(&identity, &name)?
            .ok_or(ProjectError::RecoveryConflict)?;
        let comparison = draft.compare(baseline, text, None)?;
        if !comparison.baseline || !comparison.text {
            return Err(ProjectError::RecoveryConflict);
        }
        // Идемпотентный повтор после уже выполненного rename: используем тот
        // же потоковый CAS (и sync), не выделяем отдельный снимок до 20 МиБ.
        if baseline == text {
            project.save_text(id, baseline, text)?;
        } else {
            match project.save_text(id, text, text) {
                Ok(()) => {}
                Err(ProjectError::SaveConflict) => project.save_text(id, baseline, text)?,
                Err(error) => return Err(error),
            }
        }
        storage.remove(&name)
    }

    fn locked_storage(
        &self,
        project: &Project,
        create: bool,
    ) -> Result<Option<LockedStorage>, ProjectError> {
        if !self.storage.is_absolute() {
            return Err(ProjectError::StorageUnavailable);
        }
        // Проектное хранилище и конфигурация приложения никогда не находятся
        // внутри зарегистрированного корня, даже при нестандартном XDG.
        if project.roots().iter().any(|root| {
            self.storage.starts_with(root.path()) || root.path().starts_with(&self.storage)
        }) {
            return Err(ProjectError::RootOverlapsStorage);
        }
        let Some(dir) = open_storage(&self.storage, create)? else {
            return Ok(None);
        };
        let lock = match regular_at(&dir, OsStr::new(LOCK), OFlags::RDWR) {
            Ok(lock) => lock,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match fs::openat(
                    &dir,
                    LOCK,
                    OFlags::CREATE
                        | OFlags::EXCL
                        | OFlags::RDWR
                        | OFlags::NOFOLLOW
                        | OFlags::NONBLOCK
                        | OFlags::CLOEXEC,
                    Mode::RUSR | Mode::WUSR,
                ) {
                    Ok(fd) => File::from(fd),
                    Err(rustix::io::Errno::EXIST) => {
                        regular_at(&dir, OsStr::new(LOCK), OFlags::RDWR)?
                    }
                    Err(error) => return Err(io::Error::from(error).into()),
                }
            }
            Err(error) => return Err(error.into()),
        };
        check_private_file(&lock)?;
        lock.try_lock()
            .map_err(|_| ProjectError::RecoveryConflict)?;
        Ok(Some(LockedStorage { dir, _lock: lock }))
    }
}

/// Все компоненты открываются fd-relative, а созданные каталоги — 0700.
/// Ссылки на любой компонент не разрешаются.
fn open_storage(path: &Path, create: bool) -> Result<Option<OwnedFd>, ProjectError> {
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(ProjectError::StorageUnavailable);
    }
    let mut directory = fs::open("/", OPEN_DIRECTORY, Mode::empty()).map_err(io::Error::from)?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(ProjectError::StorageUnavailable);
        };
        directory = match fs::openat(&directory, name, OPEN_DIRECTORY, Mode::empty()) {
            Ok(dir) => dir,
            Err(rustix::io::Errno::NOENT) if create => {
                match fs::mkdirat(&directory, name, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
                    Ok(()) => fs::fsync(&directory).map_err(io::Error::from)?,
                    Err(rustix::io::Errno::EXIST) => {}
                    Err(error) => return Err(io::Error::from(error).into()),
                }
                fs::openat(&directory, name, OPEN_DIRECTORY, Mode::empty())
                    .map_err(io::Error::from)?
            }
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(error) => return Err(io::Error::from(error).into()),
        };
    }
    let info = fs::fstat(&directory).map_err(io::Error::from)?;
    if info.st_uid != rustix::process::geteuid().as_raw() || info.st_mode & 0o077 != 0 {
        return Err(ProjectError::StorageUnavailable);
    }
    Ok(Some(directory))
}

fn check_private_file(file: &File) -> Result<(), ProjectError> {
    let info = fs::fstat(file).map_err(io::Error::from)?;
    if FileType::from_raw_mode(info.st_mode) != FileType::RegularFile
        || info.st_nlink != 1
        || info.st_uid != rustix::process::geteuid().as_raw()
        || info.st_mode & 0o777 != 0o600
    {
        return Err(ProjectError::InvalidMetadata);
    }
    Ok(())
}

struct LockedStorage {
    dir: OwnedFd,
    _lock: File,
}

impl LockedStorage {
    fn entries(&self) -> Result<Vec<(OsString, u64)>, ProjectError> {
        use std::os::unix::ffi::OsStrExt;
        let mut entries = Vec::new();
        let mut total = 0u64;
        let mut draft_count = 0;
        let mut dir = Dir::read_from(&self.dir).map_err(io::Error::from)?;
        for entry in &mut dir {
            let entry = entry.map_err(io::Error::from)?;
            let bytes = entry.file_name().to_bytes();
            if matches!(bytes, b"." | b".." | b"recovery.lock") {
                continue;
            }
            let name = OsStr::from_bytes(bytes);
            let info = fs::statat(&self.dir, name, NOFOLLOW).map_err(io::Error::from)?;
            if FileType::from_raw_mode(info.st_mode) != FileType::RegularFile
                || info.st_nlink != 1
                || info.st_uid != rustix::process::geteuid().as_raw()
                || info.st_mode & 0o777 != 0o600
            {
                return Err(ProjectError::InvalidMetadata);
            }
            let size = info.st_size as u64;
            total = total.saturating_add(size);
            if bytes.ends_with(b".draft") {
                draft_count += 1;
            }
            if entries.len() == MAX_ENTRIES || draft_count > MAX_DRAFTS || total > MAX_STORAGE_BYTES
            {
                return Err(ProjectError::RecoveryLimit);
            }
            entries.push((name.to_os_string(), size));
        }
        Ok(entries)
    }

    fn read_matching(
        &self,
        identity: &Identity,
        name: &OsStr,
    ) -> Result<Option<DraftFile>, ProjectError> {
        let draft = self.read(name)?;
        if draft
            .as_ref()
            .is_some_and(|draft| draft.identity != *identity)
        {
            return Err(ProjectError::RecoveryConflict);
        }
        Ok(draft)
    }

    fn read(&self, name: &OsStr) -> Result<Option<DraftFile>, ProjectError> {
        let file = match regular_at(&self.dir, name, OFlags::RDONLY) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        check_private_file(&file)?;
        let draft = DraftFile::open(file)?;
        if draft.identity.name()? != name
            || !draft.identity.root.is_absolute()
            || !crate::project_files::safe_open::valid_relative_path(
                draft.identity.file.relative_path(),
            )
        {
            return Err(ProjectError::InvalidMetadata);
        }
        Ok(Some(draft))
    }

    fn check_capacity(&self, name: &OsStr, new_size: u64) -> Result<(), ProjectError> {
        let entries = self.entries()?;
        let entry_limit = entries.len() == MAX_ENTRIES;
        let mut count = 0;
        let mut size = new_size;
        let mut exists = false;
        for (entry, length) in entries {
            if entry == name {
                exists = true;
            } else {
                if entry.to_str().is_some_and(|name| name.ends_with(".draft")) {
                    count += 1;
                }
                size = size.saturating_add(length);
            }
        }
        if count >= MAX_DRAFTS || size > MAX_STORAGE_BYTES || (entry_limit && !exists) {
            return Err(ProjectError::RecoveryLimit);
        }
        if exists {
            // Отказ при подменённой записи, не переходим по ссылкам.
            let file = regular_at(&self.dir, name, OFlags::RDONLY)?;
            check_private_file(&file)?;
        }
        Ok(())
    }

    fn replace(&self, name: &OsStr, encoded: &Encoded<'_>) -> Result<(), ProjectError> {
        self.check_capacity(name, encoded.len())?;
        let mut temp = TemporaryFile::create(&self.dir)?;
        // Не позволяем наследованию ACL/umask ослабить приватность файла.
        fs::fchmod(&temp.file, Mode::RUSR | Mode::WUSR).map_err(io::Error::from)?;
        check_private_file(&temp.file)?;
        encoded.write_to(&mut temp.file)?;
        temp.seal()?;
        temp.replace(name)?;
        Ok(())
    }

    fn remove(&self, name: &OsStr) -> Result<(), ProjectError> {
        let file = regular_at(&self.dir, name, OFlags::RDONLY)?;
        check_private_file(&file)?;
        fs::unlinkat(&self.dir, name, AtFlags::empty()).map_err(io::Error::from)?;
        // Оригинал уже синхронизирован. Если удаление не переживёт сбой,
        // следующий запуск сверит равный черновик и оригинал снова.
        let _ = fs::fsync(&self.dir);
        Ok(())
    }
}
