//! Фактический предел Java-кучи из опубликованной самой JVM PerfData.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(in crate::terminal) use linux::HeapProbe;

#[cfg(any(target_os = "linux", test))]
mod perfdata;

// На других ОС не угадываем местоположение и владельца арены по PID.
// Формат счётчиков общий; для транспорта нужна проверяемая привязка
// к конкретному дочернему процессу.
#[cfg(not(target_os = "linux"))]
pub(in crate::terminal) struct HeapProbe;

#[cfg(not(target_os = "linux"))]
impl HeapProbe {
    pub(in crate::terminal) fn new(_pid: u32) -> Self {
        Self
    }

    pub(in crate::terminal) fn read_max(&mut self, _owned_pid: u32) -> Option<u64> {
        None
    }
}
