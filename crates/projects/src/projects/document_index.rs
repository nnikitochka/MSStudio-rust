//! Проверяемый шардированный кэш декларативных фактов одного серверного корня.
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use super::{
    artifact_stamp::FileStamp,
    is_build_cache_name,
    server_artifacts::{CacheSlot, read_slot, write_slot},
};
use crate::{
    local_metadata,
    project_files::{FileKind, file_identity::FileIdentity, safe_open},
};

mod manifest;
mod shard;
#[cfg(test)]
mod tests;

mod skript;
pub use skript::{is_enabled_skript, is_skript_tree_hint, skript_disk_visible};

const SHARDS: usize = 32;
const MAX_SHARD_BYTES: usize = 2 * 1024 * 1024;
const MAX_FACT_BYTES: usize = 512 * 1024;
const MAX_SOURCE_BYTES: usize = 1024 * 1024;
const MAX_PATHS: usize = 20_000;
/// Имя кэша выбирает host. Строки от провайдера не становятся путями.
#[derive(Clone, Copy)]
pub struct FactCache {
    version: u32,
    domain: Domain,
}

#[derive(Clone, Copy)]
enum Domain {
    Hocon,
    Skript(Key),
}

impl FactCache {
    pub(crate) fn for_hocon(version: u32) -> Self {
        Self {
            version,
            domain: Domain::Hocon,
        }
    }

    pub fn for_workspace(provider_fingerprint: &str, profile_identity: &str) -> Self {
        let mut hash = Sha256::new();
        for part in [provider_fingerprint, profile_identity] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
        Self {
            version: 1,
            domain: Domain::Skript(hash.finalize().into()),
        }
    }

    fn generation(self) -> Option<Key> {
        match self.domain {
            Domain::Hocon => None,
            Domain::Skript(identity) => Some(identity),
        }
    }

    fn lock(self) -> &'static str {
        match self.domain {
            Domain::Hocon => "hocon-index-v1.lock",
            Domain::Skript(_) => "skript-index-v1.lock",
        }
    }

    fn manifest_name(self) -> &'static str {
        match self.domain {
            Domain::Hocon => "hocon-index-v1.meta",
            Domain::Skript(_) => "skript-index-v1.meta",
        }
    }

    fn segment_name(self, num: usize) -> String {
        match self.domain {
            Domain::Hocon => format!("hocon-index-v1-{num:02x}.dat"),
            Domain::Skript(_) => format!("skript-index-v1-{num:02x}.dat"),
        }
    }

    fn open_document(self, root: &Path, path: &Path) -> io::Result<File> {
        #[cfg(windows)]
        if matches!(self.domain, Domain::Skript(_)) {
            return skript::open_visible_file(root, path)?.ok_or(io::ErrorKind::NotFound.into());
        }
        safe_open::open_regular_file(root, path)
    }

    fn accepted(self, path: &Path) -> bool {
        match self.domain {
            Domain::Hocon => {
                safe_open::valid_relative_path(path)
                    && !path.iter().next().is_some_and(is_build_cache_name)
                    && FileKind::from_path(path) == FileKind::Hocon
            }
            Domain::Skript(_) => is_enabled_skript(path),
        }
    }
}
type Key = [u8; 32];

#[derive(Default, Debug, Eq, PartialEq)]
pub struct IndexStats {
    pub parsed: usize,
    pub shards_read: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub skipped: usize,
}

pub(super) fn key(path: &Path) -> Key {
    let mut hash = Sha256::new();
    for component in path.iter() {
        let bytes = component.as_encoded_bytes();
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    hash.finalize().into()
}

pub(super) fn bucket(key: &Key) -> usize {
    usize::from(key[0]) % SHARDS
}

fn slot<'a>(name: &'a str, lock: &'static str, root_id: FileIdentity) -> CacheSlot<'a> {
    CacheSlot {
        name,
        lock,
        limit: MAX_SHARD_BYTES,
        expected_root: Some(root_id),
    }
}

fn cancelled(check: &impl Fn() -> bool) -> io::Result<()> {
    if check() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

impl FactCache {
    /// Только пути из уже построенного дерева. При неполном снимке отсутствующие
    /// пути не удаляются. На тёплом открытии исходник не читается, сверяется FileStamp.
    pub fn refresh_paths<F: Serialize>(
        &self,
        root: &Path,
        paths: &[PathBuf],
        complete: bool,
        parse: impl FnMut(&Path, &str) -> Option<F>,
        check: impl Fn() -> bool,
    ) -> io::Result<IndexStats> {
        self.refresh(root, paths, complete, false, parse, check)
    }

    /// Точечные события обычного наблюдателя; соседние документы не открываются.
    pub fn update_paths<F: Serialize>(
        &self,
        root: &Path,
        paths: &[PathBuf],
        parse: impl FnMut(&Path, &str) -> Option<F>,
        check: impl Fn() -> bool,
    ) -> io::Result<IndexStats> {
        self.refresh(root, paths, false, true, parse, check)
    }

    fn refresh<F: Serialize>(
        &self,
        root: &Path,
        paths: &[PathBuf],
        complete: bool,
        confirm_missing: bool,
        mut parse: impl FnMut(&Path, &str) -> Option<F>,
        check: impl Fn() -> bool,
    ) -> io::Result<IndexStats> {
        cancelled(&check)?;
        if paths.len() > MAX_PATHS {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let mut stats = IndexStats::default();
        let mut groups: [Vec<(Key, &Path)>; SHARDS] = Default::default();
        for path in paths.iter().filter(|path| self.accepted(path)) {
            let key = key(path);
            groups[bucket(&key)].push((key, path));
        }

        // Существование своего lock-маркера проверяется без создания папок/файлов.
        // Это позволяет удалить старые записи и при исчезновении последнего .conf.
        let prune = complete
            && match safe_open::open_regular_file(root, &Path::new(".msstudio").join(self.lock())) {
                Ok(_) => true,
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e),
            };
        if !prune && groups.iter().all(Vec::is_empty) {
            return Ok(stats);
        }
        let root_id = FileIdentity::for_registered_root(root)?;
        let catalog_slot = manifest::slot(root_id, self);
        let catalog_bytes = complete
            .then(|| read_slot(root, catalog_slot))
            .and_then(Result::ok);
        let mut catalog = manifest::Manifest::from_disk(
            catalog_bytes.as_ref().and_then(Option::as_deref),
            root_id,
            self,
        );
        let mut catalog_dirty = false;
        for (number, mut paths) in groups.into_iter().enumerate() {
            cancelled(&check)?;
            if paths.is_empty() && !prune {
                continue;
            }
            let name = self.segment_name(number);
            let slot = slot(&name, self.lock(), root_id);
            paths.sort_unstable_by_key(|(key, _)| *key);
            paths.dedup_by_key(|(key, _)| *key);
            let stamp_before = complete
                .then(|| manifest::segment_stamp(root, &name))
                .flatten();
            if let Some(bucket) = &catalog.buckets[number]
                && Some(&bucket.stamp) == stamp_before.as_ref()
                && bucket.matches(root, &paths, &check, *self)?
            {
                stats.unchanged += paths.len();
                continue;
            }
            let before = read_slot(root, slot)?;
            stats.shards_read += usize::from(before.is_some());
            if before.is_none() && paths.is_empty() {
                continue;
            }
            let mut records = before
                .as_deref()
                .and_then(|bytes| shard::decode(bytes, root_id, self))
                .unwrap_or_default();
            let mut dirty = false;
            if prune {
                let last_len = records.len();
                records.retain(|key, _| paths.binary_search_by_key(key, |(key, _)| *key).is_ok());
                let removed = last_len - records.len();
                stats.removed += removed;
                dirty |= removed != 0;
            }
            let mut total: usize = records.values().map(|record| record.facts.len()).sum();
            for (key, path) in paths {
                cancelled(&check)?;
                let file = match self.open_document(root, path) {
                    Ok(file) => file,
                    Err(error) => {
                        if confirm_missing
                            && error.kind() == io::ErrorKind::NotFound
                            && let Some(record) = records.remove(&key)
                        {
                            total -= record.facts.len();
                            stats.removed += 1;
                            dirty = true;
                        } else {
                            stats.skipped += 1;
                        }
                        continue;
                    }
                };
                let Ok(stamp) = FileStamp::for_file(&file) else {
                    stats.skipped += 1;
                    continue;
                };
                let previous = records.get(&key);
                if previous.is_some_and(|entry| entry.stamp == stamp) {
                    stats.unchanged += 1;
                    continue;
                }
                let facts = match read_facts(
                    &file,
                    &stamp,
                    path,
                    &mut parse,
                    self.generation().is_some(),
                    &mut stats,
                ) {
                    Ok(facts) => facts,
                    Err(_) => {
                        stats.skipped += 1;
                        continue;
                    }
                };
                // Ограничаем источник и приемник на обоих концах чтения. Атомарная
                // замена пути, не меняющая прежний открытый дескриптор, тоже обнаруживается.
                if FileStamp::for_file(&file).ok().as_ref() != Some(&stamp)
                    || self
                        .open_document(root, path)
                        .and_then(|f| FileStamp::for_file(&f))
                        .ok()
                        .as_ref()
                        != Some(&stamp)
                {
                    stats.skipped += 1;
                    continue;
                }
                total -= previous.map_or(0, |entry| entry.facts.len());
                // Оставляем место под каталог смещений; предел относится к одному сегменту,
                // а не к размеру постоянно занятой приложением памяти.
                let facts = if total + facts.len() <= MAX_SHARD_BYTES * 3 / 4 {
                    facts
                } else {
                    stats.skipped += 1;
                    Vec::new()
                };
                total += facts.len();
                records.insert(
                    key,
                    shard::Record {
                        stamp,
                        facts: Cow::Owned(facts),
                    },
                );
                dirty = true;
            }
            let published = if dirty {
                let encoded = shard::encode(&records, root_id, self)?;
                cancelled(&check)?;
                write_slot(root, slot, before.as_deref(), &encoded)?
            } else {
                // При гонке во время чтения не связываем факты предыдущего файла
                // со штампом появившегося на его месте нового.
                stamp_before
                    .filter(|stamp| Some(stamp) == manifest::segment_stamp(root, &name).as_ref())
            };
            if catalog_bytes.is_some() {
                let bucket = published.map(|stamp| manifest::Bucket::current(stamp, &records));
                if catalog.buckets[number] != bucket {
                    catalog.buckets[number] = bucket;
                    catalog_dirty = true;
                }
            }
        }
        if catalog_dirty {
            cancelled(&check)?;
            let bytes = serde_json::to_vec(&catalog)?;
            // Отсутствие каталога быстрых штампов не влияет на корректность индекса.
            write_slot(
                root,
                catalog_slot,
                catalog_bytes.as_ref().and_then(Option::as_deref),
                &bytes,
            )?;
        }
        Ok(stats)
    }
}
fn read_facts<F: Serialize>(
    file: &File,
    stamp: &FileStamp,
    path: &Path,
    parse: &mut impl FnMut(&Path, &str) -> Option<F>,
    retry_unavailable: bool,
    stats: &mut IndexStats,
) -> io::Result<Vec<u8>> {
    if stamp.len() <= MAX_SOURCE_BYTES as u64 {
        let mut data = Vec::with_capacity(stamp.len() as usize);
        file.take(MAX_SOURCE_BYTES as u64 + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 != stamp.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if let Ok(source) = std::str::from_utf8(&data) {
            stats.parsed += 1;
            if let Some(facts) = parse(path, source)
                && let Ok(encoded) = local_metadata::encode_json(&facts, MAX_FACT_BYTES)
            {
                return Ok(encoded);
            }
            // Тайм-аут/отказ провайдера не становится сохранённым фактом файла.
            if retry_unavailable {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
    }
    stats.skipped += 1;
    Ok(Vec::new())
}

impl FactCache {
    /// Запись не является разрешением на доступ к пути. Проверяем актуальный
    /// дескриптор, версию фактов и привязку к корню до передачи данных резолверу.
    pub fn load<F: DeserializeOwned>(&self, root: &Path, relative: &Path) -> io::Result<Option<F>> {
        if !self.accepted(relative) {
            return Ok(None);
        }
        let root_id = FileIdentity::for_registered_root(root)?;
        let key = key(relative);
        let name = self.segment_name(bucket(&key));
        let Some(bytes) = read_slot(root, slot(&name, self.lock(), root_id))? else {
            return Ok(None);
        };
        let Some(records) = shard::decode(&bytes, root_id, self) else {
            return Ok(None);
        };
        let Some(record) = records.get(&key).filter(|record| !record.facts.is_empty()) else {
            return Ok(None);
        };
        let file = match self.open_document(root, relative) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if FileStamp::for_file(&file)? != record.stamp {
            return Ok(None);
        }
        Ok(serde_json::from_slice(&record.facts).ok())
    }
    /// Читает каждый сегмент максимум один раз. В callback передаётся только одна
    /// сверенная запись; отказ/порча кэша оставляет потребителю обычное чтение файла.
    pub fn visit_loaded<F: DeserializeOwned>(
        &self,
        root: &Path,
        paths: &[PathBuf],
        mut visit: impl FnMut(&Path, Option<F>) -> bool,
    ) -> io::Result<()> {
        if paths.len() > MAX_PATHS {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let id = FileIdentity::for_registered_root(root)?;
        let mut groups: [Vec<(Key, &Path)>; SHARDS] = Default::default();
        for path in paths.iter().filter(|path| self.accepted(path)) {
            let key = key(path);
            groups[bucket(&key)].push((key, path));
        }
        for (number, group) in groups
            .iter()
            .enumerate()
            .filter(|(_, group)| !group.is_empty())
        {
            let name = self.segment_name(number);
            let bytes = read_slot(root, slot(&name, self.lock(), id)).ok().flatten();
            let records = bytes
                .as_deref()
                .and_then(|bytes| shard::decode(bytes, id, self));
            for (key, path) in group {
                let value = records.as_ref().and_then(|records| {
                    let record = records.get(key).filter(|r| !r.facts.is_empty())?;
                    let file = self.open_document(root, path).ok()?;
                    (FileStamp::for_file(&file).ok()? == record.stamp)
                        .then(|| serde_json::from_slice(&record.facts).ok())
                        .flatten()
                });
                if !visit(path, value) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}
