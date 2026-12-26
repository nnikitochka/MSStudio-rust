//! Bounded enumeration on a pinned Windows directory handle. Never reopens a
//! pathname or follows entries, including reparse points.
use std::{
    ffi::OsString,
    io,
    mem::{offset_of, size_of},
    os::windows::{ffi::OsStringExt, io::AsRawHandle},
};

use windows_sys::Win32::{
    Foundation::ERROR_NO_MORE_FILES,
    Storage::FileSystem::{
        FILE_ID_EXTD_DIR_INFO, FileIdExtdDirectoryInfo, FileIdExtdDirectoryRestartInfo,
        GetFileInformationByHandleEx,
    },
};

use super::PinnedDir;

pub(crate) struct DirEntry {
    pub(crate) name: OsString,
    pub(crate) attributes: u32,
    pub(crate) size: u64,
    /// NT timestamp: 100 ns units since 1601-01-01 UTC.
    pub(crate) last_write_time: i64,
    pub(crate) change_time: i64,
    pub(crate) file_id: [u8; 16],
}

pub(crate) struct DirEntries {
    directory: PinnedDir,
    buffer: Vec<u64>,
    offset: Option<usize>,
    started: bool,
    finished: bool,
}

impl DirEntries {
    pub(crate) fn new(directory: &PinnedDir) -> Self {
        Self {
            directory: directory.clone(),
            // Native directory entries and their header require 8-byte alignment.
            buffer: vec![0; 64 * 1024 / size_of::<u64>()],
            offset: None,
            started: false,
            finished: false,
        }
    }

    fn next_record(&mut self) -> io::Result<Option<DirEntry>> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        let bytes = size_of::<u64>() * self.buffer.len();
        let header = offset_of!(FILE_ID_EXTD_DIR_INFO, FileName);
        loop {
            let offset = match self.offset {
                Some(offset) => offset,
                None => {
                    self.buffer.fill(0);
                    let class = if self.started {
                        FileIdExtdDirectoryInfo
                    } else {
                        FileIdExtdDirectoryRestartInfo
                    };
                    // SAFETY: the live directory HANDLE and aligned buffer remain valid for the call.
                    let ok = unsafe {
                        GetFileInformationByHandleEx(
                            self.directory.handle().as_raw_handle(),
                            class,
                            self.buffer.as_mut_ptr().cast(),
                            bytes as u32,
                        )
                    };
                    if ok == 0 {
                        let error = io::Error::last_os_error();
                        if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                            return Ok(None);
                        }
                        return Err(error);
                    }
                    self.started = true;
                    0
                }
            };
            if bytes - offset < size_of::<FILE_ID_EXTD_DIR_INFO>() {
                return Err(invalid());
            }
            // SAFETY: offset and full header are inside the initialized native buffer.
            let base = unsafe { self.buffer.as_ptr().cast::<u8>().add(offset) };
            let info = unsafe { base.cast::<FILE_ID_EXTD_DIR_INFO>().read_unaligned() };
            let next = info.NextEntryOffset as usize;
            let available = if next == 0 { bytes - offset } else { next };
            let length = info.FileNameLength as usize;
            if available > bytes - offset
                || available < header
                || length == 0
                || !length.is_multiple_of(2)
                || length > available - header
                || !next.is_multiple_of(size_of::<u64>())
            {
                return Err(invalid());
            }
            // SAFETY: the bounds above cover exactly the UTF-16 byte array, with aligned start.
            let name = OsString::from_wide(unsafe {
                std::slice::from_raw_parts(base.add(header).cast::<u16>(), length / 2)
            });
            self.offset = if next == 0 { None } else { Some(offset + next) };
            if name == "." || name == ".." {
                continue;
            }
            return Ok(Some(DirEntry {
                name,
                attributes: info.FileAttributes,
                size: u64::try_from(info.EndOfFile).map_err(|_| invalid())?,
                last_write_time: info.LastWriteTime,
                change_time: info.ChangeTime,
                file_id: info.FileId.Identifier,
            }));
        }
    }
}

impl Iterator for DirEntries {
    type Item = io::Result<DirEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        match self.next_record() {
            Ok(Some(entry)) => Some(Ok(entry)),
            Ok(None) => {
                self.finished = true;
                None
            }
            Err(error) => {
                self.finished = true;
                Some(Err(error))
            }
        }
    }
}
