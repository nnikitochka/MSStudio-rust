//! Локальная инспекция сборки и переносимый кэш, независимо от UI.
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    application_log, local_metadata,
    project_files::{check_cancelled, registered_directory_files_cancellable, safe_open},
};

use super::{
    CoreDetection, ServerCore, ServerCoreKind,
    artifact_stamp::FileStamp,
    artifact_zip, server_core,
    server_plugins::{self, PluginFileState, PluginManifest},
};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod cache_io;
#[cfg(windows)]
#[path = "server_artifacts/cache_windows.rs"]
mod cache_io;
#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests;

pub(crate) const CACHE_DIR: &str = ".msstudio";

pub(crate) fn is_build_cache_name(name: &OsStr) -> bool {
    if cfg!(windows) {
        name.eq_ignore_ascii_case(CACHE_DIR)
    } else {
        name == CACHE_DIR
    }
}

const CACHE_FILE: &str = "artifacts.json";
const FORMAT_VERSION: u32 = 4; // v4 распознаёт декларацию версии старого Paperclip
const MAX_CACHE_BYTES: usize = 2 * 1024 * 1024;
const MAX_PLUGIN_BYTES: usize = 768 * 1024;
const MAX_PLUGIN_ENTRIES: usize = 4096;
const MAX_PLUGIN_JARS: usize = 512;
const MAX_PLUGIN_READ: u64 = 64 * 1024 * 1024;
const MAX_CORE_HASH_READ: u64 = 512 * 1024 * 1024;
const MAX_PLUGIN_HASH_READ: u64 = 1024 * 1024 * 1024;
const PLUGINS_DIR: &str = "plugins";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildArtifacts {
    core: CoreDetection,
    plugins: Vec<PluginJar>,
    plugins_complete: bool,
}

impl BuildArtifacts {
    pub fn incomplete() -> Self {
        Self {
            core: CoreDetection::Incomplete,
            plugins: Vec::new(),
            plugins_complete: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture(
        core: CoreDetection,
        plugins: Vec<PluginJar>,
        plugins_complete: bool,
    ) -> Self {
        Self {
            core,
            plugins,
            plugins_complete,
        }
    }

    pub fn core(&self) -> &CoreDetection {
        &self.core
    }

    pub fn plugins(&self) -> &[PluginJar] {
        &self.plugins
    }

    /// Отсутствие плагина при неполном сканировании не доказано.
    pub fn plugins_complete(&self) -> bool {
        self.plugins_complete
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PluginJar {
    pub relative_path: PathBuf,
    /// Суффикс файла, а не утверждение о загрузке плагина сервером.
    pub file_state: PluginFileState,
    pub manifests: Vec<PluginManifest>,
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cache {
    version: u32,
    core: CoreCache,
    plugins_complete: bool,
    plugin_jars: Vec<CachedPluginJar>,
}

#[derive(Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CoreCache {
    complete: bool,
    jars: Vec<CachedCoreJar>,
}

impl CoreCache {
    fn valid(&self) -> bool {
        self.jars.len() <= server_core::MAX_JARS
            && self.jars.iter().all(CachedCoreJar::valid)
            && self
                .jars
                .windows(2)
                .all(|pair| pair[0].file.relative < pair[1].file.relative)
    }

    fn detection(&self) -> CoreDetection {
        let mut cores = self.jars.iter().filter_map(|jar| jar.core.as_ref());
        match (cores.next(), cores.next()) {
            (Some(_), Some(_)) => CoreDetection::Ambiguous,
            _ if !self.complete => CoreDetection::Incomplete,
            (Some(core), None) => CoreDetection::Detected { core: core.clone() },
            (None, _) => CoreDetection::Unknown,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CachedCoreJar {
    file: FingerprintedJar,
    core: Option<ServerCore>,
}

impl CachedCoreJar {
    fn valid(&self) -> bool {
        self.file.valid()
            && self.file.relative.components().count() == 1
            && server_core::is_jar(&self.file.relative)
            && self
                .core
                .as_ref()
                .is_none_or(|core| core.jar == self.file.relative && core.valid())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FingerprintedJar {
    #[serde(with = "super::stored_path")]
    relative: PathBuf,
    sha256: String,
}

impl FingerprintedJar {
    fn valid(&self) -> bool {
        safe_open::valid_relative_path(&self.relative)
            && self.relative.as_os_str().len() <= 1024
            && self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CachedPluginJar {
    file: FingerprintedJar,
    manifests: Vec<PluginManifest>,
    complete: bool,
}

impl CachedPluginJar {
    fn weight(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.file.relative.as_os_str().len()
            + self.file.sha256.len()
            + self
                .manifests
                .iter()
                .map(PluginManifest::weight)
                .sum::<usize>()
    }

    fn valid(&self) -> bool {
        let path = &self.file.relative;
        self.file.valid()
            && path.components().count() == 2
            && path.starts_with(PLUGINS_DIR)
            && PluginFileState::from_path(path).is_some()
            && self.manifests.len() <= 4
            && self.manifests.iter().all(PluginManifest::valid)
            && self
                .manifests
                .windows(2)
                .all(|pair| pair[0].platform < pair[1].platform)
    }
}

impl Cache {
    fn valid(&self) -> bool {
        self.version == FORMAT_VERSION
            && self.core.valid()
            && self.plugin_jars.len() <= MAX_PLUGIN_JARS
            && self.plugin_jars.iter().all(CachedPluginJar::valid)
            && self
                .plugin_jars
                .windows(2)
                .all(|pair| pair[0].file.relative < pair[1].file.relative)
            && self
                .plugin_jars
                .iter()
                .map(CachedPluginJar::weight)
                .sum::<usize>()
                <= MAX_PLUGIN_BYTES
    }

    fn artifacts(self, root: &Path) -> BuildArtifacts {
        BuildArtifacts {
            core: self.core.detection().for_root(root),
            plugins: self
                .plugin_jars
                .into_iter()
                .filter_map(|jar| {
                    let file_state = PluginFileState::from_path(&jar.file.relative)?;
                    (!jar.manifests.is_empty()).then_some(PluginJar {
                        relative_path: jar.file.relative,
                        file_state,
                        manifests: jar.manifests,
                    })
                })
                .collect(),
            plugins_complete: self.plugins_complete,
        }
    }
}

#[derive(Deserialize)]
struct CacheFormat {
    version: u32,
}

fn decode(bytes: &[u8]) -> Option<Cache> {
    let mut cache: Cache = serde_json::from_slice(bytes).ok()?;
    if cache.version == 3 {
        cache.version = FORMAT_VERSION;
        if !cache.valid() {
            return None;
        }
        // Остальные JAR уже были распознаны теми же правилами: не заставляем
        // владельца большой сборки повторно разбирать каждый плагин.
        cache.core.jars.retain(|jar| {
            !jar.core
                .as_ref()
                .is_some_and(|c| c.kind == server_core::ServerCoreKind::Paperclip)
        });
        cache.version = 3;
        return Some(cache);
    }
    cache.valid().then_some(cache)
}

fn supported_for_write(bytes: &[u8]) -> bool {
    serde_json::from_slice::<CacheFormat>(bytes)
        .map_or(true, |format| format.version <= FORMAT_VERSION)
}

pub(super) fn refresh(root: &Path) -> BuildArtifacts {
    refresh_cancellable(root, &AtomicBool::new(false)).expect("inspection without cancellation")
}

/// Прерванная проверка не заменяет прежний переносимый кэш неполным снимком.
pub(super) fn refresh_cancellable(root: &Path, cancel: &AtomicBool) -> Option<BuildArtifacts> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let read = read_cache(root);
    let bytes = read.as_ref().ok().and_then(Option::as_deref);
    let old = bytes.and_then(decode);
    let cache = inspect(root, old.as_ref(), cancel);
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    // Метаданные можно использовать в памяти даже у readonly-сборки.
    // Ошибка доступа к предшественнику не разрешает затереть его.
    if Some(&cache) != old.as_ref()
        && read.is_ok()
        && bytes.is_none_or(supported_for_write)
        && let Ok(encoded) = local_metadata::encode_json(&cache, MAX_CACHE_BYTES)
    {
        let _ = write_cache(root, bytes, &encoded);
    }
    Some(cache.artifacts(root))
}

/// Общая запись в защищённом каталоге .msstudio. Имена задают только
/// внутренние владельцы кэша, не пути из содержимого проекта или индекса.
#[derive(Clone, Copy)]
pub(super) struct CacheSlot<'a> {
    pub(super) name: &'a str,
    pub(super) lock: &'static str,
    pub(super) limit: usize,
    pub(super) expected_root: Option<crate::project_files::file_identity::FileIdentity>,
}

const ARTIFACTS: CacheSlot<'static> = CacheSlot {
    name: CACHE_FILE,
    lock: "artifacts.lock",
    limit: MAX_CACHE_BYTES,
    expected_root: None,
};

fn read_cache(root: &Path) -> io::Result<Option<Vec<u8>>> {
    read_slot(root, ARTIFACTS)
}

fn write_cache(root: &Path, expected: Option<&[u8]>, bytes: &[u8]) -> io::Result<()> {
    write_slot(root, ARTIFACTS, expected, bytes).map(drop)
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(super) use cache_io::{read_slot, write_slot};

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(super) fn read_slot(_root: &Path, _slot: CacheSlot<'_>) -> io::Result<Option<Vec<u8>>> {
    Ok(None)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(super) fn write_slot(
    _root: &Path,
    _slot: CacheSlot<'_>,
    _expected: Option<&[u8]>,
    _bytes: &[u8],
) -> io::Result<Option<FileStamp>> {
    Err(io::ErrorKind::Unsupported.into())
}

#[derive(Debug, PartialEq)]
struct Candidate {
    relative: PathBuf,
    stamp: Option<FileStamp>,
}

impl Candidate {
    fn inspect<T>(
        &self,
        root: &Path,
        remaining: &mut u64,
        cancel: &AtomicBool,
        read_metadata: impl FnOnce(&File, FingerprintedJar) -> io::Result<T>,
    ) -> io::Result<T> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        let stamp = self.stamp.as_ref().ok_or_else(invalid)?;
        let mut file = safe_open::open_regular_file(root, &self.relative)?;
        if FileStamp::for_file(&file)? != *stamp {
            return Err(invalid());
        }
        let sha256 = fingerprint(&mut file, stamp.len(), remaining, cancel)?;
        if FileStamp::for_file(&file)? != *stamp {
            return Err(invalid());
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        file.rewind()?;
        let verified = read_metadata(
            &file,
            FingerprintedJar {
                relative: self.relative.clone(),
                sha256,
            },
        )?;
        let named = safe_open::open_regular_file(root, &self.relative)?;
        if FileStamp::for_file(&file)? != *stamp || FileStamp::for_file(&named)? != *stamp {
            return Err(invalid());
        }
        Ok(verified)
    }
}

fn fingerprint(
    file: &mut File,
    size: u64,
    remaining: &mut u64,
    cancel: &AtomicBool,
) -> io::Result<String> {
    if size > (*remaining).min(artifact_zip::MAX_JAR_SIZE) {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    // Резервируем бюджет целиком: ошибка после частичного чтения не позволит
    // переиспользовать этот лимит для следующих архивов.
    *remaining -= size;
    let mut buffer = [0; 32 * 1024];
    let mut length = size;
    let mut hasher = Sha256::new();
    while length > 0 {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        let count = length.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..count])?;
        hasher.update(&buffer[..count]);
        length -= count as u64;
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = hasher
        .finalize()
        .iter()
        .flat_map(|byte| [HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]])
        .map(char::from)
        .collect();
    Ok(digest)
}

fn listing(
    root: &Path,
    plugins: bool,
    cancelled: &impl Fn() -> bool,
) -> io::Result<Vec<Candidate>> {
    let paths = if plugins {
        registered_directory_files_cancellable(
            root,
            Some(PLUGINS_DIR.as_ref()),
            MAX_PLUGIN_ENTRIES,
            MAX_PLUGIN_JARS,
            |path| PluginFileState::from_path(path).is_some(),
            cancelled,
        )?
    } else {
        registered_directory_files_cancellable(
            root,
            None,
            server_core::MAX_ROOT_ENTRIES,
            server_core::MAX_JARS,
            server_core::is_jar,
            cancelled,
        )?
    };
    let mut list = Vec::with_capacity(paths.len());
    for name in paths {
        check_cancelled(cancelled)?;
        let relative = if plugins {
            Path::new(PLUGINS_DIR).join(name)
        } else {
            name
        };
        let stamp = (relative.as_os_str().len() <= 1024)
            .then(|| {
                safe_open::open_regular_file(root, &relative)
                    .and_then(|file| FileStamp::for_file(&file))
                    .ok()
            })
            .flatten();
        list.push(Candidate { relative, stamp });
    }
    list.sort_unstable_by(|a, b| a.relative.cmp(&b.relative));
    Ok(list)
}

fn bungee_fallback(core: &CoreDetection) -> bool {
    matches!(core, CoreDetection::Detected { core }
        if matches!(core.kind, ServerCoreKind::BungeeCord | ServerCoreKind::Waterfall))
}

fn inspect_core(
    root: &Path,
    files: &[Candidate],
    old: Option<&CoreCache>,
    cancel: &AtomicBool,
) -> CoreCache {
    let mut cache = CoreCache {
        complete: true,
        jars: Vec::new(),
    };
    let mut hash_read = MAX_CORE_HASH_READ;
    let mut zip_read = server_core::MAX_ROOT_READ;
    for candidate in files {
        if cancel.load(Ordering::Relaxed) {
            cache.complete = false;
            break;
        }
        let examined = candidate.inspect(root, &mut hash_read, cancel, |opened, file| {
            let previous =
                old.and_then(|cache| cache.jars.iter().find(|jar| jar.file.sha256 == file.sha256));
            let core = if let Some(previous) = previous {
                // Имя не участвует в распознавании ядра, но выдаём текущий путь.
                previous.core.clone().map(|mut core| {
                    core.jar = file.relative.clone();
                    core
                })
            } else {
                server_core::jar::inspect(opened, &mut zip_read, file.relative.clone())?
            };
            Ok(CachedCoreJar { file, core })
        });
        match examined {
            Ok(jar) => cache.jars.push(jar),
            Err(_) => cache.complete = false,
        }
    }
    cache
}

fn inspect_plugins(
    root: &Path,
    files: &[Candidate],
    old: Option<&Cache>,
    bungee: bool,
    cancel: &AtomicBool,
    mut report_limit: impl FnMut(&Path, &artifact_zip::EntryLimitExceeded),
) -> (Vec<CachedPluginJar>, bool) {
    let mut jars = Vec::new();
    let mut hash_read = MAX_PLUGIN_HASH_READ;
    let mut zip_read = MAX_PLUGIN_READ;
    let mut weight = 0;
    let mut complete = true;
    for candidate in files {
        if cancel.load(Ordering::Relaxed) {
            complete = false;
            break;
        }
        let examined = candidate.inspect(root, &mut hash_read, cancel, |opened, file| {
            let reusable = old.and_then(|cache| {
                cache
                    .plugin_jars
                    .iter()
                    .find(|jar| jar.complete && jar.file.sha256 == file.sha256)
            });
            let (manifests, complete) = if let Some(reusable) = reusable {
                (reusable.manifests.clone(), true)
            } else {
                server_plugins::inspect(opened, &mut zip_read, bungee)?
            };
            Ok(CachedPluginJar {
                file,
                manifests,
                complete,
            })
        });
        let entry = match examined {
            Ok(entry) => entry,
            Err(error) => {
                if let Some(limit) = error
                    .get_ref()
                    .and_then(|error| error.downcast_ref::<artifact_zip::EntryLimitExceeded>())
                {
                    report_limit(&root.join(&candidate.relative), limit);
                }
                complete = false;
                continue;
            }
        };
        complete &= entry.complete;
        let entry_weight = entry.weight();
        if weight + entry_weight > MAX_PLUGIN_BYTES {
            complete = false;
            continue;
        }
        weight += entry_weight;
        jars.push(entry);
    }
    (jars, complete)
}

fn inspect(root: &Path, old: Option<&Cache>, cancel: &AtomicBool) -> Cache {
    let cancelled = || cancel.load(Ordering::Relaxed);
    let root_jars = listing(root, false, &cancelled).ok();
    let mut core = root_jars.as_ref().map_or_else(CoreCache::default, |files| {
        inspect_core(root, files, old.map(|cache| &cache.core), cancel)
    });
    if cancel.load(Ordering::Relaxed) {
        return Cache {
            version: FORMAT_VERSION,
            core,
            plugins_complete: false,
            plugin_jars: Vec::new(),
        };
    }
    let bungee = bungee_fallback(&core.detection());
    // Тот же архив перечитывается, когда меняется схема fallback plugin.yml.
    let old_plugins = old.filter(|cache| bungee_fallback(&cache.core.detection()) == bungee);
    let plugin_files = listing(root, true, &cancelled).ok();
    let (mut plugin_jars, mut plugins_complete) = plugin_files.as_ref().map_or_else(
        || (Vec::new(), false),
        |files| {
            inspect_plugins(root, files, old_plugins, bungee, cancel, |path, limit| {
                application_log::warn(&format!("plugin descriptor skipped: JAR {path:?}, {limit}"));
            })
        },
    );

    // Повторная сверка нужна и на попадании в кэш. В частности, разбор
    // plugins не должен сохранить Bungee-схему после подмены ядра.
    if root_jars != listing(root, false, &cancelled).ok() {
        core = CoreCache::default();
        plugin_jars.clear();
        plugins_complete = false;
    } else if plugin_files != listing(root, true, &cancelled).ok() {
        plugin_jars.clear();
        plugins_complete = false;
    }

    Cache {
        version: FORMAT_VERSION,
        core,
        plugins_complete,
        plugin_jars,
    }
}
