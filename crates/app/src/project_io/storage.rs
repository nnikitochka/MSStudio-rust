//! Одна независимая очередь одноразовой проверки/адресной очистки хранилища.
use super::IoHost;
use crate::presentation::{StorageOutcome, StorageRequest, StorageWork};
use msstudio_projects::cache_storage::{CacheStorage, CacheStorageError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};

struct Job {
    operation: u64,
    cancel: Arc<AtomicBool>,
    receiver: Receiver<StorageOutcome>,
}

#[derive(Default)]
pub(super) struct StorageIo {
    job: Option<Job>,
}

impl Drop for StorageIo {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
    }
}

impl StorageIo {
    pub(super) fn pending(&self) -> bool {
        self.job.is_some()
    }

    pub(super) fn submit(&mut self, context: &IoHost, request: StorageRequest) {
        debug_assert!(self.job.is_none());
        let (sender, receiver) = mpsc::sync_channel(1);
        let wake = context.wake.clone();
        self.job = Some(Job {
            operation: request.operation,
            cancel: Arc::clone(&request.cancel),
            receiver,
        });
        if std::thread::Builder::new()
            .name("msstudio-storage".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let Some(storage) = CacheStorage::local() else {
                        return StorageOutcome::Failed(CacheStorageError::Unavailable);
                    };
                    match request.work {
                        StorageWork::Inspect => {
                            StorageOutcome::Inspected(storage.inspect(&request.cancel))
                        }
                        StorageWork::Clear(plan) => {
                            StorageOutcome::Cleared(storage.clear(&plan, &request.cancel))
                        }
                    }
                }))
                .unwrap_or(StorageOutcome::Failed(CacheStorageError::Storage));
                let _ = sender.send(outcome);
                wake();
            })
            .is_err()
        {
            (context.wake)();
        }
    }

    pub(super) fn take_completed(&mut self) -> Option<(u64, StorageOutcome)> {
        let job = self.job.as_ref()?;
        let outcome = match job.receiver.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Disconnected) => StorageOutcome::Failed(CacheStorageError::Storage),
            Err(TryRecvError::Empty) => return None,
        };
        let operation = self.job.take()?.operation;
        Some((operation, outcome))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_worker_does_not_cancel_its_own_result() {
        let cancel = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::sync_channel(1);
        let mut io = StorageIo {
            job: Some(Job {
                operation: 9,
                cancel: Arc::clone(&cancel),
                receiver,
            }),
        };
        assert!(
            sender
                .send(StorageOutcome::Failed(CacheStorageError::Storage))
                .is_ok()
        );
        assert!(matches!(
            io.take_completed(),
            Some((9, StorageOutcome::Failed(CacheStorageError::Storage)))
        ));
        assert!(!cancel.load(Ordering::Acquire));
        let (_sender, receiver) = mpsc::sync_channel(1);
        io.job = Some(Job {
            operation: 10,
            cancel: Arc::clone(&cancel),
            receiver,
        });
        drop(io);
        assert!(cancel.load(Ordering::Acquire));
    }
}
