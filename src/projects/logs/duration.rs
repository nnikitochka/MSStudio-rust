//! Охваченный записями интервал, а не время жизни процесса. Только потоковый разбор.
use std::{io::Read, sync::atomic::AtomicBool, time::Duration};

use super::{
    FileStamp, LogEntry, LogError, LogIdentity, LogScope, LogsRepository, cancelled, log_kind,
};
use crate::project_files::safe_open;
use crate::projects::Severity;

const MAX_BYTES: u64 = 16 * 1024 * 1024;
const CHUNK: usize = 64 * 1024;
const HEADER_BYTES: usize = 512;
const DAY_MS: i64 = 86_400_000;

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

/// Time in milliseconds, optional ISO timezone. Sub-milliseconds are truncated.
fn clock(bytes: &[u8]) -> Option<(i64, Option<i64>)> {
    if !clock_shape(bytes) {
        return None;
    }
    let (hour, minute, second) = (
        digits(&bytes[..2])?,
        digits(&bytes[3..5])?,
        digits(&bytes[6..8])?,
    );
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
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
            if hour > 23 || minute > 59 {
                return None;
            }
            Some((hour * 60 + minute) * 60_000 * if *sign == b'+' { 1 } else { -1 })
        }
        _ => return None,
    };
    Some((millis, zone))
}

// A lexical shape lets a known header with an impossible calendar/clock fail
// the measurement rather than silently ignoring that record.
fn timestamp_prefix(bytes: &[u8]) -> Option<(Option<Stamp>, &[u8])> {
    let date_shape = bytes.get(..10).is_some_and(|date| {
        (date[4] == b'-' && date[7] == b'-') || (date[2] == b'.' && date[5] == b'.')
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
    let parsed = clock(&tail[..end]).and_then(|(millis, zone)| {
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

fn level(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes.trim_ascii())
        .ok()
        .and_then(Severity::parse)
        .is_some()
}

fn bracket(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let bytes = bytes.strip_prefix(b"[")?;
    let end = bytes.iter().position(|&b| b == b']')?;
    Some((&bytes[..end], &bytes[end + 1..]))
}

fn bracket_level(bytes: &[u8]) -> bool {
    if let Some(i) = bytes.iter().rposition(|&b| b == b'/') {
        let thread = &bytes[..i];
        !thread.is_empty()
            && thread.len() <= 160
            && !thread.contains(&b'[')
            && level(&bytes[i + 1..])
    } else {
        level(bytes)
    }
}

fn delimiter(bytes: &[u8]) -> bool {
    matches!(bytes.first(), Some(b':' | b' ' | b'\t'))
}

/// Minecraft `[time LEVEL]:`, `[time] [thread/LEVEL]:`, `[time]:`,
/// and anchored date/time + level (optionally with a logger thread).
fn header(mut bytes: &[u8]) -> Option<Option<Stamp>> {
    // Recorded ANSI SGR can wrap a stored console header: bounded, no
    // interpretation of arbitrary terminal controls. Never strip messages.
    for _ in 0..8 {
        let Some(tail) = bytes.strip_prefix(b"\x1b[") else {
            break;
        };
        let end = tail
            .iter()
            .take_while(|b| b.is_ascii_digit() || matches!(b, b';' | b':'))
            .count();
        if end > 64 || tail.get(end) != Some(&b'm') {
            break;
        }
        bytes = &tail[end + 1..];
    }
    if let Some((first, rest)) = bracket(bytes) {
        let (stamp, tail) = timestamp_prefix(first)?;
        if !tail.is_empty() {
            return (level(tail) && delimiter(rest)).then_some(stamp);
        }
        if rest.starts_with(b":") {
            return Some(stamp);
        }
        let (second, after) = bracket(rest.strip_prefix(b" ")?)?;
        return (bracket_level(second) && delimiter(after)).then_some(stamp);
    }
    let (stamp, rest) = timestamp_prefix(bytes)?;
    if rest.is_empty() {
        return None;
    }
    let mut rest = trim_space(rest);
    if let Some((thread, after)) = bracket(rest) {
        if bracket_level(thread) && delimiter(after) {
            return Some(stamp);
        }
        if thread.is_empty() || thread.len() > 160 || thread.contains(&b'[') || !delimiter(after) {
            return None;
        }
        rest = trim_space(after);
    }
    let end = rest.iter().position(|b| matches!(b, b':' | b' ' | b'\t'))?;
    level(&rest[..end]).then_some(stamp)
}

#[derive(Default)]
struct Interval {
    first: Option<Stamp>,
    previous: Option<Stamp>,
    elapsed_days: i64,
    records: usize,
}

impl Interval {
    fn add(&mut self, stamp: Stamp) -> Option<()> {
        if let Some(previous) = self.previous {
            if previous.kind != stamp.kind {
                return None;
            }
            if stamp.millis < previous.millis {
                // A plausible midnight crossing in otherwise ordered
                // time-only logs. Small backwards moves are ambiguous.
                if previous.kind != ClockKind::TimeOnly
                    || previous.millis < 18 * 3_600_000
                    || stamp.millis >= 6 * 3_600_000
                {
                    return None;
                }
                self.elapsed_days += 1;
            }
        } else {
            self.first = Some(stamp);
        }
        self.previous = Some(stamp);
        self.records += 1;
        Some(())
    }
    fn result(&self) -> Option<Duration> {
        if self.records < 2 {
            return None;
        }
        let elapsed = self.previous?.millis + self.elapsed_days * DAY_MS - self.first?.millis;
        Some(Duration::from_millis(u64::try_from(elapsed).ok()?))
    }
}

fn measure(
    input: &mut impl Read,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<Option<Duration>, LogError> {
    let mut buffer = vec![0; CHUNK];
    let mut prefix = [0; HEADER_BYTES];
    let mut used = 0;
    let mut count = 0;
    let mut interval = Interval::default();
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
            return Ok(interval.result());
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
                if let Some(stamp) = header(line.trim_ascii_end())
                    && stamp.and_then(|stamp| interval.add(stamp)).is_none()
                {
                    return Ok(None);
                }
                used = 0;
            }
        }
        if eof {
            return Ok(interval.result());
        }
    }
}

pub const DURATION_BATCH: usize = 4;
pub type LogDurationResult = (LogIdentity, Result<Option<Duration>, LogError>);
type DurationObservation<'a> = (&'a LogEntry, bool, Result<Option<Duration>, LogError>);

impl LogsRepository<'_> {
    /// One viewport-sized batch. Persistent hits revalidate metadata without
    /// reading contents; all verified misses are written together at most once.
    pub fn durations(
        &self,
        scope: &LogScope,
        entries: &[LogEntry],
        cancel: &AtomicBool,
    ) -> Result<Vec<LogDurationResult>, LogError> {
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
            let result = cached.map_or_else(|| self.duration(scope, entry, cancel), Ok);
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
    pub fn duration(
        &self,
        scope: &LogScope,
        entry: &LogEntry,
        cancel: &AtomicBool,
    ) -> Result<Option<Duration>, LogError> {
        self.check(scope)?;
        cancelled(cancel)?;
        let Some(LogIdentity(expected)) = &entry.identity else {
            return Ok(None);
        };
        let archive = log_kind(&entry.relative).ok_or(LogError::Invalid)?;
        let source = safe_open::open_rotatable_file(scope.binding.path(), &entry.relative)?;
        let stamp = FileStamp::for_file(&source)?;
        if &stamp != expected {
            return Err(LogError::Changed);
        }
        let mut input = (&source).take(stamp.len());
        let result = if stamp.len() > MAX_BYTES {
            Ok(None)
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
            Err(LogError::Limit | LogError::Archive) => Ok(None),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(mut bytes: &[u8]) -> Option<Duration> {
        measure(&mut bytes, MAX_BYTES, &AtomicBool::new(false)).unwrap()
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
            sample(b"[08:00:00 INFO]: start\n[07:59:59 INFO]: backwards\n[08:10:00 INFO]: end"),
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
            Ok(Some(Duration::from_secs(62)))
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
        let start = b"[23:55:00 INFO]: one\n";
        let end = b"[00:05:00 INFO]: two\n";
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
                logs.duration(&scope, row(name), &cancel),
                Ok(Some(Duration::from_secs(600)))
            );
        }
        for name in ["bad.log.gz", "huge.log", "huge.log.gz"] {
            assert_eq!(logs.duration(&scope, row(name), &cancel), Ok(None));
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
            logs.duration(&scope, row("latest.log"), &cancel),
            Err(LogError::Changed)
        );
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            logs.duration(&scope, row("old.log.gz"), &cancel),
            Err(LogError::Cancelled)
        );
    }
}
