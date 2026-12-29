//! Состояние фонового наполнения кэша, отдельно от выбора звука и проигрывателя.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use msstudio_projects::resource_browser::{SoundCatalog, SoundPreloadProgress};

use crate::localization::Key;

use super::Scope;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourcePreloadPhase {
    Idle,
    Preparing,
    Downloading,
    Paused,
    PausedForPlayback,
    Ready,
    Failed,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ResourcePreloadModel {
    pub phase: ResourcePreloadPhase,
    pub progress: SoundPreloadProgress,
    pub error: Option<Key>,
}

const EMPTY_PROGRESS: SoundPreloadProgress = SoundPreloadProgress {
    completed: 0,
    total: 0,
    ready_bytes: 0,
    total_bytes: 0,
};

/// План формируется репозиторием только из этого неизменяемого каталога.
#[derive(Clone, Debug)]
pub struct ResourcePreloadRequest {
    scope: Scope,
    serial: u64,
    catalog: SoundCatalog,
    pub cancel: Arc<AtomicBool>,
}

impl ResourcePreloadRequest {
    pub fn catalog(&self) -> &SoundCatalog {
        &self.catalog
    }
}

#[derive(Default)]
pub(super) struct PreloadState {
    serial: u64,
    operation: Option<u64>,
    request: Option<ResourcePreloadRequest>,
    cancel: Option<Arc<AtomicBool>>,
    model: Option<ResourcePreloadModel>,
}

impl PreloadState {
    pub(super) fn hide(&mut self) {
        if self.permits_missing_play() {
            self.pause(ResourcePreloadPhase::Paused);
        }
    }

    pub(super) fn reset_scope(&mut self, available: bool) {
        self.cancel_work();
        self.operation = None;
        self.model = available.then_some(ResourcePreloadModel {
            phase: ResourcePreloadPhase::Idle,
            progress: EMPTY_PROGRESS,
            error: None,
        });
    }

    pub(super) fn operation(&self) -> Option<u64> {
        self.operation
    }

    pub(super) fn model(&self) -> Option<ResourcePreloadModel> {
        self.model
    }

    pub(super) fn phase(&self) -> Option<ResourcePreloadPhase> {
        self.model.map(|model| model.phase)
    }

    pub(super) fn active(&self) -> bool {
        matches!(
            self.phase(),
            Some(ResourcePreloadPhase::Preparing | ResourcePreloadPhase::Downloading)
        )
    }

    pub(super) fn permits_missing_play(&self) -> bool {
        self.active() || self.phase() == Some(ResourcePreloadPhase::PausedForPlayback)
    }

    pub(super) fn cache_snapshot(&mut self, progress: SoundPreloadProgress) {
        if self.permits_missing_play() {
            return;
        }
        if let Some(model) = &mut self.model {
            model.progress = progress;
            if progress.completed == progress.total && progress.ready_bytes == progress.total_bytes
            {
                model.phase = ResourcePreloadPhase::Ready;
                model.error = None;
            } else if model.phase == ResourcePreloadPhase::Ready {
                model.phase = ResourcePreloadPhase::Idle;
            }
        }
    }

    fn cancel_work(&mut self) {
        self.serial = self.serial.wrapping_add(1);
        self.request = None;
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Release);
        }
    }

    pub(super) fn prepare(&mut self) {
        self.cancel_work();
        if let Some(model) = &mut self.model {
            model.phase = ResourcePreloadPhase::Preparing;
            model.progress = EMPTY_PROGRESS;
            model.error = None;
        }
    }

    pub(super) fn begin(&mut self, scope: &Scope, catalog: &SoundCatalog) {
        self.prepare();
        self.operation = Some(self.serial);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        self.request = Some(ResourcePreloadRequest {
            scope: scope.clone(),
            serial: self.serial,
            catalog: catalog.clone(),
            cancel,
        });
    }

    pub(super) fn pause(&mut self, phase: ResourcePreloadPhase) {
        debug_assert!(matches!(
            phase,
            ResourcePreloadPhase::Paused | ResourcePreloadPhase::PausedForPlayback
        ));
        self.cancel_work();
        if let Some(model) = &mut self.model {
            model.phase = phase;
            model.error = None;
        }
    }

    pub(super) fn fail(&mut self, error: Key) {
        self.cancel_work();
        if let Some(model) = &mut self.model {
            model.phase = ResourcePreloadPhase::Failed;
            model.error = Some(error);
        }
    }

    pub(super) fn take_request(&mut self) -> Option<ResourcePreloadRequest> {
        self.request.take()
    }

    pub(super) fn current(&self, scope: Option<&Scope>, request: &ResourcePreloadRequest) -> bool {
        scope == Some(&request.scope) && self.serial == request.serial && self.active()
    }

    pub(super) fn progress(&mut self, progress: SoundPreloadProgress) {
        let Some(model) = &mut self.model else { return };
        // Параллельные workers публикуют только подтверждённые записи;
        // поздний снимок не откатывает уже показанный прогресс.
        if progress.completed > progress.total || progress.ready_bytes > progress.total_bytes {
            return;
        }
        if model.progress.total != 0
            && (model.progress.total != progress.total
                || model.progress.total_bytes != progress.total_bytes
                || model.progress.completed > progress.completed
                || model.progress.ready_bytes > progress.ready_bytes)
        {
            return;
        }
        model.progress = progress;
        model.phase = ResourcePreloadPhase::Downloading;
    }

    pub(super) fn ready(&mut self) {
        self.cancel = None;
        if let Some(model) = &mut self.model {
            model.phase = ResourcePreloadPhase::Ready;
            // Успех репозитория означает готовность всего проверенного плана.
            model.progress.completed = model.progress.total;
            model.progress.ready_bytes = model.progress.total_bytes;
            model.error = None;
        }
    }
}
