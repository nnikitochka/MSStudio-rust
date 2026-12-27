//! Общий календарь событий; ожидание выполняет событийный worker.
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_millis(180);
const MAX_DELAY: Duration = Duration::from_millis(800);

#[derive(Clone, Copy)]
pub(super) struct Batch {
    first: Instant,
    last: Instant,
    pub(super) rearm: bool,
    pub(super) artifacts: bool,
    pub(super) failure: bool,
}

#[derive(Clone, Default)]
pub(super) struct Debounce(Option<Batch>);

impl Debounce {
    pub(super) fn push(&mut self, now: Instant, rearm: bool, artifacts: bool, failure: bool) {
        let batch = self.0.get_or_insert(Batch {
            first: now,
            last: now,
            rearm: false,
            artifacts: false,
            failure: false,
        });
        batch.last = now;
        batch.rearm |= rearm;
        batch.artifacts |= artifacts;
        batch.failure |= failure;
    }

    pub(super) fn merge(&mut self, other: &Self) {
        let Some(incoming) = other.0 else {
            return;
        };
        let Some(batch) = &mut self.0 else {
            self.0 = Some(incoming);
            return;
        };
        batch.first = batch.first.min(incoming.first);
        batch.last = batch.last.max(incoming.last);
        batch.rearm |= incoming.rearm;
        batch.artifacts |= incoming.artifacts;
        batch.failure |= incoming.failure;
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.0
            .as_ref()
            .map(|batch| (batch.last + QUIET).min(batch.first + MAX_DELAY))
    }

    pub(super) fn take_due(&mut self, now: Instant) -> Option<Batch> {
        if self.deadline().is_some_and(|deadline| deadline <= now) {
            self.0.take()
        } else {
            None
        }
    }
}

// Только после отказа установки, в здоровом состоянии нет таймера.
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_millis(200),
    Duration::from_millis(600),
    Duration::from_millis(1800),
];

#[derive(Default)]
pub(super) struct Recovery {
    deadline: Option<Instant>,
    failures: usize,
    installed_at: Option<Instant>,
}

impl Recovery {
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    // A successful installation clears the timer, but asynchronous backend
    // errors can follow it. Keep the budget until a healthy event or a new scope.
    pub(super) fn installed(&mut self, now: Instant) {
        self.deadline = None;
        self.installed_at = Some(now);
    }

    /// Вызывать только после реальной ошибки установки. True означает первую
    /// ошибку: повторные не публикуют тот же снимок недоступности.
    pub(super) fn failed(&mut self, now: Instant, retryable: bool) -> bool {
        // A separate failure after a genuinely quiet healthy interval starts
        // a new budget; no timer is installed for that healthy interval.
        if self
            .installed_at
            .take()
            .is_some_and(|then| now.saturating_duration_since(then) >= Duration::from_secs(10))
        {
            self.failures = 0;
        }
        let first = self.failures == 0;
        self.deadline = RETRY_DELAYS
            .get(self.failures)
            .filter(|_| retryable)
            .map(|&delay| now + delay);
        self.failures = (self.failures + 1).min(RETRY_DELAYS.len() + 1);
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounce_waits_quiet_or_caps_a_burst_and_preserves_flags() {
        let start = Instant::now();
        let mut pending = Debounce::default();
        assert_eq!(pending.deadline(), None);
        pending.push(start, false, true, false);
        assert_eq!(pending.deadline(), Some(start + QUIET));
        for ms in (100..800).step_by(100) {
            let now = start + Duration::from_millis(ms);
            assert!(pending.take_due(now).is_none());
            pending.push(now, true, false, false);
        }
        let batch = pending.take_due(start + MAX_DELAY).unwrap();
        assert!(batch.rearm && batch.artifacts);
        assert_eq!(pending.deadline(), None);
    }

    #[test]
    fn recovery_is_bounded_and_no_deadline_after_success_or_permanent_error() {
        let mut now = Instant::now();
        let mut recovery = Recovery::default();
        assert_eq!(recovery.deadline(), None);
        for (index, millis) in [200, 600, 1800].into_iter().enumerate() {
            let delay = Duration::from_millis(millis);
            assert_eq!(recovery.failed(now, true), index == 0);
            now += delay;
            assert_eq!(recovery.deadline(), Some(now));
        }
        assert!(!recovery.failed(now, true));
        assert_eq!(recovery.deadline(), None);
        recovery = Recovery::default();
        assert!(recovery.failed(now, false));
        assert_eq!(recovery.deadline(), None);
        assert_eq!(Recovery::default().deadline(), None);
    }
}
