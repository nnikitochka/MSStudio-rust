//! Снимок task info только принадлежащего сессии ещё не reap ребёнка.
use super::RawMetrics;
use std::{
    mem::{MaybeUninit, size_of},
    sync::OnceLock,
};

fn mach_scale() -> Option<(u32, u32)> {
    static SCALE: OnceLock<Option<(u32, u32)>> = OnceLock::new();
    *SCALE.get_or_init(|| {
        // macOS API уже используется в проверенной реализации sysinfo.
        #[allow(deprecated)]
        let mut info = libc::mach_timebase_info_data_t { numer: 0, denom: 0 };
        #[allow(deprecated)]
        // SAFETY: локальная структура соответствует записи Mach.
        let result = unsafe { libc::mach_timebase_info(&mut info) };
        (result == libc::KERN_SUCCESS && info.numer != 0 && info.denom != 0)
            .then_some((info.numer, info.denom))
    })
}

pub(in crate::terminal) struct ProcessProbe {
    pid: u32,
    scale: Option<(u32, u32)>,
}

impl ProcessProbe {
    pub(in crate::terminal) fn new(pid: u32) -> Self {
        Self {
            pid,
            scale: mach_scale(),
        }
    }

    pub(in crate::terminal) fn read(&self, owned_pid: u32) -> RawMetrics {
        let Some(pid) = i32::try_from(self.pid).ok().filter(|&pid| pid > 1) else {
            return RawMetrics::default();
        };
        if self.pid != owned_pid {
            return RawMetrics::default();
        }
        let mut info = MaybeUninit::<libc::proc_taskinfo>::uninit();
        let size = size_of::<libc::proc_taskinfo>() as i32;
        // SAFETY: локальный буфер точного размера; читаем только после
        // успешного получения полной структуры от нашего Child.
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTASKINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if read != size {
            return RawMetrics::default();
        }
        // SAFETY: успешное чтение заполнило все поля структуры.
        let info = unsafe { info.assume_init() };
        let total = u128::from(info.pti_total_user) + u128::from(info.pti_total_system);
        let cpu_nanos = self.scale.and_then(|(numer, denom)| {
            total
                .checked_mul(u128::from(numer))?
                .checked_div(u128::from(denom))
        });
        RawMetrics {
            cpu_nanos,
            resident_bytes: Some(info.pti_resident_size),
            heap_max_bytes: None,
        }
    }
}
