//! Явная загрузка локальной среды Java по официальным каталогам.
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::projects::JavaCandidate;

mod cache;
mod catalog;
mod install;
mod transfer;
pub(crate) use cache::{LOCK as CACHE_LOCK, owned_cache_name};
pub(crate) use catalog::{cache_storage_platform, install_base as managed_install_base};
pub(crate) const CACHE_TOTAL_LIMIT: u64 = (cache::MAX_JRE_ENTRIES as u64 + 1)
    * (catalog::FEED_LIMIT + cache::HEADER_BYTES as u64)
    + catalog::INFO_LIMIT
    + cache::HEADER_BYTES as u64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JavaKind {
    Jdk,
    Jre,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveFormat {
    TarGz,
    Zip,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JavaDownloadError {
    Cancelled,
    Network,
    Dns,
    Timeout,
    Connection,
    Tls,
    Http,
    Server,
    RateLimited,
    UnsafeResponse,
    Catalog,
    Integrity,
    Unsupported,
    Limit,
    Storage,
    Destination,
    Archive,
    Java,
}

impl JavaDownloadError {
    pub fn is_transient(self) -> bool {
        matches!(
            self,
            Self::Network
                | Self::Dns
                | Self::Timeout
                | Self::Connection
                | Self::Server
                | Self::RateLimited
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JavaCatalogFreshness {
    Live,
    Cached,
    /// Проверенный, но просроченный снимок до получения свежего результата.
    Expired,
    Stale(JavaDownloadError),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JavaProgressStage {
    Catalog,
    Download,
    Verify,
    Extract,
    Publish,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JavaProgress {
    pub stage: JavaProgressStage,
    pub bytes: u64,
    pub total: Option<u64>,
}

impl JavaProgress {
    pub fn stage(stage: JavaProgressStage) -> Self {
        Self {
            stage,
            bytes: 0,
            total: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JavaPackage {
    pub kind: JavaKind,
    pub vendor: String,
    pub version: String,
    pub label: String,
    pub url: String,
    pub format: ArchiveFormat,
    pub archive_size: u64,
    pub unpacked_size: Option<u64>,
    pub sha256: [u8; 32],
    pub install_folder: String,
    pub package_root_prefix: Option<String>,
    pub package_to_java_home_prefix: Option<String>,
    pub unpack_prefix_filter: Option<String>,
    pub feature: u32,
    pub preview: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JavaVersionGroup {
    pub feature: u32,
    pub current: Vec<usize>,
    pub other: Vec<usize>,
    pub default: Option<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JavaCatalog {
    pub kind: JavaKind,
    pub freshness: JavaCatalogFreshness,
    /// true также для подтверждённого пустого списка. false означает,
    /// что пока доступны только версии JRE, а не их пакеты.
    pub packages_complete: bool,
    pub packages: Vec<JavaPackage>,
    pub features: Vec<u32>,
    pub default_feature: Option<u32>,
    pub default_package: Option<usize>,
    pub install_base: Option<PathBuf>,
    occupied: Vec<String>,
    pub groups: Vec<JavaVersionGroup>,
}

impl JavaCatalog {
    pub fn group(&self, feature: u32) -> Option<&JavaVersionGroup> {
        self.groups.iter().find(|group| group.feature == feature)
    }

    /// Синтетический снимок для тестов моделей других crates без доступа к сети.
    #[cfg(feature = "test-support")]
    pub fn test_snapshot(
        kind: JavaKind,
        freshness: JavaCatalogFreshness,
        packages_complete: bool,
        packages: Vec<JavaPackage>,
        features: Vec<u32>,
        default_feature: Option<u32>,
        install_base: Option<PathBuf>,
    ) -> Self {
        let default_package = packages
            .iter()
            .position(|package| Some(package.feature) == default_feature);
        let recommended: Vec<_> = default_package.into_iter().collect();
        Self {
            kind,
            freshness,
            packages_complete,
            groups: catalog::groups(&packages, &features, &recommended),
            packages,
            features,
            default_feature,
            default_package,
            install_base,
            occupied: Vec::new(),
        }
    }

    /// Суффикс как у IDEA, по одному снимку имён с рабочего потока, без I/O в интерфейсе.
    /// Само сохранение повторно проверяет назначение и никогда не заменяет существующее.
    pub fn suggested_path(&self, package: &JavaPackage) -> Option<PathBuf> {
        let base = self.install_base.as_ref()?;
        let folder = &package.install_folder;
        let available = |name: &str| {
            !self.occupied.iter().any(|entry| {
                if cfg!(windows) {
                    entry.eq_ignore_ascii_case(name)
                } else {
                    entry == name
                }
            })
        };
        if available(folder) {
            return Some(base.join(folder));
        }
        (1..=256).find_map(|suffix| {
            let name = format!("{folder}-{suffix}");
            available(&name).then(|| base.join(name))
        })
    }
}

use install::{MAX_ARCHIVE_BYTES as MAX_ARCHIVE, MAX_UNPACKED_BYTES as MAX_UNPACKED};

fn check_cancel(cancel: &AtomicBool) -> Result<(), JavaDownloadError> {
    if cancel.load(Ordering::Relaxed) {
        Err(JavaDownloadError::Cancelled)
    } else {
        Ok(())
    }
}

/// Немедленный проверенный локальный снимок: без сети и записи кэша.
/// Возвращает None при отсутствии пригодных байтов. Для JRE доступен
/// частичный список версий с packages_complete=false, если пакеты
/// выбранной версии ещё не кэшированы.
pub fn read_cached_java_catalog(
    kind: JavaKind,
    feature: Option<u32>,
    cancel: &Arc<AtomicBool>,
) -> Result<Option<JavaCatalog>, JavaDownloadError> {
    catalog::read_cached(kind, feature, cancel)
}

/// Одно сетевое обращение к каталогу JDK либо ленивый каталог JRE выбранной версии.
pub fn load_java_catalog(
    kind: JavaKind,
    feature: Option<u32>,
    cancel: &Arc<AtomicBool>,
) -> Result<JavaCatalog, JavaDownloadError> {
    load_java_catalog_with_policy(kind, feature, false, cancel)
}

/// Повтор по явной команде игнорирует свежий снимок, но может сохранить
/// последний проверенный результат при временной недоступности сервера.
pub fn load_java_catalog_with_policy(
    kind: JavaKind,
    feature: Option<u32>,
    force: bool,
    cancel: &Arc<AtomicBool>,
) -> Result<JavaCatalog, JavaDownloadError> {
    catalog::load(kind, feature, force, cancel)
}

/// Только явная команда пользователя. Размер и SHA-256 проверяет установщик
/// непосредственно на поступающем потоке до извлечения архивных записей.
pub fn download_java(
    package: &JavaPackage,
    destination: &Path,
    server_root: &Path,
    protected_roots: &[PathBuf],
    cancel: &Arc<AtomicBool>,
    report: &dyn Fn(JavaProgress),
) -> Result<JavaCandidate, JavaDownloadError> {
    check_cancel(cancel)?;
    if package.archive_size == 0
        || package.archive_size > MAX_ARCHIVE
        || package
            .unpacked_size
            .is_some_and(|size| size == 0 || size > MAX_UNPACKED)
    {
        return Err(JavaDownloadError::Limit);
    }
    if !transfer::valid_archive_url(&package.url) {
        return Err(JavaDownloadError::Catalog);
    }
    let transfer = transfer::Transfer::new(cancel, transfer::ARCHIVE_TIME);
    install::install(
        package,
        destination,
        server_root,
        protected_roots,
        cancel,
        report,
        |writer: &mut dyn Write| transfer.archive(package, writer),
    )
}
