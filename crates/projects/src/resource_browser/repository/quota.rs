//! Одна карта дискового кэша и резерв целого активного набора. Общий lock
//! удерживается только на локальной стадии резерва/атомарной публикации.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::Path,
    sync::atomic::AtomicBool,
    time::SystemTime,
};

use serde::{Deserialize, Serialize};

use super::{
    Asset, CACHE_ENTRIES, CACHE_FORMAT, CACHE_LIMIT, CATALOG_LIMIT, Cache, MAX_EFFECT_BYTES,
    STAGE_PREFIX, STAGE_RANDOM_LEN, SoundError, catalog_filename, check_cancel, local_metadata,
    open_cache_file, safe_open, valid_hash, valid_version, verify_open,
};
use crate::minecraft_resources::policy::MAX_SOUND_INDEX_ENTRIES;

const PLAN_FILE: &str = "preload-plan-v1.json";
pub(crate) const PLAN_LOCK: &str = "preload.lock";
const PLAN_LIMIT: usize = 2_000_000;

#[derive(Serialize, Deserialize)]
pub(super) struct PinPlan {
    pub version: String,
    pub objects: BTreeMap<String, u64>,
}

impl PinPlan {
    pub(super) fn validate(&self) -> Result<(), SoundError> {
        if !valid_version(&self.version) || self.objects.len() > MAX_SOUND_INDEX_ENTRIES {
            return Err(SoundError::Format);
        }
        let mut bytes = 0u64;
        for (name, &size) in &self.objects {
            if !name.strip_suffix(".ogg").is_some_and(valid_hash)
                || size == 0
                || size > MAX_EFFECT_BYTES
            {
                return Err(SoundError::Format);
            }
            bytes = bytes.checked_add(size).ok_or(SoundError::Limit)?;
        }
        // Весь набор и служебные записи должны помещаться до начала
        // вытеснения; резерв не допускает цикла скачивание → удаление.
        if bytes
            .checked_add(CATALOG_LIMIT + PLAN_LIMIT as u64)
            .ok_or(SoundError::Limit)?
            > CACHE_LIMIT
            || self.objects.len() + 2 > CACHE_ENTRIES
        {
            return Err(SoundError::Limit);
        }
        Ok(())
    }
}

/// Создаётся только после фиксации полного резерва под отдельным lease
/// предзагрузки. Никогда не передаётся наружу и не разрешает сетевой доступ.
pub(super) struct Reservation(PinPlan);

impl Reservation {
    pub(super) fn contains(&self, name: &str, size: u64) -> bool {
        self.0.objects.get(name).copied() == Some(size)
    }
}

struct Entry {
    size: u64,
    modified: SystemTime,
}

type Inventory = BTreeMap<String, Entry>;

pub(crate) fn staging_name(name: &str) -> bool {
    name.strip_prefix(STAGE_PREFIX).is_some_and(|suffix| {
        suffix.len() == STAGE_RANDOM_LEN && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

/// Объекты и неактивный резерв: очистка не удаляет каталог звуковых ID.
pub(crate) fn audio_cache_name(name: &str) -> bool {
    name == PLAN_FILE || name.strip_suffix(".ogg").is_some_and(valid_hash)
}

/// Отдельно удаляемые метаданные подтверждённых версий.
pub(crate) fn metadata_cache_name(name: &str) -> bool {
    name.strip_prefix(CACHE_FORMAT)
        .and_then(|name| name.strip_suffix(".json"))
        .is_some_and(valid_version)
}

fn owned_name(name: &str) -> bool {
    audio_cache_name(name) || metadata_cache_name(name) || staging_name(name)
}

fn inventory(directory: &Path, cancel: &AtomicBool) -> Result<Inventory, SoundError> {
    let mut files = Inventory::new();
    for (number, entry) in fs::read_dir(directory)
        .map_err(|_| SoundError::Storage)?
        .enumerate()
    {
        check_cancel(cancel)?;
        // Ограничиваем и число чужих имён, не удаляя их. Небольшой запас
        // нужен lock-файлам и одновременно записываемым временным объектам.
        if number >= CACHE_ENTRIES + 64 {
            return Err(SoundError::Limit);
        }
        let entry = entry.map_err(|_| SoundError::Storage)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !owned_name(name) {
            continue;
        }
        let metadata = match fs::symlink_metadata(entry.path()) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(SoundError::Storage),
        };
        if !metadata.is_file() || safe_open::is_indirect(&metadata) {
            return Err(SoundError::Storage);
        }
        files.insert(
            name.to_owned(),
            Entry {
                size: metadata.len(),
                modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            },
        );
    }
    Ok(files)
}

fn current_plan(directory: &Path, cancel: &AtomicBool) -> Result<Option<PinPlan>, SoundError> {
    let Some(file) = open_cache_file(directory, PLAN_FILE)? else {
        return Ok(None);
    };
    if file.metadata().map_err(|_| SoundError::Storage)?.len() > PLAN_LIMIT as u64 {
        return Err(SoundError::Limit);
    }
    let mut bytes = Vec::new();
    file.take(PLAN_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| SoundError::Storage)?;
    check_cancel(cancel)?;
    if bytes.len() > PLAN_LIMIT {
        return Err(SoundError::Limit);
    }
    let plan: PinPlan = serde_json::from_slice(&bytes).map_err(|_| SoundError::Format)?;
    plan.validate()?;
    Ok(Some(plan))
}

#[derive(Clone, Copy)]
struct Usage {
    bytes: u64,
    entries: usize,
}

fn usage(
    files: &Inventory,
    plan: Option<&PinPlan>,
    addition: (&str, u64),
) -> Result<Usage, SoundError> {
    let mut usage = Usage {
        bytes: files
            .values()
            .try_fold(0u64, |sum, entry| sum.checked_add(entry.size))
            .ok_or(SoundError::Limit)?,
        entries: files.len(),
    };
    let mut account = |name: &str, expected: u64| -> Result<(), SoundError> {
        let existing = files.get(name).map(|entry| entry.size);
        usage.bytes = usage
            .bytes
            .checked_add(expected.saturating_sub(existing.unwrap_or(0)))
            .ok_or(SoundError::Limit)?;
        usage.entries += usize::from(existing.is_none());
        Ok(())
    };
    if let Some(plan) = plan {
        for (name, &size) in &plan.objects {
            if name != addition.0 {
                account(name, size)?;
            }
        }
    }
    let expected = plan
        .and_then(|plan| plan.objects.get(addition.0).copied())
        .unwrap_or(0)
        .max(addition.1);
    account(addition.0, expected)?;
    Ok(usage)
}

fn verified_old(directory: &Path, name: &str, cancel: &AtomicBool) -> Result<bool, SoundError> {
    check_cancel(cancel)?;
    let Some(mut file) = open_cache_file(directory, name)? else {
        return Ok(false);
    };
    let size = file.metadata().map_err(|_| SoundError::Storage)?.len();
    if let Some(hash) = name.strip_suffix(".ogg").filter(|hash| valid_hash(hash)) {
        if size == 0 || size > MAX_EFFECT_BYTES {
            return Ok(false);
        }
        return match verify_open(
            &mut file,
            &Asset {
                hash: hash.to_owned(),
                size,
            },
            cancel,
        ) {
            Ok(()) => Ok(true),
            Err(SoundError::Format | SoundError::Integrity | SoundError::Limit) => Ok(false),
            Err(error) => Err(error),
        };
    }
    let Some(version) = name
        .strip_prefix(CACHE_FORMAT)
        .and_then(|name| name.strip_suffix(".json"))
        .filter(|version| valid_version(version))
    else {
        return Ok(false);
    };
    if size > CATALOG_LIMIT {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    file.take(CATALOG_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| SoundError::Storage)?;
    check_cancel(cancel)?;
    if bytes.len() as u64 > CATALOG_LIMIT {
        return Ok(false);
    }
    let Ok(cache) = serde_json::from_slice::<Cache>(&bytes) else {
        return Ok(false);
    };
    match cache.validate(version, cancel) {
        Ok(()) => Ok(true),
        Err(SoundError::Cancelled) => Err(SoundError::Cancelled),
        Err(_) => Ok(false),
    }
}

/// Однократный расчёт квоты. Вытесняем только проверенные собственные
/// записи вне активного набора и только если смогли найти достаточно места.
fn ensure_capacity(
    directory: &Path,
    files: &mut Inventory,
    plan: Option<&PinPlan>,
    addition: (&str, u64),
    budget: Usage,
    allow_eviction: bool,
    cancel: &AtomicBool,
) -> Result<(), SoundError> {
    let mut used = usage(files, plan, addition)?;
    let fits = |usage: Usage| usage.bytes <= budget.bytes && usage.entries <= budget.entries;
    if fits(used) {
        return Ok(());
    }
    if !allow_eviction {
        return Err(SoundError::Limit);
    }
    let pinned_catalog = plan
        .map(|plan| catalog_filename(&plan.version))
        .transpose()?;
    let mut candidates: Vec<_> = files
        .iter()
        .filter(|(name, _)| {
            name.as_str() != PLAN_FILE
                && !staging_name(name)
                && name.as_str() != addition.0
                && pinned_catalog.as_ref() != Some(*name)
                && !plan.is_some_and(|plan| plan.objects.contains_key(name.as_str()))
        })
        .map(|(name, entry)| (entry.modified, name.clone(), entry.size))
        .collect();
    candidates.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let mut removals = Vec::new();
    for (_, name, size) in candidates {
        check_cancel(cancel)?;
        if !verified_old(directory, &name, cancel)? {
            continue;
        }
        removals.push(name);
        used.bytes -= size;
        used.entries -= 1;
        if fits(used) {
            break;
        }
    }
    if !fits(used) {
        return Err(SoundError::Limit);
    }
    for name in removals {
        check_cancel(cancel)?;
        // Каталог приватный, запись проверена через безопасный дескриптор,
        // общий lock удерживается его владельцем. Произвольные имена и
        // битые/чужие файлы не удаляются.
        fs::remove_file(directory.join(&name)).map_err(|_| SoundError::Storage)?;
        files.remove(&name);
    }
    Ok(())
}

fn budget() -> Usage {
    Usage {
        bytes: CACHE_LIMIT,
        entries: CACHE_ENTRIES,
    }
}

/// Одиночная запись учитывает недостающие объекты текущего полного плана.
/// Сетевой поток предзагрузки при этом не удерживает глобальный lock.
pub(super) fn reserve_single(
    directory: &Path,
    name: &str,
    size: u64,
    publishing_stage: Option<&str>,
    cancel: &AtomicBool,
) -> Result<(), SoundError> {
    let plan = current_plan(directory, cancel)?;
    let mut files = inventory(directory, cancel)?;
    // Публикация заменит ровно собственный staging, а не вновь выделит
    // этот объём. Другие временные/оставшиеся после падения записи считаем.
    if let Some(stage) = publishing_stage.filter(|name| staging_name(name)) {
        files.remove(stage);
    }
    ensure_capacity(
        directory,
        &mut files,
        plan.as_ref(),
        (name, size),
        budget(),
        true,
        cancel,
    )
}

/// Из ранее проверенных дескрипторов сохраняем только записи, которые
/// по-прежнему присутствуют под общим lock. Дисковый снимок нельзя
/// использовать для вытеснения: этот резерв защищает лишь найденное.
fn present_objects(files: &Inventory, objects: &BTreeMap<String, u64>) -> BTreeSet<String> {
    objects
        .iter()
        .filter(|(name, size)| {
            files
                .get(name.as_str())
                .is_some_and(|entry| entry.size == **size)
        })
        .map(|(name, _)| name.clone())
        .collect()
}

fn publish_plan(
    directory: &Path,
    files: &mut Inventory,
    plan: &PinPlan,
    allow_eviction: bool,
    cancel: &AtomicBool,
) -> Result<(), SoundError> {
    plan.validate()?;
    // Старый plan-файл можно заменить только как собственную обычную
    // запись. Его содержимое не авторизует загрузку новых ресурсов.
    let existing = open_cache_file(directory, PLAN_FILE)?;
    let bytes = local_metadata::encode_json(plan, PLAN_LIMIT).map_err(|error| {
        if error.kind() == io::ErrorKind::FileTooLarge {
            SoundError::Limit
        } else {
            SoundError::Storage
        }
    })?;
    ensure_capacity(
        directory,
        files,
        Some(plan),
        (PLAN_FILE, bytes.len() as u64),
        budget(),
        allow_eviction,
        cancel,
    )?;
    check_cancel(cancel)?;
    drop(existing);
    local_metadata::atomic_write(directory, PLAN_FILE, &bytes).map_err(|_| SoundError::Storage)
}

/// Закрепляем подтверждённое локальное подмножество перед возможным
/// сетевым ожиданием. Оно не выдаёт Reservation для сетевой публикации,
/// не резервирует отсутствующие файлы и никогда не вытесняет записи.
pub(super) fn reserve_ready(
    directory: &Path,
    version: &str,
    ready: &BTreeMap<String, u64>,
    cancel: &AtomicBool,
) -> Result<BTreeSet<String>, SoundError> {
    if ready.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut files = inventory(directory, cancel)?;
    let present = present_objects(&files, ready);
    if !present.is_empty() {
        let plan = PinPlan {
            version: version.to_owned(),
            objects: ready
                .iter()
                .filter(|(name, _)| present.contains(*name))
                .map(|(name, size)| (name.clone(), *size))
                .collect(),
        };
        publish_plan(directory, &mut files, &plan, false, cancel)?;
    }
    Ok(present)
}

/// Вызывается под общим lock и отдельным preload lease. План сохраняется
/// в кэше после отмены/падения, но следующий владелец lease может заменить
/// его. Возврат None означает, что считавшийся полностью локальным снимок
/// изменился; сначала требуется официальное подтверждение метаданных.
pub(super) fn reserve_plan(
    directory: &Path,
    plan: PinPlan,
    require_complete: bool,
    cancel: &AtomicBool,
) -> Result<Option<(Reservation, BTreeSet<String>)>, SoundError> {
    plan.validate()?;
    let mut files = inventory(directory, cancel)?;
    let present = present_objects(&files, &plan.objects);
    if require_complete && present.len() != plan.objects.len() {
        return Ok(None);
    }
    publish_plan(directory, &mut files, &plan, !require_complete, cancel)?;
    Ok(Some((Reservation(plan), present)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha1::{Digest, Sha1};

    fn store(directory: &Path, bytes: &[u8]) -> String {
        let name = format!("{:x}.ogg", Sha1::digest(bytes));
        local_metadata::atomic_write(directory, &name, bytes).unwrap();
        name
    }

    #[test]
    fn quota_pins_whole_plan_and_evicts_only_verified_old_entries_under_pressure() {
        let area = tempfile::tempdir().unwrap();
        let directory = area.path();
        let cancel = AtomicBool::new(false);
        let current = store(directory, b"OggS-current");
        let old = store(directory, b"OggS-old");
        let damaged = format!("{}.ogg", "a".repeat(40));
        local_metadata::atomic_write(directory, &damaged, b"bad").unwrap();
        local_metadata::atomic_write(directory, "unrelated.txt", b"outside managed names").unwrap();
        let missing = format!("{}.ogg", "b".repeat(40));
        let plan = PinPlan {
            version: "26.4".into(),
            objects: BTreeMap::from([(current.clone(), 12), (missing, 20)]),
        };
        let mut files = inventory(directory, &cancel).unwrap();
        let projected = usage(&files, Some(&plan), ("v1-26.4.json", 4)).unwrap();
        assert_eq!(projected.bytes, 12 + 8 + 3 + 20 + 4);
        ensure_capacity(
            directory,
            &mut files,
            Some(&plan),
            ("v1-26.4.json", 4),
            Usage {
                bytes: projected.bytes - 8,
                entries: 16,
            },
            true,
            &cancel,
        )
        .unwrap();
        assert!(directory.join(current).exists());
        assert!(!directory.join(old).exists());
        assert!(directory.join(damaged).exists());
        assert!(directory.join("unrelated.txt").exists());
    }

    #[test]
    fn ready_subset_excludes_disappeared_or_replaced_files_without_evicting_anything() {
        let area = tempfile::tempdir().unwrap();
        let directory = area.path();
        let cancel = AtomicBool::new(false);
        let present = store(directory, b"OggS-present");
        let old = store(directory, b"OggS-old");
        let different_size = store(directory, b"OggS-changed");
        let disappeared = format!("{}.ogg", "b".repeat(40));
        let ready = BTreeMap::from([
            (present.clone(), 12),
            (different_size.clone(), 99),
            (disappeared, 11),
        ]);
        assert_eq!(
            reserve_ready(directory, "26.4", &ready, &cancel).unwrap(),
            BTreeSet::from([present.clone()])
        );
        let current = current_plan(directory, &cancel).unwrap().unwrap();
        assert_eq!(current.objects, BTreeMap::from([(present, 12)]));
        assert!(directory.join(old).exists());
        assert!(directory.join(different_size).exists());
    }

    #[test]
    fn impossible_pressure_does_not_remove_verified_old_entries_partially() {
        let area = tempfile::tempdir().unwrap();
        let directory = area.path();
        let cancel = AtomicBool::new(false);
        let old = store(directory, b"OggS-old");
        let mut files = inventory(directory, &cancel).unwrap();
        assert_eq!(
            ensure_capacity(
                directory,
                &mut files,
                None,
                ("v1-26.4.json", 99),
                Usage {
                    bytes: 10,
                    entries: 16
                },
                true,
                &cancel
            ),
            Err(SoundError::Limit)
        );
        assert!(directory.join(old).exists());
    }
}
