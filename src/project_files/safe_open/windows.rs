//! Windows: проверяем каждый компонент, держим цепочку каталогов открытой
//! без FILE_SHARE_DELETE/WRITE, открываем конечный объект без reparse.
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io,
    mem::{offset_of, size_of},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
    sync::Arc,
};

use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_RENAME_INFO, FILE_SHARE_READ, FILE_TYPE_DISK,
    FileDispositionInfo, FileIdInfo, FileRenameInfo, FileRenameInfoEx, GetFileInformationByHandle,
    GetFileInformationByHandleEx, GetFileType, SetFileInformationByHandle,
};

use super::is_indirect;

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidInput)
}

/// Обычные компоненты Win32, без отдельных потоков (ADS), устройств
/// DOS и неоднозначных имён, нормализуемых Win32.
pub(crate) fn valid_name(name: &OsStr) -> bool {
    let wide: Vec<u16> = name.encode_wide().collect();
    if wide.is_empty()
        || wide
            .last()
            .is_some_and(|&c| c == b'.' as u16 || c == b' ' as u16)
        || wide.iter().any(|&c| {
            c < 32
                || [b'\\', b'/', b':', b'*', b'?', b'"', b'<', b'>', b'|'].contains(&(c as u8))
                    && c < 128
        })
    {
        return false;
    }
    let stem = name
        .to_string_lossy()
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|tail| {
            matches!(
                tail,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

#[derive(Clone)]
pub(crate) struct PinnedDir {
    path: PathBuf,
    ancestors: Vec<Arc<File>>,
}

impl PinnedDir {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        // Приложение не выполняет изменяющие операции над UNC и device paths.
        let absolute = std::path::absolute(path)?;
        let mut parts = absolute.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            return Err(invalid());
        };
        let drive = match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter,
            _ => return Err(invalid()),
        };
        if parts.next() != Some(Component::RootDir) {
            return Err(invalid());
        }
        let path = PathBuf::from(format!(r"\\?\{}:\", char::from(drive)));
        let file = open_directory(&path)?;
        let mut result = Self {
            path,
            ancestors: vec![Arc::new(file)],
        };
        for part in parts {
            let Component::Normal(name) = part else {
                return Err(invalid());
            };
            result = result.child(name)?;
        }
        Ok(result)
    }

    pub(crate) fn child(&self, name: &OsStr) -> io::Result<Self> {
        if !valid_name(name) {
            return Err(invalid());
        }
        let path = self.path.join(name);
        let file = open_directory(&path)?;
        let mut ancestors = self.ancestors.clone();
        ancestors.push(Arc::new(file));
        Ok(Self { path, ancestors })
    }

    pub(crate) fn create_child(&self, name: &OsStr) -> io::Result<Self> {
        if !valid_name(name) {
            return Err(invalid());
        }
        fs::create_dir(self.path.join(name))?;
        self.child(name)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn handle(&self) -> &File {
        self.ancestors
            .last()
            .expect("pinned directory always has a handle")
    }

    pub(crate) fn open_file(&self, name: &OsStr, options: &mut OpenOptions) -> io::Result<File> {
        self.open_file_flags(name, options, 0)
    }

    pub(crate) fn open_file_flags(
        &self,
        name: &OsStr,
        options: &mut OpenOptions,
        flags: u32,
    ) -> io::Result<File> {
        if !valid_name(name) {
            return Err(invalid());
        }
        let file = options
            .custom_flags(flags | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path.join(name))?;
        let meta = file.metadata()?;
        // SAFETY: File владеет действительным HANDLE.
        if !meta.is_file()
            || is_indirect(&meta)
            || unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK
        {
            return Err(invalid());
        }
        Ok(file)
    }
}

fn open_directory(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_dir() || is_indirect(&meta) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(file)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FileIdentity {
    pub(crate) volume: u64,
    pub(crate) id: [u8; 16],
    pub(crate) links: u32,
}

pub(crate) fn file_identity(file: &File) -> io::Result<FileIdentity> {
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
    Ok(FileIdentity {
        volume: identity.VolumeSerialNumber,
        id: identity.FileId.Identifier,
        links: info.nNumberOfLinks,
    })
}

/// Переименование именно открытой записи. Для замены вызывающий код
/// обязан заранее проверить/удерживать исходную версию назначения.
pub(crate) fn rename_file(
    file: &File,
    dest: &PinnedDir,
    name: &OsStr,
    replace: bool,
) -> io::Result<()> {
    if !valid_name(name) {
        return Err(invalid());
    }
    let target = dest.path().join(name);
    let wide: Vec<u16> = target.as_os_str().encode_wide().collect();
    let bytes = wide.len().checked_mul(2).ok_or_else(invalid)?;
    let len = (offset_of!(FILE_RENAME_INFO, FileName) + bytes).max(size_of::<FILE_RENAME_INFO>());
    let len32 = u32::try_from(len).map_err(|_| invalid())?;
    // FILE_RENAME_INFO имеет выравнивание HANDLE; Vec<usize> обеспечивает его.
    let mut words = vec![0usize; len.div_ceil(size_of::<usize>())];
    let ptr = words.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: буфер выделен с нужным выравниванием, размером и живёт до конца вызова.
    let ok = unsafe {
        (*ptr).Anonymous.Flags = if replace { 0x1 | 0x2 } else { 0 };
        (*ptr).RootDirectory = std::ptr::null_mut();
        (*ptr).FileNameLength = bytes as u32;
        std::ptr::copy_nonoverlapping(
            wide.as_ptr(),
            std::ptr::addr_of_mut!((*ptr).FileName).cast(),
            wide.len(),
        );
        SetFileInformationByHandle(
            file.as_raw_handle(),
            if replace {
                FileRenameInfoEx
            } else {
                FileRenameInfo
            },
            ptr.cast(),
            len32,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Удаляет только открытую временную запись после закрытия handle.
pub(crate) fn remove_file(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: валидный HANDLE и буфер требуемой структуры.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
