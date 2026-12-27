//! Метрики только принадлежащего сессии процесса, без нового потока.
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
pub(super) use linux::ProcessProbe;
#[cfg(target_os = "macos")]
pub(super) use macos::ProcessProbe;

mod heap;
mod port;
pub(super) use heap::HeapProbe;
pub(super) use port::Observer as PortObserver;

const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// Снимок принадлежащего JVM-процесса. 100% CPU — одно логическое ядро,
/// резидентная память — фактический RSS/working set, предел — heap JVM,
/// порт — сообщение запуска ядра. Это не отношение heap used к heap max.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ServerMetrics {
    pub cpu_percent: Option<f32>,
    pub resident_bytes: Option<u64>,
    pub heap_max_bytes: Option<u64>,
    pub port: Option<u16>,
    pub uptime: Duration,
}

#[derive(Default)]
struct State {
    enabled: bool,
    generation: u64,
    snapshot: Option<ServerMetrics>,
    port: Option<u16>,
}

/// Подписка и единственный короткий снимок. Системные вызовы никогда
/// не выполняются под этим lock или в интерфейсе.
#[derive(Default)]
pub(super) struct Slot(Mutex<State>);

impl Slot {
    pub(super) fn set_enabled(&self, enabled: bool) -> bool {
        let mut state = self.0.lock().unwrap();
        if state.enabled == enabled {
            return false;
        }
        state.enabled = enabled;
        state.generation = state.generation.wrapping_add(1);
        state.snapshot = None;
        true
    }

    pub(super) fn snapshot(&self) -> Option<ServerMetrics> {
        self.0.lock().unwrap().snapshot
    }

    /// Одна запись запуска учтена даже в скрытой панели; скрытая панель
    /// не просит лишний кадр. Порт относится только к этому сеансу.
    pub(super) fn set_port(&self, port: Option<u16>) -> bool {
        let mut state = self.0.lock().unwrap();
        if state.port == port {
            return false;
        }
        state.port = port;
        if let Some(snapshot) = &mut state.snapshot {
            snapshot.port = port;
            true
        } else {
            false
        }
    }

    /// Вызывать только после успешной обработки новых байтов ingress.
    pub(super) fn observe_port(&self, observer: &mut Option<PortObserver>, bytes: &[u8]) -> bool {
        let Some(active) = observer.as_mut() else {
            return false;
        };
        let changed = active
            .observe(bytes)
            .is_some_and(|port| self.set_port(port));
        if active.finished() {
            *observer = None;
        }
        changed
    }

    fn generation(&self) -> Option<u64> {
        let state = self.0.lock().unwrap();
        state.enabled.then_some(state.generation)
    }

    fn publish(&self, generation: u64, mut snapshot: ServerMetrics) -> bool {
        let mut state = self.0.lock().unwrap();
        // Вкладка могла скрыться и снова открыться во время системного
        // чтения. Старый снимок новой подписке не принадлежит.
        if !state.enabled || state.generation != generation {
            return false;
        }
        snapshot.port = state.port;
        state.snapshot = Some(snapshot);
        true
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct RawMetrics {
    pub(super) cpu_nanos: Option<u128>,
    pub(super) resident_bytes: Option<u64>,
    pub(super) heap_max_bytes: Option<u64>,
}

/// Один таймер в уже работающем PTY worker. В отсутствие подписки
/// deadline отсутствует, поэтому простой не превращается в опрос.
pub(super) struct Sampler {
    started: Instant,
    generation: Option<u64>,
    previous: Option<(Instant, u128)>,
    due: Option<Instant>,
}

impl Sampler {
    pub(super) fn new(started: Instant) -> Self {
        Self {
            started,
            generation: None,
            previous: None,
            due: None,
        }
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.due
    }

    /// Возвращает true только при публикации актуального видимого снимка.
    pub(super) fn sample(
        &mut self,
        slot: &Slot,
        now: Instant,
        read: impl FnOnce() -> RawMetrics,
    ) -> bool {
        let generation = slot.generation();
        if generation != self.generation {
            self.generation = generation;
            self.previous = None;
            self.due = generation.map(|_| now);
        }
        let Some(generation) = generation else {
            return false;
        };
        if self.due.is_none_or(|due| now < due) {
            return false;
        }
        let raw = read();
        // Разность счётчиков вычисляется до преобразования в float.
        // Не усредняем через период, за который нет подтверждённого замера.
        let cpu_percent = self
            .previous
            .zip(raw.cpu_nanos)
            .and_then(|((before, cpu), current)| {
                cpu_percent(cpu, current, now.saturating_duration_since(before))
            });
        self.previous = raw.cpu_nanos.map(|cpu| (now, cpu));
        self.due = now.checked_add(SAMPLE_INTERVAL);
        slot.publish(
            generation,
            ServerMetrics {
                cpu_percent,
                resident_bytes: raw.resident_bytes,
                heap_max_bytes: raw.heap_max_bytes,
                port: None,
                uptime: now.saturating_duration_since(self.started),
            },
        )
    }
}

fn cpu_percent(before: u128, after: u128, elapsed: Duration) -> Option<f32> {
    let elapsed = elapsed.as_nanos();
    if elapsed == 0 {
        return None;
    }
    let percent = after.checked_sub(before)? as f64 * 100. / elapsed as f64;
    let percent = percent as f32;
    percent.is_finite().then_some(percent)
}

/// Два независимых срока ожидания: метрики не завершают синхронный VT-блок.
pub(super) fn earliest(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Округление вверх не даёт ложного нулевого таймаута до реального deadline.
pub(super) fn timeout_millis(deadline: Option<Instant>, now: Instant, max: u32) -> Option<u32> {
    deadline.map(|deadline| {
        deadline
            .saturating_duration_since(now)
            .as_nanos()
            .div_ceil(1_000_000)
            .min(u128::from(max)) as u32
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn raw(cpu_nanos: u128, resident_bytes: u64) -> RawMetrics {
        RawMetrics {
            cpu_nanos: Some(cpu_nanos),
            resident_bytes: Some(resident_bytes),
            heap_max_bytes: Some(8192),
        }
    }

    #[test]
    fn cpu_delta_uses_wall_time_and_does_not_cap_one_core() {
        let second = Duration::from_secs(1);
        assert_eq!(cpu_percent(1_000, 1_000, second), Some(0.));
        assert_eq!(cpu_percent(1_000, 250_001_000, second), Some(25.));
        assert_eq!(cpu_percent(5, 2_500_000_005, second), Some(250.));
        assert_eq!(cpu_percent(10, 5, second), None);
        assert_eq!(cpu_percent(1, 2, Duration::ZERO), None);
        assert_eq!(cpu_percent(u128::MAX - 1, u128::MAX, second), Some(1e-7));
        assert_eq!(cpu_percent(0, u128::MAX, Duration::from_nanos(1)), None);
    }

    #[test]
    fn only_enabled_subscription_samples_and_reopen_starts_new_baseline() {
        let start = Instant::now();
        let second = Duration::from_secs(1);
        let slot = Slot::default();
        let reads = Cell::new(0);
        let mut sampler = Sampler::new(start);
        let sample = |cpu| {
            reads.set(reads.get() + 1);
            raw(cpu, 4096)
        };

        assert!(!sampler.sample(&slot, start, || sample(0)));
        assert_eq!(sampler.deadline(), None);
        assert_eq!(reads.get(), 0);
        assert!(slot.set_enabled(true));
        assert!(!slot.set_enabled(true));
        assert!(sampler.sample(&slot, start, || sample(100)));
        assert_eq!(slot.snapshot().unwrap().cpu_percent, None);
        assert_eq!(slot.snapshot().unwrap().resident_bytes, Some(4096));
        assert_eq!(slot.snapshot().unwrap().heap_max_bytes, Some(8192));
        assert_eq!(slot.snapshot().unwrap().uptime, Duration::ZERO);
        assert_eq!(sampler.deadline(), Some(start + second));
        assert!(!sampler.sample(&slot, start + Duration::from_millis(500), || sample(100)));
        assert!(sampler.sample(&slot, start + second, || sample(1_000_000_100)));
        assert_eq!(slot.snapshot().unwrap().cpu_percent, Some(100.));
        assert!(slot.set_enabled(false));
        assert_eq!(slot.snapshot(), None);
        assert!(!sampler.sample(&slot, start + second * 3, || sample(10)));
        assert_eq!(reads.get(), 2);
        assert_eq!(sampler.deadline(), None);
        assert!(slot.set_enabled(true));
        assert!(sampler.sample(&slot, start + second * 4, || sample(2_000_000_000)));
        assert_eq!(slot.snapshot().unwrap().cpu_percent, None);
        assert_eq!(slot.snapshot().unwrap().uptime, second * 4);
    }

    #[test]
    fn stale_publication_is_discarded_and_missing_counter_resets_delta() {
        let start = Instant::now();
        let second = Duration::from_secs(1);
        let slot = Slot::default();
        let mut sampler = Sampler::new(start);
        slot.set_enabled(true);
        assert!(!sampler.sample(&slot, start, || {
            slot.set_enabled(false);
            slot.set_enabled(true);
            raw(100, 1)
        }));
        assert_eq!(slot.snapshot(), None);
        assert!(sampler.sample(&slot, start, || raw(500, 2)));
        assert!(sampler.sample(&slot, start + second, RawMetrics::default));
        let snapshot = slot.snapshot().unwrap();
        assert_eq!(snapshot.cpu_percent, None);
        assert_eq!(snapshot.resident_bytes, None);
        assert_eq!(snapshot.heap_max_bytes, None);
        assert!(sampler.sample(&slot, start + second * 2, || raw(100, 3)));
        assert_eq!(slot.snapshot().unwrap().cpu_percent, None);
        assert!(sampler.sample(&slot, start + second * 3, || raw(1, 4)));
        assert_eq!(slot.snapshot().unwrap().cpu_percent, None);
        assert!(sampler.sample(&slot, start + second * 4, || raw(500_000_001, 4)));
        assert_eq!(slot.snapshot().unwrap().cpu_percent, Some(50.));
    }

    #[test]
    fn port_is_bound_to_session_and_survives_hidden_subscription() {
        let slot = Slot::default();
        let now = Instant::now();
        let mut sampler = Sampler::new(now);
        assert!(!slot.set_port(Some(25570)));
        assert_eq!(slot.snapshot(), None);
        slot.set_enabled(true);
        assert!(sampler.sample(&slot, now, RawMetrics::default));
        assert_eq!(slot.snapshot().unwrap().port, Some(25570));
        assert!(slot.set_port(Some(25571)));
        assert_eq!(slot.snapshot().unwrap().port, Some(25571));
        slot.set_enabled(false);
        assert_eq!(slot.snapshot(), None);
        assert!(!slot.set_port(None));
        slot.set_enabled(true);
        assert!(sampler.sample(&slot, now, RawMetrics::default));
        assert_eq!(slot.snapshot().unwrap().port, None);
        assert_eq!(Slot::default().snapshot(), None);
    }

    #[test]
    fn independent_deadlines_have_no_spurious_zero_before_due() {
        let now = Instant::now();
        let parser = now + Duration::from_millis(3);
        let metric = now + Duration::from_nanos(1);
        assert_eq!(earliest(Some(parser), Some(metric)), Some(metric));
        assert_eq!(earliest(Some(parser), None), Some(parser));
        assert_eq!(earliest(None, None), None);
        assert_eq!(timeout_millis(Some(metric), now, 10), Some(1));
        assert_eq!(timeout_millis(Some(metric), metric, 10), Some(0));
        assert_eq!(timeout_millis(Some(parser), now, 2), Some(2));
        assert_eq!(timeout_millis(None, now, 10), None);
    }
}
