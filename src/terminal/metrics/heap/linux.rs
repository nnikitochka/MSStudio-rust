//! Доказательство владельца PerfData через фактический mmap, не угадывание
//! имени пользователя, java.io.tmpdir или времени рождения PID.
use std::{
    ffi::OsStr,
    fs::File,
    io::{BufRead, BufReader, Read},
    os::unix::{ffi::OsStrExt, fs::FileExt},
    time::{Duration, Instant},
};

use rustix::{
    fs::{self, AtFlags, FileType, Mode, OFlags, Stat},
    process::geteuid,
};

use super::perfdata::{self, Discovery};

const MAP_BUDGET: u64 = 1024 * 1024;
const MAP_LINE_BUDGET: u64 = 4096;
const INITIAL_RETRY: Duration = Duration::from_secs(1);
const MAX_RETRY: Duration = Duration::from_secs(16);

pub(in crate::terminal) struct HeapProbe {
    pid: u32,
    result: Discovery,
    next_attempt: Option<Instant>,
    delay: Duration,
}

impl HeapProbe {
    pub(in crate::terminal) fn new(pid: u32) -> Self {
        Self {
            pid,
            result: Discovery::Pending,
            next_attempt: None,
            delay: INITIAL_RETRY,
        }
    }

    /// Вызов только из worker сессии, пока PID всё ещё принадлежит Child
    /// и не может быть повторно выдан ядром. Никаких собственных таймеров.
    /// Постоянный предел из JVM читается один раз, включая результат None.
    pub(in crate::terminal) fn read_max(&mut self, owned_pid: u32) -> Option<u64> {
        self.read_with(owned_pid, Instant::now(), discover_max)
    }

    fn read_with(
        &mut self,
        owned_pid: u32,
        now: Instant,
        discover: impl FnOnce(u32) -> Discovery,
    ) -> Option<u64> {
        if self.pid <= 1 || self.pid != owned_pid {
            return None;
        }
        if let Discovery::Complete(max) = self.result {
            return max;
        }
        if self.next_attempt.is_some_and(|until| now < until) {
            return None;
        }
        self.result = discover(self.pid);
        match self.result {
            Discovery::Complete(max) => max,
            Discovery::Pending => {
                // На старте PerfData ещё может не быть. Если JVM отключила
                // PerfData, не сканируем maps каждую секунду. Подписку и
                // саму частоту вызовов регулирует существующий Sampler.
                self.next_attempt = now.checked_add(self.delay);
                self.delay = (self.delay * 2).min(MAX_RETRY);
                None
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Mapping<'a> {
    directory: &'a [u8],
    file: &'a [u8],
    major: u32,
    minor: u32,
    inode: u64,
}

fn number(bytes: &[u8], radix: u32) -> Option<u64> {
    let text = std::str::from_utf8(bytes).ok()?;
    if text.is_empty()
        || !bytes.iter().all(|b| match radix {
            10 => b.is_ascii_digit(),
            16 => b.is_ascii_hexdigit(),
            _ => false,
        })
    {
        return None;
    }
    u64::from_str_radix(text, radix).ok()
}

fn parse_mapping<'a>(line: &'a [u8], pid: &[u8]) -> Option<Mapping<'a>> {
    let mut fields = line
        .split(u8::is_ascii_whitespace)
        .filter(|field| !field.is_empty());
    fields.next()?;
    if fields.next()? != b"rw-s" || number(fields.next()?, 16)? != 0 {
        return None;
    }
    let device = fields.next()?;
    let separator = device.iter().position(|&b| b == b':')?;
    let major = u32::try_from(number(&device[..separator], 16)?).ok()?;
    let minor = u32::try_from(number(&device[separator + 1..], 16)?).ok()?;
    let inode = number(fields.next()?, 10)?;
    let relative = fields.next()?.strip_prefix(b"/tmp/")?;
    let separator = relative.iter().position(|&b| b == b'/')?;
    let directory = &relative[..separator];
    let file = &relative[separator + 1..];
    let username = directory.strip_prefix(b"hsperfdata_")?;
    if username.is_empty()
        || !username
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'-' | b'.' | b'$'))
        || file != pid
        || fields.next().is_some()
        || inode == 0
    {
        return None;
    }
    Some(Mapping {
        directory,
        file,
        major,
        minor,
        inode,
    })
}

fn same_inode(mapping: Mapping<'_>, stat: &Stat) -> bool {
    stat.st_ino == mapping.inode
        && fs::major(stat.st_dev) == mapping.major
        && fs::minor(stat.st_dev) == mapping.minor
}

fn valid_file(mapping: Mapping<'_>, stat: &Stat) -> bool {
    same_inode(mapping, stat)
        && FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
        && stat.st_uid == geteuid().as_raw()
        && stat.st_mode & 0o077 == 0
        && stat.st_nlink == 1
        && stat.st_size >= 0
}

fn open_mapping(mapping: Mapping<'_>) -> Option<(File, u64)> {
    let directory_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let tmp = fs::open("/tmp", directory_flags, Mode::empty()).ok()?;
    let directory = fs::openat(
        &tmp,
        OsStr::from_bytes(mapping.directory),
        directory_flags,
        Mode::empty(),
    )
    .ok()?;
    let info = fs::fstat(&directory).ok()?;
    if info.st_uid != geteuid().as_raw() || info.st_mode & 0o022 != 0 {
        return None;
    }
    let name = OsStr::from_bytes(mapping.file);
    let before = fs::statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    if !valid_file(mapping, &before) {
        return None;
    }
    let opened = fs::openat(
        &directory,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let after = fs::fstat(&opened).ok()?;
    if !valid_file(mapping, &after) || after.st_size != before.st_size {
        return None;
    }
    Some((File::from(opened), u64::try_from(after.st_size).ok()?))
}

fn find_arena(pid: u32) -> Option<(File, u64)> {
    let pid_text = pid.to_string();
    let maps = File::open(format!("/proc/{pid}/maps")).ok()?;
    let mut reader = BufReader::new(maps.take(MAP_BUDGET));
    let mut line = Vec::new();
    loop {
        line.clear();
        let size = reader
            .by_ref()
            .take(MAP_LINE_BUDGET)
            .read_until(b'\n', &mut line)
            .ok()?;
        if size == 0 || !line.ends_with(b"\n") {
            return None;
        }
        if let Some(mapping) = parse_mapping(&line, pid_text.as_bytes()) {
            return open_mapping(mapping);
        }
    }
}

fn discover_max(pid: u32) -> Discovery {
    let Some((file, len)) = find_arena(pid) else {
        return Discovery::Pending;
    };
    perfdata::discover(len, &mut |offset, bytes| {
        file.read_exact_at(bytes, offset).ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_owned_shared_mapping_is_accepted() {
        let good = b"7f0-7f8 rw-s 00000000 00:28 267086 /tmp/hsperfdata_user/42\n";
        let map = parse_mapping(good, b"42").unwrap();
        assert_eq!((map.major, map.minor, map.inode), (0, 40, 267086));
        assert_eq!(map.directory, b"hsperfdata_user");
        assert!(parse_mapping(good, b"142").is_none());
        for line in [
            b"7f0-7f8 rw-s 00000000 00:28 267086 /tmp/hsperfdata_user/42 (deleted)\n".as_slice(),
            b"7f0-7f8 rw-p 00000000 00:28 267086 /tmp/hsperfdata_user/42\n",
            b"7f0-7f8 rw-s 00001000 00:28 267086 /tmp/hsperfdata_user/42\n",
            b"7f0-7f8 rw-s 00000000 00:28 267086 /tmp/sub/hsperfdata_user/42\n",
            b"7f0-7f8 rw-s 00000000 00:28 267086 /tmp/hsperfdata_user/s/42\n",
            b"7f0-7f8 rw-s 00000000 00:28 0 /tmp/hsperfdata_user/42\n",
        ] {
            assert!(parse_mapping(line, b"42").is_none());
        }
        assert_eq!(HeapProbe::new(42).read_max(41), None);
        assert_eq!(HeapProbe::new(1).read_max(1), None);
    }
    #[test]
    fn only_pending_retries_success_and_stable_unknown_are_cached() {
        let start = Instant::now();
        for maximum in [Some(1024), None] {
            let mut probe = HeapProbe::new(42);
            assert_eq!(probe.read_with(43, start, |_| panic!("чужой PID")), None);
            assert_eq!(probe.read_with(42, start, |_| Discovery::Pending), None);
            assert_eq!(probe.read_with(42, start, |_| panic!("рано")), None);
            let next = start + INITIAL_RETRY;
            assert_eq!(
                probe.read_with(42, next, |_| Discovery::Complete(maximum)),
                maximum
            );
            assert_eq!(
                probe.read_with(42, next + MAX_RETRY, |_| panic!("результат уже кэширован")),
                maximum
            );
        }
    }
}
