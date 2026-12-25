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

    pub fn len(&self) -> u64 {
        self.size
    }
}
