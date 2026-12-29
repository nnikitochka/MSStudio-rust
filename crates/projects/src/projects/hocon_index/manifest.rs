//! Небольшой каталог штампов сегментов. Это подсказка для пропуска ввода-вывода,
//! а не источник фактов: исчез/повредился — работает обычная сверка сегментов.
use super::{CacheSlot, FileIdentity, FileStamp, Key, LOCK, SHARDS, safe_open, shard};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{io, path::Path};

pub(super) fn slot(root: FileIdentity) -> CacheSlot<'static> {
    CacheSlot {
        name: "hocon-index-v1.meta",
        lock: LOCK,
        limit: 32 * 1024,
        expected_root: Some(root),
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Manifest {
    root: FileIdentity,
    version: u32,
    pub buckets: [Option<Bucket>; SHARDS],
}

impl Manifest {
    pub fn from_disk(bytes: Option<&[u8]>, root: FileIdentity, version: u32) -> Self {
        bytes
            .and_then(|bytes| serde_json::from_slice::<Self>(bytes).ok())
            .filter(|m| m.root == root && m.version == version)
            .unwrap_or_else(|| Self {
                root,
                version,
                buckets: Default::default(),
            })
    }
}

#[derive(Serialize, Deserialize, Eq, PartialEq)]
pub(super) struct Bucket {
    // Нельзя подтвердить попадание только из этого файла: проверяется реальный
    // дескриптор сегмента, а также реальные исходники (включая offline-замену).
    pub stamp: FileStamp,
    digest: Key,
}

pub(super) fn segment_stamp(root: &Path, name: &str) -> Option<FileStamp> {
    let path = Path::new(".msstudio").join(name);
    let file = safe_open::open_regular_file(root, &path).ok()?;
    crate::local_metadata::private_cache::verify_private_file(&file).ok()?;
    FileStamp::for_file(&file).ok()
}

struct Fingerprint {
    sha: Sha256,
    scratch: Vec<u8>,
}

impl Fingerprint {
    fn new() -> Self {
        Self {
            sha: Sha256::new(),
            scratch: Vec::new(),
        }
    }

    fn add(&mut self, key: &Key, stamp: &FileStamp) {
        self.sha.update(key);
        self.scratch.clear();
        // Только примитивные поля штампа; запись в Vec не возвращает ошибок ввода-вывода.
        serde_json::to_writer(&mut self.scratch, stamp).expect("FileStamp serializes to memory");
        self.sha.update(&self.scratch);
    }
}

impl Bucket {
    pub fn current(stamp: FileStamp, records: &shard::Records<'_>) -> Self {
        let mut hash = Fingerprint::new();
        for (key, record) in records {
            hash.add(key, &record.stamp);
        }
        Self {
            stamp,
            digest: hash.sha.finalize().into(),
        }
    }

    pub fn matches(
        &self,
        root: &Path,
        paths: &[(Key, &Path)],
        cancel: &impl Fn() -> bool,
    ) -> io::Result<bool> {
        let mut hash = Fingerprint::new();
        for (key, path) in paths {
            super::cancelled(cancel)?;
            let Ok(stamp) =
                safe_open::open_regular_file(root, path).and_then(|f| FileStamp::for_file(&f))
            else {
                return Ok(false);
            };
            hash.add(key, &stamp);
        }
        Ok(hash.sha.finalize()[..] == self.digest)
    }
}
