//! Локальная проверка только при показе браузера, не часть старта сборки.
use super::Scope;
use msstudio_projects::resource_browser::{SoundCacheSnapshot, SoundCatalog};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Debug)]
pub struct ResourceCacheRequest {
    scope: Scope,
    serial: u64,
    catalog: SoundCatalog,
    pub cancel: Arc<AtomicBool>,
}

impl ResourceCacheRequest {
    pub fn catalog(&self) -> &SoundCatalog {
        &self.catalog
    }
}

#[derive(Default)]
pub(super) struct CacheStatus {
    serial: u64,
    request: Option<ResourceCacheRequest>,
    cancel: Option<Arc<AtomicBool>>,
    snapshot: Option<SoundCacheSnapshot>,
    dirty: bool,
    failed: bool,
}

impl CacheStatus {
    /// Инвалидируем проверку, а не файлы. Следующий показ панели получает
    /// новый снимок проверенных объектов, без сетевого доступа.
    pub(super) fn invalidate(&mut self) {
        self.serial = self.serial.wrapping_add(1);
        self.request = None;
        self.snapshot = None;
        self.dirty = true;
        self.failed = false;
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Release);
        }
    }

    pub(super) fn failed(&self) -> bool {
        self.failed
    }

    pub(super) fn checking(&self) -> bool {
        self.cancel.is_some()
    }

    pub(super) fn needs_inspection(&self) -> bool {
        self.dirty && !self.checking()
    }

    pub(super) fn snapshot(&self) -> Option<&SoundCacheSnapshot> {
        self.snapshot.as_ref()
    }

    pub(super) fn ensure(&mut self, scope: &Scope, catalog: &SoundCatalog) {
        if !self.dirty || self.checking() {
            return;
        }
        self.serial = self.serial.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        self.request = Some(ResourceCacheRequest {
            scope: scope.clone(),
            serial: self.serial,
            catalog: catalog.clone(),
            cancel,
        });
    }

    pub(super) fn take_request(&mut self) -> Option<ResourceCacheRequest> {
        self.request.take()
    }

    pub(super) fn current(&self, scope: Option<&Scope>, request: &ResourceCacheRequest) -> bool {
        scope == Some(&request.scope) && self.serial == request.serial && self.checking()
    }

    pub(super) fn complete(&mut self, snapshot: Option<SoundCacheSnapshot>) {
        self.cancel = None;
        self.failed = snapshot.is_none();
        self.snapshot = snapshot;
        self.dirty = false;
    }
}
