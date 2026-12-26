//! Windows backend: обычный журнал v1 и проверенные операции с NTFS.
//! Полный режим требует отдельной адаптации общего формата v2.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_FLAG_WRITE_THROUGH, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE,
};

use super::{Project, ProjectError, ProjectFileId, RecoveryDraft, RecoveryRepository};
use crate::local_metadata;
use crate::project_files::safe_open::windows::{
    FileOptions, PinnedDir, file_identity, remove_file, valid_name,
};
use crate::projects::edit::windows::{TemporaryFile, check_shape, security::PrivateOwner};
use crate::projects::{MAX_FILE_BYTES, ProjectId, stored_path, validate_text};

const MAX_DRAFTS: usize = 32;
const MAX_ENTRIES: usize = 128;
// JSON может экранировать один байт шестью байтами; хранится два снимка.
const MAX_DRAFT_BYTES: usize = (12 * MAX_FILE_BYTES) as usize + 64 * 1024;
const MAX_STORAGE_BYTES: u64 = 64 * 1024 * 1024;
const LOCK: &str = "recovery.lock";
const VERSION: u32 = 1;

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

#[derive(Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredDraft {
    version: u32,
    identity: Identity,
    baseline: String,
    text: String,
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
        let Some(draft) = storage.read_matching(&identity, &name)? else {
            return Ok(None);
        };
        if disk == Some(draft.text.as_str()) {
            project.save_text(id, &draft.text, &draft.text)?;
            storage.remove(&name, &draft)?;
            return Ok(None);
        }
        Ok(Some(RecoveryDraft {
            baseline: draft.baseline,
            text: draft.text,
        }))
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
        validate_text(baseline)?;
        validate_text(text)?;
        let identity = Identity::new(project, id)?;
        let storage = self
            .locked_storage(project, true)?
            .ok_or(ProjectError::StorageUnavailable)?;
        let name = identity.name()?;
        let existing = storage.read_matching(&identity, &name)?;
        if let Some(old) = &existing {
            if old.baseline != baseline {
                return Err(ProjectError::RecoveryConflict);
            }
            if old.text == text {
                // На случай сбоя синхронизации после уже видимой записи.
                storage.sync(&name, old)?;
                return Ok(());
            }
            if previous != Some(old.text.as_str()) {
                return Err(ProjectError::RecoveryConflict);
            }
        }
        let stored = StoredDraft {
            version: VERSION,
            identity,
            baseline: baseline.into(),
            text: text.into(),
        };
        let bytes = local_metadata::encode_json(&stored, MAX_DRAFT_BYTES).map_err(|error| {
            if error.kind() == io::ErrorKind::FileTooLarge {
                ProjectError::RecoveryLimit
            } else {
                error.into()
            }
        })?;
        storage.replace(&name, &bytes, existing.as_ref())
    }

    /// Метаданные проверенной записи v1; не удаляем и не синхронизируем её
    /// с серверным файлом при одном лишь определении формата вкладки.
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
            .map(|draft| (draft.baseline.len(), draft.text.len())))
    }

    /// Прежний приватный JSON-журнал ограничен обычными снимками. Без
    /// безопасной записи и восстановления v2 полный режим недоступен.
    pub fn check_full_edit_capacity(
        &self,
        _: &Project,
        _: &ProjectFileId,
        _: usize,
        _: usize,
    ) -> Result<(), ProjectError> {
        Err(ProjectError::SaveUnsupported)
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
        validate_text(baseline)?;
        validate_text(text)?;
        let identity = Identity::new(project, id)?;
        let storage = self
            .locked_storage(project, false)?
            .ok_or(ProjectError::RecoveryConflict)?;
        let name = identity.name()?;
        let draft = storage
            .read_matching(&identity, &name)?
            .ok_or(ProjectError::RecoveryConflict)?;
        if draft.baseline != baseline || draft.text != text {
            return Err(ProjectError::RecoveryConflict);
        }
        // Идемпотентный повтор, если предыдущее сохранение уже выполнило
        // rename, но не удалило черновик. Ничего не переписываем без сверки.
        let expected = if project.read_text(id).is_ok_and(|current| current == text) {
            text
        } else {
            baseline
        };
        project.save_text(id, expected, text)?;
        storage.remove(&name, &draft)
    }

    fn locked_storage(
        &self,
        project: &Project,
        create: bool,
    ) -> Result<Option<LockedStorage>, ProjectError> {
        if !self.storage.is_absolute() {
            return Err(ProjectError::StorageUnavailable);
        }
        // Canonical root paths plus the pinned identities below also cover
        // Windows case-insensitivity and long/short name aliases.
        if project
            .roots()
            .iter()
            .any(|root| overlaps(&self.storage, root.path()))
        {
            return Err(ProjectError::RootOverlapsStorage);
        }
        let owner = PrivateOwner::current()?;
        let Some(dir) = open_storage(&self.storage, project, create, &owner)? else {
            return Ok(None);
        };
        owner
            .check(dir.handle())
            .map_err(|_| ProjectError::StorageUnavailable)?;
        // Exclusive sharing, in addition to the file lock, so the lock entry
        // cannot be replaced by another process while journal operations run.
        let lock = match dir.open_file(
            OsStr::new(LOCK),
            FileOptions::new().read(true).write(true).share_mode(0),
        ) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match dir.open_file_flags(
                    OsStr::new(LOCK),
                    FileOptions::new()
                        .read(true)
                        .write(true)
                        .share_mode(0)
                        .create_new(true),
                    FILE_FLAG_WRITE_THROUGH,
                ) {
                    Ok(file) => file,
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => dir
                        .open_file(
                            OsStr::new(LOCK),
                            FileOptions::new().read(true).write(true).share_mode(0),
                        )
                        .map_err(lock_error)?,
                    Err(error) => return Err(lock_error(error)),
                }
            }
            Err(error) => return Err(lock_error(error)),
        };
        check_private_file(&owner, &lock)?;
        lock.try_lock()
            .map_err(|_| ProjectError::RecoveryConflict)?;
        Ok(Some(LockedStorage {
            dir,
            owner,
            _lock: lock,
        }))
    }
}

fn lock_error(error: io::Error) -> ProjectError {
    if matches!(error.raw_os_error(), Some(32 | 33)) {
        ProjectError::RecoveryConflict
    } else {
        error.into()
    }
}

fn comparable_path(path: &Path) -> Vec<String> {
    use std::path::Prefix;
    path.components()
        .map(|component| match component {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                    format!("{}:", char::from(letter).to_ascii_uppercase())
                }
                _ => prefix.as_os_str().to_string_lossy().to_uppercase(),
            },
            _ => component.as_os_str().to_string_lossy().to_uppercase(),
        })
        .collect()
}
fn overlaps(a: &Path, b: &Path) -> bool {
    let a = comparable_path(a);
    let b = comparable_path(b);
    a.starts_with(&b) || b.starts_with(&a)
}

/// Pin every ancestor before creating anything; compare the canonical path of
/// each opened component with the registered project roots. Only the final
/// recovery directory receives private inheritable ACLs at creation.
fn open_storage(
    path: &Path,
    project: &Project,
    create: bool,
    owner: &PrivateOwner,
) -> Result<Option<PinnedDir>, ProjectError> {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(ProjectError::StorageUnavailable);
    };
    let Some(Component::RootDir) = parts.next() else {
        return Err(ProjectError::StorageUnavailable);
    };
    let mut drive = PathBuf::from(prefix.as_os_str());
    drive.push(r"\");
    let mut dir = PinnedDir::open(&drive)?;
    let mut project_roots = Vec::new();
    for root in project.roots() {
        // Missing server roots can still have recoverable drafts. Registered
        // paths are canonical; if a root exists, compare its pinned identity.
        match PinnedDir::open(root.path()) {
            Ok(pinned) => project_roots.push((
                fs::canonicalize(pinned.path())?,
                file_identity(pinned.handle())?,
                pinned,
            )),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::NotADirectory
                        | io::ErrorKind::PermissionDenied
                        | io::ErrorKind::InvalidInput
                ) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let mut parts = parts.peekable();
    if parts.peek().is_none() {
        return Err(ProjectError::StorageUnavailable);
    }
    loop {
        let canonical = fs::canonicalize(dir.path())?;
        let identity = file_identity(dir.handle())?;
        for (root, id, _) in &project_roots {
            if dir.contains_identity(id)?
                || comparable_path(&canonical).starts_with(&comparable_path(root))
            {
                return Err(ProjectError::RootOverlapsStorage);
            }
        }
        if parts.peek().is_none() {
            for (root, _, pinned) in &project_roots {
                if pinned.contains_identity(&identity)? || overlaps(&canonical, root) {
                    return Err(ProjectError::RootOverlapsStorage);
                }
            }
            return Ok(Some(dir));
        }
        let Some(part) = parts.next() else {
            return Err(ProjectError::StorageUnavailable);
        };
        let Component::Normal(name) = part else {
            return Err(ProjectError::StorageUnavailable);
        };
        if !valid_name(name) {
            return Err(ProjectError::StorageUnavailable);
        }
        let final_component = parts.peek().is_none();
        let prospective = canonical.join(name);
        if project.roots().iter().any(|root| {
            let root = comparable_path(root.path());
            let next = comparable_path(&prospective);
            next.starts_with(&root) || final_component && root.starts_with(&next)
        }) {
            return Err(ProjectError::RootOverlapsStorage);
        }
        dir = match dir.child(name) {
            Ok(child) => child,
            Err(error) if error.kind() == io::ErrorKind::NotFound && create => {
                if final_component {
                    match owner.create_directory(&dir, name) {
                        Ok(child) => child,
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                            dir.child(name)?
                        }
                        Err(error) => return Err(error.into()),
                    }
                } else {
                    match dir.create_child(name) {
                        Ok(child) => child,
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                            dir.child(name)?
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
    }
}

fn check_private_file(owner: &PrivateOwner, file: &File) -> Result<(), ProjectError> {
    check_shape(file).map_err(|error| match error {
        ProjectError::SaveUnsupported => ProjectError::InvalidMetadata,
        error => error,
    })?;
    owner.check(file).map_err(|_| ProjectError::InvalidMetadata)
}

struct LockedStorage {
    dir: PinnedDir,
    owner: PrivateOwner,
    _lock: File,
}

impl LockedStorage {
    fn open_read(&self, name: &OsStr) -> io::Result<File> {
        self.dir.open_file(
            name,
            FileOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE),
        )
    }

    fn entries(&self) -> Result<Vec<(OsString, u64)>, ProjectError> {
        let mut entries = Vec::new();
        let mut total = 0u64;
        let mut draft_count = 0;
        // PinnedDir holds all directory handles throughout enumeration; every
        // entry is opened individually without following reparse points.
        for entry in fs::read_dir(self.dir.path())? {
            let name = entry?.file_name();
            if name == LOCK {
                continue;
            }
            let file = self.open_read(&name)?;
            check_private_file(&self.owner, &file)?;
            let size = file.metadata()?.len();
            total = total.saturating_add(size);
            if name.to_str().is_some_and(|name| name.ends_with(".draft")) {
                draft_count += 1;
            }
            if entries.len() == MAX_ENTRIES || draft_count > MAX_DRAFTS || total > MAX_STORAGE_BYTES
            {
                return Err(ProjectError::RecoveryLimit);
            }
            entries.push((name, size));
        }
        Ok(entries)
    }

    fn read_matching(
        &self,
        identity: &Identity,
        name: &OsStr,
    ) -> Result<Option<StoredDraft>, ProjectError> {
        let draft = self.read(name)?;
        if draft
            .as_ref()
            .is_some_and(|draft| draft.identity != *identity)
        {
            return Err(ProjectError::RecoveryConflict);
        }
        Ok(draft)
    }

    fn read(&self, name: &OsStr) -> Result<Option<StoredDraft>, ProjectError> {
        let file = match self.open_read(name) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        self.read_open(&file, name).map(Some)
    }

    fn read_open(&self, file: &File, name: &OsStr) -> Result<StoredDraft, ProjectError> {
        check_private_file(&self.owner, file)?;
        if file.metadata()?.len() > MAX_DRAFT_BYTES as u64 {
            return Err(ProjectError::RecoveryLimit);
        }
        let mut bytes = Vec::new();
        file.take(MAX_DRAFT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_DRAFT_BYTES {
            return Err(ProjectError::RecoveryLimit);
        }
        let draft: StoredDraft =
            serde_json::from_slice(&bytes).map_err(|_| ProjectError::InvalidMetadata)?;
        if draft.version != VERSION
            || draft.identity.name()? != name
            || !draft.identity.root.is_absolute()
            || !crate::project_files::safe_open::valid_relative_path(
                draft.identity.file.relative_path(),
            )
        {
            return Err(ProjectError::InvalidMetadata);
        }
        validate_text(&draft.baseline)?;
        validate_text(&draft.text)?;
        Ok(draft)
    }

    fn replace(
        &self,
        name: &OsStr,
        bytes: &[u8],
        expected: Option<&StoredDraft>,
    ) -> Result<(), ProjectError> {
        let entries = self.entries()?;
        let entry_limit = entries.len() == MAX_ENTRIES;
        let mut count = 0;
        let mut size = bytes.len() as u64;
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
        if exists != expected.is_some() {
            return Err(ProjectError::RecoveryConflict);
        }
        let original = if let Some(expected) = expected {
            let file = self.open_read(name)?;
            if &self.read_open(&file, name)? != expected {
                return Err(ProjectError::RecoveryConflict);
            }
            Some(file)
        } else {
            None
        };
        let mut temp = TemporaryFile::create(&self.dir)?;
        // No draft bytes are written until inherited access has been validated.
        check_private_file(&self.owner, &temp.file)?;
        temp.file.write_all(bytes)?;
        temp.seal()?;
        check_private_file(&self.owner, &temp.file)?;
        if let Some(original) = &original {
            let current = self.dir.open_file(
                name,
                FileOptions::new()
                    .access_mode(FILE_READ_ATTRIBUTES)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE),
            )?;
            if file_identity(&current)? != file_identity(original)? {
                return Err(ProjectError::RecoveryConflict);
            }
        }
        temp.publish(&self.dir, name, exists)?;
        Ok(())
    }

    fn sync(&self, name: &OsStr, expected: &StoredDraft) -> Result<(), ProjectError> {
        let file = self.dir.open_file_flags(
            name,
            FileOptions::new().read(true).write(true).share_mode(0),
            FILE_FLAG_WRITE_THROUGH,
        )?;
        if &self.read_open(&file, name)? != expected {
            return Err(ProjectError::RecoveryConflict);
        }
        file.sync_all()?;
        Ok(())
    }

    fn remove(&self, name: &OsStr, expected: &StoredDraft) -> Result<(), ProjectError> {
        let file = self.dir.open_file(
            name,
            FileOptions::new()
                .read(true)
                .write(true)
                .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
                .share_mode(0),
        )?;
        if &self.read_open(&file, name)? != expected {
            return Err(ProjectError::RecoveryConflict);
        }
        // The original was already published and flushed. Removing by handle
        // cannot delete a substituted file or follow a reparse point.
        remove_file(&file)?;
        Ok(())
    }
}
