//! Состояние одной явно запущенной операции. Рабочий поток публикует только
//! последний снимок, независимо от количества полученных блоков.
use msstudio::minecraft_fonts::{DownloadProgress, DownloadStage, FontError};
use std::{
    cell::Cell,
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Outcome {
    Running,
    Cancelling,
    Ready { partial: bool },
    Failed(FontError),
}
impl Outcome {
    pub(super) fn active(self) -> bool {
        matches!(self, Self::Running | Self::Cancelling)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Snapshot {
    pub progress: DownloadProgress,
    pub done: u8,
    pub outcome: Outcome,
}
impl Snapshot {
    fn new() -> Self {
        Self {
            progress: DownloadProgress::stage(DownloadStage::Cache),
            done: 0,
            outcome: Outcome::Running,
        }
    }
    pub(super) fn completed(self, stage: DownloadStage) -> bool {
        self.done & bit(stage) != 0
    }
    pub(super) fn record(&mut self, next: DownloadProgress) {
        if self.progress.stage != next.stage {
            self.done |= bit(self.progress.stage);
        }
        self.progress = next;
    }
    fn finish(&mut self, result: Result<bool, FontError>) {
        self.outcome = match result {
            Ok(partial) => {
                self.done |= bit(self.progress.stage);
                Outcome::Ready { partial }
            }
            Err(error) => Outcome::Failed(error),
        };
    }
}
fn bit(stage: DownloadStage) -> u8 {
    1 << (stage as u8)
}

struct Operation {
    version: String,
    state: Arc<Mutex<Snapshot>>,
}

#[derive(Default)]
pub(in crate::ui) struct Tracker {
    task: Option<Operation>,
    open: Cell<bool>,
    docked: Cell<bool>,
    acknowledged: Cell<bool>,
    cancel: Cell<bool>,
}
impl Tracker {
    pub(in crate::ui) fn start(&mut self, version: String) {
        self.task = Some(Operation {
            version,
            state: Arc::new(Mutex::new(Snapshot::new())),
        });
        self.open.set(true);
        self.docked.set(false);
        self.acknowledged.set(false);
        self.cancel.set(false);
    }
    fn with_snapshot(&self, f: impl FnOnce(&mut Snapshot)) {
        if let Some(task) = &self.task {
            f(&mut task.state.lock().unwrap_or_else(|e| e.into_inner()));
        }
    }
    pub(in crate::ui) fn reporter(
        &self,
        ctx: &eframe::egui::Context,
    ) -> impl Fn(DownloadProgress) + Send + 'static {
        let state = self.task.as_ref().map(|task| task.state.clone());
        let ctx = ctx.clone();
        move |next| {
            if let Some(state) = &state {
                state.lock().unwrap_or_else(|e| e.into_inner()).record(next);
                ctx.request_repaint();
            }
        }
    }
    pub(in crate::ui) fn finish(&self, result: Result<bool, FontError>) {
        self.with_snapshot(|s| s.finish(result));
    }
    pub(super) fn snapshot(&self) -> Option<(&str, Snapshot)> {
        self.task.as_ref().map(|task| {
            (
                task.version.as_str(),
                *task.state.lock().unwrap_or_else(|e| e.into_inner()),
            )
        })
    }
    pub(in crate::ui) fn active(&self) -> bool {
        self.snapshot().is_some_and(|(_, s)| s.outcome.active())
    }
    pub(in crate::ui) fn has_version(&self, version: &str) -> bool {
        self.task.as_ref().is_some_and(|t| t.version == version)
    }
    pub(in crate::ui) fn opened(&self) -> bool {
        self.open.get() && !self.docked.get()
    }
    pub(in crate::ui) fn docked(&self) -> bool {
        self.open.get() && self.docked.get()
    }
    pub(in crate::ui) fn toggle_docked(&self) {
        if self.docked() {
            self.hide();
        } else if self.task.is_some() {
            self.docked.set(true);
            self.open.set(true);
        }
    }
    pub(in crate::ui) fn show(&self) {
        if self.task.is_some() {
            self.docked.set(false);
            self.open.set(true);
        }
    }
    pub(in crate::ui) fn hide(&self) {
        self.open.set(false);
        self.docked.set(false);
        if !self.active() {
            self.acknowledged.set(true);
        }
    }
    pub(super) fn inline(&self) -> Option<(&str, Snapshot)> {
        self.snapshot()
            .filter(|(_, s)| s.outcome.active() || !self.acknowledged.get())
    }
    pub(super) fn cancel(&self) {
        self.with_snapshot(|s| {
            if s.outcome == Outcome::Running {
                s.outcome = Outcome::Cancelling;
                self.cancel.set(true);
            }
        });
    }
    pub(in crate::ui) fn take_cancel(&self) -> bool {
        self.cancel.replace(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stages_only_complete_when_advanced_or_successful() {
        let t = &mut Tracker::default();
        t.start("1.21.4".into());
        t.with_snapshot(|s| s.record(DownloadProgress::stage(DownloadStage::Manifest)));
        t.with_snapshot(|s| {
            s.record(DownloadProgress {
                stage: DownloadStage::Manifest,
                bytes: 11,
                total: Some(12),
            })
        });
        t.hide();
        t.toggle_docked();
        assert!(t.docked() && !t.opened());
        t.toggle_docked();
        assert!(!t.docked() && t.active());
        let (_, s) = t.inline().unwrap();
        assert!(s.completed(DownloadStage::Cache));
        assert!(!s.completed(DownloadStage::Manifest));
        assert_eq!(s.progress.bytes, 11);
        t.finish(Err(FontError::Network));
        assert!(!t.inline().unwrap().1.completed(DownloadStage::Manifest));
        t.show();
        t.hide();
        assert!(t.inline().is_none());
    }
    #[test]
    fn cached_success_and_cancel_are_not_fake_downloads() {
        let t = &mut Tracker::default();
        t.start("1.21.4".into());
        t.finish(Ok(false));
        let (_, s) = t.snapshot().unwrap();
        assert!(s.completed(DownloadStage::Cache));
        assert!(!s.completed(DownloadStage::Client));
        t.start("1.20.1".into());
        t.cancel();
        assert!(t.active());
        assert!(t.take_cancel());
        assert!(!t.take_cancel());
        t.finish(Err(FontError::Cancelled));
        assert!(!t.active());
    }
}
