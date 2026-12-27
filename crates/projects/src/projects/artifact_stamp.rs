//! Штамп открытого обычного файла, а не только его имени.
use std::{fs::File, io, time::UNIX_EPOCH};

#[derive(Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileStamp {
    size: u64,
    modified_seconds: u64,
    modified_nanos: u32,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    changed_seconds: i64,
    #[cfg(unix)]
    changed_nanos: i64,
    #[cfg(windows)]
    volume: u64,
    #[cfg(windows)]
    file_id: [u8; 16],
    #[cfg(windows)]
    changed: i64,
}

impl FileStamp {
    pub fn for_file(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        let modified = metadata
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(windows)]
        let identity = crate::project_files::safe_open::windows::file_identity(file)?;
        #[cfg(windows)]
        let changed = windows_change_time(file)?;
        Ok(Self {
            size: metadata.len(),
            modified_seconds: modified.as_secs(),
            modified_nanos: modified.subsec_nanos(),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(unix)]
            changed_seconds: metadata.ctime(),
            #[cfg(unix)]
            changed_nanos: metadata.ctime_nsec(),
            #[cfg(windows)]
            volume: identity.volume,
            #[cfg(windows)]
            file_id: identity.id,
            #[cfg(windows)]
            changed,
        })
    }

    /// Metadata-only identity for a native Linux directory listing. Matches
    /// the opened file stamp without opening unrelated entries.
    #[cfg(target_os = "linux")]
    pub(super) fn for_stat(stat: &rustix::fs::Stat) -> Option<Self> {
        Some(Self {
            size: u64::try_from(stat.st_size).ok()?,
            modified_seconds: u64::try_from(stat.st_mtime).ok()?,
            modified_nanos: u32::try_from(stat.st_mtime_nsec).ok()?,
            device: stat.st_dev,
            inode: stat.st_ino,
            changed_seconds: stat.st_ctime,
            changed_nanos: i64::try_from(stat.st_ctime_nsec).ok()?,
        })
    }

    #[cfg(windows)]
    pub(super) fn for_directory_entry(
        entry: &crate::project_files::safe_open::windows::entries::DirEntry,
        volume: u64,
    ) -> Option<Self> {
        let modified = windows_file_time(entry.last_write_time)?
            .duration_since(UNIX_EPOCH)
            .ok()?;
        Some(Self {
            size: entry.size,
            modified_seconds: modified.as_secs(),
            modified_nanos: modified.subsec_nanos(),
            volume,
            file_id: entry.file_id,
            changed: entry.change_time,
        })
    }

    pub fn len(&self) -> u64 {
        self.size
    }
}

#[cfg(windows)]
fn windows_change_time(file: &File) -> io::Result<i64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
    };
    let mut info = FILE_BASIC_INFO::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&mut info as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.ChangeTime)
}

#[cfg(windows)]
pub(super) fn windows_file_time(ticks: i64) -> Option<std::time::SystemTime> {
    let ticks = ticks.checked_sub(116_444_736_000_000_000)?;
    let abs = ticks.unsigned_abs();
    let duration = std::time::Duration::new(abs / 10_000_000, ((abs % 10_000_000) * 100) as u32);
    if ticks < 0 {
        UNIX_EPOCH.checked_sub(duration)
    } else {
        UNIX_EPOCH.checked_add(duration)
    }
}
