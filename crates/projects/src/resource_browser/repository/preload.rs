//! Предзагрузка одного подтверждённого набора, с проверяемым возобновлением.
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use super::{
    Asset, MAX_EFFECT_BYTES, SoundCatalog, SoundError, SoundPreview, SoundRepository, Transfer,
    check_cancel, download_one, local_metadata, lock, matches_official, open_verified,
    preview_filename,
    quota::{self, PinPlan},
    usable, valid_hash, valid_version, verify_private_file,
};

const WORKERS: usize = 4;

/// Только уже проверенные и доступные локально уникальные файлы и байты.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SoundPreloadProgress {
    pub completed: u32,
    pub total: u32,
    pub ready_bytes: u64,
    pub total_bytes: u64,
}

/// Проверенное состояние локального кэша одного точного каталога на момент
/// сканирования. Снимок не разрешает сеть; Play повторно проверяет файл.
#[derive(Clone, Debug)]
pub struct SoundCacheSnapshot {
    version: Arc<str>,
    ready: Arc<BTreeMap<String, u64>>,
    progress: SoundPreloadProgress,
}

impl SoundCacheSnapshot {
    pub fn progress(&self) -> SoundPreloadProgress {
        self.progress
    }

    pub fn contains(&self, preview: &SoundPreview) -> bool {
        self.version == preview.version
            && self.ready.get(&preview.asset.hash).copied() == Some(preview.asset.size)
    }
}

struct Progress {
    value: SoundPreloadProgress,
    last: Instant,
}

impl Progress {
    fn add(&mut self, size: u64, report: &(dyn Fn(SoundPreloadProgress) + Sync)) {
        self.value.completed += 1;
        self.value.ready_bytes += size;
        if self.value.completed == self.value.total
            || self.last.elapsed() >= Duration::from_millis(50)
        {
            report(self.value);
            self.last = Instant::now();
        }
    }
}

/// Набор выводится из того же закрытого capability, что и отдельный Play.
/// Дубликат хэша с другим размером — повреждённые метаданные.
fn plan_entries(catalog: &SoundCatalog) -> Result<BTreeMap<String, SoundPreview>, SoundError> {
    if !valid_version(catalog.version()) {
        return Err(SoundError::InvalidVersion);
    }
    let mut entries = BTreeMap::<String, SoundPreview>::new();
    for event in catalog.events() {
        for variant in event.variants.iter() {
            let Some(asset) = &variant.asset else {
                continue;
            };
            if !valid_hash(&asset.hash) || asset.size == 0 || asset.size > MAX_EFFECT_BYTES {
                return Err(SoundError::Integrity);
            }
            if let Some(previous) = entries.get(&asset.hash) {
                if previous.asset != *asset {
                    return Err(SoundError::Integrity);
                }
                continue;
            }
            // Здесь нет создания capability из строк UI или произвольного
            // URL: запись получена только после классификации каталога.
            entries.insert(
                asset.hash.clone(),
                SoundPreview {
                    version: Arc::clone(&catalog.version),
                    event: Arc::clone(&event.id),
                    variant: Arc::clone(&variant.id),
                    asset: asset.clone(),
                    verified_in_process: catalog.verified_in_process,
                },
            );
        }
    }
    Ok(entries)
}

fn empty_progress(
    entries: &BTreeMap<String, SoundPreview>,
) -> Result<SoundPreloadProgress, SoundError> {
    Ok(SoundPreloadProgress {
        completed: 0,
        total: u32::try_from(entries.len()).map_err(|_| SoundError::Limit)?,
        ready_bytes: 0,
        total_bytes: entries
            .values()
            .try_fold(0u64, |sum, request| sum.checked_add(request.asset.size))
            .ok_or(SoundError::Limit)?,
    })
}

fn verified_ready(
    directory: &Path,
    entries: &BTreeMap<String, SoundPreview>,
    cancel: &AtomicBool,
) -> Result<BTreeMap<String, u64>, SoundError> {
    let mut ready = BTreeMap::new();
    for (hash, request) in entries {
        check_cancel(cancel)?;
        let name = preview_filename(request)?;
        if usable(open_verified(directory, &name, &request.asset, cancel))?.is_some() {
            ready.insert(hash.clone(), request.asset.size);
        }
    }
    Ok(ready)
}

fn confirmed_plan(
    catalog: &SoundCatalog,
    entries: &BTreeMap<String, SoundPreview>,
    current: &SoundCatalog,
) -> Result<(), SoundError> {
    if current.version() != catalog.version() || !current.verified_in_process {
        return Err(SoundError::Integrity);
    }
    let refreshed = plan_entries(current)?;
    if refreshed.len() != entries.len()
        || entries.iter().any(|(hash, request)| {
            refreshed
                .get(hash)
                .is_none_or(|entry| entry.asset != request.asset)
                || !matches_official(current, request)
        })
    {
        // Нельзя продолжать по старой карте, даже если изменился только
        // разрешённый вариант или один из хэшей отсутствует.
        return Err(SoundError::Integrity);
    }
    Ok(())
}

fn pin_plan(
    catalog: &SoundCatalog,
    entries: &BTreeMap<String, SoundPreview>,
) -> Result<PinPlan, SoundError> {
    let objects = entries
        .values()
        .map(|request| Ok((preview_filename(request)?, request.asset.size)))
        .collect::<Result<_, SoundError>>()?;
    let plan = PinPlan {
        version: catalog.version().to_owned(),
        objects,
    };
    plan.validate()?;
    Ok(plan)
}

impl SoundRepository {
    /// Только локальная проверка доступности разрешённых вариантов при
    /// открытой панели. Не создаёт хранилище, не закрепляет и не вытесняет
    /// файлы, не запрашивает сеть и не запускает проигрыватель.
    pub fn inspect_cache(
        &self,
        catalog: &SoundCatalog,
        cancel: &AtomicBool,
    ) -> Result<SoundCacheSnapshot, SoundError> {
        check_cancel(cancel)?;
        let entries = plan_entries(catalog)?;
        let mut progress = empty_progress(&entries)?;
        let ready = if let Some(directory) = self.directory(false)? {
            verified_ready(directory.path(), &entries, cancel)?
        } else {
            BTreeMap::new()
        };
        check_cancel(cancel)?;
        progress.completed = ready.len() as u32;
        progress.ready_bytes = ready.values().copied().sum();
        Ok(SoundCacheSnapshot {
            version: Arc::clone(&catalog.version),
            ready: Arc::new(ready),
            progress,
        })
    }

    /// Предзаполняет общий кэш только положительно классифицированными
    /// эффектами версии. Повторный запуск проверяет уже сохранённые записи
    /// и получает лишь недостающие, без запуска проигрывателя.
    pub fn preload(
        &self,
        catalog: &SoundCatalog,
        cancel: &AtomicBool,
        report: &(dyn Fn(SoundPreloadProgress) + Sync),
    ) -> Result<(), SoundError> {
        self.preload_with(
            catalog,
            cancel,
            report,
            |version| self.refresh(version, cancel),
            || {
                let mut transfer = Transfer::new(cancel, &|_| {});
                move |asset: &Asset, out: &mut dyn Write| {
                    transfer.asset_into_next(asset, MAX_EFFECT_BYTES, out)
                }
            },
        )
    }

    fn preload_with<F, W>(
        &self,
        catalog: &SoundCatalog,
        cancel: &AtomicBool,
        report: &(dyn Fn(SoundPreloadProgress) + Sync),
        refresh: impl FnOnce(&str) -> Result<SoundCatalog, SoundError>,
        factory: F,
    ) -> Result<(), SoundError>
    where
        F: Fn() -> W + Sync,
        W: FnMut(&Asset, &mut dyn Write) -> Result<(), SoundError>,
    {
        check_cancel(cancel)?;
        let entries = plan_entries(catalog)?;
        let pins = pin_plan(catalog, &entries)?;
        let mut initial = empty_progress(&entries)?;
        report(initial);
        if entries.is_empty() {
            return Ok(());
        }
        let directory = self.directory(true)?.ok_or(SoundError::Storage)?;
        // Только один полный резерв на хранилище, в том числе между
        // экземплярами приложения. После падения ОС снимает lease;
        // другой владелец может заменить сохранённый план.
        let lease = local_metadata::try_cache_lock(directory.path(), quota::PLAN_LOCK, true)
            .map_err(|_| SoundError::Storage)?
            .ok_or(SoundError::Storage)?;
        verify_private_file(&lease).map_err(|_| SoundError::Storage)?;
        let ready: BTreeMap<String, u64> = verified_ready(directory.path(), &entries, cancel)?
            .into_iter()
            .map(|(hash, size)| (format!("{hash}.ogg"), size))
            .collect();
        let mut refresh = Some(refresh);
        let mut trusted = catalog.verified_in_process;
        let mut confirm = || -> Result<(), SoundError> {
            let refresh = refresh.take().ok_or(SoundError::Integrity)?;
            let current = refresh(catalog.version())?;
            confirmed_plan(catalog, &entries, &current)
        };
        // Если проверенная локальная часть уже есть, показать её до DNS,
        // но сначала защитить найденное от параллельного вытеснения.
        // На ошибке подтверждения этот честный промежуточный прогресс
        // сохраняется; никаких прав на загрузку остальных он не даёт.
        let publish_ready = |progress: &mut SoundPreloadProgress| -> Result<_, SoundError> {
            if ready.is_empty() {
                return Ok(BTreeSet::new());
            }
            let present = {
                let _lock = lock(directory.path(), cancel)?;
                quota::reserve_ready(directory.path(), catalog.version(), &ready, cancel)?
            };
            progress.completed = present.len() as u32;
            progress.ready_bytes = present.iter().map(|name| ready[name]).sum();
            if !present.is_empty() {
                report(*progress);
            }
            Ok(present)
        };
        let mut pinned_ready = BTreeSet::new();
        if !trusted && ready.len() != entries.len() {
            pinned_ready = publish_ready(&mut initial)?;
            confirm()?;
            trusted = true;
        }
        let reserved = {
            let _lock = lock(directory.path(), cancel)?;
            quota::reserve_plan(directory.path(), pins, !trusted, cancel)?
        };
        let (reservation, present) = match reserved {
            Some(reserved) => reserved,
            None => {
                // Пока проверяли локальный снимок, другая операция могла
                // вытеснить запись. Сохраняем действительно найденное,
                // прежде чем подтверждать карту и получать недостающее.
                pinned_ready = publish_ready(&mut initial)?;
                confirm()?;
                let _lock = lock(directory.path(), cancel)?;
                quota::reserve_plan(
                    directory.path(),
                    pin_plan(catalog, &entries)?,
                    false,
                    cancel,
                )?
                .ok_or(SoundError::Integrity)?
            }
        };
        // Полный резерв обязан включать ранее опубликованную локальную
        // часть: она уже закреплена тем же lease. Не допускаем повторного
        // начисления и регрессии счётчика при переходе к полному набору.
        if !pinned_ready.is_subset(&present) {
            return Err(SoundError::Integrity);
        }
        initial.completed = 0;
        initial.ready_bytes = 0;
        let mut pending = Vec::new();
        for request in entries.into_values() {
            let name = preview_filename(&request)?;
            if ready.contains_key(&name) && present.contains(&name) {
                initial.completed += 1;
                initial.ready_bytes += request.asset.size;
            } else {
                pending.push(request);
            }
        }
        report(initial);
        if pending.is_empty() {
            return Ok(());
        }
        let progress = Mutex::new(Progress {
            value: initial,
            last: Instant::now(),
        });
        let cursor = AtomicUsize::new(0);
        let stopped = AtomicBool::new(false);
        let first_error = Mutex::<Option<SoundError>>::new(None);
        let fail = |error| {
            if let Ok(mut first) = first_error.lock()
                && first.is_none()
            {
                *first = Some(error);
            }
            stopped.store(true, Ordering::Release);
        };
        thread::scope(|scope| {
            let mut workers = Vec::new();
            for index in 0..WORKERS.min(pending.len()) {
                let active = thread::Builder::new()
                    .name(format!("msstudio-sound-preload-{index}"))
                    .spawn_scoped(scope, || {
                        let mut fetch = factory();
                        loop {
                            if stopped.load(Ordering::Acquire) {
                                break;
                            }
                            if let Err(error) = check_cancel(cancel) {
                                fail(error);
                                break;
                            }
                            let index = cursor.fetch_add(1, Ordering::Relaxed);
                            let Some(request) = pending.get(index) else {
                                break;
                            };
                            let result = download_one(
                                directory.path(),
                                request,
                                cancel,
                                |asset, out| fetch(asset, out),
                                Some(&reservation),
                            );
                            match result {
                                Ok(file) => {
                                    drop(file);
                                    match progress.lock() {
                                        Ok(mut progress) => {
                                            progress.add(request.asset.size, report)
                                        }
                                        Err(_) => {
                                            fail(SoundError::Storage);
                                            break;
                                        }
                                    }
                                }
                                Err(error) => {
                                    fail(error);
                                    break;
                                }
                            }
                        }
                    });
                match active {
                    Ok(worker) => workers.push(worker),
                    Err(_) => {
                        fail(SoundError::Storage);
                        break;
                    }
                }
            }
            for worker in workers {
                if worker.join().is_err() {
                    fail(SoundError::Storage);
                }
            }
        });
        let final_progress = progress
            .into_inner()
            .map_err(|_| SoundError::Storage)?
            .value;
        report(final_progress);
        check_cancel(cancel)?;
        if let Some(error) = first_error.into_inner().map_err(|_| SoundError::Storage)? {
            return Err(error);
        }
        if final_progress.completed != final_progress.total
            || final_progress.ready_bytes != final_progress.total_bytes
        {
            return Err(SoundError::Integrity);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource_browser::catalog;
    use sha1::{Digest, Sha1};
    use std::{collections::BTreeMap, sync::mpsc};

    const VERSION: &str = "26.4";
    const A: &[u8] = b"OggSsynthetic-a";
    const B: &[u8] = b"OggSsynthetic-bb";
    const DENIED: &[u8] = b"OggSsynthetic-denied";

    fn asset(bytes: &[u8]) -> Asset {
        Asset {
            hash: format!("{:x}", Sha1::digest(bytes)),
            size: bytes.len() as u64,
        }
    }

    fn sample_catalog(verified: bool, a: &[u8]) -> SoundCatalog {
        catalog(
            VERSION,
            r#"{
            "block.example.one":{"sounds":["block/test/a","block/test/alias"]},
            "block.example.two":{"sounds":["block/test/b","block/test/a"]},
            "block.example.forbidden":{"sounds":["block/test/denied"]},
            "music.fake":{"sounds":["music/example"]}
        }"#,
            &BTreeMap::from([
                ("minecraft/sounds/block/test/a.ogg".into(), asset(a)),
                ("minecraft/sounds/block/test/alias.ogg".into(), asset(a)),
                ("minecraft/sounds/block/test/b.ogg".into(), asset(B)),
                (
                    "minecraft/sounds/block/test/denied.ogg".into(),
                    asset(DENIED),
                ),
                ("minecraft/sounds/music/example.ogg".into(), asset(DENIED)),
            ]),
            verified,
        )
        .unwrap()
    }

    fn write_sample(asset: &Asset, out: &mut dyn Write) -> Result<(), SoundError> {
        let bytes = if asset.hash == self::asset(A).hash {
            A
        } else if asset.hash == self::asset(B).hash {
            B
        } else {
            panic!("unapproved hash")
        };
        out.write_all(bytes).map_err(|_| SoundError::Storage)
    }

    #[test]
    fn preload_deduplicates_hashes_and_resumes_entirely_offline_without_forbidden_fetch() {
        let tmp = tempfile::tempdir().unwrap();
        let repository = SoundRepository::new(tmp.path().join("sounds"));
        let cancel = AtomicBool::new(false);
        let progress = Mutex::new(Vec::new());
        let fetched = Mutex::new(Vec::new());
        let trusted = sample_catalog(true, A);
        repository
            .preload_with(
                &trusted,
                &cancel,
                &|value| progress.lock().unwrap().push(value),
                |_| panic!("trusted catalog"),
                || {
                    |asset: &Asset, out: &mut dyn Write| {
                        fetched.lock().unwrap().push(asset.hash.clone());
                        write_sample(asset, out)
                    }
                },
            )
            .unwrap();
        let mut hashes = fetched.into_inner().unwrap();
        hashes.sort();
        let mut expected = vec![asset(A).hash, asset(B).hash];
        expected.sort();
        assert_eq!(hashes, expected);
        let progress = progress.into_inner().unwrap();
        assert_eq!(progress.first().unwrap().completed, 0);
        assert_eq!(
            progress.last().unwrap(),
            &SoundPreloadProgress {
                completed: 2,
                total: 2,
                ready_bytes: (A.len() + B.len()) as u64,
                total_bytes: (A.len() + B.len()) as u64
            }
        );
        assert!(
            progress
                .windows(2)
                .all(|pair| pair[0].completed <= pair[1].completed
                    && pair[0].ready_bytes <= pair[1].ready_bytes)
        );
        assert!(
            !repository
                .root
                .join(format!("{}.ogg", asset(DENIED).hash))
                .exists()
        );
        let cached = sample_catalog(false, A);
        repository
            .preload_with(
                &cached,
                &cancel,
                &|_| {},
                |_| panic!("all verified, no metadata network"),
                || |_: &Asset, _: &mut dyn Write| panic!("no audio network"),
            )
            .unwrap();
    }

    #[test]
    fn partial_ready_progress_is_reported_before_failed_metadata_refresh_without_fetch() {
        let tmp = tempfile::tempdir().unwrap();
        let repository = SoundRepository::new(tmp.path().join("sounds"));
        let cancel = AtomicBool::new(false);
        let trusted = sample_catalog(true, A);
        let a = trusted.preview("minecraft:block.example.one", 0).unwrap();
        repository
            .open_preview_with(&a, &cancel, |_| panic!("trusted"), write_sample)
            .unwrap();
        let disk = sample_catalog(false, A);
        let events = Mutex::new(Vec::new());
        let expected = SoundPreloadProgress {
            completed: 1,
            total: 2,
            ready_bytes: A.len() as u64,
            total_bytes: (A.len() + B.len()) as u64,
        };
        let result = repository.preload_with(
            &disk,
            &cancel,
            &|value| events.lock().unwrap().push(value),
            |_| {
                // DNS/metadata failure happens after verified local progress.
                assert_eq!(events.lock().unwrap().last(), Some(&expected));
                Err(SoundError::Network)
            },
            || |_: &Asset, _: &mut dyn Write| panic!("no audio fetch after metadata failure"),
        );
        assert_eq!(result, Err(SoundError::Network));
        assert_eq!(events.into_inner().unwrap().last(), Some(&expected));
        assert_eq!(
            repository.inspect_cache(&disk, &cancel).unwrap().progress(),
            expected
        );
        assert!(
            !repository
                .root
                .join(format!("{}.ogg", asset(B).hash))
                .exists()
        );
    }

    #[test]
    fn local_inspection_is_lazy_exact_and_marks_only_hash_verified_variants() {
        let tmp = tempfile::tempdir().unwrap();
        let repository = SoundRepository::new(tmp.path().join("sounds"));
        let cancel = AtomicBool::new(false);
        let cat = sample_catalog(true, A);
        let a = cat.preview("minecraft:block.example.one", 0).unwrap();
        let b = cat.preview("minecraft:block.example.two", 1).unwrap();
        assert_eq!(b.asset.hash, asset(B).hash);
        let absent = repository.inspect_cache(&cat, &cancel).unwrap();
        assert_eq!(
            absent.progress(),
            SoundPreloadProgress {
                completed: 0,
                total: 2,
                ready_bytes: 0,
                total_bytes: (A.len() + B.len()) as u64,
            }
        );
        assert!(!absent.contains(&a));
        assert!(!repository.root.exists());
        repository
            .open_preview_with(&a, &cancel, |_| panic!("trusted"), write_sample)
            .unwrap();
        let partial = repository.inspect_cache(&cat, &cancel).unwrap();
        assert_eq!(partial.progress().completed, 1);
        assert_eq!(partial.progress().ready_bytes, A.len() as u64);
        assert!(partial.contains(&a));
        assert!(partial.contains(&cat.preview("minecraft:block.example.one", 1).unwrap()));
        assert!(!partial.contains(&b));
        let mut wrong = a.clone();
        wrong.version = Arc::from("26.3");
        assert!(!partial.contains(&wrong));
        wrong.version = Arc::clone(&a.version);
        wrong.asset.size += 1;
        assert!(!partial.contains(&wrong));
        let file = repository.root.join(format!("{}.ogg", a.asset.hash));
        std::fs::write(&file, b"corrupt").unwrap();
        let checked = repository.inspect_cache(&cat, &cancel).unwrap();
        assert_eq!(checked.progress().completed, 0);
        assert!(!checked.contains(&a));
        // Inspection does not repair or remove even a known bad cache file.
        assert_eq!(std::fs::read(file).unwrap(), b"corrupt");
    }

    #[test]
    fn disk_metadata_miss_revalidates_once_and_rejects_forged_hash_before_fetch() {
        let tmp = tempfile::tempdir().unwrap();
        let repository = SoundRepository::new(tmp.path().join("sounds"));
        let cancel = AtomicBool::new(false);
        let forged = sample_catalog(false, b"OggSforged");
        let refreshes = AtomicUsize::new(0);
        assert_eq!(
            repository.preload_with(
                &forged,
                &cancel,
                &|_| {},
                |_| {
                    refreshes.fetch_add(1, Ordering::SeqCst);
                    Ok(sample_catalog(true, A))
                },
                || |_: &Asset, _: &mut dyn Write| panic!("forged plan must not fetch")
            ),
            Err(SoundError::Integrity)
        );
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
        let disk = sample_catalog(false, A);
        repository
            .preload_with(
                &disk,
                &cancel,
                &|_| {},
                |_| {
                    refreshes.fetch_add(1, Ordering::SeqCst);
                    Ok(sample_catalog(true, A))
                },
                || write_sample,
            )
            .unwrap();
        assert_eq!(refreshes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn interrupted_preload_retains_completed_file_and_only_fetches_missing_on_retry() {
        let tmp = tempfile::tempdir().unwrap();
        let repository = SoundRepository::new(tmp.path().join("sounds"));
        let cancel = AtomicBool::new(false);
        let trusted = sample_catalog(true, A);
        let a = trusted.preview("minecraft:block.example.one", 0).unwrap();
        // Один файл уже получен ранее выбранным Play.
        repository
            .open_preview_with(&a, &cancel, |_| panic!("trusted"), write_sample)
            .unwrap();
        let disk = sample_catalog(false, A);
        let fetched = AtomicUsize::new(0);
        let progress = Mutex::new(Vec::new());
        let result = repository.preload_with(
            &disk,
            &cancel,
            &|value| progress.lock().unwrap().push(value),
            |_| Ok(trusted.clone()),
            || {
                |asset: &Asset, out: &mut dyn Write| {
                    assert_eq!(asset.hash, self::asset(B).hash);
                    write_sample(asset, out)?;
                    cancel.store(true, Ordering::Release);
                    Err(SoundError::Cancelled)
                }
            },
        );
        assert_eq!(result, Err(SoundError::Cancelled));
        assert!(
            repository
                .root
                .join(format!("{}.ogg", asset(A).hash))
                .exists()
        );
        assert!(
            !repository
                .root
                .join(format!("{}.ogg", asset(B).hash))
                .exists()
        );
        cancel.store(false, Ordering::Release);
        repository
            .preload_with(
                &disk,
                &cancel,
                &|_| {},
                |_| Ok(trusted.clone()),
                || {
                    |asset: &Asset, out: &mut dyn Write| {
                        assert_eq!(asset.hash, self::asset(B).hash);
                        fetched.fetch_add(1, Ordering::SeqCst);
                        write_sample(asset, out)
                    }
                },
            )
            .unwrap();
        assert_eq!(fetched.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cached_play_and_short_publication_lock_are_available_during_pending_transfer() {
        let tmp = tempfile::tempdir().unwrap();
        let repository = SoundRepository::new(tmp.path().join("sounds"));
        let cancel = AtomicBool::new(false);
        let cat = sample_catalog(true, A);
        let ready = cat.preview("minecraft:block.example.one", 0).unwrap();
        repository
            .open_preview_with(&ready, &cancel, |_| panic!("trusted"), write_sample)
            .unwrap();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        thread::scope(|scope| {
            let task = scope.spawn(|| {
                repository.preload_with(
                    &cat,
                    &cancel,
                    &|_| {},
                    |_| panic!("trusted"),
                    || {
                        |asset: &Asset, out: &mut dyn Write| {
                            entered_tx.send(()).unwrap();
                            release_rx
                                .lock()
                                .unwrap()
                                .recv_timeout(Duration::from_secs(2))
                                .unwrap();
                            write_sample(asset, out)
                        }
                    },
                )
            });
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let mut file = repository
                .open_cached_preview(&ready, &cancel)
                .unwrap()
                .unwrap();
            use std::io::Read;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, A);
            let directory = repository.directory(false).unwrap().unwrap();
            let short = lock(directory.path(), &cancel).unwrap();
            drop(short);
            release_tx.send(()).unwrap();
            assert_eq!(task.join().unwrap(), Ok(()));
        });
    }
}
