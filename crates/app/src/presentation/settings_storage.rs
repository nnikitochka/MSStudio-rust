//! Хранилище: одноразовый снимок владельцев кэшей и адресное подтверждение.
//! Модель не выполняет файловых операций и не меняет черновик настроек.
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use msstudio_projects::cache_storage::{
    CacheCategory, CacheClearPlan, CacheClearReport, CacheInventory, CacheKind, CacheStatus,
    CacheStorageError, StorageDataKind,
};

use super::{Effect, NotificationSource, Presentation, SettingsAction, SettingsPage};
use crate::localization::Key;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StoragePhase {
    #[default]
    Idle,
    Scanning,
    Ready,
    Clearing,
    Failed,
}

#[derive(Clone)]
pub struct StorageRow {
    pub cache: Option<CacheKind>,
    pub label: Key,
    pub description: Key,
    pub path: PathBuf,
    pub bytes: Option<u64>,
    pub files: Option<u32>,
    pub limit_bytes: Option<u64>,
    pub status: Option<Key>,
    pub clearable: bool,
}

pub struct StorageConfirmation {
    pub rows: Vec<StorageRow>,
    pub bytes: u64,
    pub files: u32,
    pub all: bool,
}

#[derive(Clone, Copy)]
pub struct StorageResult {
    pub removed_files: u32,
    pub removed_bytes: u64,
    pub remaining_files: u32,
    pub remaining_bytes: u64,
    pub error: Option<Key>,
}

pub struct StorageSettingsModel<'a> {
    pub phase: StoragePhase,
    pub rows: &'a [StorageRow],
    pub cache_bytes: u64,
    pub cache_total_complete: bool,
    pub clear_all: bool,
    pub notice: Option<Key>,
    pub confirmation: Option<&'a StorageConfirmation>,
    pub cancelling: bool,
    pub result: Option<StorageResult>,
}

#[derive(Clone, Copy)]
pub struct StorageProgressModel {
    pub operation: u64,
    pub phase: StoragePhase,
    pub cancelling: bool,
}

#[derive(Default, Clone, Copy, Debug, Eq, PartialEq)]
pub struct StorageKinds(u8);

impl StorageKinds {
    fn bit(kind: CacheKind) -> u8 {
        match kind {
            CacheKind::MinecraftSounds => 1,
            CacheKind::MinecraftMetadata => 2,
            CacheKind::MinecraftFonts => 4,
            CacheKind::JavaCatalog => 8,
            CacheKind::LogDurations => 16,
        }
    }

    pub fn insert(&mut self, kind: CacheKind) {
        self.0 |= Self::bit(kind);
    }

    pub fn contains(self, kind: CacheKind) -> bool {
        self.0 & Self::bit(kind) != 0
    }

    pub fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    fn from_categories(categories: &[CacheCategory]) -> Self {
        let mut kinds = Self::default();
        for category in categories {
            kinds.insert(category.kind);
        }
        kinds
    }
}

pub enum StorageWork {
    Inspect,
    Clear(CacheClearPlan),
}

pub struct StorageRequest {
    pub operation: u64,
    pub cancel: Arc<AtomicBool>,
    pub kinds: StorageKinds,
    pub work: StorageWork,
}

pub enum StorageOutcome {
    Inspected(Result<CacheInventory, CacheStorageError>),
    Cleared(CacheClearReport),
    Failed(CacheStorageError),
    Rejected(CacheStorageError),
}

struct Active {
    operation: u64,
    kinds: StorageKinds,
    cancel: Arc<AtomicBool>,
}

struct Confirmation {
    model: StorageConfirmation,
    plan: CacheClearPlan,
}

#[derive(Default)]
pub(super) struct StorageState {
    inventory: Option<CacheInventory>,
    rows: Vec<StorageRow>,
    phase: StoragePhase,
    visible: bool,
    busy: StorageKinds,
    request: Option<StorageRequest>,
    active: Option<Active>,
    confirmation: Option<Confirmation>,
    next_operation: u64,
    cache_bytes: u64,
    cache_total_complete: bool,
    clear_all: bool,
    notice: Option<Key>,
    result: Option<StorageResult>,
}

fn cache_keys(kind: CacheKind) -> (Key, Key) {
    match kind {
        CacheKind::MinecraftSounds => (
            Key::SettingsStorageSounds,
            Key::SettingsStorageSoundsDescription,
        ),
        CacheKind::MinecraftMetadata => (
            Key::SettingsStorageMetadata,
            Key::SettingsStorageMetadataDescription,
        ),
        CacheKind::MinecraftFonts => (
            Key::SettingsStorageFonts,
            Key::SettingsStorageFontsDescription,
        ),
        CacheKind::JavaCatalog => (
            Key::SettingsStorageJavaCatalog,
            Key::SettingsStorageJavaCatalogDescription,
        ),
        CacheKind::LogDurations => (
            Key::SettingsStorageLogDurations,
            Key::SettingsStorageLogDurationsDescription,
        ),
    }
}

fn data_keys(kind: StorageDataKind) -> (Key, Key) {
    match kind {
        StorageDataKind::Session => (
            Key::SettingsStorageSession,
            Key::SettingsStorageSessionDescription,
        ),
        StorageDataKind::ProjectRegistry => (
            Key::SettingsStorageProjects,
            Key::SettingsStorageProjectsDescription,
        ),
        StorageDataKind::Extensions => (
            Key::SettingsStorageExtensions,
            Key::SettingsStorageExtensionsDescription,
        ),
        StorageDataKind::Recovery => (
            Key::SettingsStorageRecovery,
            Key::SettingsStorageRecoveryDescription,
        ),
        StorageDataKind::Diagnostics => (
            Key::SettingsStorageDiagnostics,
            Key::SettingsStorageDiagnosticsDescription,
        ),
        StorageDataKind::ManagedJava => (
            Key::SettingsStorageManagedJava,
            Key::SettingsStorageManagedJavaDescription,
        ),
    }
}

fn status_key(status: CacheStatus) -> Option<Key> {
    Some(match status {
        CacheStatus::Ready | CacheStatus::Missing => return None,
        CacheStatus::Busy => Key::SettingsStorageBusy,
        CacheStatus::Incomplete => Key::SettingsStorageIncomplete,
        CacheStatus::Unsafe => Key::SettingsStorageUnsafe,
        CacheStatus::Unavailable => Key::SettingsStorageUnavailable,
        CacheStatus::NotMeasured => Key::SettingsStorageNotMeasured,
    })
}

fn error_key(error: CacheStorageError) -> Key {
    match error {
        CacheStorageError::Cancelled => Key::SettingsStorageCancelled,
        CacheStorageError::Unavailable => Key::SettingsStorageUnavailable,
        CacheStorageError::Busy => Key::SettingsStorageBusy,
        CacheStorageError::Unsafe => Key::SettingsStorageUnsafe,
        CacheStorageError::Changed => Key::SettingsStorageChanged,
        CacheStorageError::Limit => Key::SettingsStorageIncomplete,
        CacheStorageError::Storage => Key::SettingsStorageFailed,
    }
}

fn cache_row(category: &CacheCategory, enabled: bool, busy: bool) -> StorageRow {
    let (label, description) = cache_keys(category.kind);
    let known = matches!(
        category.status,
        CacheStatus::Ready | CacheStatus::Missing | CacheStatus::Incomplete
    );
    StorageRow {
        cache: Some(category.kind),
        label,
        description,
        path: category.path.clone(),
        bytes: known.then_some(category.bytes),
        files: known.then_some(category.files),
        // Sound files and sound catalogs share one actual repository quota.
        limit_bytes: if category.kind == CacheKind::MinecraftMetadata {
            None
        } else {
            category.limit_bytes
        },
        status: if busy {
            Some(Key::SettingsStorageBusy)
        } else {
            status_key(category.status)
        },
        clearable: enabled && !busy && category.status == CacheStatus::Ready && category.files > 0,
    }
}

impl StorageState {
    pub(super) fn model(&self) -> StorageSettingsModel<'_> {
        StorageSettingsModel {
            phase: self.phase,
            rows: &self.rows,
            cache_bytes: self.cache_bytes,
            cache_total_complete: self.cache_total_complete,
            clear_all: self.clear_all,
            notice: self.notice,
            confirmation: self.confirmation.as_ref().map(|value| &value.model),
            cancelling: self
                .active
                .as_ref()
                .is_some_and(|active| active.cancel.load(Ordering::Acquire)),
            result: self.result,
        }
    }

    pub(super) fn confirming(&self) -> bool {
        self.confirmation.is_some()
    }

    fn reproject(&mut self) {
        self.rows.clear();
        self.cache_bytes = 0;
        self.cache_total_complete = false;
        self.clear_all = false;
        let Some(inventory) = &self.inventory else {
            return;
        };
        let enabled = self.phase == StoragePhase::Ready;
        self.cache_total_complete = inventory
            .categories
            .iter()
            .all(|category| matches!(category.status, CacheStatus::Ready | CacheStatus::Missing));
        for category in &inventory.categories {
            let row = cache_row(category, enabled, self.busy.contains(category.kind));
            self.cache_bytes = self.cache_bytes.saturating_add(row.bytes.unwrap_or(0));
            self.rows.push(row);
        }
        self.clear_all = enabled
            && self.cache_total_complete
            && self.rows.iter().any(|row| row.clearable)
            && inventory
                .categories
                .iter()
                .all(|category| category.files == 0 || !self.busy.contains(category.kind));
        for data in &inventory.data {
            let (label, description) = data_keys(data.kind);
            self.rows.push(StorageRow {
                cache: None,
                label,
                description,
                path: data.path.clone(),
                bytes: data.bytes,
                files: data.files,
                limit_bytes: None,
                status: status_key(data.status),
                clearable: false,
            });
        }
    }

    fn start(&mut self, work: StorageWork, kinds: StorageKinds, phase: StoragePhase) {
        if let Some(active) = self.active.take() {
            active.cancel.store(true, Ordering::Release);
        }
        self.next_operation = self.next_operation.wrapping_add(1);
        let operation = self.next_operation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.active = Some(Active {
            operation,
            kinds,
            cancel: Arc::clone(&cancel),
        });
        self.request = Some(StorageRequest {
            operation,
            cancel,
            kinds,
            work,
        });
        self.phase = phase;
        self.notice = None;
        self.confirmation = None;
        self.reproject();
    }

    fn scan(&mut self) -> bool {
        if self.phase == StoragePhase::Clearing || self.confirming() {
            return false;
        }
        self.start(
            StorageWork::Inspect,
            StorageKinds::default(),
            StoragePhase::Scanning,
        );
        true
    }

    fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible {
            if self.phase != StoragePhase::Clearing {
                self.scan();
            }
        } else {
            self.confirmation = None;
            if self.phase == StoragePhase::Scanning {
                if let Some(active) = self.active.take() {
                    active.cancel.store(true, Ordering::Release);
                }
                self.request = None;
            }
            // Подтверждённый worker уже владеет своим планом. Закрытая
            // страница не удерживает десятки тысяч штампов и старые строки.
            self.inventory = None;
            if self.phase != StoragePhase::Clearing {
                self.phase = StoragePhase::Idle;
            }
            self.reproject();
        }
    }

    fn set_busy(&mut self, busy: StorageKinds) {
        if self.busy != busy {
            self.busy = busy;
            self.reproject();
        }
    }

    fn prepare_clear(&mut self, kind: Option<CacheKind>) -> bool {
        if !self.visible || self.phase != StoragePhase::Ready || self.confirming() {
            return false;
        }
        if kind.is_none() && !self.clear_all {
            return false;
        }
        if let Some(kind) = kind
            && !self
                .rows
                .iter()
                .any(|row| row.cache == Some(kind) && row.clearable)
        {
            return false;
        }
        let Some(plan) = self
            .inventory
            .as_ref()
            .and_then(|inventory| inventory.clear_plan(kind))
        else {
            return false;
        };
        let kinds = StorageKinds::from_categories(plan.categories());
        if kinds.intersects(self.busy) {
            return false;
        }
        self.confirmation = Some(Confirmation {
            model: StorageConfirmation {
                rows: plan
                    .categories()
                    .iter()
                    .map(|category| cache_row(category, false, false))
                    .collect(),
                bytes: plan.bytes(),
                files: plan.files(),
                all: kind.is_none(),
            },
            plan,
        });
        true
    }

    fn confirm_clear(&mut self) -> bool {
        let Some(confirmation) = self.confirmation.take() else {
            return false;
        };
        let kinds = StorageKinds::from_categories(confirmation.plan.categories());
        if kinds.intersects(self.busy) {
            self.notice = Some(Key::SettingsStorageBusy);
            return true;
        }
        self.result = None;
        self.start(
            StorageWork::Clear(confirmation.plan),
            kinds,
            StoragePhase::Clearing,
        );
        true
    }

    fn cancel_operation(&mut self, operation: u64) -> bool {
        let Some(active) = self
            .active
            .as_ref()
            .filter(|active| active.operation == operation)
        else {
            return false;
        };
        !active.cancel.swap(true, Ordering::AcqRel)
    }

    fn current(&self, operation: u64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.operation == operation)
    }

    fn complete(&mut self, operation: u64, outcome: StorageOutcome) -> (StorageKinds, Option<Key>) {
        if !self.current(operation) {
            return (StorageKinds::default(), None);
        }
        let active = self.active.take().unwrap();
        self.request = None;
        let mut affected = StorageKinds::default();
        let mut notification = None;
        match outcome {
            StorageOutcome::Inspected(Ok(_)) if active.cancel.load(Ordering::Acquire) => {
                self.phase = StoragePhase::Idle;
                self.notice = Some(Key::SettingsStorageCancelled);
            }
            StorageOutcome::Inspected(Ok(inventory)) => {
                if inventory.categories.iter().any(|entry| {
                    matches!(entry.status, CacheStatus::Unsafe | CacheStatus::Unavailable)
                }) || inventory.data.iter().any(|entry| {
                    matches!(entry.status, CacheStatus::Unsafe | CacheStatus::Unavailable)
                }) {
                    notification = Some(Key::SettingsStorageInventoryIssues);
                }
                self.inventory = Some(inventory);
                self.phase = StoragePhase::Ready;
                self.notice = None;
            }
            StorageOutcome::Cleared(report) => {
                if report.removed_files > 0 || report.error == Some(CacheStorageError::Changed) {
                    affected = active.kinds;
                }
                let error = report.error.map(error_key);
                if report
                    .error
                    .is_some_and(|error| error != CacheStorageError::Cancelled)
                {
                    notification = error;
                }
                self.result = Some(StorageResult {
                    removed_files: report.removed_files,
                    removed_bytes: report.removed_bytes,
                    remaining_files: report.remaining_files,
                    remaining_bytes: report.remaining_bytes,
                    error,
                });
                self.inventory = None;
                self.phase = StoragePhase::Idle;
                if self.visible {
                    self.scan();
                }
            }
            StorageOutcome::Rejected(error) => {
                self.notice = Some(error_key(error));
                self.phase = StoragePhase::Ready;
                if error != CacheStorageError::Busy {
                    notification = self.notice;
                }
            }
            StorageOutcome::Inspected(Err(error)) | StorageOutcome::Failed(error) => {
                if self.phase == StoragePhase::Clearing {
                    affected = active.kinds;
                    self.inventory = None;
                }
                self.notice = Some(error_key(error));
                self.phase = if error == CacheStorageError::Cancelled {
                    StoragePhase::Idle
                } else {
                    StoragePhase::Failed
                };
                if error != CacheStorageError::Cancelled {
                    notification = self.notice;
                }
            }
        }
        self.reproject();
        (affected, notification)
    }
}

impl Presentation {
    pub fn sync_storage_page(&mut self) {
        let visible = self
            .settings_model()
            .is_some_and(|model| model.page == Some(SettingsPage::Storage));
        self.settings.storage.set_visible(visible);
    }

    pub fn set_storage_busy(&mut self, busy: StorageKinds) {
        self.settings.storage.set_busy(busy);
    }

    pub fn storage_clearing(&self, kind: CacheKind) -> bool {
        let storage = &self.settings.storage;
        storage.phase == StoragePhase::Clearing
            && storage
                .active
                .as_ref()
                .is_some_and(|active| active.kinds.contains(kind))
    }

    pub fn storage_progress_model(&self) -> Option<StorageProgressModel> {
        let storage = &self.settings.storage;
        let active = storage.active.as_ref()?;
        Some(StorageProgressModel {
            operation: active.operation,
            phase: storage.phase,
            cancelling: active.cancel.load(Ordering::Acquire),
        })
    }

    pub fn take_storage_request(&mut self) -> Option<StorageRequest> {
        self.settings.storage.request.take()
    }

    pub fn complete_storage(&mut self, operation: u64, outcome: StorageOutcome) -> StorageKinds {
        let (affected, notification) = self.settings.storage.complete(operation, outcome);
        if let Some(error) = notification {
            self.notify_error(NotificationSource::Worker, error);
        }
        if affected.contains(CacheKind::MinecraftSounds) {
            self.invalidate_resource_disk_cache();
        }
        affected
    }

    pub(super) fn cancel_storage_operation(&mut self, operation: u64) -> Effect {
        if self.settings.storage.cancel_operation(operation) {
            Effect::Changed
        } else {
            Effect::None
        }
    }

    pub(super) fn dispatch_storage(&mut self, action: &SettingsAction) -> Option<Effect> {
        let storage = &mut self.settings.storage;
        if storage.confirming() {
            return Some(match action {
                SettingsAction::StorageConfirmClear if storage.confirm_clear() => Effect::Changed,
                SettingsAction::StorageCancelClear => {
                    storage.confirmation = None;
                    Effect::Changed
                }
                _ => Effect::None,
            });
        }
        let changed = match action {
            SettingsAction::StorageRefresh if storage.visible => storage.scan(),
            SettingsAction::StorageRefresh => false,
            SettingsAction::StorageClear(kind) => storage.prepare_clear(Some(*kind)),
            SettingsAction::StorageClearAll => storage.prepare_clear(None),
            SettingsAction::StorageCancelOperation => storage
                .active
                .as_ref()
                .map(|active| active.operation)
                .is_some_and(|operation| storage.cancel_operation(operation)),
            SettingsAction::StorageConfirmClear | SettingsAction::StorageCancelClear => false,
            _ => return None,
        };
        Some(if changed {
            Effect::Changed
        } else {
            Effect::None
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{localization::Localization, presentation::Action};
    use msstudio_projects::cache_storage::CacheStorage;
    use std::{fs, time::SystemTime};

    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> (Fixture, CacheStorage, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "msstudio-storage-model-{}-{}",
            std::process::id(),
            SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        let data = root.join("data");
        let prefs = root.join("prefs");
        let cache = data.join("msstudio/projects/log-durations.json");
        let session = prefs.join("msstudio/session.json");
        fs::create_dir_all(cache.parent().unwrap()).unwrap();
        fs::create_dir_all(session.parent().unwrap()).unwrap();
        fs::write(&cache, b"derived fixture").unwrap();
        fs::write(&session, b"keep user session").unwrap();
        let storage = CacheStorage::new(data, Some(prefs), None);
        (Fixture(root), storage, cache, session)
    }

    fn show(state: &mut Presentation) -> StorageRequest {
        state.dispatch(Action::OpenSettings);
        state.sync_storage_page();
        assert!(state.take_storage_request().is_none());
        state.dispatch_settings(SettingsAction::Page(SettingsPage::Storage));
        state.sync_storage_page();
        state.take_storage_request().unwrap()
    }

    #[test]
    fn storage_only_scans_on_entry_and_rejects_late_closed_page_results() {
        let (_area, storage, _, _) = fixture();
        let mut state = Presentation::new(Localization::russian());
        let old = show(&mut state);
        assert!(matches!(old.work, StorageWork::Inspect));
        state.dispatch_settings(SettingsAction::Page(SettingsPage::Appearance));
        state.sync_storage_page();
        assert!(old.cancel.load(Ordering::Acquire));
        assert!(state.take_storage_request().is_none());
        let fresh = storage.inspect(&AtomicBool::new(false)).unwrap();
        state.complete_storage(old.operation, StorageOutcome::Inspected(Ok(fresh.clone())));
        assert!(state.settings_model().unwrap().storage.rows.is_empty());
        state.dispatch_settings(SettingsAction::Search("Хранилище".into()));
        state.sync_storage_page();
        let next = state.take_storage_request().unwrap();
        assert_ne!(old.operation, next.operation);
        state.complete_storage(next.operation, StorageOutcome::Inspected(Ok(fresh)));
        assert_eq!(
            state.settings_model().unwrap().storage.phase,
            StoragePhase::Ready
        );
        assert!(state.take_storage_request().is_none());
        state.dispatch_settings(SettingsAction::Cancel);
        state.sync_storage_page();
        assert!(state.settings.storage.inventory.is_none());
        assert!(state.settings.storage.rows.is_empty());
        assert!(state.take_storage_request().is_none());
    }

    #[test]
    fn clear_requires_exact_confirmation_and_refuses_new_busy_owner() {
        let (_area, storage, cache, session) = fixture();
        let mut state = Presentation::new(Localization::russian());
        let request = show(&mut state);
        let inventory = storage.inspect(&request.cancel).unwrap();
        state.complete_storage(request.operation, StorageOutcome::Inspected(Ok(inventory)));
        let row = state
            .settings_model()
            .unwrap()
            .storage
            .rows
            .iter()
            .find(|row| row.cache == Some(CacheKind::LogDurations))
            .unwrap()
            .clone();
        assert!(row.clearable);
        assert_eq!(row.bytes, Some(15));
        state.dispatch_settings(SettingsAction::StorageClear(CacheKind::LogDurations));
        let settings = state.settings_model().unwrap();
        let confirmed = settings.storage.confirmation.unwrap();
        assert_eq!(confirmed.files, 1);
        assert_eq!(confirmed.bytes, 15);
        assert!(state.take_storage_request().is_none());
        // Нажатие ОК/Отмена родителя не подтверждает и не закрывает дочернюю модаль.
        assert!(matches!(
            state.dispatch_settings(SettingsAction::Ok),
            Effect::None
        ));
        assert!(
            state
                .settings_model()
                .unwrap()
                .storage
                .confirmation
                .is_some()
        );
        state.dispatch_settings(SettingsAction::StorageCancelClear);
        assert!(cache.exists());
        assert!(state.take_storage_request().is_none());
        state.dispatch_settings(SettingsAction::StorageClear(CacheKind::LogDurations));
        let mut busy = StorageKinds::default();
        busy.insert(CacheKind::LogDurations);
        state.set_storage_busy(busy);
        state.dispatch_settings(SettingsAction::StorageConfirmClear);
        assert!(state.take_storage_request().is_none());
        assert!(cache.exists());
        state.set_storage_busy(StorageKinds::default());
        state.dispatch_settings(SettingsAction::StorageClear(CacheKind::LogDurations));
        state.dispatch_settings(SettingsAction::StorageConfirmClear);
        let clear = state.take_storage_request().unwrap();
        assert!(state.storage_clearing(CacheKind::LogDurations));
        assert!(!state.storage_clearing(CacheKind::MinecraftSounds));
        let StorageWork::Clear(plan) = clear.work else {
            panic!("expected confirmed clear")
        };
        let report = storage.clear(&plan, &clear.cancel);
        assert!(report.complete());
        assert!(
            state
                .complete_storage(clear.operation, StorageOutcome::Cleared(report))
                .contains(CacheKind::LogDurations)
        );
        assert!(!cache.exists());
        assert_eq!(fs::read(session).unwrap(), b"keep user session");
        assert_eq!(
            state
                .settings_model()
                .unwrap()
                .storage
                .result
                .unwrap()
                .removed_files,
            1
        );
        assert!(matches!(
            state.take_storage_request().unwrap().work,
            StorageWork::Inspect
        ));
    }
}
