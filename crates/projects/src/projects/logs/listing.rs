//! Ограниченный список обычных файлов непосредственно в logs/ (не открывает их содержимое).
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use std::io;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::time::SystemTime;
use std::{
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};

#[cfg(any(target_os = "linux", windows))]
use super::{FileStamp, LogIdentity};
use super::{LogEntry, LogError, LogListing, MAX_LOGS, cancelled, log_kind};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::project_files::safe_open;

const MAX_ENTRIES: usize = 32768;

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

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn list_regular(root: &Path, cancel: &AtomicBool) -> Result<LogListing, LogError> {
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
pub(super) fn list_regular(root: &Path, cancel: &AtomicBool) -> Result<LogListing, LogError> {
    use crate::project_files::safe_open::windows::{
        PinnedDir, entries::DirEntries, file_identity, valid_name,
    };
    use crate::projects::artifact_stamp::windows_file_time;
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
