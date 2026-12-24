//! Локальная инспекция сборки и переносимый кэш, независимо от UI.
use std::{
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    local_metadata,
    project_files::{registered_directory_files, safe_open},
};

use super::{
    CoreDetection, ServerCoreKind,
    artifact_stamp::{FileStamp, StampedJar},
    server_core,
    server_plugins::{self, PluginFileState, PluginManifest},
};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod cache_io;
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

pub(crate) const CACHE_DIR: &str = ".msstudio";
#[cfg(any(target_os = "linux", target_os = "macos"))]
const CACHE_FILE: &str = "artifacts.json";
const FORMAT_VERSION: u32 = 1;
const MAX_CACHE_BYTES: usize = 2 * 1024 * 1024;
const MAX_PLUGIN_BYTES: usize = 768 * 1024;
const MAX_PLUGIN_ENTRIES: usize = 4096;
const MAX_PLUGIN_JARS: usize = 512;
const MAX_PLUGIN_READ: u64 = 64 * 1024 * 1024;
const PLUGINS_DIR: &str = "plugins";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildArtifacts {
    core: CoreDetection,
    plugins: Vec<PluginJar>,
    plugins_complete: bool,
}

impl BuildArtifacts {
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

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CoreCache {
    detection: CoreDetection,
    // None означает, что результат нельзя повторно использовать.
    jars: Option<Vec<StampedJar>>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CachedPluginJar {
    file: StampedJar,
    manifests: Vec<PluginManifest>,
    complete: bool,
}

impl CachedPluginJar {
    fn weight(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.file.relative.as_os_str().len()
            + self
                .manifests
                .iter()
                .map(PluginManifest::weight)
                .sum::<usize>()
    }

    fn valid(&self) -> bool {
        let path = &self.file.relative;
        safe_open::valid_relative_path(path)
            && path.components().count() == 2
            && path.starts_with(PLUGINS_DIR)
            && PluginFileState::from_path(path).is_some()
            && path.as_os_str().len() <= 1024
            && self.file.stamp.valid()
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
            && self.core.detection.valid()
            && self.core.jars.as_ref().is_none_or(|jars| {
                jars.len() <= server_core::MAX_JARS
                    && jars.iter().all(|jar| {
                        safe_open::valid_relative_path(&jar.relative)
                            && jar.relative.components().count() == 1
                            && server_core::is_jar(&jar.relative)
                            && jar.relative.as_os_str().len() <= 1024
                            && jar.stamp.valid()
                    })
                    && jars
                        .windows(2)
                        .all(|pair| pair[0].relative < pair[1].relative)
                    && match &self.core.detection {
                        CoreDetection::Detected { core } => {
                            jars.iter().any(|jar| jar.relative == core.jar)
                        }
                        CoreDetection::Ambiguous => jars.len() >= 2,
                        CoreDetection::Incomplete => false,
                        CoreDetection::Unknown => true,
                    }
            })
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

    fn artifacts(self) -> BuildArtifacts {
        BuildArtifacts {
            core: self.core.detection,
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
    serde_json::from_slice::<Cache>(bytes)
        .ok()
        .filter(Cache::valid)
}

fn supported_for_write(bytes: &[u8]) -> bool {
    serde_json::from_slice::<CacheFormat>(bytes)
        .map_or(true, |format| format.version <= FORMAT_VERSION)
}

pub(super) fn cached(root: &Path) -> Option<BuildArtifacts> {
    let bytes = read_cache(root).ok().flatten()?;
    decode(&bytes).map(Cache::artifacts)
}

pub(super) fn refresh(root: &Path) -> BuildArtifacts {
    let read = read_cache(root);
    let bytes = read.as_ref().ok().and_then(Option::as_deref);
    let old = bytes.and_then(decode);
    let cache = inspect(root, old.as_ref());
    // Метаданные можно использовать в памяти даже у readonly-сборки.
    // Ошибка доступа к предшественнику не разрешает затереть его.
    if Some(&cache) != old.as_ref()
        && read.is_ok()
        && bytes.is_none_or(supported_for_write)
        && let Ok(encoded) = local_metadata::encode_json(&cache, MAX_CACHE_BYTES)
    {
        let _ = write_cache(root, bytes, &encoded);
    }
    cache.artifacts()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
use cache_io::{read as read_cache, write as write_cache};

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn read_cache(_root: &Path) -> io::Result<Option<Vec<u8>>> {
    // Здесь уже действует только переносимый read-only обход сборки.
    Ok(None)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn write_cache(_root: &Path, _expected: Option<&[u8]>, _bytes: &[u8]) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[derive(Debug, PartialEq)]
struct Candidate {
    relative: PathBuf,
    stamp: Option<FileStamp>,
}

fn listing(root: &Path, plugins: bool) -> io::Result<Vec<Candidate>> {
    let paths = if plugins {
        registered_directory_files(
            root,
            Some(PLUGINS_DIR.as_ref()),
            MAX_PLUGIN_ENTRIES,
            MAX_PLUGIN_JARS,
            |path| PluginFileState::from_path(path).is_some(),
        )?
    } else {
        registered_directory_files(
            root,
            None,
            server_core::MAX_ROOT_ENTRIES,
            server_core::MAX_JARS,
            server_core::is_jar,
        )?
    };
    let mut list: Vec<_> = paths
        .into_iter()
        .map(|name| {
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
            Candidate { relative, stamp }
        })
        .collect();
    list.sort_unstable_by(|a, b| a.relative.cmp(&b.relative));
    Ok(list)
}

fn bungee_fallback(core: &CoreDetection) -> bool {
    matches!(core, CoreDetection::Detected { core }
        if matches!(core.kind, ServerCoreKind::BungeeCord | ServerCoreKind::Waterfall))
}

fn inspect(root: &Path, old: Option<&Cache>) -> Cache {
    let root_jars = listing(root, false).ok();
    let core_stamps: Option<Vec<_>> = root_jars.as_ref().and_then(|jars| {
        jars.iter()
            .map(|candidate| {
                Some(StampedJar {
                    relative: candidate.relative.clone(),
                    stamp: candidate.stamp.clone()?,
                })
            })
            .collect()
    });
    let core_hit = old.is_some_and(|cache| core_stamps.is_some() && cache.core.jars == core_stamps);
    let detection = if core_hit {
        old.expect("cache hit").core.detection.clone()
    } else if core_stamps.is_some() && root_jars.as_ref().is_some_and(|jars| jars.is_empty()) {
        CoreDetection::Unknown
    } else if core_stamps.is_some() {
        let detection = server_core::detect(root);
        if root_jars == listing(root, false).ok() {
            detection
        } else {
            CoreDetection::Incomplete
        }
    } else {
        CoreDetection::Incomplete
    };
    let jars = (detection != CoreDetection::Incomplete)
        .then_some(core_stamps)
        .flatten();

    let bungee = bungee_fallback(&detection);
    // Fallback plugin.yml имеет разные поля у Bukkit и Bungee. Тот же
    // самый архив перечитывается, когда меняется подтверждённое ядро.
    let old_plugins = old.filter(|cache| bungee_fallback(&cache.core.detection) == bungee);
    let plugin_files = listing(root, true).ok();
    let mut plugin_jars = Vec::new();
    let mut remaining = MAX_PLUGIN_READ;
    let mut weight = 0;
    let mut plugins_complete = plugin_files.is_some();
    let mut reread = false;
    if let Some(files) = &plugin_files {
        for candidate in files {
            let Some(stamp) = &candidate.stamp else {
                plugins_complete = false;
                continue;
            };
            let reusable = old_plugins.and_then(|cache| {
                let index = cache
                    .plugin_jars
                    .binary_search_by(|jar| jar.file.relative.cmp(&candidate.relative))
                    .ok()?;
                let jar = &cache.plugin_jars[index];
                (jar.complete && &jar.file.stamp == stamp).then_some(jar)
            });
            let entry = if let Some(reusable) = reusable {
                reusable.clone()
            } else {
                reread = true;
                let result =
                    safe_open::open_regular_file(root, &candidate.relative).and_then(|file| {
                        if &FileStamp::for_file(&file)? != stamp {
                            return Err(io::Error::from(io::ErrorKind::InvalidData));
                        }
                        server_plugins::inspect(&file, &mut remaining, bungee)
                    });
                match result {
                    Ok((manifests, complete)) => CachedPluginJar {
                        file: StampedJar {
                            relative: candidate.relative.clone(),
                            stamp: stamp.clone(),
                        },
                        manifests,
                        complete,
                    },
                    Err(_) => {
                        plugins_complete = false;
                        continue;
                    }
                }
            };
            plugins_complete &= entry.complete;
            let entry_weight = entry.weight();
            if weight + entry_weight > MAX_PLUGIN_BYTES {
                plugins_complete = false;
                continue;
            }
            weight += entry_weight;
            plugin_jars.push(entry);
        }
    }
    // Не публикуем метаданные исчезнувшего/заменённого во время разбора JAR.
    if reread && plugin_files != listing(root, true).ok() {
        plugin_jars.clear();
        plugins_complete = false;
    }

    Cache {
        version: FORMAT_VERSION,
        core: CoreCache { detection, jars },
        plugins_complete,
        plugin_jars,
    }
}
