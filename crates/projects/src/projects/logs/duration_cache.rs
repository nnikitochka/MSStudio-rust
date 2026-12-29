//! Постоянный ограниченный кэш результатов разбора, не содержимого логов.
use super::{FileStamp, LogAnalysis, LogEntry, LogScope, LogSeverityCounts, log_kind};
use crate::local_metadata;
use crate::projects::{ProjectId, ServerRootId, stored_path};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

pub(crate) const CACHE_FILE: &str = "log-durations.json";
pub(crate) const LOCK_FILE: &str = "log-durations.lock";
const VERSION: u32 = 3; // v3 учитывает перестановку отметок времени в пределах 10 секунд
const PREVIOUS_VERSION: u32 = 2; // v1 не содержит подтверждённых счётчиков
const MAX_RECORDS: usize = 4096;
pub(crate) const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_MILLIS: u64 = 10_000 * 366 * 86_400_000;

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    project: ProjectId,
    root: ServerRootId,
    revision: u64,
    #[serde(with = "stored_path")]
    root_path: PathBuf,
    #[serde(with = "stored_path")]
    relative: PathBuf,
    stamp: FileStamp,
}
impl Key {
    fn new(scope: &LogScope, entry: &LogEntry) -> Option<Self> {
        Some(Self {
            project: scope.project,
            root: scope.binding.id(),
            revision: scope.binding.revision(),
            root_path: scope.binding.path().to_owned(),
            relative: entry.relative.clone(),
            stamp: entry.identity.as_ref()?.0.clone(),
        })
    }
    fn same_path(&self, other: &Self) -> bool {
        self.project == other.project
            && self.root == other.root
            && self.revision == other.revision
            && self.root_path == other.root_path
            && self.relative == other.relative
    }
    fn valid(&self) -> bool {
        self.project.valid()
            && self.root.valid()
            && self.root_path.is_absolute()
            && log_kind(&self.relative).is_some()
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Value {
    millis: Option<u64>,
    counts: Option<LogSeverityCounts>,
}
impl Value {
    fn new(analysis: LogAnalysis) -> Self {
        Self {
            millis: analysis.duration.map(|d| d.as_millis() as u64),
            counts: analysis.counts,
        }
    }
    fn analysis(self) -> LogAnalysis {
        LogAnalysis {
            duration: self.millis.map(Duration::from_millis),
            counts: self.counts,
        }
    }
    fn valid(self) -> bool {
        self.millis.is_none_or(|n| n <= MAX_MILLIS)
            && self.counts.is_none_or(|n| {
                u64::from(n.warnings) + u64::from(n.errors) <= super::duration::MAX_BYTES
            })
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    key: Key,
    value: Value,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DurationCache {
    version: u32,
    records: Vec<Record>,
}
impl Default for DurationCache {
    fn default() -> Self {
        Self {
            version: VERSION,
            records: Vec::new(),
        }
    }
}
impl DurationCache {
    fn read(storage: &Path) -> io::Result<Self> {
        let bytes = match local_metadata::read_bytes(storage, CACHE_FILE, MAX_BYTES as u64) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Ok(Self::default()),
            // Oversized regular metadata cannot be reused. A later successful
            // measurement may replace it by the same bounded atomic protocol.
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        let Ok(mut cache) = serde_json::from_slice::<Self>(&bytes) else {
            return Ok(Self::default());
        };
        if !matches!(cache.version, VERSION | PREVIOUS_VERSION) || cache.records.len() > MAX_RECORDS
        {
            return Ok(Self::default());
        }
        let mut keys = std::collections::HashSet::with_capacity(cache.records.len());
        if cache
            .records
            .iter()
            .any(|r| !r.key.valid() || !r.value.valid() || !keys.insert(&r.key))
        {
            return Ok(Self::default());
        }
        if cache.version == PREVIOUS_VERSION {
            // Короткий известный интервал v2 доказуемо неизменен: ошибочно
            // повторённая полночь добавляла шаг почти в сутки. Неизвестные
            // интервалы и потенциально неоднозначные длинные результаты
            // пересчитываются только при обычном запросе видимой строки.
            cache.records.retain(|record| {
                record
                    .value
                    .millis
                    .is_some_and(|millis| millis < super::duration::V2_STABLE_DURATION_LIMIT_MS)
            });
            cache.version = VERSION;
        }
        Ok(cache)
    }

    pub(super) fn load(storage: &Path) -> Self {
        // A busy/unsafe cache never delays an interactive log operation.
        let Ok(Some(_lock)) = local_metadata::try_cache_lock(storage, LOCK_FILE, false) else {
            return Self::default();
        };
        Self::read(storage).unwrap_or_default()
    }

    pub(super) fn lookup(&self, scope: &LogScope, entry: &LogEntry) -> Option<LogAnalysis> {
        let key = Key::new(scope, entry)?;
        self.records
            .iter()
            .rev()
            .find(|r| r.key == key)
            .map(|r| r.value.analysis())
    }

    fn insert(&mut self, scope: &LogScope, entry: &LogEntry, analysis: LogAnalysis) {
        let Some(key) = Key::new(scope, entry) else {
            return;
        };
        self.records.retain(|r| !r.key.same_path(&key));
        self.records.push(Record {
            key,
            value: Value::new(analysis),
        });
        if self.records.len() > MAX_RECORDS {
            self.records.drain(..self.records.len() - MAX_RECORDS);
        }
    }

    /// Modify only on a verified miss/batch. Independent lock + reread preserves
    /// other app instances' entries; hit-only batches do not touch the file.
    pub(super) fn store(storage: &Path, scope: &LogScope, entries: &[(&LogEntry, LogAnalysis)]) {
        if entries.is_empty() {
            return;
        }
        let Ok(Some(_lock)) = local_metadata::try_cache_lock(storage, LOCK_FILE, true) else {
            return;
        };
        let Ok(mut cache) = Self::read(storage) else {
            return;
        };
        for (entry, analysis) in entries {
            cache.insert(scope, entry, *analysis);
        }
        loop {
            match local_metadata::encode_json(&cache, MAX_BYTES) {
                Ok(bytes) => {
                    let _ = local_metadata::atomic_write(storage, CACHE_FILE, &bytes);
                    return;
                }
                Err(error)
                    if error.kind() == io::ErrorKind::FileTooLarge && cache.records.len() > 1 =>
                {
                    // Path names are variable-length and may be non-UTF8. Honor
                    // the byte cap as well as record cap; evict the oldest first.
                    let remove = (cache.records.len() / 4).max(1);
                    cache.records.drain(..remove);
                }
                Err(_) => return,
            }
        }
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;
    use crate::projects::{
        LogError, LogsRepository, ProjectRepository, RootBinding, tests::TestArea,
    };
    #[cfg(unix)]
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    use std::{fs, sync::atomic::AtomicBool};

    #[test]
    fn persistent_restart_stamp_scope_native_path_and_verified_negative() {
        let area = TestArea::new();
        let repo = area.repo();
        let root = area.dir("persistent-root");
        let project = repo.create("Persistent durations").unwrap();
        let project = repo.add_root(&project.id(), "A", &root).unwrap();
        let scope = LogScope {
            project: project.id(),
            binding: project.roots()[0].binding(),
        };
        let dir = root.join("logs");
        fs::create_dir(&dir).unwrap();
        #[cfg(unix)]
        let positive = dir.join(OsString::from_vec(b"native-\xff.log".to_vec()));
        #[cfg(windows)]
        let positive = dir.join("native-\u{416}.log");
        fs::write(&positive, "[12:00:00 INFO]: start\n[12:05:00 WARN]: end\n").unwrap();
        let negative = dir.join("unknown.log");
        fs::write(&negative, "no timestamp").unwrap();
        let cancel = AtomicBool::new(false);
        let logs = LogsRepository::new(&repo);
        let listing = logs.list(&scope, &cancel).unwrap();
        let expected = vec![
            LogAnalysis {
                duration: Some(Duration::from_secs(300)),
                counts: Some(LogSeverityCounts {
                    warnings: 1,
                    errors: 0,
                }),
            },
            LogAnalysis::default(),
        ];
        let result = logs.analyses(&scope, &listing.rows, &cancel).unwrap();
        let measured = |entry: &LogEntry| {
            result
                .iter()
                .find(|r| Some(&r.0) == entry.identity.as_ref())
                .unwrap()
                .1
                .unwrap()
        };
        let a = listing
            .rows
            .iter()
            .find(|entry| entry.relative.file_name() == positive.file_name())
            .unwrap();
        let b = listing
            .rows
            .iter()
            .find(|entry| entry.relative.file_name() == negative.file_name())
            .unwrap();
        assert_eq!(vec![measured(a), measured(b)], expected);
        let cache_file = repo.storage_path().join(CACHE_FILE);
        let bytes = fs::read(&cache_file).unwrap();
        assert!(bytes.len() < MAX_BYTES);
        let original_stamp = FileStamp::for_file(&fs::File::open(&cache_file).unwrap()).unwrap();
        // Independent repository instance (no previous in-memory duration map).
        let reopened = ProjectRepository::new(repo.storage_path().to_path_buf());
        let logs = LogsRepository::new(&reopened);
        let cache = DurationCache::load(reopened.storage_path());
        assert_eq!(cache.lookup(&scope, a), Some(expected[0]));
        assert_eq!(cache.lookup(&scope, b), Some(expected[1]));
        let mut rebound = scope.clone();
        rebound.binding = RootBinding {
            id: scope.binding.id(),
            path: scope.binding.path().to_owned(),
            revision: scope.binding.revision() + 1,
        };
        assert_eq!(cache.lookup(&rebound, a), None);
        let hits = logs.analyses(&scope, &listing.rows, &cancel).unwrap();
        assert_eq!(hits, result);
        // No cache rewrite or timestamp churn on a hit-only batch.
        assert_eq!(fs::read(&cache_file).unwrap(), bytes);
        assert_eq!(
            FileStamp::for_file(&fs::File::open(&cache_file).unwrap()).unwrap(),
            original_stamp
        );
        fs::write(
            &positive,
            "[12:00:00 INFO]: start\n[12:06:00 ERROR]: changed\n",
        )
        .unwrap();
        let fresh = logs.list(&scope, &cancel).unwrap();
        let fresh_a = fresh
            .rows
            .iter()
            .find(|entry| entry.relative == a.relative)
            .unwrap();
        assert_eq!(cache.lookup(&scope, fresh_a), None);
        assert_eq!(
            logs.analyses(&scope, std::slice::from_ref(a), &cancel)
                .unwrap()[0]
                .1,
            Err(LogError::Changed)
        );
        assert_eq!(
            logs.analyses(&scope, std::slice::from_ref(fresh_a), &cancel)
                .unwrap()[0]
                .1,
            Ok(LogAnalysis {
                duration: Some(Duration::from_secs(360)),
                counts: Some(LogSeverityCounts {
                    warnings: 0,
                    errors: 1
                })
            })
        );
        let cache = DurationCache::load(repo.storage_path());
        assert_eq!(cache.lookup(&scope, a), None);
        assert_eq!(
            cache.lookup(&scope, fresh_a),
            Some(LogAnalysis {
                duration: Some(Duration::from_secs(360)),
                counts: Some(LogSeverityCounts {
                    warnings: 0,
                    errors: 1
                })
            })
        );
        assert_eq!(cache.lookup(&scope, b), Some(LogAnalysis::default()));
        // Source bytes remain untouched by the repository.
        assert_eq!(fs::read_to_string(&negative).unwrap(), "no timestamp");
        assert_eq!(
            fs::read_to_string(&positive).unwrap(),
            "[12:00:00 INFO]: start\n[12:06:00 ERROR]: changed\n"
        );
    }

    #[test]
    fn v2_migration_reuses_proven_hits_and_remeasures_ambiguous_intervals() {
        let area = TestArea::new();
        let repo = area.repo();
        let root = area.dir("reordered-root");
        let project = repo.create("Reordered durations").unwrap();
        let project = repo.add_root(&project.id(), "A", &root).unwrap();
        let scope = LogScope {
            project: project.id(),
            binding: project.roots()[0].binding(),
        };
        let dir = root.join("logs");
        fs::create_dir(&dir).unwrap();
        let stable = b"[00:00:00.000 INFO]: a\n[23:59:49.999 WARN]: b";
        let reordered =
            b"[03:21:40 INFO]: a\n[03:21:53 WARN]: b\n[03:21:49 ERROR]: c\n[03:22:05 INFO]: d";
        let midnight =
            b"[23:59:55 INFO]: a\n[00:00:03 INFO]: b\n[23:59:58 INFO]: c\n[00:00:05 INFO]: d";
        let ambiguous = b"[00:00:00 INFO]: a\n[23:59:50 INFO]: b";
        fs::write(dir.join("stable.log"), stable).unwrap();
        fs::write(dir.join("midnight.log"), midnight).unwrap();
        fs::write(dir.join("ambiguous.log"), ambiguous).unwrap();
        use std::io::Write;
        let mut archive = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        archive.write_all(reordered).unwrap();
        let archive = archive.finish().unwrap();
        fs::write(dir.join("reordered.log.gz"), &archive).unwrap();
        let logs = LogsRepository::new(&repo);
        let cancel = AtomicBool::new(false);
        let listing = logs.list(&scope, &cancel).unwrap();
        let entry = |name| {
            listing
                .rows
                .iter()
                .find(|r| r.name.as_ref() == name)
                .unwrap()
        };
        let a = entry("stable.log");
        let b = entry("reordered.log.gz");
        let c = entry("midnight.log");
        let d = entry("ambiguous.log");
        let value = |millis: Option<u64>, warnings, errors| LogAnalysis {
            duration: millis.map(Duration::from_millis),
            counts: Some(LogSeverityCounts { warnings, errors }),
        };
        let limit = super::super::duration::V2_STABLE_DURATION_LIMIT_MS;
        let old = [
            (a, value(Some(limit - 1), 1, 0)),
            (b, value(None, 1, 1)),
            (c, value(Some(86_410_000), 0, 0)),
            (d, value(Some(limit), 0, 0)),
        ];
        let storage = repo.storage_path();
        let mut old_cache = DurationCache {
            version: PREVIOUS_VERSION,
            ..DurationCache::default()
        };
        for (row, result) in old {
            old_cache.insert(&scope, row, result);
        }
        let file = storage.join(CACHE_FILE);
        drop(
            local_metadata::try_cache_lock(storage, LOCK_FILE, true)
                .unwrap()
                .unwrap(),
        );
        let bytes = serde_json::to_vec(&old_cache).unwrap();
        fs::write(&file, &bytes).unwrap();
        let stamp = FileStamp::for_file(&fs::File::open(&file).unwrap()).unwrap();
        let migrated = DurationCache::load(storage);
        assert_eq!(migrated.version, VERSION);
        assert_eq!(migrated.lookup(&scope, a), Some(old[0].1));
        for row in [b, c, d] {
            assert_eq!(migrated.lookup(&scope, row), None);
        }
        assert_eq!(
            logs.analyses(&scope, std::slice::from_ref(a), &cancel)
                .unwrap()[0]
                .1,
            Ok(old[0].1)
        );
        // Одно достоверное попадание v2 не переписывает и не расширяет кэш.
        assert_eq!(fs::read(&file).unwrap(), bytes);
        assert_eq!(
            FileStamp::for_file(&fs::File::open(&file).unwrap()).unwrap(),
            stamp
        );
        for (row, expected) in [
            (b, value(Some(25_000), 1, 1)),
            (c, value(Some(10_000), 0, 0)),
            (d, value(None, 0, 0)),
        ] {
            assert_eq!(
                logs.analyses(&scope, std::slice::from_ref(row), &cancel)
                    .unwrap()[0]
                    .1,
                Ok(expected)
            );
        }
        let fresh: DurationCache = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(fresh.version, VERSION);
        assert_eq!(fresh.lookup(&scope, a), Some(old[0].1));
        assert_eq!(fresh.lookup(&scope, b), Some(value(Some(25_000), 1, 1)));
        assert_eq!(fresh.lookup(&scope, c), Some(value(Some(10_000), 0, 0)));
        assert_eq!(fresh.lookup(&scope, d), Some(value(None, 0, 0)));
        assert_eq!(fs::read(dir.join("reordered.log.gz")).unwrap(), archive);
    }

    #[test]
    fn corrupt_oversized_and_busy_cache_fall_back_without_lost_merge() {
        let area = TestArea::new();
        let repo = area.repo();
        let root = area.dir("server");
        let project = repo.create("Cache fallback").unwrap();
        let project = repo.add_root(&project.id(), "A", &root).unwrap();
        let scope = LogScope {
            project: project.id(),
            binding: project.roots()[0].binding(),
        };
        let dir = root.join("logs");
        fs::create_dir(&dir).unwrap();
        for name in ["a.log", "b.log"] {
            fs::write(dir.join(name), "[01:00:00 INFO]: a\n[01:01:00 INFO]: b\n").unwrap();
        }
        let cancel = AtomicBool::new(false);
        let logs = LogsRepository::new(&repo);
        let listing = logs.list(&scope, &cancel).unwrap();
        let a = &listing.rows[0];
        let b = &listing.rows[1];
        let storage = repo.storage_path();
        let cache = storage.join(CACHE_FILE);
        let value = LogAnalysis {
            duration: Some(Duration::from_secs(60)),
            counts: Some(LogSeverityCounts::default()),
        };
        DurationCache::store(storage, &scope, &[(a, value)]);
        // Simulate second account/process: the cache lock is best-effort,
        // so opening/measuring a log never waits behind cache persistence.
        let lock = local_metadata::try_cache_lock(storage, LOCK_FILE, true)
            .unwrap()
            .unwrap();
        let before = fs::read(&cache).unwrap();
        assert_eq!(
            logs.analyses(&scope, std::slice::from_ref(b), &cancel)
                .unwrap()[0]
                .1,
            Ok(value)
        );
        assert_eq!(fs::read(&cache).unwrap(), before);
        drop(lock);
        let another = ProjectRepository::new(storage.to_path_buf());
        LogsRepository::new(&another)
            .analyses(&scope, std::slice::from_ref(b), &cancel)
            .unwrap();
        let both = DurationCache::load(storage);
        assert_eq!(both.lookup(&scope, a), Some(value));
        assert_eq!(both.lookup(&scope, b), Some(value));
        for corrupt in [
            b"{broken".as_slice(),
            b"{\"version\":999,\"records\":[]}",
            b"{\"version\":1,\"records\":[]}",
        ] {
            fs::write(&cache, corrupt).unwrap();
            assert_eq!(DurationCache::load(storage).lookup(&scope, a), None);
            logs.analyses(&scope, &listing.rows, &cancel).unwrap();
            assert_eq!(DurationCache::load(storage).lookup(&scope, a), Some(value));
        }
        fs::File::create(&cache)
            .unwrap()
            .set_len(MAX_BYTES as u64 + 1)
            .unwrap();
        assert_eq!(DurationCache::load(storage).lookup(&scope, a), None);
        logs.analyses(&scope, &listing.rows, &cancel).unwrap();
        assert!(fs::metadata(&cache).unwrap().len() < MAX_BYTES as u64);
        assert_eq!(DurationCache::load(storage).lookup(&scope, b), Some(value));
        // A real v1 positive hit must never masquerade as zero warnings/errors.
        let old_cache = serde_json::json!({
            "version": 1,
            "records": [{ "key": Key::new(&scope, a).unwrap(), "value": {"millis": 60_000}}]
        });
        fs::write(&cache, serde_json::to_vec(&old_cache).unwrap()).unwrap();
        assert_eq!(DurationCache::load(storage).lookup(&scope, a), None);
        logs.analyses(&scope, &listing.rows, &cancel).unwrap();
        assert_eq!(DurationCache::load(storage).lookup(&scope, a), Some(value));
        // At the entry cap, drop oldest records rather than growing without a limit.
        let key = Key::new(&scope, a).unwrap();
        let mut bounded = DurationCache {
            records: (0..MAX_RECORDS)
                .map(|i| {
                    let mut key = key.clone();
                    key.relative = format!("logs/{}.log", i).into();
                    Record {
                        key,
                        value: Value::new(LogAnalysis::default()),
                    }
                })
                .collect(),
            ..DurationCache::default()
        };
        bounded.insert(&scope, a, value);
        assert_eq!(bounded.records.len(), MAX_RECORDS);
        assert_eq!(bounded.records[0].key.relative, Path::new("logs/1.log"));
    }
}
