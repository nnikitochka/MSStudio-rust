//! Один поток читает и сохраняет только метаданные сессии. В простое он спит;
//! очередь из одного сигнала и последний снимок объединяют частые изменения.

use std::{
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use crate::domain::session::{SessionError, SessionRepository, SessionState};

const QUIET: Duration = Duration::from_millis(300);
const MAX_DELAY: Duration = Duration::from_secs(1);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

pub enum SessionEvent {
    Loaded(Result<SessionState, SessionError>),
    SaveFailed,
    Limited,
    ExtensionsFailed,
}

pub struct SessionIo {
    repository: Option<SessionRepository>,
    latest: Arc<Mutex<Option<Arc<SessionState>>>>,
    wake: Option<SyncSender<()>>,
    events: Receiver<SessionEvent>,
    done: Receiver<bool>,
    worker: Option<JoinHandle<()>>,
}

impl SessionIo {
    pub fn start(
        repaint: Arc<dyn Fn() + Send + Sync>,
        repository: Result<SessionRepository, SessionError>,
    ) -> Self {
        let extension_repository = repository.as_ref().ok().cloned();
        let latest = Arc::new(Mutex::new(None));
        let pending = Arc::clone(&latest);
        let (wake, requests) = mpsc::sync_channel(1);
        let (events_tx, events) = mpsc::channel();
        let (done_tx, done) = mpsc::channel();

        let loaded_on_error = events_tx.clone();
        let worker = std::thread::Builder::new()
            .name("msstudio-session-io".into())
            .spawn(move || {
                let publish = |event| {
                    if events_tx.send(event).is_ok() {
                        repaint();
                    }
                };
                let Ok(repository) = repository else {
                    publish(SessionEvent::Loaded(Err(SessionError::StorageUnavailable)));
                    let _ = done_tx.send(false);
                    return;
                };
                let loaded =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| repository.load()))
                        .unwrap_or(Err(SessionError::StorageUnavailable));
                let extensions_failed = crate::extensions::initialize(
                    &repository,
                    loaded.as_ref().ok().map(|state| &state.disabled_extensions),
                );
                publish(SessionEvent::Loaded(loaded));
                if extensions_failed {
                    publish(SessionEvent::ExtensionsFailed);
                }
                let mut saved = true;
                loop {
                    // Без запроса никакого таймера и обращения к диску.
                    let mut closing = requests.recv().is_err();
                    if !closing {
                        let started = Instant::now();
                        loop {
                            let remaining = MAX_DELAY.saturating_sub(started.elapsed()).min(QUIET);
                            if remaining.is_zero() {
                                break;
                            }
                            match requests.recv_timeout(remaining) {
                                Ok(()) => {}
                                Err(RecvTimeoutError::Timeout) => break,
                                Err(RecvTimeoutError::Disconnected) => {
                                    closing = true;
                                    break;
                                }
                            }
                        }
                    }
                    let snapshot = pending
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .take();
                    if let Some(state) = snapshot {
                        match save_with_limit(&repository, state) {
                            Ok(false) => saved = true,
                            Ok(true) => {
                                saved = true;
                                publish(SessionEvent::Limited);
                            }
                            Err(_) => {
                                saved = false;
                                publish(SessionEvent::SaveFailed);
                            }
                        }
                    }
                    if closing {
                        break;
                    }
                }
                let _ = done_tx.send(saved);
            })
            .ok();
        if worker.is_none() {
            let _ =
                loaded_on_error.send(SessionEvent::Loaded(Err(SessionError::StorageUnavailable)));
        }
        Self {
            repository: extension_repository,
            latest,
            wake: Some(wake),
            events,
            done,
            worker,
        }
    }

    pub fn repository(&self) -> Option<SessionRepository> {
        self.repository.clone()
    }

    pub fn take_event(&self) -> Option<SessionEvent> {
        self.events.try_recv().ok()
    }

    pub fn save_latest(&self, state: Arc<SessionState>) -> bool {
        let Some(wake) = self.wake.as_ref() else {
            return false;
        };
        *self
            .latest
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(state);
        !matches!(wake.try_send(()), Err(mpsc::TrySendError::Disconnected(())))
    }

    /// На штатном выходе пропускаем debounce. При недоступной файловой системе
    /// закрытие всё же ограничено по времени; предыдущий атомарный файл цел.
    pub fn finish(&mut self) -> bool {
        self.wake.take();
        if let Some(worker) = self.worker.take() {
            let Ok(saved) = self.done.recv_timeout(CLOSE_TIMEOUT) else {
                return false;
            };
            return worker.join().is_ok() && saved;
        }
        // Если запуск worker не удался, новый снимок сохранить невозможно.
        false
    }
}

fn save_with_limit(
    repo: &SessionRepository,
    mut state: Arc<SessionState>,
) -> Result<bool, SessionError> {
    let mut limited = false;
    loop {
        match repo.save(&state) {
            Ok(()) => return Ok(limited),
            Err(SessionError::StateTooLarge) => {
                // Обычно сохранение читает тот же неизменяемый снимок, что UI.
                // Копия понадобится только если фактически нужно урезать данные.
                let state = Arc::make_mut(&mut state);
                // Сохраняем текущий проект прежде старых. Обрезаем только метаданные,
                // ни одного изменения на сервере.
                if let Some(index) = state
                    .projects
                    .iter()
                    .position(|project| Some(project.project_id) != state.last_project)
                {
                    state.projects.remove(index);
                } else if let Some(project) = state.projects.first_mut()
                    && !project.expanded.is_empty()
                {
                    project.expanded.truncate(project.expanded.len() / 2);
                } else {
                    return Err(SessionError::StateTooLarge);
                }
                limited = true;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    struct Sandbox(PathBuf);
    impl Sandbox {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "msstudio-session-worker-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn worker_flushes_only_latest_state_on_close() {
        let temp = Sandbox::new();
        let repo = SessionRepository::new(temp.0.join("config"));
        let mut worker = SessionIo::start(Arc::new(|| {}), Ok(repo.clone()));
        assert!(
            matches!(worker.events.recv_timeout(Duration::from_secs(2)).unwrap(),
            SessionEvent::Loaded(Ok(state)) if state == SessionState::default())
        );
        assert!(!repo.storage_path().join("session.json").exists());
        let mut state = SessionState::default();
        for width in 1000..1080 {
            state.window.inner_size[0] = width as f32;
            assert!(worker.save_latest(Arc::new(state.clone())));
        }
        assert!(worker.finish());
        assert_eq!(repo.load().unwrap(), state);
    }

    #[test]
    fn worker_retains_only_the_latest_shared_snapshot_during_resize() {
        let temp = Sandbox::new();
        let repo = SessionRepository::new(temp.0.join("config"));
        let (resume, wait) = mpsc::channel();
        let wait = Mutex::new(Some(wait));
        let mut worker = SessionIo::start(
            Arc::new(move || {
                if let Some(wait) = wait.lock().unwrap().take() {
                    let _ = wait.recv();
                }
            }),
            Ok(repo.clone()),
        );
        assert!(matches!(
            worker.events.recv_timeout(Duration::from_secs(2)).unwrap(),
            SessionEvent::Loaded(Ok(_))
        ));
        let old = Arc::new(SessionState::default());
        let mut changed = SessionState::default();
        changed.window.inner_size[0] = 1479.0;
        let current = Arc::new(changed);
        assert!(worker.save_latest(old.clone()));
        assert!(worker.save_latest(current.clone()));
        {
            let pending = worker.latest.lock().unwrap();
            assert!(Arc::ptr_eq(pending.as_ref().unwrap(), &current));
            assert_eq!(Arc::strong_count(&old), 1);
        }
        resume.send(()).unwrap();
        assert!(worker.finish());
        assert_eq!(repo.load().unwrap(), *current);
    }

    #[test]
    fn worker_close_reports_failed_save() {
        let temp = Sandbox::new();
        let blocked = temp.0.join("file");
        fs::write(&blocked, "untouched").unwrap();
        let repo = SessionRepository::new(blocked);
        let mut worker = SessionIo::start(Arc::new(|| {}), Ok(repo));
        assert!(matches!(
            worker.events.recv_timeout(Duration::from_secs(2)).unwrap(),
            SessionEvent::Loaded(Err(_))
        ));
        assert!(worker.save_latest(Arc::new(SessionState::default())));
        assert!(!worker.finish());
    }
}
