//! Только собственные воспроизводимые записи глобальных кэшей приложения.
//! Снимок размера не читает содержимое; явная очистка принимает точный план.
use std::{
    fmt,
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    java_download, local_metadata,
    local_metadata::private_cache::{open_directory, verify_private_file},
    minecraft_fonts,
    project_files::{file_identity::FileIdentity, safe_open},
    projects::{self, artifact_stamp::FileStamp},
    resource_browser, user_paths,
};

mod anchor;
use anchor::Anchor;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CacheKind {
    MinecraftSounds,
    MinecraftMetadata,
    MinecraftFonts,
    JavaCatalog,
    LogDurations,
}

impl CacheKind {
    pub const ALL: [Self; 5] = [
        Self::MinecraftSounds,
        Self::MinecraftMetadata,
        Self::MinecraftFonts,
        Self::JavaCatalog,
        Self::LogDurations,
    ];
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum StorageDataKind {
    Session,
    ProjectRegistry,
    Extensions,
    Recovery,
    Diagnostics,
    ManagedJava,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheStatus {
    Ready,
    Missing,
    Busy,
    Incomplete,
    Unsafe,
    Unavailable,
    NotMeasured,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheStorageError {
    Cancelled,
    Unavailable,
    Busy,
    Unsafe,
    Changed,
    Limit,
    Storage,
}

impl fmt::Display for CacheStorageError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Cancelled => "Операция отменена",
            Self::Unavailable => "Хранилище недоступно",
            Self::Busy => "Кэш используется другой операцией",
            Self::Unsafe => "Непроверенная запись или путь кэша",
            Self::Changed => "Кэш изменился после подтверждения",
            Self::Limit => "Превышена граница инвентаризации",
            Self::Storage => "Не удалось выполнить операцию с хранилищем",
        })
    }
}
impl std::error::Error for CacheStorageError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CacheCategory {
    pub kind: CacheKind,
    pub path: PathBuf,
    /// При Incomplete/Unsafe это только найденная проверенная часть.
    pub bytes: u64,
    pub files: u32,
    pub status: CacheStatus,
    /// Для звуков и их метаданных это один общий лимит, не два отдельных.
    pub limit_bytes: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StorageDataEntry {
    pub kind: StorageDataKind,
    pub path: PathBuf,
    pub bytes: Option<u64>,
    pub files: Option<u32>,
    pub status: CacheStatus,
}

#[derive(Clone, Debug)]
pub struct CacheInventory {
    pub categories: Vec<CacheCategory>,
    pub data: Vec<StorageDataEntry>,
    // Не доверяем публично доступным сводкам при подготовке удаления.
    confirmed: Vec<ConfirmedCategory>,
}

impl CacheInventory {
    pub fn clear_plan(&self, kind: Option<CacheKind>) -> Option<CacheClearPlan> {
        let selected: Vec<_> = self
            .confirmed
            .iter()
            .filter(|category| {
                kind.is_none_or(|kind| category.summary.kind == kind) && !category.files.is_empty()
            })
            .cloned()
            .collect();
        if selected.is_empty() {
            return None;
        }
        let categories = selected
            .iter()
            .map(|category| category.summary.clone())
            .collect();
        let bytes = selected
            .iter()
            .try_fold(0u64, |sum, entry| sum.checked_add(entry.summary.bytes))?;
        let files = selected
            .iter()
            .try_fold(0u32, |sum, entry| sum.checked_add(entry.summary.files))?;
        Some(CacheClearPlan {
            categories,
            selected,
            bytes,
            files,
        })
    }
}

#[derive(Clone, Debug)]
pub struct CacheClearPlan {
    categories: Vec<CacheCategory>,
    selected: Vec<ConfirmedCategory>,
    bytes: u64,
    files: u32,
}

impl CacheClearPlan {
    pub fn categories(&self) -> &[CacheCategory] {
        &self.categories
    }
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
    pub fn files(&self) -> u32 {
        self.files
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CacheClearReport {
    pub removed_files: u32,
    pub removed_bytes: u64,
    pub remaining_files: u32,
    pub remaining_bytes: u64,
    pub error: Option<CacheStorageError>,
    pub failed_kind: Option<CacheKind>,
}

impl CacheClearReport {
    pub fn complete(&self) -> bool {
        self.error.is_none() && self.remaining_files == 0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ConfirmedFile {
    name: String,
    stamp: FileStamp,
}

#[derive(Clone, Debug)]
struct ConfirmedCategory {
    summary: CacheCategory,
    root_id: FileIdentity,
    files: Arc<[ConfirmedFile]>,
}

#[derive(Clone, Debug)]
pub struct CacheStorage {
    data: PathBuf,
    preferences: Option<PathBuf>,
    managed_java: Option<PathBuf>,
    platform: Option<String>,
}

struct Spec {
    parts: Vec<String>,
    locks: &'static [&'static str],
    entries: usize,
    bytes: u64,
}

impl Spec {
    fn path(&self, base: &Path) -> PathBuf {
        let mut path = base.to_owned();
        path.extend(&self.parts);
        path
    }
}

impl CacheStorage {
    /// Только локальные пути ОС, не создаёт каталоги и не выполняет сеть.
    pub fn local() -> Option<Self> {
        Some(Self::new(
            user_paths::data_local_dir()?,
            user_paths::preference_dir(),
            java_download::managed_install_base(),
        ))
    }

    /// Явные корни для изолированных профилей и синтетических проверок.
    pub fn new(data: PathBuf, preferences: Option<PathBuf>, managed_java: Option<PathBuf>) -> Self {
        Self {
            data,
            preferences,
            managed_java,
            platform: java_download::cache_storage_platform(),
        }
    }

    fn spec(&self, kind: CacheKind) -> Option<Spec> {
        let (folder, locks, entries, bytes): (&str, &[&str], usize, u64) = match kind {
            CacheKind::MinecraftSounds | CacheKind::MinecraftMetadata => (
                "minecraft-sounds",
                &[resource_browser::PLAN_LOCK, resource_browser::CACHE_LOCK],
                resource_browser::CACHE_ENTRIES + 64,
                resource_browser::CACHE_LIMIT,
            ),
            CacheKind::MinecraftFonts => (
                "minecraft-fonts",
                &[minecraft_fonts::CACHE_LOCK],
                minecraft_fonts::CACHE_ENTRY_LIMIT + 8,
                minecraft_fonts::CACHE_TOTAL_LIMIT,
            ),
            CacheKind::JavaCatalog => (
                "java-catalog-v1",
                &[java_download::CACHE_LOCK],
                128,
                java_download::CACHE_TOTAL_LIMIT,
            ),
            CacheKind::LogDurations => (
                "projects",
                &[projects::DURATION_CACHE_LOCK],
                1,
                projects::DURATION_CACHE_LIMIT as u64,
            ),
        };
        let mut parts = vec!["msstudio".to_owned(), folder.to_owned()];
        if kind == CacheKind::JavaCatalog {
            parts.push(self.platform.clone()?);
        }
        Some(Spec {
            parts,
            locks,
            entries,
            bytes,
        })
    }

    pub fn inspect(&self, cancel: &AtomicBool) -> Result<CacheInventory, CacheStorageError> {
        let mut categories = Vec::new();
        let mut confirmed = Vec::new();
        for kind in CacheKind::ALL {
            check_cancel(cancel)?;
            let Some(spec) = self.spec(kind) else {
                categories.push(CacheCategory {
                    kind,
                    path: self.data.join("msstudio/java-catalog-v1"),
                    bytes: 0,
                    files: 0,
                    status: CacheStatus::Unavailable,
                    limit_bytes: None,
                });
                continue;
            };
            let mut summary = CacheCategory {
                kind,
                path: spec.path(&self.data),
                bytes: 0,
                files: 0,
                status: CacheStatus::Ready,
                limit_bytes: Some(spec.bytes),
            };
            match open_anchor(&self.data, &spec.parts) {
                Ok(Some(anchor)) => match lock_set(&anchor, &spec, false) {
                    Ok(_locks) => {
                        let (status, files) = scan(&anchor, kind, spec.entries, cancel)?;
                        summary.status = status;
                        summary.files = files.len() as u32;
                        summary.bytes = files
                            .iter()
                            .try_fold(0u64, |sum, file| sum.checked_add(file.stamp.len()))
                            .ok_or(CacheStorageError::Limit)?;
                        if status == CacheStatus::Ready {
                            confirmed.push(ConfirmedCategory {
                                summary: summary.clone(),
                                root_id: anchor.identity(),
                                files: files.into(),
                            });
                        }
                    }
                    Err(error) => summary.status = status_for(error),
                },
                Ok(None) => summary.status = CacheStatus::Missing,
                Err(error) => summary.status = status_for(error),
            }
            categories.push(summary);
        }
        check_cancel(cancel)?;
        let data = self.inspect_data(cancel)?;
        Ok(CacheInventory {
            categories,
            data,
            confirmed,
        })
    }

    fn inspect_data(
        &self,
        cancel: &AtomicBool,
    ) -> Result<Vec<StorageDataEntry>, CacheStorageError> {
        let mut data = Vec::new();
        data.push(measure_data_file(
            StorageDataKind::ProjectRegistry,
            &self.data,
            &["msstudio", "projects"],
            "projects.json",
        ));
        if let Some(base) = &self.preferences {
            data.push(measure_data_file(
                StorageDataKind::Session,
                base,
                &["msstudio"],
                "session.json",
            ));
            data.push(measure_data_file(
                StorageDataKind::Diagnostics,
                base,
                &["msstudio", "logs"],
                "msstudio.log",
            ));
            data.push(path_only(
                StorageDataKind::Extensions,
                base.join("msstudio/extensions"),
            ));
            data.push(path_only(
                StorageDataKind::Recovery,
                base.join("msstudio/recovery"),
            ));
        }
        if let Some(path) = &self.managed_java {
            data.push(path_only(StorageDataKind::ManagedJava, path.clone()));
        }
        check_cancel(cancel)?;
        Ok(data)
    }

    /// Операция выполняется только по ранее показанному/подтверждённому
    /// снимку. Вызывающая сторона предварительно завершает свои загрузки.
    /// Другой экземпляр может заново создать кэш после окончания очистки.
    pub fn clear(&self, plan: &CacheClearPlan, cancel: &AtomicBool) -> CacheClearReport {
        let mut report = CacheClearReport {
            removed_files: 0,
            removed_bytes: 0,
            remaining_files: plan.files(),
            remaining_bytes: plan.bytes(),
            error: None,
            failed_kind: None,
        };
        let mut first = 0;
        while first < plan.selected.len() {
            let current = &plan.selected[first];
            let mut end = first + 1;
            // Два вида Minecraft-данных имеют тот же каталог и общий lock.
            while end < plan.selected.len()
                && plan.selected[end].summary.path == current.summary.path
            {
                end += 1;
            }
            if let Err((kind, error)) =
                self.clear_group(&plan.selected[first..end], cancel, &mut report)
            {
                report.error = Some(error);
                report.failed_kind = Some(kind);
                break;
            }
            first = end;
        }
        report
    }

    fn clear_group(
        &self,
        group: &[ConfirmedCategory],
        cancel: &AtomicBool,
        report: &mut CacheClearReport,
    ) -> Result<(), (CacheKind, CacheStorageError)> {
        let first = &group[0];
        let kind = first.summary.kind;
        let failed = |error| (kind, error);
        check_cancel(cancel).map_err(failed)?;
        let spec = self
            .spec(kind)
            .ok_or((kind, CacheStorageError::Unavailable))?;
        if spec.path(&self.data) != first.summary.path {
            return Err((kind, CacheStorageError::Changed));
        }
        let anchor = open_anchor(&self.data, &spec.parts)
            .map_err(failed)?
            .ok_or((kind, CacheStorageError::Changed))?;
        let _locks = lock_set(&anchor, &spec, true).map_err(failed)?;
        // Вся группа проверяется до первого unlink: добавившийся файл,
        // подмена каталога или размера требуют нового подтверждения.
        for category in group {
            let kind = category.summary.kind;
            if anchor.identity() != category.root_id || category.summary.path != first.summary.path
            {
                return Err((kind, CacheStorageError::Changed));
            }
            let (status, files) =
                scan(&anchor, kind, spec.entries, cancel).map_err(|error| (kind, error))?;
            if status != CacheStatus::Ready || files.as_slice() != category.files.as_ref() {
                return Err((
                    kind,
                    if status == CacheStatus::Unsafe {
                        CacheStorageError::Unsafe
                    } else {
                        CacheStorageError::Changed
                    },
                ));
            }
        }
        for category in group {
            let kind = category.summary.kind;
            for file in category.files.iter() {
                check_cancel(cancel).map_err(|error| (kind, error))?;
                anchor.remove(&file.name, &file.stamp).map_err(|error| {
                    (
                        kind,
                        match error.kind() {
                            io::ErrorKind::NotFound | io::ErrorKind::InvalidData => {
                                CacheStorageError::Changed
                            }
                            _ => io_failure(&error),
                        },
                    )
                })?;
                report.removed_files += 1;
                report.removed_bytes += file.stamp.len();
                report.remaining_files -= 1;
                report.remaining_bytes -= file.stamp.len();
            }
        }
        Ok(())
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), CacheStorageError> {
    if cancel.load(Ordering::Acquire) {
        Err(CacheStorageError::Cancelled)
    } else {
        Ok(())
    }
}

fn io_failure(error: &io::Error) -> CacheStorageError {
    if error.get_ref().is_some_and(|source| {
        matches!(
            source.downcast_ref::<std::fs::TryLockError>(),
            Some(std::fs::TryLockError::WouldBlock)
        )
    }) {
        return CacheStorageError::Busy;
    }
    match error.kind() {
        io::ErrorKind::PermissionDenied
        | io::ErrorKind::InvalidInput
        | io::ErrorKind::InvalidData
        | io::ErrorKind::NotADirectory => CacheStorageError::Unsafe,
        io::ErrorKind::WouldBlock => CacheStorageError::Busy,
        io::ErrorKind::Unsupported => CacheStorageError::Unavailable,
        _ => CacheStorageError::Storage,
    }
}

fn status_for(error: CacheStorageError) -> CacheStatus {
    match error {
        CacheStorageError::Busy => CacheStatus::Busy,
        CacheStorageError::Unsafe | CacheStorageError::Changed => CacheStatus::Unsafe,
        CacheStorageError::Limit => CacheStatus::Incomplete,
        _ => CacheStatus::Unavailable,
    }
}

fn open_anchor(
    base: &Path,
    parts: &[impl AsRef<std::ffi::OsStr>],
) -> Result<Option<Anchor>, CacheStorageError> {
    let result = safe_open::resolve_root(base)
        .and_then(|base| open_directory(&base, parts.iter(), false))
        .and_then(Anchor::new);
    match result {
        Ok(anchor) => Ok(Some(anchor)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_failure(&error)),
    }
}

fn lock_set(anchor: &Anchor, spec: &Spec, write: bool) -> Result<Vec<File>, CacheStorageError> {
    let mut locks = Vec::new();
    for &name in spec.locks {
        if let Some(file) = local_metadata::try_cache_lock(anchor.path(), name, write)
            .map_err(|error| io_failure(&error))?
        {
            verify_private_file(&file).map_err(|error| io_failure(&error))?;
            locks.push(file);
        } else if write {
            return Err(CacheStorageError::Storage);
        }
    }
    anchor.revalidate().map_err(|error| io_failure(&error))?;
    Ok(locks)
}

#[derive(Clone, Copy)]
enum NameClass {
    Owned,
    Other,
    Unknown,
}

fn classify(kind: CacheKind, name: &str) -> NameClass {
    let known = match kind {
        CacheKind::MinecraftSounds => resource_browser::audio_cache_name(name),
        CacheKind::MinecraftMetadata => resource_browser::metadata_cache_name(name),
        CacheKind::MinecraftFonts => minecraft_fonts::owned_cache_name(name),
        CacheKind::JavaCatalog => java_download::owned_cache_name(name),
        CacheKind::LogDurations => name == projects::DURATION_CACHE_FILE,
    };
    if known {
        return NameClass::Owned;
    }
    let other = match kind {
        CacheKind::MinecraftSounds => {
            resource_browser::metadata_cache_name(name)
                || matches!(
                    name,
                    resource_browser::PLAN_LOCK | resource_browser::CACHE_LOCK
                )
        }
        CacheKind::MinecraftMetadata => {
            resource_browser::audio_cache_name(name)
                || resource_browser::staging_name(name)
                || matches!(
                    name,
                    resource_browser::PLAN_LOCK | resource_browser::CACHE_LOCK
                )
        }
        CacheKind::MinecraftFonts => name == minecraft_fonts::CACHE_LOCK,
        CacheKind::JavaCatalog => name == java_download::CACHE_LOCK,
        // Здесь также хранятся реестр проектов и прочие метаданные;
        // не сканируем и не классифицируем их вообще.
        CacheKind::LogDurations => true,
    };
    if other {
        NameClass::Other
    } else {
        NameClass::Unknown
    }
}

fn scan(
    anchor: &Anchor,
    kind: CacheKind,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<(CacheStatus, Vec<ConfirmedFile>), CacheStorageError> {
    let mut records = Vec::new();
    let mut status = CacheStatus::Ready;
    let mut record = |name: &str| match anchor.stamp(name) {
        Ok(stamp) => records.push(ConfirmedFile {
            name: name.to_owned(),
            stamp,
        }),
        Err(error)
            if error.kind() == io::ErrorKind::NotFound && kind == CacheKind::LogDurations => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if status == CacheStatus::Ready {
                status = CacheStatus::Incomplete;
            }
        }
        Err(_) => status = CacheStatus::Unsafe,
    };
    if kind == CacheKind::LogDurations {
        check_cancel(cancel)?;
        record(projects::DURATION_CACHE_FILE);
    } else {
        let mut count = 0usize;
        let mut unknown = false;
        let result = anchor.visit_names(|name| {
            if cancel.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            count += 1;
            if count > limit {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            match name.to_str().map(|name| (name, classify(kind, name))) {
                Some((name, NameClass::Owned)) => record(name),
                Some((_, NameClass::Other)) => {}
                _ => unknown = true,
            }
            Ok(())
        });
        match result {
            Ok(()) => {}
            Err(error)
                if error.kind() == io::ErrorKind::Interrupted && cancel.load(Ordering::Acquire) =>
            {
                return Err(CacheStorageError::Cancelled);
            }
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => unknown = true,
            Err(_) => status = CacheStatus::Unsafe,
        }
        if unknown && status == CacheStatus::Ready {
            status = CacheStatus::Incomplete;
        }
    }
    check_cancel(cancel)?;
    if anchor.revalidate().is_err() {
        status = CacheStatus::Unsafe;
    }
    records.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((status, records))
}

fn path_only(kind: StorageDataKind, path: PathBuf) -> StorageDataEntry {
    StorageDataEntry {
        kind,
        path,
        bytes: None,
        files: None,
        status: CacheStatus::NotMeasured,
    }
}

fn measure_data_file(
    kind: StorageDataKind,
    base: &Path,
    parts: &[&str],
    name: &str,
) -> StorageDataEntry {
    let path = parts
        .iter()
        .fold(base.to_owned(), |path, part| path.join(part))
        .join(name);
    let mut entry = StorageDataEntry {
        kind,
        path,
        bytes: None,
        files: None,
        status: CacheStatus::Unavailable,
    };
    match open_anchor(base, parts) {
        Ok(Some(anchor)) => match anchor.stamp(name) {
            Ok(stamp) => {
                entry.bytes = Some(stamp.len());
                entry.files = Some(1);
                entry.status = CacheStatus::Ready;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                entry.bytes = Some(0);
                entry.files = Some(0);
                entry.status = CacheStatus::Missing;
            }
            Err(error) => entry.status = status_for(io_failure(&error)),
        },
        Ok(None) => {
            entry.bytes = Some(0);
            entry.files = Some(0);
            entry.status = CacheStatus::Missing;
        }
        Err(error) => entry.status = status_for(error),
    }
    entry
}

#[cfg(test)]
mod tests;
