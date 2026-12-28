//! Общий снимок строки состояния. Доменные операции остаются у владельцев;
//! здесь только указатели, визуальные состояния и подтверждение просмотра.
use std::cell::Cell;

use super::model::{Outcome, Snapshot};
use crate::{
    localization::Key,
    presentation::{
        ResourceAction, ResourcePreloadModel, ResourcePreloadPhase, ResourceProgressModel,
        StoragePhase, StorageProgressModel,
    },
};
use msstudio::minecraft_fonts::FontError;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Tone {
    Running,
    Paused,
    Ready,
    Failed,
}

#[derive(Clone, Copy)]
pub(super) struct Bar {
    pub fraction: Option<f32>,
    pub tone: Tone,
}

#[derive(Clone, Copy)]
pub(super) enum TaskDetail {
    Font(Snapshot),
    Catalog(u64),
    Cache,
    Preload(u64, ResourcePreloadModel, bool),
    Storage(StorageProgressModel),
}

#[derive(Clone, Copy)]
pub(super) enum Cancel {
    Font,
    Resource(ResourceAction),
    Storage(u64),
}

#[derive(Clone, Copy)]
pub(super) struct Task<'a> {
    pub version: &'a str,
    pub title: Key,
    pub caption: Key,
    pub bar: Bar,
    pub detail: TaskDetail,
}

impl Task<'_> {
    pub fn widget_id(self) -> (&'static str, u64) {
        match self.detail {
            TaskDetail::Font(_) => ("font", 0),
            TaskDetail::Catalog(operation) => ("resource-catalog", operation),
            TaskDetail::Cache => ("resource-cache", 0),
            TaskDetail::Preload(operation, _, _) => ("resource-preload", operation),
            TaskDetail::Storage(model) => ("storage", model.operation),
        }
    }

    pub fn active(self) -> bool {
        match self.detail {
            TaskDetail::Font(snapshot) => snapshot.outcome.active(),
            TaskDetail::Catalog(_) | TaskDetail::Cache | TaskDetail::Storage(_) => true,
            TaskDetail::Preload(_, model, _) => matches!(
                model.phase,
                ResourcePreloadPhase::Preparing
                    | ResourcePreloadPhase::Downloading
                    | ResourcePreloadPhase::PausedForPlayback
            ),
        }
    }

    pub fn cancel(self) -> Option<Cancel> {
        match self.detail {
            TaskDetail::Font(snapshot) if snapshot.outcome == Outcome::Running => {
                Some(Cancel::Font)
            }
            TaskDetail::Storage(model) if !model.cancelling => {
                Some(Cancel::Storage(model.operation))
            }
            TaskDetail::Catalog(operation) => Some(Cancel::Resource(
                ResourceAction::CancelCatalogOperation(operation),
            )),
            TaskDetail::Preload(operation, _, _) if self.active() => Some(Cancel::Resource(
                ResourceAction::CancelPreloadOperation(operation),
            )),
            _ => None,
        }
    }

    pub fn resume(self) -> Option<(Key, ResourceAction)> {
        match self.detail {
            TaskDetail::Preload(operation, model, true) => Some((
                match model.phase {
                    ResourcePreloadPhase::Paused => Key::ResourcesPreloadResume,
                    ResourcePreloadPhase::Failed => Key::ResourcesPreloadRetry,
                    _ => return None,
                },
                ResourceAction::ResumePreloadOperation(operation),
            )),
            _ => None,
        }
    }
}

pub(super) fn font_bar(snapshot: Snapshot) -> Bar {
    let progress = snapshot.progress;
    let fraction = progress
        .total
        .filter(|&n| n != 0)
        .map(|total| (progress.bytes as f32 / total as f32).clamp(0., 1.));
    match snapshot.outcome {
        Outcome::Ready { .. } => Bar {
            fraction: Some(1.),
            tone: Tone::Ready,
        },
        Outcome::Failed(FontError::Cancelled) => Bar {
            fraction: Some(0.),
            tone: Tone::Failed,
        },
        Outcome::Failed(_) => Bar {
            fraction: Some(fraction.unwrap_or(0.)),
            tone: Tone::Failed,
        },
        _ => Bar {
            fraction,
            tone: Tone::Running,
        },
    }
}

fn preload_bar(model: ResourcePreloadModel) -> Bar {
    let progress = model.progress;
    let fraction = if progress.total_bytes > 0 {
        Some((progress.ready_bytes as f64 / progress.total_bytes as f64).clamp(0., 1.) as f32)
    } else if progress.total > 0 {
        Some((progress.completed as f64 / progress.total as f64).clamp(0., 1.) as f32)
    } else {
        None
    };
    match model.phase {
        ResourcePreloadPhase::Preparing | ResourcePreloadPhase::Downloading => Bar {
            fraction,
            tone: Tone::Running,
        },
        ResourcePreloadPhase::Ready => Bar {
            fraction: Some(1.),
            tone: Tone::Ready,
        },
        ResourcePreloadPhase::Failed => Bar {
            fraction: Some(fraction.unwrap_or(0.)),
            tone: Tone::Failed,
        },
        _ => Bar {
            fraction: Some(fraction.unwrap_or(0.)),
            tone: Tone::Paused,
        },
    }
}

pub(super) fn storage_task(model: StorageProgressModel) -> Task<'static> {
    Task {
        version: "",
        title: Key::SettingsStorage,
        caption: if model.cancelling {
            Key::SettingsStorageCancelling
        } else if model.phase == StoragePhase::Clearing {
            Key::SettingsStorageClearing
        } else {
            Key::SettingsStorageScanning
        },
        bar: Bar {
            fraction: None,
            tone: Tone::Running,
        },
        detail: TaskDetail::Storage(model),
    }
}

fn preload_caption(phase: ResourcePreloadPhase) -> Key {
    match phase {
        ResourcePreloadPhase::Idle => Key::ResourcesPreloadIdle,
        ResourcePreloadPhase::Preparing => Key::ResourcesPreloadPreparing,
        ResourcePreloadPhase::Downloading => Key::ResourcesPreloadDownloading,
        ResourcePreloadPhase::Paused => Key::ResourcesPreloadPaused,
        ResourcePreloadPhase::PausedForPlayback => Key::ResourcesPreloadPausedForPlayback,
        ResourcePreloadPhase::Ready => Key::ResourcesPreloadReady,
        ResourcePreloadPhase::Failed => Key::ResourcesPreloadFailed,
    }
}

/// Одно состояние общего окна подробностей; результат конкретной ручной
/// операции можно подтвердить, не затрагивая другие задачи или их worker.
#[derive(Default)]
pub(in crate::ui) struct Status {
    docked: Cell<bool>,
    acknowledged_preload: Cell<Option<u64>>,
}

impl Status {
    pub fn docked(&self) -> bool {
        self.docked.get()
    }

    pub(super) fn open(&self) {
        self.docked.set(true);
    }

    pub(in crate::ui) fn close(&self) {
        self.docked.set(false);
    }

    pub(super) fn acknowledge(&self, operation: u64) {
        self.acknowledged_preload.set(Some(operation));
    }

    pub(super) fn resources<'a>(
        &self,
        model: Option<ResourceProgressModel<'a>>,
    ) -> [Option<Task<'a>>; 3] {
        let Some(model) = model else { return [None; 3] };
        let unknown = Bar {
            fraction: None,
            tone: Tone::Running,
        };
        let catalog = model.catalog_operation.map(|operation| Task {
            version: model.version,
            title: Key::ResourcesProgressCatalog,
            caption: Key::ResourcesLoading,
            bar: unknown,
            detail: TaskDetail::Catalog(operation),
        });
        let cache = model.cache_checking.then_some(Task {
            version: model.version,
            title: Key::ResourcesProgressCache,
            caption: Key::ResourcesCacheChecking,
            bar: unknown,
            detail: TaskDetail::Cache,
        });
        let preload = model.preload.and_then(|(operation, preload)| {
            if preload.phase == ResourcePreloadPhase::Idle {
                return None;
            }
            let task = Task {
                version: model.version,
                title: Key::ResourcesProgressPreload,
                caption: preload_caption(preload.phase),
                bar: preload_bar(preload),
                detail: TaskDetail::Preload(operation, preload, model.browser_visible),
            };
            (task.active() || self.acknowledged_preload.get() != Some(operation)).then_some(task)
        });
        [catalog, cache, preload]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use msstudio_projects::resource_browser::SoundPreloadProgress;

    fn resource<'a>(phase: ResourcePreloadPhase, operation: u64) -> ResourceProgressModel<'a> {
        ResourceProgressModel {
            version: "26.2",
            catalog_operation: Some(3),
            cache_checking: true,
            preload: Some((
                operation,
                ResourcePreloadModel {
                    phase,
                    progress: SoundPreloadProgress {
                        completed: 3,
                        total: 4,
                        ready_bytes: 60,
                        total_bytes: 80,
                    },
                    error: None,
                },
            )),
            browser_visible: true,
        }
    }

    #[test]
    fn simultaneous_tasks_have_independent_actions_and_honest_progress() {
        let status = Status::default();
        let [catalog, cache, bulk] =
            status.resources(Some(resource(ResourcePreloadPhase::Downloading, 11)));
        assert!(matches!(
            catalog.unwrap().cancel(),
            Some(Cancel::Resource(ResourceAction::CancelCatalogOperation(3)))
        ));
        assert!(cache.unwrap().cancel().is_none());
        let bulk = bulk.unwrap();
        assert_eq!(bulk.bar.fraction, Some(0.75));
        assert!(matches!(
            bulk.cancel(),
            Some(Cancel::Resource(ResourceAction::CancelPreloadOperation(11)))
        ));
        status.acknowledge(11);
        assert!(
            status.resources(Some(resource(ResourcePreloadPhase::Downloading, 11)))[2].is_some()
        );
        assert!(status.resources(Some(resource(ResourcePreloadPhase::Ready, 11)))[2].is_none());
        let failed = status.resources(Some(resource(ResourcePreloadPhase::Failed, 12)))[2].unwrap();
        assert!(failed.cancel().is_none());
        assert!(matches!(
            failed.resume(),
            Some((_, ResourceAction::ResumePreloadOperation(12)))
        ));
        assert_eq!(failed.bar.fraction, Some(0.75));
    }
}
