//! Два ограниченных одноразовых потока: чтение дискового снимка не ждёт DNS.
//! Общий worker проектов по-прежнему отвечает за выбор папки и установку Java.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use super::IoHost;
use crate::{
    domain::java_download::{
        JavaCatalog, JavaCatalogFreshness, JavaDownloadError, load_java_catalog_with_policy,
        read_cached_java_catalog,
    },
    presentation::{JavaCatalogEvent, JavaCatalogRequest},
};

type ResultOf<T> = Result<T, JavaDownloadError>;
type Work<T> = fn(&JavaCatalogRequest) -> ResultOf<T>;

struct Running<T> {
    request: JavaCatalogRequest,
    receiver: Receiver<ResultOf<T>>,
}

/// Не больше одного реального потока и одного последнего намерения.
/// Отмена не освобождает слот до завершения системной операции в worker.
struct Lane<T> {
    name: &'static str,
    work: Work<T>,
    active: Option<Running<T>>,
    queued: Option<JavaCatalogRequest>,
}

impl<T> Lane<T> {
    fn new(name: &'static str, work: Work<T>) -> Self {
        Self {
            name,
            work,
            active: None,
            queued: None,
        }
    }

    fn cancel(&mut self) {
        if let Some(active) = &self.active {
            active.request.signal.cancel();
        }
        if let Some(queued) = self.queued.take() {
            queued.signal.cancel();
        }
    }

    fn contains(&self, request: &JavaCatalogRequest) -> bool {
        self.active
            .as_ref()
            .is_some_and(|job| &job.request == request)
            || self.queued.as_ref() == Some(request)
    }
}

impl<T: Send + 'static> Lane<T> {
    fn submit(&mut self, host: &IoHost, request: JavaCatalogRequest) {
        if request.signal.cancelled() {
            return;
        }
        if self.active.is_some() {
            if let Some(previous) = self.queued.replace(request) {
                previous.signal.cancel();
            }
            return;
        }
        let worker = request.clone();
        let work = self.work;
        let (sender, receiver) = mpsc::channel();
        let wake = host.wake.clone();
        self.active = Some(Running { request, receiver });
        if std::thread::Builder::new()
            .name(self.name.into())
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&worker)))
                        .unwrap_or(Err(JavaDownloadError::Storage));
                if sender.send(result).is_ok() {
                    wake();
                }
            })
            .is_err()
        {
            // Receiver сообщит об обрыве, не оставляя форму в ожидании.
            (host.wake)();
        }
    }

    fn take_completed(&mut self, host: &IoHost) -> Option<(JavaCatalogRequest, ResultOf<T>)> {
        let result = match self.active.as_ref()?.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(JavaDownloadError::Storage),
            Err(TryRecvError::Empty) => return None,
        };
        let completed = self.active.take()?.request;
        if let Some(queued) = self.queued.take() {
            self.submit(host, queued);
        }
        Some((completed, result))
    }
}

impl<T> Drop for Lane<T> {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(super) struct CatalogIo {
    cache: Lane<Option<JavaCatalog>>,
    network: Lane<JavaCatalog>,
}

impl Default for CatalogIo {
    fn default() -> Self {
        Self {
            cache: Lane::new("msstudio-java-catalog-cache", |request| {
                read_cached_java_catalog(
                    request.kind,
                    request.feature,
                    request.signal.cancel_token(),
                )
            }),
            network: Lane::new("msstudio-java-catalog-network", |request| {
                load_java_catalog_with_policy(
                    request.kind,
                    request.feature,
                    request.force,
                    request.signal.cancel_token(),
                )
            }),
        }
    }
}

impl CatalogIo {
    pub(super) fn busy(&self) -> bool {
        self.cache.active.is_some()
            || self.cache.queued.is_some()
            || self.network.active.is_some()
            || self.network.queued.is_some()
    }

    pub(super) fn submit(&mut self, host: &IoHost, request: JavaCatalogRequest) {
        if request.signal.cancelled()
            || self.cache.contains(&request)
            || self.network.contains(&request)
        {
            return;
        }
        // Новое намерение отменяет обе стадии предыдущего, но его дисковый
        // снимок всё равно можно прочитать, пока прежний DNS ещё не вернулся.
        self.cache.cancel();
        self.network.cancel();
        self.cache.submit(host, request);
    }

    pub(super) fn take_completed(&mut self, host: &IoHost) -> Option<JavaCatalogEvent> {
        // Снимок публикуется первым, даже если сеть другого запроса
        // ещё занята. Просроченный/неполный снимок — лишь Preview.
        if let Some((request, result)) = self.cache.take_completed(host)
            && !request.signal.cancelled()
        {
            match result {
                Ok(Some(catalog)) => {
                    if !request.force
                        && catalog.freshness == JavaCatalogFreshness::Cached
                        && catalog.packages_complete
                    {
                        return Some(JavaCatalogEvent::Final {
                            request,
                            result: Ok(Box::new(catalog)),
                        });
                    }
                    self.network.submit(host, request.clone());
                    return Some(JavaCatalogEvent::Preview {
                        request,
                        catalog: Box::new(catalog),
                    });
                }
                Err(JavaDownloadError::Cancelled) => {
                    return Some(JavaCatalogEvent::Final {
                        request,
                        result: Err(JavaDownloadError::Cancelled),
                    });
                }
                // Нечитаемый кэш не блокирует обычную сетевую загрузку.
                Ok(None) | Err(_) => self.network.submit(host, request),
            }
        }
        let (request, result) = self.network.take_completed(host)?;
        (!request.signal.cancelled()).then(|| JavaCatalogEvent::Final {
            request,
            result: result.map(Box::new),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            java_download::{JavaKind, JavaProgressStage},
            projects::ProjectRepository,
        },
        presentation::{JavaDownloadSignal, RunSettingsTask},
        project_io::fixtures::Sandbox,
    };
    use std::{sync::Arc, time::Duration};

    fn request(area: &Sandbox) -> JavaCatalogRequest {
        let server = area.0.join("java-worker-server");
        std::fs::create_dir(&server).unwrap();
        let repo = ProjectRepository::new(area.0.join("java-worker-metadata"));
        let project = repo.create("Java worker").unwrap();
        let project = repo.add_root(&project.id(), "Game", &server).unwrap();
        JavaCatalogRequest {
            task: RunSettingsTask {
                project: project.id(),
                binding: project.roots()[0].binding(),
                serial: 1,
                epoch: 1,
            },
            kind: JavaKind::Jdk,
            feature: None,
            force: false,
            signal: JavaDownloadSignal::new(JavaProgressStage::Catalog),
        }
    }

    fn next(previous: &JavaCatalogRequest, feature: u32) -> JavaCatalogRequest {
        JavaCatalogRequest {
            kind: JavaKind::Jre,
            feature: Some(feature),
            signal: JavaDownloadSignal::new(JavaProgressStage::Catalog),
            ..previous.clone()
        }
    }

    fn controlled() -> (CatalogIo, IoHost, Receiver<()>) {
        let (sender, wake) = mpsc::channel();
        let mut host = IoHost::headless();
        host.wake = Arc::new(move || {
            let _ = sender.send(());
        });
        let io = CatalogIo {
            cache: Lane::new("test-java-cache", |_| Ok(None)),
            network: Lane::new("test-java-network", |_| Err(JavaDownloadError::Network)),
        };
        (io, host, wake)
    }

    #[test]
    fn blocked_network_does_not_hold_cache_and_only_latest_intent_reaches_network() {
        let area = Sandbox::new();
        let first = request(&area);
        let second = next(&first, 17);
        let third = next(&first, 21);
        let (mut io, host, wake) = controlled();
        // Моделируем уже выполняющийся DNS, который ещё нельзя прервать.
        let (old_sender, old_receiver) = mpsc::channel();
        io.network.active = Some(Running {
            request: first.clone(),
            receiver: old_receiver,
        });
        io.submit(&host, second.clone());
        wake.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(io.take_completed(&host).is_none());
        assert!(first.signal.cancelled());
        assert_eq!(io.network.queued.as_ref(), Some(&second));
        assert_eq!(
            io.network.active.as_ref().map(|job| &job.request),
            Some(&first)
        );

        io.submit(&host, third.clone());
        wake.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(io.take_completed(&host).is_none());
        assert!(second.signal.cancelled());
        assert_eq!(io.network.queued.as_ref(), Some(&third));
        assert!(io.cache.active.is_none());

        old_sender.send(Err(JavaDownloadError::Cancelled)).unwrap();
        assert!(io.take_completed(&host).is_none());
        wake.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(
            io.take_completed(&host),
            Some(JavaCatalogEvent::Final { request, result: Err(JavaDownloadError::Network) })
                if request == third
        ));
        assert!(io.take_completed(&host).is_none());
        assert!(io.network.active.is_none());
        assert!(io.network.queued.is_none());
    }

    #[test]
    fn blocked_disk_read_coalesces_latest_and_drop_cancels_both_lanes() {
        let area = Sandbox::new();
        let first = request(&area);
        let second = next(&first, 17);
        let third = next(&first, 21);
        let (mut io, host, wake) = controlled();
        let (disk_sender, disk_receiver) = mpsc::channel();
        io.cache.active = Some(Running {
            request: first.clone(),
            receiver: disk_receiver,
        });
        io.submit(&host, second.clone());
        io.submit(&host, third.clone());
        assert!(first.signal.cancelled());
        assert!(second.signal.cancelled());
        assert_eq!(io.cache.queued.as_ref(), Some(&third));
        assert!(io.network.active.is_none());
        disk_sender.send(Ok(None)).unwrap();
        assert!(io.take_completed(&host).is_none());
        wake.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            io.cache.active.as_ref().map(|job| &job.request),
            Some(&third)
        );
        drop(io);
        assert!(third.signal.cancelled());
    }
}
