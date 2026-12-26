//! Общий календарь событий; ожидание выполняет нативный watcher.
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_millis(180);
const MAX_DELAY: Duration = Duration::from_millis(800);

pub(super) struct Batch {
    first: Instant,
    last: Instant,
    pub(super) rearm: bool,
    pub(super) artifacts: bool,
}

#[derive(Default)]
pub(super) struct Debounce(Option<Batch>);

impl Debounce {
    pub(super) fn push(&mut self, now: Instant, rearm: bool, artifacts: bool) {
        let batch = self.0.get_or_insert(Batch {
            first: now,
            last: now,
            rearm: false,
            artifacts: false,
        });
        batch.last = now;
        batch.rearm |= rearm;
        batch.artifacts |= artifacts;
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

/// Остаток времени в миллисекундах для системного ожидания; ноль
/// означает, что наступил срок. Округление вверх не будит поток раньше срока.
pub(super) fn wait_millis(deadline: Instant, now: Instant) -> u128 {
    deadline
        .saturating_duration_since(now)
        .as_nanos()
        .div_ceil(1_000_000)
}

// Только Windows восстанавливает целую потерянную подписку по этим срокам.
// Доступность не проверяется таймером в здоровом состоянии.
#[cfg(any(windows, test))]
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_millis(200),
    Duration::from_millis(600),
    Duration::from_millis(1800),
];

#[cfg(any(windows, test))]
#[derive(Default)]
pub(super) struct Recovery {
    deadline: Option<Instant>,
    failures: usize,
}

#[cfg(any(windows, test))]
impl Recovery {
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// Вызывать только после реальной ошибки установки. True означает первую
    /// ошибку: повторные не публикуют тот же снимок недоступности.
    pub(super) fn failed(&mut self, now: Instant, retryable: bool) -> bool {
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
        pending.push(start, false, true);
        assert_eq!(pending.deadline(), Some(start + QUIET));
        for ms in (100..800).step_by(100) {
            let now = start + Duration::from_millis(ms);
            assert!(pending.take_due(now).is_none());
            pending.push(now, true, false);
        }
        let batch = pending.take_due(start + MAX_DELAY).unwrap();
        assert!(batch.rearm && batch.artifacts);
        assert_eq!(pending.deadline(), None);
        assert_eq!(wait_millis(start + Duration::from_micros(1), start), 1);
    }

    #[test]
    fn recovery_is_bounded_and_no_deadline_after_success_or_permanent_error() {
        let mut now = Instant::now();
        let mut recovery = Recovery::default();
        assert_eq!(recovery.deadline(), None);
        for (index, delay) in RETRY_DELAYS.into_iter().enumerate() {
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
