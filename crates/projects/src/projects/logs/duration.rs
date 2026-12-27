//! Потоковые метаданные лога: интервал записей и счётчики уровней.
use serde::{Deserialize, Serialize};
use std::{io::Read, sync::atomic::AtomicBool, time::Duration};

use super::{
    FileStamp, LogEntry, LogError, LogIdentity, LogScope, LogsRepository, cancelled, log_kind,
};
use crate::project_files::safe_open;
use crate::projects::Severity;

pub(super) const MAX_BYTES: u64 = 16 * 1024 * 1024;
const CHUNK: usize = 64 * 1024;
const HEADER_BYTES: usize = 512;
const DAY_MS: i64 = 86_400_000;
const MAX_REORDER_MS: i64 = 10_000;
// Старый монотонный алгоритм мог принять позднюю запись перед полуночью
// за почти полные сутки вперёд. Любой положительный результат v2,
// который из-за этого изменится, содержит шаг не меньше этого порога.
pub(super) const V2_STABLE_DURATION_LIMIT_MS: u64 = (DAY_MS - MAX_REORDER_MS) as u64;

/// Число физических записей с распознанным уровнем, не строк stack trace.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogSeverityCounts {
    pub warnings: u32,
    pub errors: u32,
}

/// Независимые результаты одной полной проверенной проходки.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LogAnalysis {
    pub duration: Option<Duration>,
    /// None означает отсутствие доказанного формата уровня или неполный анализ.
    pub counts: Option<LogSeverityCounts>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ClockKind {
    TimeOnly,
    LocalDate,
    ZonedDate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stamp {
    kind: ClockKind,
    millis: i64,
}

fn digits(bytes: &[u8]) -> Option<i64> {
    (!bytes.is_empty() && bytes.iter().all(u8::is_ascii_digit))
        .then(|| bytes.iter().fold(0, |n, b| n * 10 + i64::from(b - b'0')))
}

fn calendar_day(day: &[u8]) -> Option<i64> {
    let (year, month, day) = if day.get(4) == Some(&b'-') && day.get(7) == Some(&b'-') {
        (digits(&day[..4])?, digits(&day[5..7])?, digits(&day[8..])?)
    } else if day.get(2) == Some(&b'.') && day.get(5) == Some(&b'.') {
        (digits(&day[6..])?, digits(&day[3..5])?, digits(&day[..2])?)
    } else {
        return None;
    };
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let months = [
        31,
        28 + i64::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let preceding_year = year - 1;
    let month_index = (month - 1) as usize;
    if !(1..=months[month_index]).contains(&day) {
        return None;
    }
    Some(
        preceding_year * 365 + preceding_year / 4 - preceding_year / 100
            + preceding_year / 400
            + months[..month_index].iter().sum::<i64>()
            + day
            - 1,
    )
}

fn clock_shape(bytes: &[u8]) -> bool {
    bytes.get(2) == Some(&b':')
        && bytes.get(5) == Some(&b':')
        && bytes.len() >= 8
        && [0, 1, 3, 4, 6, 7]
            .iter()
            .all(|&i| bytes[i].is_ascii_digit())
}

/// Лексически точное время; внутреннее None означает невозможное числовое
/// значение, а внешнее None — токен не является временем.
fn clock(bytes: &[u8]) -> Option<Option<(i64, Option<i64>)>> {
    if !clock_shape(bytes) {
        return None;
    }
    let (hour, minute, second) = (
        digits(&bytes[..2])?,
        digits(&bytes[3..5])?,
        digits(&bytes[6..8])?,
    );
    let mut valid = hour <= 23 && minute <= 59 && second <= 59;
    let mut millis = ((hour * 60 + minute) * 60 + second) * 1000;
    let mut tail = &bytes[8..];
    if matches!(tail.first(), Some(b'.' | b',')) {
        tail = &tail[1..];
        let count = tail.iter().take_while(|b| b.is_ascii_digit()).count();
        if !(1..=9).contains(&count) {
            return None;
        }
        let precision = count.min(3);
        millis += digits(&tail[..precision])? * 10_i64.pow((3 - precision) as u32);
        tail = &tail[count..];
    }
    let zone = match tail {
        b"" => None,
        b"Z" => Some(0),
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let hour = digits(&[*h1, *h2])?;
            let minute = digits(&[*m1, *m2])?;
            valid &= hour <= 23 && minute <= 59;
            Some((hour * 60 + minute) * 60_000 * if *sign == b'+' { 1 } else { -1 })
        }
        _ => return None,
    };
    Some(valid.then_some((millis, zone)))
}

// A lexical shape lets a known header with an impossible calendar/clock fail
// the measurement rather than silently ignoring that record.
fn timestamp_prefix(bytes: &[u8]) -> Option<(Option<Stamp>, &[u8])> {
    let date_shape = bytes.get(..10).is_some_and(|date| {
        let marks = if date[4] == b'-' && date[7] == b'-' {
            [4, 7]
        } else if date[2] == b'.' && date[5] == b'.' {
            [2, 5]
        } else {
            return false;
        };
        date.iter()
            .enumerate()
            .all(|(i, b)| marks.contains(&i) || b.is_ascii_digit())
    }) && matches!(bytes.get(10), Some(b' ' | b'T'));
    let clock_start = if date_shape { 11 } else { 0 };
    let tail = bytes.get(clock_start..)?;
    if !clock_shape(tail) {
        return None;
    }
    let end = tail
        .iter()
        .position(|b| matches!(b, b' ' | b'\t'))
        .unwrap_or(tail.len());
    let parsed = clock(&tail[..end])?.and_then(|(millis, zone)| {
        if date_shape {
            Some(Stamp {
                kind: if zone.is_some() {
                    ClockKind::ZonedDate
                } else {
                    ClockKind::LocalDate
                },
                millis: calendar_day(&bytes[..10])? * DAY_MS + millis - zone.unwrap_or(0),
            })
        } else {
            zone.is_none().then_some(Stamp {
                kind: ClockKind::TimeOnly,
                millis,
            })
        }
    });
    Some((parsed, &tail[end..]))
}

fn trim_space(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t'))
        .unwrap_or(bytes.len());
    &bytes[start..]
}

fn level(bytes: &[u8]) -> Option<Severity> {
    std::str::from_utf8(bytes.trim_ascii())
        .ok()
        .and_then(Severity::parse)
}

fn bracket(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let bytes = bytes.strip_prefix(b"[")?;
    let end = bytes.iter().position(|&b| b == b']')?;
    Some((&bytes[..end], &bytes[end + 1..]))
}

fn bracket_level(bytes: &[u8]) -> Option<Severity> {
    if let Some(i) = bytes.iter().rposition(|&b| b == b'/') {
        let thread = &bytes[..i];
        if thread.is_empty() || thread.len() > 160 || thread.contains(&b'[') {
            return None;
        }
        level(&bytes[i + 1..])
    } else {
        level(bytes)
    }
}

fn delimiter(bytes: &[u8]) -> bool {
    matches!(bytes.first(), Some(b':' | b' ' | b'\t'))
}

/// Строгий заголовок с потенциально неверными часами. Отдельный уровень
/// нужен для счётчиков, а отсутствие stamp делает интервал неопределённым.
struct Header {
    stamp: Option<Stamp>,
    severity: Option<Severity>,
}

/// Только записанные ANSI SGR в ограниченном префиксе; ни теги MiniMessage,
/// ни управляющие команды терминала не становятся структурой заголовка.
fn sgr_prefix<'a>(bytes: &'a [u8], clean: &'a mut [u8; HEADER_BYTES]) -> &'a [u8] {
    if !bytes.contains(&0x1b) {
        return bytes;
    }
    let mut at = 0;
    let mut written = 0;
    while at < bytes.len() {
        if let Some(tail) = bytes[at..].strip_prefix(b"\x1b[") {
            let end = tail
                .iter()
                .take_while(|b| b.is_ascii_digit() || matches!(b, b';' | b':'))
                .count();
            if end <= 64 && tail.get(end) == Some(&b'm') {
                at += end + 3;
                continue;
            }
        }
        clean[written] = bytes[at];
        written += 1;
        at += 1;
    }
    &clean[..written]
}

/// Minecraft `[time LEVEL]:`, `[time] [thread/LEVEL]:`, `[time]:`,
/// и якорные полные даты/время с уровнем.
fn header(bytes: &[u8]) -> Option<Header> {
    let make = |stamp, severity| Some(Header { stamp, severity });
    if let Some((first, rest)) = bracket(bytes) {
        let (stamp, tail) = timestamp_prefix(first)?;
        if !tail.is_empty() {
            if !delimiter(rest) {
                return None;
            }
            return make(stamp, Some(level(tail)?));
        }
        if rest.starts_with(b":") {
            return make(stamp, None);
        }
        let (second, after) = bracket(rest.strip_prefix(b" ")?)?;
        if !delimiter(after) {
            return None;
        }
        return make(stamp, Some(bracket_level(second)?));
    }
    let (stamp, rest) = timestamp_prefix(bytes)?;
    if rest.is_empty() {
        return None;
    }
    let mut rest = trim_space(rest);
    if let Some((thread, after)) = bracket(rest) {
        if let Some(severity) = bracket_level(thread)
            && delimiter(after)
        {
            return make(stamp, Some(severity));
        }
        if thread.is_empty() || thread.len() > 160 || thread.contains(&b'[') || !delimiter(after) {
            return None;
        }
        rest = trim_space(after);
    }
    let end = rest.iter().position(|b| matches!(b, b':' | b' ' | b'\t'))?;
    make(stamp, Some(level(&rest[..end])?))
}

/// У старых прокси встречается [WARNING] без часов. Не считать голое
/// слово ERROR/предложение или вложенный заголовок из текста сообщения.
fn legacy_level(bytes: &[u8]) -> Option<Severity> {
    let (token, rest) = bracket(bytes)?;
    if !matches!(rest.first(), Some(b':' | b' ')) {
        return None;
    }
    level(token)
}

#[derive(Default)]
struct Interval {
    earliest: Option<i64>,
    high: Option<Stamp>,
    records: usize,
}

impl Interval {
    fn add(&mut self, stamp: Stamp) -> Option<()> {
        let millis = if let Some(high) = self.high {
            if high.kind != stamp.kind {
                return None;
            }
            let millis = if stamp.kind == ClockKind::TimeOnly {
                let clock_high = high.millis.rem_euclid(DAY_MS);
                let delta = stamp.millis - clock_high;
                let delta = if delta >= DAY_MS - MAX_REORDER_MS {
                    // Поздняя запись предыдущих суток в узком окне после
                    // уже наблюдавшейся полуночи. До первого перехода её
                    // дату определить нельзя — не угадываем почти целые сутки.
                    if high.millis < DAY_MS {
                        return None;
                    }
                    delta - DAY_MS
                } else if delta < -MAX_REORDER_MS
                    && clock_high >= 18 * 3_600_000
                    && stamp.millis < 6 * 3_600_000
                {
                    // Сохраняем прежний допустимый переход полуночи.
                    delta + DAY_MS
                } else {
                    delta
                };
                high.millis.checked_add(delta)?
            } else {
                stamp.millis
            };
            // Сравниваем с максимумом, а не с предыдущей строкой: цепочка
            // маленьких откатов не должна скрывать большой откат часов.
            if high.millis - millis > MAX_REORDER_MS {
                return None;
            }
            millis
        } else {
            stamp.millis
        };
        self.earliest = Some(self.earliest.map_or(millis, |old| old.min(millis)));
        if self.high.is_none_or(|old| millis > old.millis) {
            self.high = Some(Stamp { millis, ..stamp });
        }
        self.records += 1;
        Some(())
    }
    fn result(&self) -> Option<Duration> {
        if self.records < 2 {
            return None;
        }
        let elapsed = self.high?.millis - self.earliest?;
        Some(Duration::from_millis(u64::try_from(elapsed).ok()?))
    }
}

fn measure(
    input: &mut impl Read,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<LogAnalysis, LogError> {
    let mut buffer = vec![0; CHUNK];
    let mut prefix = [0; HEADER_BYTES];
    let mut used = 0;
    let mut count = 0;
    let mut interval = Some(Interval::default());
    let mut counts = None::<LogSeverityCounts>;
    let mut clean = [0; HEADER_BYTES];
    let mut first_line = true;
    loop {
        cancelled(cancel)?;
        // Read one byte past the cap to distinguish exact-limit EOF.
        let budget = (limit - count + 1).min(CHUNK as u64) as usize;
        let n = input.read(&mut buffer[..budget]).map_err(LogError::from)?;
        cancelled(cancel)?;
        count += n as u64;
        if count > limit {
            return Err(LogError::Limit);
        }
        if n == 0 && used == 0 {
            return Ok(LogAnalysis {
                duration: interval.as_ref().and_then(Interval::result),
                counts,
            });
        }
        let eof = n == 0;
        let parts = buffer[..n].split_inclusive(|&b| b == b'\n');
        for part in parts.chain(eof.then_some(&b"\n"[..])) {
            let take = (HEADER_BYTES - used).min(part.len());
            prefix[used..used + take].copy_from_slice(&part[..take]);
            used += take;
            if part.last() == Some(&b'\n') {
                let mut line = &prefix[..used];
                if first_line {
                    line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
                    first_line = false;
                }
                let line = sgr_prefix(line.trim_ascii_end(), &mut clean);
                let severity = if let Some(header) = header(line) {
                    if let Some(current) = &mut interval
                        && header.stamp.and_then(|stamp| current.add(stamp)).is_none()
                    {
                        // Неверные часы не мешают считать остальные записи.
                        // Доходим до EOF, чтобы результат не скрывал повреждённый gzip.
                        interval = None;
                    }
                    header.severity
                } else {
                    legacy_level(line)
                };
                if let Some(severity) = severity {
                    let tally = counts.get_or_insert_default();
                    match severity {
                        Severity::Warn => tally.warnings += 1,
                        Severity::Error | Severity::Fatal => tally.errors += 1,
                        _ => {}
                    }
                }
                used = 0;
            }
        }
        if eof {
            return Ok(LogAnalysis {
                duration: interval.as_ref().and_then(Interval::result),
                counts,
            });
        }
    }
}

pub const DURATION_BATCH: usize = 4;
pub type LogAnalysisResult = (LogIdentity, Result<LogAnalysis, LogError>);
type DurationObservation<'a> = (&'a LogEntry, bool, Result<LogAnalysis, LogError>);

impl LogsRepository<'_> {
    /// One viewport-sized batch. Persistent hits revalidate metadata without
    /// reading contents; all verified misses are written together at most once.
    pub fn analyses(
        &self,
        scope: &LogScope,
        entries: &[LogEntry],
        cancel: &AtomicBool,
    ) -> Result<Vec<LogAnalysisResult>, LogError> {
        self.check(scope)?;
        cancelled(cancel)?;
        let storage = self.projects.storage_path();
        let cache = super::duration_cache::DurationCache::load(storage);
        let mut observations = Vec::new();
        for entry in entries.iter().take(DURATION_BATCH) {
            cancelled(cancel)?;
            if entry.identity.is_none() {
                continue;
            }
            let cached = cache.lookup(scope, entry);
            let result = cached.map_or_else(|| self.analyze(scope, entry, cancel), Ok);
            observations.push((entry, cached.is_none(), result));
        }
        // Avoid holding two decoded cache aggregates during the atomic merge.
        drop(cache);
        let revalidate = |entry: &LogEntry| -> Result<(), LogError> {
            let expected = &entry.identity.as_ref().ok_or(LogError::Invalid)?.0;
            let source = safe_open::open_rotatable_file(scope.binding.path(), &entry.relative)?;
            let current = safe_open::open_rotatable_file(scope.binding.path(), &entry.relative)?;
            if FileStamp::for_file(&source)? != *expected
                || FileStamp::for_file(&current)? != *expected
            {
                return Err(LogError::Changed);
            }
            Ok(())
        };
        // An early row may have rotated while the last rows were decoded.
        let verify = |observations: &mut [DurationObservation<'_>]| {
            for (entry, _, result) in observations {
                if result.is_ok()
                    && let Err(error) = revalidate(entry)
                {
                    *result = Err(error);
                }
            }
        };
        verify(&mut observations);
        self.check(scope)?;
        cancelled(cancel)?;
        let updates: Vec<_> = observations
            .iter()
            .filter_map(|(entry, missed, result)| {
                if *missed {
                    result.as_ref().ok().map(|value| (*entry, *value))
                } else {
                    None
                }
            })
            .collect();
        if !updates.is_empty() {
            super::duration_cache::DurationCache::store(storage, scope, &updates);
            // A best-effort fsync/merge could itself have taken time. Don't
            // publish an obsolete row against the currently displayed list.
            verify(&mut observations);
        }
        self.check(scope)?;
        cancelled(cancel)?;
        Ok(observations
            .into_iter()
            .filter_map(|(entry, _, result)| Some((entry.identity.clone()?, result)))
            .collect())
    }

    /// A positive sample is tied to both the listed and re-opened physical
    /// stamp. No archive spool, no mtime-derived time, no partial success.
    pub fn analyze(
        &self,
        scope: &LogScope,
        entry: &LogEntry,
        cancel: &AtomicBool,
    ) -> Result<LogAnalysis, LogError> {
        self.check(scope)?;
        cancelled(cancel)?;
        let Some(LogIdentity(expected)) = &entry.identity else {
            return Ok(LogAnalysis::default());
        };
        let archive = log_kind(&entry.relative).ok_or(LogError::Invalid)?;
        let source = safe_open::open_rotatable_file(scope.binding.path(), &entry.relative)?;
        let stamp = FileStamp::for_file(&source)?;
        if &stamp != expected {
            return Err(LogError::Changed);
        }
        let mut input = (&source).take(stamp.len());
        let result = if stamp.len() > MAX_BYTES {
            Ok(LogAnalysis::default())
        } else if archive {
            #[cfg(any(unix, windows))]
            {
                let mut decoder = flate2::read::MultiGzDecoder::new(super::CancellableRead {
                    source: input,
                    cancel,
                });
                measure(&mut decoder, MAX_BYTES, cancel).map_err(|error| match error {
                    LogError::Io(_) => LogError::Archive,
                    _ => error,
                })
            }
            #[cfg(not(any(unix, windows)))]
            return Err(LogError::Unsupported);
        } else {
            measure(&mut input, MAX_BYTES, cancel)
        };
        cancelled(cancel)?;
        let current = safe_open::open_rotatable_file(scope.binding.path(), &entry.relative)?;
        if FileStamp::for_file(&source)? != stamp || FileStamp::for_file(&current)? != stamp {
            return Err(LogError::Changed);
        }
        self.check(scope)?;
        match result {
            Err(LogError::Limit | LogError::Archive) => Ok(LogAnalysis::default()),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(mut bytes: &[u8]) -> Option<Duration> {
        measure(&mut bytes, MAX_BYTES, &AtomicBool::new(false))
            .unwrap()
            .duration
    }

    #[test]
    fn minecraft_headers_rollover_and_message_timestamps() {
        let log = b"\xef\xbb\xbf[23:58:00] [Server thread/INFO]: begin\r\n\
            at demo.Class.method(Class.java:42)\n\
            malformed message [05:00:00 INFO]: not a record\n\
            \x1b[33m[00:02:30 WARN]: middle\n\
            [00:03:00] [INFO]: end";
        assert_eq!(sample(log), Some(Duration::from_secs(300)));
        assert_eq!(
            sample(b"[08:00:00]: start\n[08:00:00]: done\n"),
            Some(Duration::ZERO)
        );
        assert_eq!(
            sample(b"[08:00:00 INFO]: single\n    [10:00:00 INFO]: nested"),
            None
        );
        assert_eq!(
            sample(b"[08:00:00 INFO]: start\n[07:59:49 INFO]: backwards\n[08:10:00 INFO]: end"),
            None
        );
        assert_eq!(
            sample(b"[08:00:00 INFO]: start\n[08:61:00 INFO]: bad\n[08:10:00 INFO]: end"),
            None
        );
        assert_eq!(
            sample(b"[08:00:00 INFO]: start\n[2026-12-26 08:10:00 INFO]: mixed"),
            None
        );
        // Multiple observed midnight transitions are counted, never inferred
        // merely from the filename, mtime, or a gap with no records.
        assert_eq!(
            sample(
                b"[23:00:00 INFO]: 1\n[01:00:00 INFO]: 2\n[23:00:00 INFO]: 3\n[01:00:00 INFO]: 4"
            ),
            Some(Duration::from_secs(26 * 3600))
        );
    }

    #[test]
    fn async_records_use_earliest_and_high_watermark() {
        let log = b"[03:21:40] [Server thread/INFO]: begin\n\
[03:21:53] [Async worker/WARN]: late delivery\n\
[03:21:49] [Server thread/ERROR]: earlier record\n\
[03:22:05] [Server thread/INFO]: end";
        assert_eq!(
            measure(&mut &log[..], MAX_BYTES, &AtomicBool::new(false)).unwrap(),
            LogAnalysis {
                duration: Some(Duration::from_secs(25)),
                counts: Some(LogSeverityCounts {
                    warnings: 1,
                    errors: 1
                }),
            }
        );
        // Первая и последняя физические строки тоже могут быть переставлены.
        assert_eq!(
            sample(
                b"[08:00:09 INFO]: a\n[08:00:00 INFO]: b\n[08:00:25 INFO]: c\n[08:00:20 INFO]: d"
            ),
            Some(Duration::from_secs(25))
        );
        assert_eq!(
            sample(b"[08:00:10.000 INFO]: a\n[08:00:00.000 INFO]: b"),
            Some(Duration::from_secs(10))
        );
        assert_eq!(
            sample(b"[08:00:10.001 INFO]: a\n[08:00:00.000 INFO]: b"),
            None
        );
        assert_eq!(
            sample(
                b"[08:00:12 INFO]: a\n[08:00:08 INFO]: b\n[08:00:04 INFO]: c\n[08:00:00 INFO]: d"
            ),
            None
        );
        assert_eq!(sample(b"2026-12-25T23:59:59Z INFO a\n2026-12-26T07:00:03+07:00 INFO b\n2026-12-25T23:59:58Z INFO c"), Some(Duration::from_secs(5)));
        assert_eq!(sample(b"2026-12-25 16:00:12 INFO a\n2026-12-25 16:00:07 INFO b\n2026-12-25 16:00:02 INFO c\n2026-12-25 16:00:01 INFO d"), None);
    }

    #[test]
    fn midnight_uses_high_watermark_without_double_rollover() {
        assert_eq!(sample(b"[23:59:55 INFO]: a\n[00:00:03 INFO]: b\n[23:59:58 INFO]: c\n[00:00:01 INFO]: d\n[00:00:05 INFO]: e"), Some(Duration::from_secs(10)));
        assert_eq!(
            sample(b"[23:59:58 INFO]: a\n[00:00:08 INFO]: b\n[23:59:58 INFO]: c"),
            Some(Duration::from_secs(10))
        );
        assert_eq!(sample(b"[00:00:03 INFO]: a\n[23:59:58 INFO]: b"), None);
        assert_eq!(sample(b"[23:59:55 INFO]: a\n[00:00:03 INFO]: b\n[23:59:58 INFO]: c\n[00:00:14 INFO]: d\n[00:00:03 INFO]: e"), None);
        assert_eq!(sample(b"[17:59:59 INFO]: a\n[00:00:01 INFO]: b"), None);
        assert_eq!(sample(b"[23:59:59 INFO]: a\n[06:00:00 INFO]: b"), None);
    }

    #[test]
    fn severity_counts_only_anchored_physical_records_even_without_interval() {
        let log =
            b"\xef\xbb\xbf[23:58:00] [Server thread/INFO]: ERROR WARN FATAL inside message\r\n\
[23:59:00 WARN]: first warning\n\
\x1b[31m[00:00:00 \x1b[1mERROR\x1b[0m]: exception\xff\n\
\x20\x20\x20\x20at demo.Class.method(Class.java:42)\n\
Caused by: java.lang.Error: fatal words\n\
[00:00:01 TRACE]: WARNING ERROR\n\
[WARNING] proxy warning\n\
[FATAL]: termination\n\
2026-12-26 00:01:00,125 [thread] SEVERE cause\n\
\x20\x20\x20\x20[00:01:01 WARN]: nested line\n\
plain ERROR or [WARNING] text\n\
12:34:56garbage ERROR fake suffix\n\
abcd-ef-ghT12:34:56 ERROR fake date\n\
12:34:56+01:bad WARN fake offset\n\
[WARNINGS] invalid\n\
[08:99:00 ERROR]: clock invalid";
        let result = measure(&mut &log[..], MAX_BYTES, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.duration, None);
        assert_eq!(
            result.counts,
            Some(LogSeverityCounts {
                warnings: 2,
                errors: 4
            })
        );
        let known_zero = b"[INFO]: error in text\n[DEBUG] warn";
        assert_eq!(
            measure(&mut &known_zero[..], MAX_BYTES, &AtomicBool::new(false)).unwrap(),
            LogAnalysis {
                duration: None,
                counts: Some(LogSeverityCounts::default())
            }
        );
        let unknown = b"ERROR: text\n[WARNINGS] no\n[08:00:00]: no level";
        assert_eq!(
            measure(&mut &unknown[..], MAX_BYTES, &AtomicBool::new(false)).unwrap(),
            LogAnalysis::default()
        );
    }

    #[test]
    fn full_calendar_timezones_fractions_and_ambiguity() {
        assert_eq!(
            sample(b"[28.02.2024 23:59:59.500 INFO ]: start\n[01.03.2024 00:00:00.250 ERROR]: end"),
            Some(Duration::from_millis(86_400_750))
        );
        assert_eq!(
            sample(b"2026-12-25T16:00:00Z INFO start\n2026-12-25T23:15:00+07:00 [thread] WARN end"),
            Some(Duration::from_secs(900))
        );
        assert_eq!(sample(b"2026-12-25 16:00:00,125 [thread] INFO start\n2026-12-27 16:00:00,125 [thread] WARN end"), Some(Duration::from_secs(172800)));
        for invalid in [
            &b"[2025-02-28 23:59:00 INFO]: a\n[2025-02-29 01:00:00 INFO]: b"[..],
            b"[2026-04-30 23:59:00 INFO]: a\n[2026-04-31 01:00:00 INFO]: b",
            b"[2026-12-26 08:00:00 INFO]: a\n[2026-12-25 08:00:00 INFO]: b",
            b"2026-12-25T16:00:00Z INFO a\n2026-12-25 16:00:01 INFO b",
            b"2026-12-25T16:00:00+99:00 INFO a\n2026-12-25T16:00:01Z INFO b",
            b"[2026-12-26 25:00:00 INFO]: a\n[2026-12-26 08:00:00 INFO]: b",
        ] {
            assert_eq!(sample(invalid), None);
        }
    }

    #[test]
    fn bounded_stream_exact_limit_split_and_huge_line() {
        let cancel = AtomicBool::new(false);
        let mut bytes = vec![b'x'; CHUNK - 8];
        bytes.push(b'\n');
        bytes.extend_from_slice(b"[00:00:00 INFO]: first");
        bytes.extend(std::iter::repeat_n(b'x', CHUNK * 2));
        bytes.extend_from_slice(b"\n[00:01:02 INFO]: last");
        assert_eq!(sample(&bytes), Some(Duration::from_secs(62)));
        assert_eq!(
            measure(&mut &bytes[..], bytes.len() as u64, &cancel),
            Ok(LogAnalysis {
                duration: Some(Duration::from_secs(62)),
                counts: Some(LogSeverityCounts::default())
            })
        );
        assert_eq!(
            measure(&mut &bytes[..], bytes.len() as u64 - 1, &cancel),
            Err(LogError::Limit)
        );
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            measure(&mut &bytes[..], MAX_BYTES, &cancel),
            Err(LogError::Cancelled)
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn repository_plain_gzip_crc_limits_and_changed_stamp() {
        use crate::projects::tests::TestArea;
        use flate2::{Compression, write::GzEncoder};
        use std::{fs, io::Write};
        let area = TestArea::new();
        let repo = area.repo();
        let root = area.dir("server");
        let project = repo.create("Duration").unwrap();
        let project = repo.add_root(&project.id(), "A", &root).unwrap();
        let scope = LogScope {
            project: project.id(),
            binding: project.roots()[0].binding(),
        };
        let dir = root.join("logs");
        fs::create_dir(&dir).unwrap();
        let logs = LogsRepository::new(&repo);
        let cancel = AtomicBool::new(false);
        let start = b"[23:55:00 WARN]: one\n";
        let end = b"[00:05:00 FATAL]: two\n";
        let gzip = |bytes: &[u8]| {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
            encoder.write_all(bytes).unwrap();
            encoder.finish().unwrap()
        };
        let plain = [start.as_slice(), end].concat();
        fs::write(dir.join("latest.log"), &plain).unwrap();
        let multi = [gzip(start), gzip(end)].concat();
        fs::write(dir.join("old.log.gz"), &multi).unwrap();
        let mut bad = multi.clone();
        let i = bad.len() - 8;
        bad[i] ^= 0x80;
        fs::write(dir.join("bad.log.gz"), bad).unwrap();
        let mut bad_clock_crc = gzip(b"[12:00:00 WARN]: a\n[11:00:00 ERROR]: b\n");
        let crc = bad_clock_crc.len() - 8;
        bad_clock_crc[crc] ^= 0x80;
        fs::write(dir.join("bad-clock.log.gz"), bad_clock_crc).unwrap();
        let big = fs::File::create(dir.join("huge.log")).unwrap();
        big.set_len(MAX_BYTES + 1).unwrap();
        // A small compressed bomb must not be mistaken for its valid prefix.
        let mut bomb = GzEncoder::new(Vec::new(), Compression::fast());
        bomb.write_all(&plain).unwrap();
        let zeros = [0; CHUNK];
        for _ in 0..MAX_BYTES / CHUNK as u64 {
            bomb.write_all(&zeros).unwrap();
        }
        fs::write(dir.join("huge.log.gz"), bomb.finish().unwrap()).unwrap();
        let listing = logs.list(&scope, &cancel).unwrap();
        let row = |name| {
            listing
                .rows
                .iter()
                .find(|row| row.name.as_ref() == name)
                .unwrap()
        };
        for name in ["latest.log", "old.log.gz"] {
            assert_eq!(
                logs.analyze(&scope, row(name), &cancel),
                Ok(LogAnalysis {
                    duration: Some(Duration::from_secs(600)),
                    counts: Some(LogSeverityCounts {
                        warnings: 1,
                        errors: 1
                    })
                })
            );
        }
        for name in ["bad.log.gz", "bad-clock.log.gz", "huge.log", "huge.log.gz"] {
            assert_eq!(
                logs.analyze(&scope, row(name), &cancel),
                Ok(LogAnalysis::default())
            );
        }
        // Duration must never create the viewer's temporary archive spool.
        assert!(!fs::read_dir(repo.storage_path()).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".log-cache-")
        }));
        fs::write(dir.join("latest.log"), "changed").unwrap();
        assert_eq!(
            logs.analyze(&scope, row("latest.log"), &cancel),
            Err(LogError::Changed)
        );
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            logs.analyze(&scope, row("old.log.gz"), &cancel),
            Err(LogError::Cancelled)
        );
    }
}
