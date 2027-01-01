//! Один короткий конвейер подготовки строк редактора. Старые ревизии
//! принимаются/отбрасываются теми же проверками Runtime; здесь нет кэша
//! документов или растров. Повторный запуск ОС-потока на каждый ввод
//! оставлял отдельные многомегабайтные аллокаторные арены.
use std::{
    sync::mpsc::{self, Receiver, SyncSender, TrySendError},
    thread::{self, JoinHandle},
};

use eframe::egui::Context;

use super::PreparedBatch;

type Work = Box<dyn FnOnce() + Send>;

pub(super) struct PreviewWorker {
    send: SyncSender<Work>,
    thread: JoinHandle<()>,
}

impl PreviewWorker {
    fn new() -> Option<Self> {
        let (send, receive) = mpsc::sync_channel::<Work>(1);
        let thread = thread::Builder::new()
            .name("msstudio-color-preview".into())
            .spawn(move || {
                // На простое поток блокируется без polling, не владеет
                // Context/документом. Drop единственного sender его завершает.
                while let Ok(work) = receive.recv() {
                    work();
                }
            })
            .ok()?;
        Some(Self { send, thread })
    }

    pub(super) fn submit(
        slot: &mut Option<Self>,
        ctx: &Context,
        f: impl FnOnce() -> PreparedBatch + Send + 'static,
    ) -> Option<Receiver<PreparedBatch>> {
        let (tx, rx) = mpsc::sync_channel(1);
        let context = ctx.clone();
        let mut work: Work = Box::new(move || {
            // Ровно тот же контракт, что у прежнего task: даже паника
            // закрывает результат и позволяет текущему UI выйти из ожидания.
            if let Ok(result) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
                let _ = tx.send(result);
            }
            drop(tx);
            context.request_repaint();
        });
        if slot
            .as_ref()
            .is_some_and(|worker| worker.thread.is_finished())
        {
            *slot = None;
        }
        // У Runtime одновременно не больше одного PreviewJob. Полный
        // канал — ошибка запуска, а не повод ставить второй поток/очередь.
        for _ in 0..2 {
            if slot.is_none() {
                *slot = Self::new();
            }
            let worker = slot.as_ref()?;
            match worker.send.try_send(work) {
                Ok(()) => return Some(rx),
                Err(TrySendError::Full(_)) => return None,
                Err(TrySendError::Disconnected(returned)) => {
                    *slot = None;
                    work = returned;
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn preview_worker_reuses_thread_for_revisions_and_recovers_after_panic() {
        let mut worker = None;
        let ctx = Context::default();
        let (id, observe) = mpsc::channel();
        let mut expected = None;
        for revision in 0..12 {
            let id = id.clone();
            let result = PreviewWorker::submit(&mut worker, &ctx, move || {
                id.send(thread::current().id()).unwrap();
                assert_ne!(revision, 4, "synthetic job failure");
                PreparedBatch::default()
            })
            .unwrap();
            let actual = observe.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(actual, *expected.get_or_insert(actual));
            match revision {
                4 => assert!(matches!(
                    result.recv_timeout(Duration::from_secs(2)),
                    Err(mpsc::RecvTimeoutError::Disconnected)
                )),
                _ => assert!(result.recv_timeout(Duration::from_secs(2)).is_ok()),
            }
        }
        // UI никогда не join; тест явно убеждается, что drop sender
        // разблокирует спящий поток и завершает его без нового задания.
        let PreviewWorker { send, thread } = worker.take().unwrap();
        drop(send);
        thread.join().unwrap();
    }
}
