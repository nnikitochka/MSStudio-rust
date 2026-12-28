use super::*;
use std::fs;

fn fixture(area: &tempfile::TempDir) -> CacheStorage {
    CacheStorage::new(
        area.path().join("data"),
        Some(area.path().join("prefs")),
        Some(area.path().join("jdks")),
    )
}

fn directory(storage: &CacheStorage, kind: CacheKind) -> PathBuf {
    storage.spec(kind).unwrap().path(&storage.data)
}

fn put(storage: &CacheStorage, kind: CacheKind, name: &str, data: &[u8]) -> PathBuf {
    let directory = directory(storage, kind);
    fs::create_dir_all(&directory).unwrap();
    local_metadata::atomic_write(&directory, name, data).unwrap();
    directory.join(name)
}

fn file(storage: &CacheStorage, kind: CacheKind, name: &str) -> PathBuf {
    directory(storage, kind).join(name)
}

fn category(inventory: &CacheInventory, kind: CacheKind) -> &CacheCategory {
    inventory
        .categories
        .iter()
        .find(|entry| entry.kind == kind)
        .unwrap()
}

#[test]
fn absent_inventory_is_read_only_and_noncache_paths_are_not_scanned() {
    let area = tempfile::tempdir().unwrap();
    let storage = fixture(&area);
    let result = storage.inspect(&AtomicBool::new(false)).unwrap();
    assert_eq!(result.categories.len(), CacheKind::ALL.len());
    assert!(
        result
            .categories
            .iter()
            .all(|entry| entry.status == CacheStatus::Missing
                && entry.bytes == 0
                && entry.files == 0)
    );
    assert!(result.clear_plan(None).is_none());
    assert!(!storage.data.exists());
    assert!(!storage.preferences.as_ref().unwrap().exists());
    let managed = result
        .data
        .iter()
        .find(|entry| entry.kind == StorageDataKind::ManagedJava)
        .unwrap();
    assert_eq!(managed.status, CacheStatus::NotMeasured);
    assert_eq!((managed.bytes, managed.files), (None, None));
    assert!(!managed.path.exists());
}

#[test]
fn split_sound_categories_and_clear_all_preserve_persistent_data_and_locks() {
    let area = tempfile::tempdir().unwrap();
    let storage = fixture(&area);
    let hash = format!("{}.ogg", "a".repeat(40));
    let audio = put(
        &storage,
        CacheKind::MinecraftSounds,
        &hash,
        b"synthetic cache bytes",
    );
    let reserved = put(
        &storage,
        CacheKind::MinecraftSounds,
        "preload-plan-v1.json",
        b"fixture plan",
    );
    let metadata = put(
        &storage,
        CacheKind::MinecraftMetadata,
        "v1-1.21.4.json",
        b"fixture catalog",
    );
    let fonts = put(
        &storage,
        CacheKind::MinecraftFonts,
        "v1-1.21.4.zip",
        b"fixture font",
    );
    let java = put(
        &storage,
        CacheKind::JavaCatalog,
        "jetbrains-feed.cache",
        b"fixture java metadata",
    );
    let logs = put(
        &storage,
        CacheKind::LogDurations,
        projects::DURATION_CACHE_FILE,
        b"fixture duration",
    );
    let registry = file(&storage, CacheKind::LogDurations, "projects.json");
    fs::write(&registry, b"keep registry").unwrap();
    let prefs = storage.preferences.as_ref().unwrap().join("msstudio");
    fs::create_dir_all(prefs.join("recovery")).unwrap();
    fs::create_dir_all(prefs.join("extensions")).unwrap();
    fs::create_dir_all(prefs.join("logs")).unwrap();
    fs::write(prefs.join("session.json"), b"keep session").unwrap();
    fs::write(prefs.join("recovery/unsaved"), b"keep draft").unwrap();
    fs::write(prefs.join("extensions/user.jar"), b"keep extension").unwrap();
    fs::write(prefs.join("logs/msstudio.log"), b"keep diagnostics").unwrap();
    let managed = storage.managed_java.as_ref().unwrap();
    fs::create_dir_all(managed).unwrap();
    fs::write(managed.join("java"), b"keep runtime").unwrap();
    let cancel = AtomicBool::new(false);
    let inventory = storage.inspect(&cancel).unwrap();
    assert!(
        inventory
            .categories
            .iter()
            .all(|entry| entry.status == CacheStatus::Ready)
    );
    assert_eq!(category(&inventory, CacheKind::MinecraftSounds).files, 2);
    assert_eq!(category(&inventory, CacheKind::MinecraftMetadata).files, 1);
    let plan = inventory
        .clear_plan(Some(CacheKind::MinecraftSounds))
        .unwrap();
    assert_eq!(plan.files(), 2);
    assert_eq!(
        plan.bytes(),
        (b"synthetic cache bytes".len() + b"fixture plan".len()) as u64
    );
    let cleared = storage.clear(&plan, &cancel);
    assert!(cleared.complete());
    assert_eq!(
        (cleared.removed_files, cleared.removed_bytes),
        (plan.files(), plan.bytes())
    );
    assert!(!audio.exists());
    assert!(!reserved.exists());
    assert!(metadata.exists());
    assert!(
        file(
            &storage,
            CacheKind::MinecraftSounds,
            resource_browser::PLAN_LOCK
        )
        .exists()
    );
    assert!(
        file(
            &storage,
            CacheKind::MinecraftSounds,
            resource_browser::CACHE_LOCK
        )
        .exists()
    );
    let all = storage.inspect(&cancel).unwrap().clear_plan(None).unwrap();
    assert_eq!(all.files(), 4);
    let cleared = storage.clear(&all, &cancel);
    assert!(cleared.complete());
    assert!(!metadata.exists() && !fonts.exists() && !java.exists() && !logs.exists());
    for (path, expected) in [
        (registry, b"keep registry".as_slice()),
        (prefs.join("session.json"), b"keep session"),
        (prefs.join("recovery/unsaved"), b"keep draft"),
        (prefs.join("extensions/user.jar"), b"keep extension"),
        (prefs.join("logs/msstudio.log"), b"keep diagnostics"),
        (managed.join("java"), b"keep runtime"),
    ] {
        assert_eq!(fs::read(path).unwrap(), expected);
    }
}

#[test]
fn stale_confirmation_never_removes_same_size_replacement_or_other_planned_files() {
    let area = tempfile::tempdir().unwrap();
    let storage = fixture(&area);
    let a = put(&storage, CacheKind::MinecraftFonts, "v1-1.20.zip", b"one");
    let b = put(&storage, CacheKind::MinecraftFonts, "v1-1.21.zip", b"two");
    let cancel = AtomicBool::new(false);
    let mut inventory = storage.inspect(&cancel).unwrap();
    // Public-facing summary can never mutate the private confirmation stamps.
    inventory
        .categories
        .iter_mut()
        .find(|entry| entry.kind == CacheKind::MinecraftFonts)
        .unwrap()
        .bytes = 9999;
    let plan = inventory
        .clear_plan(Some(CacheKind::MinecraftFonts))
        .unwrap();
    assert_eq!(plan.bytes(), 6);
    local_metadata::atomic_write(a.parent().unwrap(), "v1-1.20.zip", b"new").unwrap();
    let report = storage.clear(&plan, &cancel);
    assert_eq!(report.error, Some(CacheStorageError::Changed));
    assert_eq!((report.removed_files, report.remaining_files), (0, 2));
    assert_eq!(fs::read(a).unwrap(), b"new");
    assert_eq!(fs::read(b).unwrap(), b"two");
}

#[test]
fn added_record_or_changed_directory_requires_new_confirmation() {
    let area = tempfile::tempdir().unwrap();
    let storage = fixture(&area);
    let cancel = AtomicBool::new(false);
    let path = put(
        &storage,
        CacheKind::JavaCatalog,
        "jetbrains-feed.cache",
        b"jdk",
    );
    let plan = storage
        .inspect(&cancel)
        .unwrap()
        .clear_plan(Some(CacheKind::JavaCatalog))
        .unwrap();
    let additional = put(
        &storage,
        CacheKind::JavaCatalog,
        "adoptium-features.cache",
        b"releases",
    );
    assert_eq!(
        storage.clear(&plan, &cancel).error,
        Some(CacheStorageError::Changed)
    );
    assert!(path.exists() && additional.exists());
    let plan = storage
        .inspect(&cancel)
        .unwrap()
        .clear_plan(Some(CacheKind::JavaCatalog))
        .unwrap();
    let dir = directory(&storage, CacheKind::JavaCatalog);
    let original = dir.with_file_name("old-platform");
    fs::rename(&dir, &original).unwrap();
    let replaced = put(
        &storage,
        CacheKind::JavaCatalog,
        "jetbrains-feed.cache",
        b"new",
    );
    assert_eq!(
        storage.clear(&plan, &cancel).error,
        Some(CacheStorageError::Changed)
    );
    assert_eq!(fs::read(replaced).unwrap(), b"new");
    assert!(original.join("jetbrains-feed.cache").exists());
}

#[test]
fn busy_preload_or_cancel_preserves_exact_confirmed_files() {
    let area = tempfile::tempdir().unwrap();
    let storage = fixture(&area);
    let first = put(
        &storage,
        CacheKind::MinecraftSounds,
        &format!("{}.ogg", "a".repeat(40)),
        b"one",
    );
    let second = put(
        &storage,
        CacheKind::MinecraftMetadata,
        "v1-1.21.json",
        b"two",
    );
    let cancel = AtomicBool::new(false);
    let plan = storage.inspect(&cancel).unwrap().clear_plan(None).unwrap();
    let directory = directory(&storage, CacheKind::MinecraftSounds);
    let lease = local_metadata::try_cache_lock(&directory, resource_browser::PLAN_LOCK, true)
        .unwrap()
        .unwrap();
    let busy = storage.inspect(&cancel).unwrap();
    assert_eq!(
        category(&busy, CacheKind::MinecraftSounds).status,
        CacheStatus::Busy
    );
    assert_eq!(
        category(&busy, CacheKind::MinecraftMetadata).status,
        CacheStatus::Busy
    );
    assert!(busy.clear_plan(None).is_none());
    let report = storage.clear(&plan, &cancel);
    assert_eq!(report.error, Some(CacheStorageError::Busy));
    assert_eq!(report.removed_files, 0);
    drop(lease);
    cancel.store(true, Ordering::Release);
    let report = storage.clear(&plan, &cancel);
    assert_eq!(report.error, Some(CacheStorageError::Cancelled));
    assert_eq!(report.remaining_files, 2);
    assert!(first.exists() && second.exists());
}

#[cfg(unix)]
#[test]
fn symlinks_hardlinks_unknown_names_and_orphan_staging_are_not_deleted() {
    use std::os::unix::fs::symlink;
    let area = tempfile::tempdir().unwrap();
    let storage = fixture(&area);
    let outside = area.path().join("outside");
    fs::write(&outside, b"keep").unwrap();
    let valid = put(
        &storage,
        CacheKind::MinecraftSounds,
        &format!("{}.ogg", "b".repeat(40)),
        b"synthetic",
    );
    let linked = file(
        &storage,
        CacheKind::MinecraftSounds,
        &format!("{}.ogg", "c".repeat(40)),
    );
    fs::hard_link(&outside, &linked).unwrap();
    let pointer = file(
        &storage,
        CacheKind::MinecraftSounds,
        &format!("{}.ogg", "d".repeat(40)),
    );
    symlink(&outside, &pointer).unwrap();
    let stage = put(
        &storage,
        CacheKind::MinecraftSounds,
        ".sound-stage-123456789012",
        b"orphan",
    );
    let metadata = put(
        &storage,
        CacheKind::MinecraftMetadata,
        "v1-1.21.json",
        b"catalog",
    );
    let font = put(&storage, CacheKind::MinecraftFonts, "v1-1.21.zip", b"font");
    let unknown = put(&storage, CacheKind::MinecraftFonts, "user.txt", b"keep");
    let cancel = AtomicBool::new(false);
    let inventory = storage.inspect(&cancel).unwrap();
    assert_eq!(
        category(&inventory, CacheKind::MinecraftSounds).status,
        CacheStatus::Unsafe
    );
    assert_eq!(
        category(&inventory, CacheKind::MinecraftFonts).status,
        CacheStatus::Incomplete
    );
    assert!(
        inventory
            .clear_plan(Some(CacheKind::MinecraftSounds))
            .is_none()
    );
    assert!(
        inventory
            .clear_plan(Some(CacheKind::MinecraftFonts))
            .is_none()
    );
    // The catalog remains a separately clearable set of exact plain files.
    let clear = inventory
        .clear_plan(Some(CacheKind::MinecraftMetadata))
        .unwrap();
    assert!(storage.clear(&clear, &cancel).complete());
    assert!(!metadata.exists());
    for path in [valid, linked, pointer, stage, font, unknown, outside] {
        assert!(path.exists());
    }
}
