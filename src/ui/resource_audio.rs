//! Ленивые рабочие потоки каталога, наполнения кэша и одного проигрывателя.
//! Создание Studio не запускает аудиоустройство, сеть, таймер или worker.
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError},
    },
    time::{Duration, Instant},
};

use eframe::egui::Context;
use msstudio_projects::resource_browser::{
    SoundCacheSnapshot, SoundCatalog, SoundError, SoundPreloadProgress, SoundRepository,
};

use crate::{
    localization::Key,
    presentation::{
        Presentation, ResourceCacheRequest, ResourceCatalogRequest, ResourcePlayRequest,
        ResourcePreloadRequest, resource_error_key,
    },
};

struct CatalogJob {
    request: ResourceCatalogRequest,
    receiver: Receiver<Result<Option<SoundCatalog>, SoundError>>,
}

#[derive(Clone, Copy)]
enum PlayEvent {
    NeedPriority,
    Started,
    Finished(Option<Key>),
}

struct PlayJob {
    request: ResourcePlayRequest,
    volume: Arc<AtomicU8>,
    receiver: Receiver<PlayEvent>,
    priority_ack: SyncSender<bool>,
    priority_waiting: bool,
}

const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// Несколько работников репозитория обновляют один последний снимок.
/// Ни очереди тысяч OGG, ни перерисовки на каждом сетевом пакете.
struct ProgressUpdates {
    latest: Option<SoundPreloadProgress>,
    wake_pending: bool,
    last_consumed: Instant,
}

impl ProgressUpdates {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            latest: None,
            wake_pending: false,
            last_consumed: now.checked_sub(PROGRESS_INTERVAL).unwrap_or(now),
        }
    }

    fn record(&mut self, value: SoundPreloadProgress) -> Option<Duration> {
        if self.latest.is_some_and(|old| {
            old.completed > value.completed || old.ready_bytes > value.ready_bytes
        }) {
            return None;
        }
        self.latest = Some(value);
        if self.wake_pending {
            return None;
        }
        self.wake_pending = true;
        Some(PROGRESS_INTERVAL.saturating_sub(self.last_consumed.elapsed()))
    }

    fn take(&mut self) -> Option<SoundPreloadProgress> {
        let value = self.latest.take();
        if value.is_some() {
            self.wake_pending = false;
            self.last_consumed = Instant::now();
        }
        value
    }
}

struct PreloadJob {
    request: ResourcePreloadRequest,
    progress: Arc<Mutex<ProgressUpdates>>,
    receiver: Receiver<Result<(), SoundError>>,
}

struct CacheJob {
    request: ResourceCacheRequest,
    receiver: Receiver<Result<SoundCacheSnapshot, SoundError>>,
}

#[derive(Default)]
pub(super) struct Runtime {
    catalogue: Option<CatalogJob>,
    playback: Option<PlayJob>,
    preload: Option<PreloadJob>,
    cache: Option<CacheJob>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        if let Some(job) = &self.catalogue {
            job.request.cancel.store(true, Ordering::Release);
        }
        if let Some(job) = &self.playback {
            job.request.cancel.store(true, Ordering::Release);
        }
        if let Some(job) = &self.preload {
            job.request.cancel.store(true, Ordering::Release);
        }
        if let Some(job) = &self.cache {
            job.request.cancel.store(true, Ordering::Release);
        }
    }
}

impl Runtime {
    pub(super) fn storage_busy(&self) -> bool {
        self.catalogue.is_some()
            || self.playback.is_some()
            || self.preload.is_some()
            || self.cache.is_some()
    }

    pub(super) fn sync(&mut self, ctx: &Context, state: &mut Presentation) {
        state.sync_resources_scope();
        if let Some(job) = &self.catalogue {
            if !state.resource_catalog_current(&job.request) {
                job.request.cancel.store(true, Ordering::Release);
            }
            let result = match job.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err(SoundError::Storage)),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                let job = self.catalogue.take().unwrap();
                state.complete_resource_catalog(&job.request, result);
                ctx.request_repaint();
            }
        }
        if let Some(job) = &mut self.playback {
            if !state.resource_play_current(&job.request) {
                job.request.cancel.store(true, Ordering::Release);
            }
            job.volume.store(state.resource_volume(), Ordering::Release);
            let mut finished = None;
            loop {
                match job.receiver.try_recv() {
                    Ok(PlayEvent::NeedPriority) => {
                        if state.resource_needs_priority(&job.request) {
                            // Дождаться выхода всех отменённых работников: ни
                            // один хэш не скачивается параллельно приоритетному Play.
                            job.priority_waiting = true;
                        } else {
                            let _ = job.priority_ack.try_send(false);
                        }
                        ctx.request_repaint();
                    }
                    Ok(PlayEvent::Started) => {
                        state.resource_started(&job.request);
                        ctx.request_repaint();
                    }
                    Ok(PlayEvent::Finished(failed)) => {
                        finished = Some(failed);
                        break;
                    }
                    Err(TryRecvError::Disconnected) => {
                        finished = Some(Some(Key::ResourcesPlaybackFailed));
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
            if let Some(failed) = finished {
                let job = self.playback.take().unwrap();
                state.resource_finished(&job.request, failed);
                ctx.request_repaint();
            }
        }

        if let Some(job) = &self.preload {
            if !state.resource_preload_current(&job.request) {
                job.request.cancel.store(true, Ordering::Release);
            }
            if let Some(progress) = job
                .progress
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
            {
                state.resource_preload_progress(&job.request, progress);
            }
            let result = match job.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err(SoundError::Storage)),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                let job = self.preload.take().unwrap();
                // Завершение может прийти одновременно с последним отчётом.
                if let Some(progress) = job
                    .progress
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take()
                {
                    state.resource_preload_progress(&job.request, progress);
                }
                state.complete_resource_preload(&job.request, result);
                ctx.request_repaint();
            }
        }

        if self.preload.is_none()
            && let Some(job) = &mut self.playback
            && job.priority_waiting
        {
            job.priority_waiting = false;
            let _ = job
                .priority_ack
                .try_send(state.resource_priority_current(&job.request));
        }
        if let Some(job) = &self.cache {
            if !state.resource_cache_current(&job.request) {
                job.request.cancel.store(true, Ordering::Release);
            }
            let result = match job.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err(SoundError::Storage)),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                let job = self.cache.take().unwrap();
                state.complete_resource_cache(&job.request, result);
                ctx.request_repaint();
            }
        }
        let storage_blocked = state
            .storage_clearing(msstudio_projects::cache_storage::CacheKind::MinecraftSounds)
            || state
                .storage_clearing(msstudio_projects::cache_storage::CacheKind::MinecraftMetadata);
        if storage_blocked {
            return;
        }
        if self.preload.is_none() {
            state.ensure_resource_cache_inspection();
        }

        // Отменённая работа завершается до следующей работы того же рода.
        // Быстрые переключения не размножают сетевые потоки/аудиовыходы.
        if self.catalogue.is_none()
            && let Some(request) = state.take_resource_catalog_request()
        {
            self.load_catalog(ctx, state, request);
        }
        if self.playback.is_none()
            && let Some(request) = state.take_resource_play_request()
        {
            self.play_sound(ctx, state, request);
        }
        if self.preload.is_none()
            && let Some(request) = state.take_resource_preload_request()
        {
            self.preload_resources(ctx, state, request);
        }
        if self.cache.is_none()
            && let Some(request) = state.take_resource_cache_request()
        {
            self.inspect_cache(ctx, state, request);
        }
    }

    fn load_catalog(
        &mut self,
        ctx: &Context,
        state: &mut Presentation,
        request: ResourceCatalogRequest,
    ) {
        let worker_request = request.clone();
        let wake = ctx.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("msstudio-sound-catalog".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let repository = SoundRepository::local().ok_or(SoundError::Storage)?;
                    if worker_request.refresh {
                        repository
                            .refresh(worker_request.version(), &worker_request.cancel)
                            .map(Some)
                    } else {
                        let local =
                            repository.load(worker_request.version(), &worker_request.cancel);
                        if matches!(
                            local,
                            Ok(None)
                                | Err(SoundError::Integrity
                                    | SoundError::Format
                                    | SoundError::Limit
                                    | SoundError::Unsupported)
                        ) {
                            repository
                                .refresh(worker_request.version(), &worker_request.cancel)
                                .map(Some)
                        } else {
                            local
                        }
                    }
                }))
                .unwrap_or(Err(SoundError::Storage));
                let _ = sender.send(result);
                wake.request_repaint();
            })
            .is_ok()
        {
            self.catalogue = Some(CatalogJob { request, receiver });
        } else {
            state.complete_resource_catalog(&request, Err(SoundError::Storage));
            ctx.request_repaint();
        }
    }

    fn inspect_cache(
        &mut self,
        ctx: &Context,
        state: &mut Presentation,
        request: ResourceCacheRequest,
    ) {
        let worker_request = request.clone();
        let wake = ctx.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("msstudio-sound-cache-status".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    SoundRepository::local()
                        .ok_or(SoundError::Storage)?
                        .inspect_cache(worker_request.catalog(), &worker_request.cancel)
                }))
                .unwrap_or(Err(SoundError::Storage));
                let _ = sender.send(result);
                wake.request_repaint();
            })
            .is_ok()
        {
            self.cache = Some(CacheJob { request, receiver });
        } else {
            state.complete_resource_cache(&request, Err(SoundError::Storage));
            ctx.request_repaint();
        }
    }

    fn preload_resources(
        &mut self,
        ctx: &Context,
        state: &mut Presentation,
        request: ResourcePreloadRequest,
    ) {
        let worker_request = request.clone();
        let progress = Arc::new(Mutex::new(ProgressUpdates::new()));
        let worker_progress = Arc::clone(&progress);
        let wake = ctx.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("msstudio-sound-preload".into())
            .spawn(move || {
                let report = |value| {
                    let delay = worker_progress
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .record(value);
                    if let Some(delay) = delay {
                        if delay.is_zero() {
                            wake.request_repaint();
                        } else {
                            wake.request_repaint_after(delay);
                        }
                    }
                };
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    SoundRepository::local()
                        .ok_or(SoundError::Storage)?
                        .preload(worker_request.catalog(), &worker_request.cancel, &report)
                }))
                .unwrap_or(Err(SoundError::Storage));
                let _ = sender.send(result);
                wake.request_repaint();
            })
            .is_ok()
        {
            self.preload = Some(PreloadJob {
                request,
                progress,
                receiver,
            });
        } else {
            state.complete_resource_preload(&request, Err(SoundError::Storage));
            ctx.request_repaint();
        }
    }

    fn play_sound(
        &mut self,
        ctx: &Context,
        state: &mut Presentation,
        request: ResourcePlayRequest,
    ) {
        let worker_request = request.clone();
        let volume = Arc::new(AtomicU8::new(state.resource_volume()));
        let worker_volume = Arc::clone(&volume);
        let wake = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        let (priority_ack, priority_receiver) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("msstudio-sound-preview".into())
            .spawn(move || {
                let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let Some(repository) = SoundRepository::local() else {
                        return resource_error_key(SoundError::Storage);
                    };
                    let file = match repository
                        .open_cached_preview(worker_request.preview(), &worker_request.cancel)
                    {
                        Ok(Some(file)) => file,
                        Ok(None) if !worker_request.allow_fetch => {
                            return Some(Key::ResourcesPreloadNeedDownload);
                        }
                        Ok(None) => {
                            // Доказанный промах: выбранная запись получает приоритет
                            // перед остальной очередью. При попадании этой паузы нет.
                            if sender.send(PlayEvent::NeedPriority).is_err() {
                                return None;
                            }
                            wake.request_repaint();
                            let priority = loop {
                                if worker_request.cancel.load(Ordering::Acquire) {
                                    return None;
                                }
                                match priority_receiver.recv_timeout(Duration::from_millis(50)) {
                                    Ok(priority) => break priority,
                                    Err(RecvTimeoutError::Timeout) => continue,
                                    Err(RecvTimeoutError::Disconnected) => return None,
                                }
                            };
                            if worker_request.cancel.load(Ordering::Acquire) {
                                return None;
                            }
                            if priority {
                                match repository
                                    .open_preview(worker_request.preview(), &worker_request.cancel)
                                {
                                    Ok(file) => file,
                                    Err(error) => return resource_error_key(error),
                                }
                            } else {
                                // Пока запрос ожидал разрешения, проверенный файл мог
                                // успеть прийти из завершившейся пакетной загрузки.
                                match repository.open_cached_preview(
                                    worker_request.preview(),
                                    &worker_request.cancel,
                                ) {
                                    Ok(Some(file)) => file,
                                    Ok(None) => return Some(Key::ResourcesPreloadNeedDownload),
                                    Err(error) => return resource_error_key(error),
                                }
                            }
                        }
                        Err(error) => return resource_error_key(error),
                    };
                    if worker_request.cancel.load(Ordering::Acquire) {
                        return None;
                    }
                    play(file, &worker_request.cancel, &worker_volume, || {
                        let _ = sender.send(PlayEvent::Started);
                        wake.request_repaint();
                    })
                }))
                .unwrap_or(Some(Key::ResourcesPlaybackFailed));
                let _ = sender.send(PlayEvent::Finished(failed));
                wake.request_repaint();
            })
            .is_ok()
        {
            self.playback = Some(PlayJob {
                request,
                volume,
                receiver,
                priority_ack,
                priority_waiting: false,
            });
        } else {
            state.resource_finished(&request, Some(Key::ResourcesPlaybackFailed));
            ctx.request_repaint();
        }
    }
}

/// Ключ конкретной ошибки или None при EOF/явной отмене.
/// Никакого сохранения декодированного образца; один поток Vorbis и
/// ленивое системное устройство на время единственного preview.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn play(
    file: std::fs::File,
    cancel: &AtomicBool,
    volume: &AtomicU8,
    started: impl FnOnce(),
) -> Option<Key> {
    use rodio::{Decoder, DeviceSinkBuilder, Player, Source};
    let Ok(source) = Decoder::new_vorbis(std::io::BufReader::new(file)) else {
        return Some(Key::ResourcesErrorDecode);
    };
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    // Остаёмся на выбранном системой устройстве. Стандартный
    // open_default_sink() при ошибке перебирает в том числе другие устройства.
    let stream_failed = Arc::new(AtomicBool::new(false));
    let callback_failed = Arc::clone(&stream_failed);
    let Ok(mut output) = DeviceSinkBuilder::from_default_device().and_then(|builder| {
        builder
            .with_error_callback(move |_| callback_failed.store(true, Ordering::Release))
            .open_sink_or_fallback()
    }) else {
        return Some(Key::ResourcesErrorDevice);
    };
    output.log_on_drop(false);
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    if stream_failed.load(Ordering::Acquire) {
        return Some(Key::ResourcesErrorDevice);
    }
    let player = Player::connect_new(output.mixer());
    let mut previous = volume.load(Ordering::Acquire);
    player.set_volume(previous as f32 / 100.);
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    player.append(source.take_duration(Duration::from_secs(30)));
    if cancel.load(Ordering::Acquire) {
        player.stop();
        return None;
    }
    started();
    // Ограниченное ожидание только пока активна запись; после Stop/EOF
    // уничтожаются очередь, декодер, File и сам системный аудиовыход.
    // Ограничение количества декодированных кадров само по себе не
    // гарантирует EOF у зависшего системного устройства. Оно не должно
    // оставлять активный worker/опрос в состоянии воспроизведения навечно.
    let deadline = Instant::now() + Duration::from_secs(35);
    while !player.empty() {
        if cancel.load(Ordering::Acquire) {
            player.stop();
            return None;
        }
        if stream_failed.load(Ordering::Acquire) || Instant::now() >= deadline {
            player.stop();
            return Some(Key::ResourcesErrorDevice);
        }
        let current = volume.load(Ordering::Acquire);
        if current != previous {
            player.set_volume(current as f32 / 100.);
            previous = current;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if !cancel.load(Ordering::Acquire) && stream_failed.load(Ordering::Acquire) {
        Some(Key::ResourcesErrorDevice)
    } else {
        None
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn play(_: std::fs::File, _: &AtomicBool, _: &AtomicU8, _: impl FnOnce()) -> Option<Key> {
    Some(Key::ResourcesErrorDevice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_preload_progress_coalesces_wakes_and_never_queues_or_rewinds_reports() {
        let mut slot = ProgressUpdates::new();
        let snapshot = |completed| SoundPreloadProgress {
            completed,
            total: 4,
            ready_bytes: u64::from(completed) * 100,
            total_bytes: 400,
        };
        assert!(slot.record(snapshot(1)).is_some());
        assert!(slot.record(snapshot(2)).is_none());
        assert!(slot.record(snapshot(1)).is_none());
        assert_eq!(slot.take(), Some(snapshot(2)));
        assert!(slot.take().is_none());
        assert!(slot.record(snapshot(3)).is_some());
        assert!(slot.record(snapshot(4)).is_none());
        assert_eq!(slot.take(), Some(snapshot(4)));
    }
}
