//! Ленивые рабочие потоки каталога и единственного звукового эффекта.
//! Создание Studio не запускает аудиоустройство, сеть, таймер или worker.
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

use eframe::egui::Context;
use msstudio_projects::resource_browser::{SoundCatalog, SoundError, SoundRepository};

use crate::{
    localization::Key,
    presentation::{Presentation, ResourceCatalogRequest, ResourcePlayRequest, resource_error_key},
};

struct CatalogJob {
    request: ResourceCatalogRequest,
    receiver: Receiver<Result<Option<SoundCatalog>, SoundError>>,
}

#[derive(Clone, Copy)]
enum PlayEvent {
    Started,
    Finished(Option<Key>),
}

struct PlayJob {
    request: ResourcePlayRequest,
    volume: Arc<AtomicU8>,
    receiver: Receiver<PlayEvent>,
}

#[derive(Default)]
pub(super) struct Runtime {
    catalogue: Option<CatalogJob>,
    playback: Option<PlayJob>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        if let Some(job) = &self.catalogue {
            job.request.cancel.store(true, Ordering::Release);
        }
        if let Some(job) = &self.playback {
            job.request.cancel.store(true, Ordering::Release);
        }
    }
}

impl Runtime {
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
        if let Some(job) = &self.playback {
            if !state.resource_play_current(&job.request) {
                job.request.cancel.store(true, Ordering::Release);
            }
            job.volume.store(state.resource_volume(), Ordering::Release);
            let mut finished = None;
            loop {
                match job.receiver.try_recv() {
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
                        repository.load(worker_request.version(), &worker_request.cancel)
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
        if std::thread::Builder::new()
            .name("msstudio-sound-preview".into())
            .spawn(move || {
                let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let file = match SoundRepository::local()
                        .ok_or(SoundError::Storage)
                        .and_then(|repository| {
                            repository
                                .open_preview(worker_request.preview(), &worker_request.cancel)
                        }) {
                        Ok(file) => file,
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
