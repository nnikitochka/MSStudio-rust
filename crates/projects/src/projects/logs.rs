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
pub(crate) use duration_cache::{
    CACHE_FILE as DURATION_CACHE_FILE, LOCK_FILE as DURATION_CACHE_LOCK,
    MAX_BYTES as DURATION_CACHE_LIMIT,
};
mod listing;
mod search;
pub use super::directory_watch::WatchScope as LogScope;
pub use duration::{DURATION_BATCH, LogAnalysis, LogAnalysisResult, LogSeverityCounts};
pub use search::{LogHit, LogSearchResult, MAX_QUERY_CHARS};

pub const MAX_LOGS: usize = 4096;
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
        let listing = listing::list_regular(scope.binding.path(), cancel)?;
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

#[cfg(all(test, any(unix, windows)))]
mod tests;
