//! Ограниченное чтение одного stat принадлежащего сессии ещё не reap ребёнка.
use super::RawMetrics;
use std::{
    fs::File,
    io::{self, Read},
    path::PathBuf,
    sync::OnceLock,
};

const STAT_LIMIT: usize = 4096;
#[derive(Clone, Copy)]
struct Units {
    ticks: Option<u64>,
    page: Option<u64>,
}

fn units() -> Units {
    static UNITS: OnceLock<Units> = OnceLock::new();
    *UNITS.get_or_init(|| {
        let positive = |name| {
            // SAFETY: эти параметры sysconf не принимают указателей.
            u64::try_from(unsafe { libc::sysconf(name) })
                .ok()
                .filter(|&value| value != 0)
        };
        Units {
            ticks: positive(libc::_SC_CLK_TCK),
            page: positive(libc::_SC_PAGESIZE),
        }
    })
}

pub(in crate::terminal) struct ProcessProbe {
    pid: u32,
    path: PathBuf,
    units: Units,
}

impl ProcessProbe {
    pub(in crate::terminal) fn new(pid: u32) -> Self {
        Self {
            pid,
            path: PathBuf::from(format!("/proc/{pid}/stat")),
            units: units(),
        }
    }

    pub(in crate::terminal) fn read(&self, owned_pid: u32) -> RawMetrics {
        if self.pid <= 1 || owned_pid != self.pid {
            return RawMetrics::default();
        }
        self.read_stat().unwrap_or_default()
    }

    fn read_stat(&self) -> Option<RawMetrics> {
        let mut file = File::open(&self.path).ok()?;
        let mut buffer = [0; STAT_LIMIT];
        let mut used = 0;
        loop {
            let tail = buffer.get_mut(used..).filter(|tail| !tail.is_empty())?;
            match file.read(tail) {
                Ok(0) => break,
                Ok(n) => used += n,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
        parse_stat(&buffer[..used], self.pid, self.units)
    }
}

fn number(bytes: &[u8]) -> Option<u64> {
    // Поля stat — ASCII; не принимаем знаки и произвольный UTF-8.
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

fn parse_stat(bytes: &[u8], pid: u32, units: Units) -> Option<RawMetrics> {
    let open = bytes.iter().position(|&b| b == b'(')?;
    // comm может содержать пробелы, закрывающую скобку, LF и невалидный UTF-8.
    // Последняя ')' отделяет это поле от состояния и числовых полей ядра.
    let close = bytes.iter().rposition(|&b| b == b')')?;
    if close <= open {
        return None;
    }
    let mut id = bytes[..open]
        .split(u8::is_ascii_whitespace)
        .filter(|part| !part.is_empty());
    if id.next().and_then(number) != Some(u64::from(pid)) || id.next().is_some() {
        return None;
    }
    let mut fields = bytes[close + 1..]
        .split(u8::is_ascii_whitespace)
        .filter(|part| !part.is_empty());
    let state = fields.next()?;
    if state.len() != 1 || !state[0].is_ascii_alphabetic() {
        return None;
    }
    // Уже прочитано поле 3 (state); поля 14, 15 и 24 — счётчики CPU и RSS.
    let user = number(fields.nth(10)?);
    let system = number(fields.next()?);
    let resident = number(fields.nth(8)?);
    let cpu_nanos = user
        .zip(system)
        .zip(units.ticks)
        .and_then(|((user, system), ticks)| {
            let total = u128::from(user) + u128::from(system);
            total
                .checked_mul(1_000_000_000)?
                .checked_div(u128::from(ticks))
        });
    let resident_bytes = resident
        .zip(units.page)
        .and_then(|(pages, size)| pages.checked_mul(size));
    Some(RawMetrics {
        cpu_nanos,
        resident_bytes,
        heap_max_bytes: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNITS: Units = Units {
        ticks: Some(100),
        page: Some(4096),
    };

    fn stat(pid: u32, user: &str, sys: &str, rss: &str) -> Vec<u8> {
        // Поля 4..13, затем 14/15, затем 16..23 и поле 24.
        let mut data = format!("{pid} (child ) strange\n").into_bytes();
        data.push(0xff);
        data.extend_from_slice(
            format!(") S 1 2 3 4 5 6 7 8 9 10 {user} {sys} 1 2 3 4 5 6 7 8 {rss} 999\n").as_bytes(),
        );
        data
    }

    #[test]
    fn stat_comm_with_spaces_parentheses_and_invalid_utf8_and_exact_pid() {
        let bytes = stat(42, "150", "100", "3");
        assert_eq!(
            parse_stat(&bytes, 42, UNITS),
            Some(RawMetrics {
                cpu_nanos: Some(2_500_000_000),
                resident_bytes: Some(12_288),
                heap_max_bytes: None,
            })
        );
        assert_eq!(parse_stat(&bytes, 43, UNITS), None);
        assert_eq!(parse_stat(b"42 (x) S 1 2", 42, UNITS), None);
        assert_eq!(parse_stat(b"42 x S 1 2", 42, UNITS), None);
        assert_eq!(ProcessProbe::new(42).read(43), RawMetrics::default());
    }

    #[test]
    fn invalid_or_overflowing_fields_never_report_fake_zero() {
        let bytes = stat(
            42,
            "18446744073709551615",
            "18446744073709551615",
            "18446744073709551615",
        );
        let counters = parse_stat(&bytes, 42, UNITS).unwrap();
        assert_eq!(
            counters.cpu_nanos,
            Some(u128::from(u64::MAX) * 2 * 10_000_000)
        );
        assert_eq!(counters.resident_bytes, None);
        assert_eq!(
            parse_stat(&stat(42, "-1", "1", "0"), 42, UNITS).unwrap(),
            RawMetrics {
                cpu_nanos: None,
                resident_bytes: Some(0),
                heap_max_bytes: None,
            }
        );
        assert_eq!(
            parse_stat(
                &stat(42, "1", "2", "-1"),
                42,
                Units {
                    ticks: Some(0),
                    page: None
                }
            )
            .unwrap(),
            RawMetrics::default()
        );
    }
}
