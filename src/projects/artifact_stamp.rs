//! Штамп открытого обычного файла, а не только его имени.
use std::{fs::File, io, path::PathBuf, time::UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::stored_path;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StampedJar {
    #[serde(with = "stored_path")]
    pub relative: PathBuf,
    pub stamp: FileStamp,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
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

    pub fn len(&self) -> u64 {
        self.size
    }

    pub fn valid(&self) -> bool {
        self.modified_nanos < 1_000_000_000 && {
            #[cfg(unix)]
            {
                (0..1_000_000_000).contains(&self.changed_nanos)
            }
            #[cfg(not(unix))]
            {
                true
            }
        }
    }
}
