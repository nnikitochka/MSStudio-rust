//! Полный Windows ID и количество ссылок из уже открытого HANDLE.
use std::{fs::File, io, mem::size_of, os::windows::io::AsRawHandle};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ID_INFO, FileIdInfo, GetFileInformationByHandle,
    GetFileInformationByHandleEx,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct IdentityWithLinks {
    pub(crate) volume: u64,
    pub(crate) id: [u8; 16],
    pub(crate) links: u32,
}

pub(crate) fn for_file(file: &File) -> io::Result<IdentityWithLinks> {
    let mut identity = FILE_ID_INFO::default();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: обе структуры имеют точные размеры, HANDLE валиден.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut identity as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
        || unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(IdentityWithLinks {
        volume: identity.VolumeSerialNumber,
        id: identity.FileId.Identifier,
        links: info.nNumberOfLinks,
    })
}
