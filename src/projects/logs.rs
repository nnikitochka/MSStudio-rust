//! Только чтение прямых обычных файлов logs/. Точный снимок и ограниченные страницы.
use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::SystemTime,
};

use super::{
    ProjectError, ProjectRepository,
    artifact_stamp::FileStamp,
    large_text::{LargeWindowPosition, align_raw, read_raw_window},
};
use crate::project_files::safe_open;

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
use std::fs;

mod duration;
mod duration_cache;
mod search;
pub use super::directory_watch::WatchScope as LogScope;
pub use duration::{DURATION_BATCH, LogAnalysis, LogAnalysisResult, LogSeverityCounts};
pub use search::{LogHit, LogSearchResult, MAX_QUERY_CHARS};

pub const MAX_LOGS: usize = 4096;
const MAX_ENTRIES: usize = 32768;
pub const LOG_PAGE_BYTES: usize = 64 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
// One bounded preceding physical record/throwable context, plus enough
// following bytes to complete a bounded markup token before clipping.
const LOG_PRECEDING_CONTEXT: u64 = 8 * 1024;
const LOG_PRECEDING_LINES: usize = 128;
const LOG_FOLLOWING_CONTEXT: u64 = 4096 + 4;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct LogIdentity(FileStamp);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LogEntry {
    pub relative: PathBuf,
    pub name: Arc<str>,
    pub archive: bool,
    pub modified: SystemTime,
    pub size: u64,
    pub identity: Option<LogIdentity>,
    pub date: Option<Arc<str>>,
    pub sequence: Option<Arc<str>>,
}

#[derive(Debug)]
pub struct LogListing {
    pub rows: Vec<LogEntry>,
    pub missing: bool,
    pub limited: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogError {
    Project(ProjectError),
    Io(io::ErrorKind),
    Invalid,
    Changed,
    Archive,
    Limit,
    Cancelled,
    Unsupported,
}

impl From<ProjectError> for LogError {
    fn from(error: ProjectError) -> Self {
        Self::Project(error)
    }
}
impl From<io::Error> for LogError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

#[derive(Debug)]
pub struct OpenLog {
    scope: LogScope,
    relative: PathBuf,
    stamp: FileStamp,
    /// Для архива — безымянная приватная распаковка; для обычного файла None.
    archive: Option<File>,
    length: u64,
}

impl OpenLog {
    pub fn scope(&self) -> &LogScope {
        &self.scope
    }
}

#[derive(Clone, Debug)]
pub struct LogPage {
    pub offset: u64,
    pub next: Option<u64>,
    pub total: u64,
    pub text: Arc<str>,
    pub lossy: bool,
}

/// Verified decompressed raw coordinates; `bytes` additionally contains a
/// small surrounding context used only by the worker's display projection.
/// The visible window is exactly offset..end, context is never copied/shown.
#[derive(Clone, Debug)]
pub struct LogWindow {
    pub offset: u64,
    pub end: u64,
    pub total: u64,
    pub anchor: u64,
    pub seek: bool,
    pub context_start: u64,
    pub context_starts_line: bool,
    pub bytes: Vec<u8>,
}

pub struct LogsRepository<'a> {
    projects: &'a ProjectRepository,
}

fn cancelled(cancel: &AtomicBool) -> Result<(), LogError> {
    if cancel.load(Ordering::Relaxed) {
        Err(LogError::Cancelled)
    } else {
        Ok(())
    }
}

pub(super) fn log_kind(relative: &Path) -> Option<bool> {
    let mut parts = relative.components();
    if parts.next() != Some(Component::Normal("logs".as_ref())) {
        return None;
    }
    let Component::Normal(name) = parts.next()? else {
        return None;
    };
    if parts.next().is_some() {
        return None;
    }
    let name = name.to_string_lossy().to_ascii_lowercase();
    if name.ends_with(".log.gz") {
        Some(true)
    } else if name.ends_with(".log") {
        Some(false)
    } else {
        None
    }
}

fn archive_label(name: &str) -> (Option<Arc<str>>, Option<Arc<str>>) {
    let lower = name.to_ascii_lowercase();
    let stem = lower
        .strip_suffix(".log.gz")
        .or_else(|| lower.strip_suffix(".log"));
    let Some(stem) = stem else {
        return (None, None);
    };
    let mut parts = stem.split('-');
    let (Some(year), Some(month), Some(day)) = (parts.next(), parts.next(), parts.next()) else {
        return (None, None);
    };
    let digits = |part: &str, len| part.len() == len && part.bytes().all(|c| c.is_ascii_digit());
    if !digits(year, 4) || !digits(month, 2) || !digits(day, 2) {
        return (None, None);
    }
    let seq = parts.next();
    if parts.next().is_some()
        || seq.is_some_and(|s| s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()))
    {
        return (None, None);
    }
    (
        Some(format!("{year}.{month}.{day}").into()),
        seq.map(|s| format!("({s})").into()),
    )
}

impl<'a> LogsRepository<'a> {
    pub fn new(projects: &'a ProjectRepository) -> Self {
        Self { projects }
    }

    fn check(&self, scope: &LogScope) -> Result<(), LogError> {
        Ok(self.projects.with_project(&scope.project, |project| {
            project.check_binding(&scope.binding)
        })?)
    }

    pub fn list(&self, scope: &LogScope, cancel: &AtomicBool) -> Result<LogListing, LogError> {
        self.check(scope)?;
        cancelled(cancel)?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let listing = list_regular(scope.binding.path(), cancel)?;
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let listing = return Err(LogError::Unsupported);
        self.check(scope)?;
        Ok(listing)
    }

    pub fn open(
        &self,
        scope: LogScope,
        relative: PathBuf,
        previous: Option<Arc<OpenLog>>,
        cancel: &AtomicBool,
    ) -> Result<(Arc<OpenLog>, LogPage), LogError> {
        self.open_hit(scope, relative, previous, None, cancel)
    }

    pub fn open_hit(
        &self,
        scope: LogScope,
        relative: PathBuf,
        previous: Option<Arc<OpenLog>>,
        hit: Option<&LogHit>,
        cancel: &AtomicBool,
    ) -> Result<(Arc<OpenLog>, LogPage), LogError> {
        let (handle, offset) = self.open_handle(scope, relative, previous, hit, cancel)?;
        let page = self.page(&handle, offset, cancel)?;
        Ok((handle, page))
    }

    pub fn open_window_hit(
        &self,
        scope: LogScope,
        relative: PathBuf,
        previous: Option<Arc<OpenLog>>,
        hit: Option<&LogHit>,
        cancel: &AtomicBool,
    ) -> Result<(Arc<OpenLog>, LogWindow), LogError> {
        let (handle, offset) = self.open_handle(scope, relative, previous, hit, cancel)?;
        let window = self.window(&handle, LargeWindowPosition::Seek(offset), cancel)?;
        Ok((handle, window))
    }

    fn open_handle(
        &self,
        scope: LogScope,
        relative: PathBuf,
        previous: Option<Arc<OpenLog>>,
        hit: Option<&LogHit>,
        cancel: &AtomicBool,
    ) -> Result<(Arc<OpenLog>, u64), LogError> {
        self.check(&scope)?;
        cancelled(cancel)?;
        let compressed = log_kind(&relative).ok_or(LogError::Invalid)?;
        let source = safe_open::open_rotatable_file(scope.binding.path(), &relative)?;
        let stamp = FileStamp::for_file(&source)?;
        let offset = match hit {
            Some(hit) if hit.verified(&scope, &relative, &stamp) => hit.offset(),
            Some(_) => return Err(LogError::Changed),
            None => 0,
        };
        if let Some(previous) = previous
            && previous.scope == scope
            && previous.relative == relative
            && previous.stamp == stamp
        {
            if hit.is_some_and(|hit| offset.saturating_add(hit.length as u64) > previous.length) {
                return Err(LogError::Changed);
            }
            return Ok((previous, offset));
        }
        let (archive, length) = if compressed {
            #[cfg(any(unix, windows))]
            {
                if stamp.len() > MAX_ARCHIVE_BYTES {
                    return Err(LogError::Limit);
                }
                let mut destination = private_cache(self.projects.storage_path())?;
                let length = unpack_archive(
                    (&source).take(stamp.len()),
                    &mut destination,
                    MAX_ARCHIVE_BYTES,
                    cancel,
                )?;
                (Some(destination), length)
            }
            #[cfg(not(any(unix, windows)))]
            return Err(LogError::Unsupported);
        } else {
            (None, stamp.len())
        };
        if hit.is_some_and(|hit| offset.saturating_add(hit.length as u64) > length) {
            return Err(LogError::Changed);
        }
        let handle = Arc::new(OpenLog {
            scope,
            relative,
            stamp,
            archive,
            length,
        });
        Ok((handle, offset))
    }

    /// Positional access to the same pinned archive FD or freshly verified
    /// plain source; a rolling window never re-decompresses the archive.
    pub fn window(
        &self,
        handle: &OpenLog,
        position: LargeWindowPosition,
        cancel: &AtomicBool,
    ) -> Result<LogWindow, LogError> {
        self.check(&handle.scope)?;
        cancelled(cancel)?;
        let source = safe_open::open_regular_file(handle.scope.binding.path(), &handle.relative)?;
        if FileStamp::for_file(&source)? != handle.stamp {
            return Err(LogError::Changed);
        }
        let file = handle.archive.as_ref().unwrap_or(&source);
        let mut read = |bytes: &mut [u8], offset| {
            read_exact_at(file, bytes, offset).map_err(ProjectError::from)
        };
        let raw =
            read_raw_window(handle.length, position, &mut read, false).map_err(window_error)?;
        cancelled(cancel)?;
        // Preceding context begins at a proven physical boundary when one
        // exists in the bounded probe. Never claim a severity header from
        // the middle of a giant line whose earlier bytes are unavailable.
        let prefix_start = align_raw(
            &mut read,
            handle.length,
            raw.offset.saturating_sub(LOG_PRECEDING_CONTEXT),
            true,
            false,
        )
        .map_err(window_error)?;
        let mut prefix =
            vec![0; usize::try_from(raw.offset - prefix_start).map_err(|_| LogError::Limit)?];
        read(&mut prefix, prefix_start).map_err(window_error)?;
        let known = if prefix_start == 0 {
            true
        } else {
            let mut b = [0];
            read(&mut b, prefix_start - 1).map_err(window_error)?;
            b[0] == b'\n'
        };
        let cut = if known {
            0
        } else {
            prefix.iter().position(|&b| b == b'\n').map_or(0, |i| i + 1)
        };
        let cut = cut.max(
            prefix
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, b)| **b == b'\n')
                .nth(LOG_PRECEDING_LINES)
                .map_or(0, |(i, _)| i + 1),
        );
        let context_start = prefix_start + cut as u64;
        let context_starts_line = known || cut > 0;
        if cut > 0 {
            prefix.drain(..cut);
        }
        let suffix_end = align_raw(
            &mut read,
            handle.length,
            raw.end
                .saturating_add(LOG_FOLLOWING_CONTEXT)
                .min(handle.length),
            false,
            false,
        )
        .map_err(window_error)?;
        let mut suffix =
            vec![0; usize::try_from(suffix_end - raw.end).map_err(|_| LogError::Limit)?];
        read(&mut suffix, raw.end).map_err(window_error)?;
        if let Some(lf) = suffix.iter().position(|&b| b == b'\n') {
            suffix.truncate(lf + 1);
        }
        cancelled(cancel)?;
        let current = safe_open::open_regular_file(handle.scope.binding.path(), &handle.relative)?;
        if FileStamp::for_file(&source)? != handle.stamp
            || FileStamp::for_file(&current)? != handle.stamp
        {
            return Err(LogError::Changed);
        }
        self.check(&handle.scope)?;
        cancelled(cancel)?;
        prefix.reserve_exact(raw.bytes.len() + suffix.len());
        prefix.extend(raw.bytes);
        prefix.extend(suffix);
        Ok(LogWindow {
            offset: raw.offset,
            end: raw.end,
            total: handle.length,
            anchor: raw.anchor,
            seek: raw.seek,
            context_start,
            context_starts_line,
            bytes: prefix,
        })
    }

    pub fn page(
        &self,
        handle: &OpenLog,
        offset: u64,
        cancel: &AtomicBool,
    ) -> Result<LogPage, LogError> {
        self.page_from(handle, offset, false, cancel)
    }
    pub fn previous_page(
        &self,
        handle: &OpenLog,
        before: u64,
        cancel: &AtomicBool,
    ) -> Result<LogPage, LogError> {
        if before > handle.length {
            return Err(LogError::Invalid);
        }
        self.page_from(
            handle,
            before.saturating_sub(LOG_PAGE_BYTES as u64),
            true,
            cancel,
        )
    }
    fn page_from(
        &self,
        handle: &OpenLog,
        offset: u64,
        align_back: bool,
        cancel: &AtomicBool,
    ) -> Result<LogPage, LogError> {
        self.check(&handle.scope)?;
        cancelled(cancel)?;
        if offset > handle.length {
            return Err(LogError::Invalid);
        }
        let source = safe_open::open_rotatable_file(handle.scope.binding.path(), &handle.relative)?;
        if FileStamp::for_file(&source)? != handle.stamp {
            return Err(LogError::Changed);
        }
        let file = handle.archive.as_ref().unwrap_or(&source);
        // A verified literal hit and normal next offset are exact. Only
        // an arbitrary backward fallback may start inside a valid UTF-8 scalar.
        let mut offset = offset;
        if align_back && offset > 0 && offset < handle.length {
            let from = offset.saturating_sub(3);
            let n = (handle.length - from).min(7) as usize;
            let mut probe = [0u8; 7];
            read_exact_at(file, &mut probe[..n], from)?;
            let requested = (offset - from) as usize;
            for start in 0..requested {
                for end in requested + 1..=n.min(start + 4) {
                    if let Ok(s) = std::str::from_utf8(&probe[start..end])
                        && s.chars().count() == 1
                    {
                        offset = from + start as u64;
                        break;
                    }
                }
                if offset != from + requested as u64 {
                    break;
                }
            }
        }
        let count = (handle.length - offset).min((LOG_PAGE_BYTES + 4) as u64) as usize;
        let mut bytes = vec![0u8; count];
        read_exact_at(file, &mut bytes, offset)?;
        cancelled(cancel)?;
        let current =
            safe_open::open_rotatable_file(handle.scope.binding.path(), &handle.relative)?;
        if FileStamp::for_file(&source)? != handle.stamp
            || FileStamp::for_file(&current)? != handle.stamp
        {
            return Err(LogError::Changed);
        }
        self.check(&handle.scope)?;
        // Предпочитаем полные строки. Для патологической длинной строки режем
        // только по границе UTF-8. Все байты входят в одну из следующих страниц.
        let mut end = count.min(LOG_PAGE_BYTES);
        if count > LOG_PAGE_BYTES {
            if let Some(newline) = bytes[..end]
                .iter()
                .rposition(|&b| b == b'\n')
                .filter(|&i| i >= end.saturating_sub(4096))
            {
                end = newline + 1;
            } else {
                while end > 0 && bytes[end] & 0b1100_0000 == 0b1000_0000 && LOG_PAGE_BYTES - end < 3
                {
                    end -= 1;
                }
            }
        }
        if end > 0 && end < count && bytes[end - 1] == b'\r' && bytes[end] == b'\n' {
            end -= 1;
        }
        bytes.truncate(end);
        let lossy = std::str::from_utf8(&bytes).is_err();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let next_offset = offset + end as u64;
        Ok(LogPage {
            offset,
            next: (next_offset < handle.length).then_some(next_offset),
            total: handle.length,
            text: text.into(),
            lossy,
        })
    }
}

fn window_error(error: ProjectError) -> LogError {
    match error {
        ProjectError::Io(kind) => LogError::Io(kind),
        ProjectError::FileTooLarge => LogError::Limit,
        ProjectError::InvalidFilePath | ProjectError::InvalidText => LogError::Invalid,
        other => LogError::Project(other),
    }
}

#[cfg(unix)]
fn read_exact_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(buffer, offset)
}
#[cfg(windows)]
fn read_exact_at(file: &File, mut buffer: &mut [u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buffer.is_empty() {
        match file.seek_read(buffer, offset) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                buffer = &mut buffer[n..];
                offset += n as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
#[cfg(not(any(unix, windows)))]
fn read_exact_at(_file: &File, _buffer: &mut [u8], _offset: u64) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(any(unix, windows))]
struct CancellableRead<'a, R> {
    source: R,
    cancel: &'a AtomicBool,
}
#[cfg(any(unix, windows))]
impl<R: Read> Read for CancellableRead<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("log read cancelled"));
        }
        self.source.read(out)
    }
}
#[cfg(any(unix, windows))]
fn unpack_archive(
    input: impl Read,
    mut destination: impl Write,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<u64, LogError> {
    let mut decoder = flate2::read::MultiGzDecoder::new(CancellableRead {
        source: input,
        cancel,
    });
    let mut buffer = vec![0u8; LOG_PAGE_BYTES];
    let mut length = 0u64;
    loop {
        cancelled(cancel)?;
        let n = decoder.read(&mut buffer).map_err(|_| {
            if cancel.load(Ordering::Relaxed) {
                LogError::Cancelled
            } else {
                LogError::Archive
            }
        })?;
        if n == 0 {
            return Ok(length);
        }
        length += n as u64;
        if length > limit {
            return Err(LogError::Limit);
        }
        destination.write_all(&buffer[..n])?;
    }
}

#[cfg(unix)]
fn private_cache(storage: &Path) -> Result<File, LogError> {
    use std::{fs::OpenOptions, os::unix::fs::OpenOptionsExt, sync::atomic::AtomicU64};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // В собственном хранилище, не в папке сервера и не в tmpfs. O_EXCL +
    // 0600; немедленный unlink исключает stale cache и освобождает при Drop.
    for _ in 0..64 {
        let path = storage.join(format!(
            ".log-cache-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => {
                fs::remove_file(&path)?;
                return Ok(file);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(LogError::Io(io::ErrorKind::AlreadyExists))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn list_regular(root: &Path, cancel: &AtomicBool) -> Result<LogListing, LogError> {
    use rustix::fs::{self, Dir, Mode};
    use std::os::unix::ffi::OsStrExt;
    let root_fd = safe_open::open_registered_root(root)?;
    let fd = match fs::openat(&root_fd, "logs", safe_open::OPEN_DIRECTORY, Mode::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => {
            return Ok(LogListing {
                rows: Vec::new(),
                missing: true,
                limited: false,
            });
        }
        Err(error) => return Err(io::Error::from(error).into()),
    };
    let mut dir = Dir::new(fd).map_err(io::Error::from)?;
    let mut rows = Vec::new();
    let mut entries = 0;
    let mut limited = false;
    while let Some(entry) = dir.read() {
        cancelled(cancel)?;
        entries += 1;
        if entries > MAX_ENTRIES {
            limited = true;
            break;
        }
        let entry = entry.map_err(io::Error::from)?;
        let name = std::ffi::OsStr::from_bytes(entry.file_name().to_bytes());
        let relative = Path::new("logs").join(name);
        let Some(archive) = log_kind(&relative) else {
            continue;
        };
        // A listing needs only metadata. Never open a device/FIFO/socket
        // masquerading as a log, including a concurrent replacement.
        let stat = match fs::statat(
            dir.fd().map_err(io::Error::from)?,
            name,
            fs::AtFlags::SYMLINK_NOFOLLOW,
        ) {
            Ok(stat) if fs::FileType::from_raw_mode(stat.st_mode) == fs::FileType::RegularFile => {
                stat
            }
            _ => continue,
        };
        let duration = std::time::Duration::from_secs(stat.st_mtime.unsigned_abs());
        let Some(seconds) = (if stat.st_mtime < 0 {
            SystemTime::UNIX_EPOCH.checked_sub(duration)
        } else {
            SystemTime::UNIX_EPOCH.checked_add(duration)
        }) else {
            continue;
        };
        let Ok(nanos) = u32::try_from(stat.st_mtime_nsec) else {
            continue;
        };
        let Some(modified) = seconds.checked_add(std::time::Duration::new(0, nanos)) else {
            continue;
        };
        let Ok(size) = u64::try_from(stat.st_size) else {
            continue;
        };
        let name: Arc<str> = name
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_control() { '�' } else { c })
            .collect::<String>()
            .into();
        let (date, sequence) = archive_label(&name);
        rows.push(LogEntry {
            relative,
            name,
            archive,
            modified,
            size,
            #[cfg(target_os = "linux")]
            identity: FileStamp::for_stat(&stat).map(LogIdentity),
            #[cfg(not(target_os = "linux"))]
            identity: None,
            date,
            sequence,
        });
        if rows.len() == MAX_LOGS * 2 {
            sort_rows(&mut rows);
            rows.truncate(MAX_LOGS);
            limited = true;
        }
    }
    let actual = fs::openat(
        &safe_open::open_registered_root(root)?,
        "logs",
        safe_open::OPEN_DIRECTORY,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    let before = fs::fstat(dir.fd().map_err(io::Error::from)?).map_err(io::Error::from)?;
    let after = fs::fstat(&actual).map_err(io::Error::from)?;
    if before.st_dev != after.st_dev || before.st_ino != after.st_ino {
        return Err(LogError::Changed);
    }
    sort_rows(&mut rows);
    if rows.len() > MAX_LOGS {
        rows.truncate(MAX_LOGS);
        limited = true;
    }
    Ok(LogListing {
        rows,
        missing: false,
        limited,
    })
}

#[cfg(windows)]
fn private_cache(storage: &Path) -> Result<File, LogError> {
    use crate::project_files::safe_open::windows::{FileOptions, PinnedDir};
    use std::sync::atomic::AtomicU64;
    use windows_sys::Win32::{
        Foundation::{GENERIC_READ, GENERIC_WRITE},
        Storage::FileSystem::{DELETE, FILE_FLAG_DELETE_ON_CLOSE},
    };

    static NEXT: AtomicU64 = AtomicU64::new(0);
    // Exclusive create and no sharing. The OS removes the temporary file when
    // the last handle closes (including error/cancellation/process exit).
    let root = PinnedDir::open(storage)?;
    for _ in 0..64 {
        let name = format!(
            ".log-cache-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let mut options = FileOptions::new();
        options
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE);
        match root.open_file_flags(name.as_ref(), &mut options, FILE_FLAG_DELETE_ON_CLOSE) {
            Ok(file) => return Ok(file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(LogError::Io(io::ErrorKind::AlreadyExists))
}

#[cfg(windows)]
fn list_regular(root: &Path, cancel: &AtomicBool) -> Result<LogListing, LogError> {
    use super::artifact_stamp::windows_file_time;
    use crate::project_files::safe_open::windows::{
        PinnedDir, entries::DirEntries, file_identity, valid_name,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    };

    let root = PinnedDir::open(root)?;
    let dir = match root.child("logs".as_ref()) {
        Ok(dir) => dir,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(LogListing {
                rows: Vec::new(),
                missing: true,
                limited: false,
            });
        }
        Err(error) => return Err(error.into()),
    };
    let volume = file_identity(dir.handle())?.volume;
    let mut rows = Vec::new();
    let mut limited = false;
    for (index, entry) in DirEntries::new(&dir).enumerate() {
        cancelled(cancel)?;
        if index >= MAX_ENTRIES {
            limited = true;
            break;
        }
        let entry = entry?;
        if !valid_name(&entry.name)
            || entry.attributes
                & (FILE_ATTRIBUTE_DEVICE | FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                != 0
        {
            continue;
        }
        let relative = Path::new("logs").join(&entry.name);
        let (Some(archive), Some(modified)) = (
            log_kind(&relative),
            windows_file_time(entry.last_write_time),
        ) else {
            continue;
        };
        let name: Arc<str> = entry
            .name
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_control() { '\u{fffd}' } else { c })
            .collect::<String>()
            .into();
        let (date, sequence) = archive_label(&name);
        rows.push(LogEntry {
            relative,
            name,
            archive,
            modified,
            size: entry.size,
            identity: FileStamp::for_directory_entry(&entry, volume).map(LogIdentity),
            date,
            sequence,
        });
        if rows.len() == MAX_LOGS * 2 {
            sort_rows(&mut rows);
            rows.truncate(MAX_LOGS);
            limited = true;
        }
    }
    sort_rows(&mut rows);
    if rows.len() > MAX_LOGS {
        rows.truncate(MAX_LOGS);
        limited = true;
    }
    Ok(LogListing {
        rows,
        missing: false,
        limited,
    })
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn sort_rows(rows: &mut [LogEntry]) {
    rows.sort_unstable_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.relative.file_name().cmp(&b.relative.file_name()))
    });
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use crate::projects::tests::TestArea;
    use flate2::{Compression, write::GzEncoder};
    use std::{
        fs::FileTimes,
        time::{Duration, UNIX_EPOCH},
    };

    fn fixture(area: &TestArea) -> (ProjectRepository, LogScope, PathBuf) {
        let repo = area.repo();
        let root = area.dir("server");
        let project = repo.create("Logs").unwrap();
        let project = repo.add_root(&project.id(), "A", &root).unwrap();
        (
            repo,
            LogScope {
                project: project.id(),
                binding: project.roots()[0].binding(),
            },
            root,
        )
    }
    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }
    #[test]
    fn listing_missing_direct_regular_case_and_stable_order() {
        let area = TestArea::new();
        let (repo, scope, root) = fixture(&area);
        let logs = LogsRepository::new(&repo);
        let cancel = AtomicBool::new(false);
        assert!(logs.list(&scope, &cancel).unwrap().missing);
        let dir = root.join("logs");
        fs::create_dir(&dir).unwrap();
        for (name, t) in [
            ("2026-12-24-2.LOG.GZ", 2),
            ("2026-12-24-1.log.gz", 2),
            ("latest.log", 3),
            ("ignore.txt", 4),
        ] {
            let file = File::create(dir.join(name)).unwrap();
            file.set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(t)))
                .unwrap();
        }
        fs::create_dir(dir.join("nested.log")).unwrap();
        fs::write(dir.join("nested.log/inside.log"), "nested").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("latest.log"), dir.join("fake.log")).unwrap();
        #[cfg(windows)]
        let linked =
            std::os::windows::fs::symlink_file(dir.join("latest.log"), dir.join("fake.log"))
                .is_ok();
        let rows = logs.list(&scope, &cancel).unwrap().rows;
        let names: Vec<_> = rows.iter().map(|r| r.name.as_ref()).collect();
        assert_eq!(
            names,
            ["latest.log", "2026-12-24-1.log.gz", "2026-12-24-2.LOG.GZ"]
        );
        assert_eq!(rows[1].date.as_deref(), Some("2026.12.24"));
        assert_eq!(rows[2].sequence.as_deref(), Some("(2)"));
        #[cfg(windows)]
        for row in &rows {
            let file = safe_open::open_rotatable_file(&root, &row.relative).unwrap();
            assert_eq!(
                row.identity,
                Some(LogIdentity(FileStamp::for_file(&file).unwrap()))
            );
        }
        #[cfg(unix)]
        assert_eq!(
            logs.open(scope.clone(), PathBuf::from("logs/fake.log"), None, &cancel)
                .unwrap_err(),
            LogError::Io(io::ErrorKind::InvalidInput)
        );
        #[cfg(windows)]
        if linked {
            assert!(
                logs.open(scope.clone(), "logs/fake.log".into(), None, &cancel)
                    .is_err()
            );
        }
        assert_eq!(
            logs.open(scope, PathBuf::from("logs/../latest.log"), None, &cancel)
                .unwrap_err(),
            LogError::Invalid
        );
    }

    #[test]
    fn read_pages_preserve_utf8_and_reuse_archive_without_resident_copy() {
        let area = TestArea::new();
        let (repo, scope, root) = fixture(&area);
        let dir = root.join("logs");
        fs::create_dir(&dir).unwrap();
        let mut original = "a".repeat(LOG_PAGE_BYTES - 1);
        original.push('🦀');
        original.push_str(&"β".repeat(LOG_PAGE_BYTES));
        let plain = dir.join("latest.log");
        fs::write(&plain, original.as_bytes()).unwrap();
        let archive = dir.join("old.log.gz");
        fs::write(&archive, gzip(original.as_bytes())).unwrap();
        let logs = LogsRepository::new(&repo);
        let cancel = AtomicBool::new(false);
        for relative in ["logs/latest.log", "logs/old.log.gz"] {
            let (handle, mut page) = logs
                .open(scope.clone(), relative.into(), None, &cancel)
                .unwrap();
            let original_handle = handle.clone();
            let mut rebuilt = String::new();
            loop {
                assert!(!page.lossy);
                assert!(page.text.len() <= LOG_PAGE_BYTES);
                rebuilt.push_str(&page.text);
                let Some(next) = page.next else {
                    break;
                };
                page = logs.page(&handle, next, &cancel).unwrap();
            }
            assert_eq!(rebuilt, original);
            let (reused, _) = logs
                .open(scope.clone(), relative.into(), Some(handle), &cancel)
                .unwrap();
            assert!(Arc::ptr_eq(&original_handle, &reused));
        }
        let (handle, _) = logs
            .open(scope.clone(), "logs/latest.log".into(), None, &cancel)
            .unwrap();
        fs::write(&plain, "changed").unwrap();
        assert_eq!(
            logs.page(&handle, 0, &cancel).unwrap_err(),
            LogError::Changed
        );
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            logs.open(scope, "logs/old.log.gz".into(), None, &cancel)
                .unwrap_err(),
            LogError::Cancelled
        );
        assert!(!fs::read_dir(repo.storage_path()).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".log-cache-")
        }));
    }

    #[test]
    fn log_reader_allows_rotation_but_rejects_replaced_snapshot() {
        let area = TestArea::new();
        let (repo, scope, root) = fixture(&area);
        let dir = root.join("logs");
        fs::create_dir(&dir).unwrap();
        let relative = Path::new("logs/latest.log");
        let current = root.join(relative);
        let old = "[08:00:00 INFO]: previous\n";
        let new = "[08:00:00 INFO]: replaced\n";
        assert_eq!(old.len(), new.len());
        fs::write(&current, old).unwrap();
        let logs = LogsRepository::new(&repo);
        let cancel = AtomicBool::new(false);
        let listing = logs.list(&scope, &cancel).unwrap();
        let (viewer, _) = logs
            .open(scope.clone(), relative.into(), None, &cancel)
            .unwrap();
        let held = safe_open::open_rotatable_file(scope.binding.path(), relative).unwrap();
        let mtime = held.metadata().unwrap().modified().unwrap();

        // The logger can rotate while our read handle continues to stream the
        // old file. The same length and mtime of the new file don't bless it.
        fs::rename(&current, dir.join("rotated.log")).unwrap();
        let mut replacement = File::create(&current).unwrap();
        replacement.write_all(new.as_bytes()).unwrap();
        replacement
            .set_times(FileTimes::new().set_modified(mtime))
            .unwrap();
        drop(replacement);
        let mut read = String::new();
        (&held).read_to_string(&mut read).unwrap();
        assert_eq!(read, old);
        assert_eq!(
            logs.page(&viewer, 0, &cancel).unwrap_err(),
            LogError::Changed
        );
        assert_eq!(
            logs.analyze(&scope, &listing.rows[0], &cancel),
            Err(LogError::Changed)
        );
        let search = logs
            .search(&scope, &listing, "replaced".into(), &cancel)
            .unwrap();
        assert_eq!(search.failed, 1);
        assert!(search.hits.is_empty());
        let (_, updated) = logs
            .open(scope, relative.into(), Some(viewer), &cancel)
            .unwrap();
        assert_eq!(updated.text.as_ref(), new);
    }

    #[cfg(windows)]
    #[test]
    fn listing_reads_multiple_native_directory_buffers_without_duplicates() {
        let area = TestArea::new();
        let (repo, scope, root) = fixture(&area);
        let dir = root.join("logs");
        fs::create_dir(&dir).unwrap();
        let suffix = "x".repeat(128);
        let expected = 400;
        for index in 0..expected {
            fs::write(dir.join(format!("{index:04}-{suffix}.log")), b"test log").unwrap();
        }
        let listing = LogsRepository::new(&repo)
            .list(&scope, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(listing.rows.len(), expected);
        assert!(!listing.limited);
        let names = listing
            .rows
            .iter()
            .map(|row| row.name.as_ref())
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(names.len(), expected);
        assert!(listing.rows.iter().all(|row| row.size == 8));
    }

    #[test]
    fn sequential_pages_never_skip_malformed_bytes() {
        let area = TestArea::new();
        let (repo, scope, root) = fixture(&area);
        let dir = root.join("logs");
        fs::create_dir(&dir).unwrap();
        let mut bytes = vec![b'x'; LOG_PAGE_BYTES - 2];
        bytes.extend([0x80; 10]);
        bytes.extend(b"tail");
        fs::write(dir.join("bad.log"), &bytes).unwrap();
        let logs = LogsRepository::new(&repo);
        let cancel = AtomicBool::new(false);
        let (handle, page) = logs
            .open(scope, "logs/bad.log".into(), None, &cancel)
            .unwrap();
        let next = page.next.unwrap();
        let second = logs.page(&handle, next, &cancel).unwrap();
        assert_eq!(second.offset, next);
        assert!(second.lossy);
        assert_eq!(second.total, bytes.len() as u64);
        assert_eq!(second.next, None);
    }

    #[test]
    fn rolling_plain_and_gzip_windows_have_exact_overlap_context_and_changed_guards() {
        use super::super::large_text::{
            LARGE_WINDOW_BYTES, LARGE_WINDOW_KEEP_BYTES, LARGE_WINDOW_LINES,
        };
        let area = TestArea::new();
        let (repo, scope, root) = fixture(&area);
        let dir = root.join("logs");
        fs::create_dir(&dir).unwrap();
        let mut original = "[12:00:00 ERROR]: β🚀\r\n\tat demo.World.run(World.java:12)\n"
            .repeat(800)
            .into_bytes();
        original.extend(vec![b'x'; LARGE_WINDOW_BYTES * 2]);
        original.extend([0xf0, 0x9f, 0x80, b'x']);
        original.extend("🚀\r\ntail".as_bytes());
        fs::write(dir.join("latest.log"), &original).unwrap();
        fs::write(dir.join("old.log.gz"), gzip(&original)).unwrap();
        let logs = LogsRepository::new(&repo);
        let cancel = AtomicBool::new(false);
        let slice = |w: &LogWindow| {
            (w.offset - w.context_start) as usize..(w.end - w.context_start) as usize
        };
        for name in ["logs/latest.log", "logs/old.log.gz"] {
            let (handle, mut window) = logs
                .open_window_hit(scope.clone(), name.into(), None, None, &cancel)
                .unwrap();
            assert_eq!(window.offset, 0);
            assert!(window.seek);
            let original_handle = handle.clone();
            let mut covered = 0;
            loop {
                let content = &window.bytes[slice(&window)];
                assert_eq!(
                    content,
                    &original[window.offset as usize..window.end as usize]
                );
                assert!(
                    content.len() <= LARGE_WINDOW_BYTES
                        && content.iter().filter(|&&b| b == b'\n').count() <= LARGE_WINDOW_LINES
                );
                assert!(window.offset <= covered);
                covered = window.end;
                assert!(window.offset - window.context_start <= LOG_PRECEDING_CONTEXT);
                assert!(
                    window.context_start + window.bytes.len() as u64 - window.end
                        <= LOG_FOLLOWING_CONTEXT
                );
                if window.end == window.total {
                    break;
                }
                let end = window.end;
                // A small anchor-preserving old-edge interval; raw planner
                // aligns boundaries without dropping any malformed byte.
                let keep = end
                    .saturating_sub((LARGE_WINDOW_KEEP_BYTES / 8) as u64)
                    .max(window.offset);
                let next = logs
                    .window(
                        &handle,
                        LargeWindowPosition::Shift {
                            anchor: keep,
                            keep_start: keep,
                            keep_end: end,
                            forward: true,
                        },
                        &cancel,
                    )
                    .unwrap();
                assert!(
                    !next.seek
                        && next.end > end
                        && next.offset <= keep
                        && next.anchor >= next.offset
                );
                window = next;
            }
            assert_eq!(covered, original.len() as u64);
            let eof = logs
                .window(&handle, LargeWindowPosition::Seek(window.total), &cancel)
                .unwrap();
            assert_eq!(eof.anchor, eof.total);
            assert_eq!(eof.end, eof.total);
            let start = eof.offset;
            let end = (start + 32).min(eof.end);
            let back = logs
                .window(
                    &handle,
                    LargeWindowPosition::Shift {
                        anchor: start,
                        keep_start: start,
                        keep_end: end,
                        forward: false,
                    },
                    &cancel,
                )
                .unwrap();
            assert!(back.offset < start && back.end >= end);
            let (reused, _) = logs
                .open_window_hit(scope.clone(), name.into(), Some(handle), None, &cancel)
                .unwrap();
            assert!(Arc::ptr_eq(&original_handle, &reused));
        }
        let (handle, _) = logs
            .open_window_hit(scope.clone(), "logs/latest.log".into(), None, None, &cancel)
            .unwrap();
        fs::write(dir.join("latest.log"), b"changed").unwrap();
        assert_eq!(
            logs.window(&handle, LargeWindowPosition::Seek(0), &cancel)
                .unwrap_err(),
            LogError::Changed
        );
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            logs.open_window_hit(scope, "logs/old.log.gz".into(), None, None, &cancel)
                .unwrap_err(),
            LogError::Cancelled
        );
    }

    #[test]
    fn archive_limits_crc_and_cancellation() {
        let cancel = AtomicBool::new(false);
        let compressed = gzip(b"abcdef");
        let mut output = Vec::new();
        assert_eq!(
            unpack_archive(&compressed[..], &mut output, 6, &cancel),
            Ok(6)
        );
        assert_eq!(output, b"abcdef");
        let mut output = Vec::new();
        assert_eq!(
            unpack_archive(&compressed[..], &mut output, 5, &cancel),
            Err(LogError::Limit)
        );
        let mut bad = compressed;
        let end = bad.len() - 5;
        bad[end] ^= 0xff;
        assert_eq!(
            unpack_archive(&bad[..], Vec::new(), 10, &cancel),
            Err(LogError::Archive)
        );
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            unpack_archive(&bad[..], Vec::new(), 10, &cancel),
            Err(LogError::Cancelled)
        );
    }
}
