//! Windows: проверяем каждый компонент, держим цепочку каталогов открытой
//! без FILE_SHARE_DELETE, открываем конечный объект без reparse.
pub(crate) use crate::project_files::file_identity::windows::{
    IdentityWithLinks as FileIdentity, for_file as file_identity,
};
use std::{
    ffi::OsStr,
    fs::{File, OpenOptions},
    io,
    mem::{offset_of, size_of},
    os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Component, Path, PathBuf, Prefix},
    sync::Arc,
};

use windows_sys::Win32::Storage::FileSystem::{
    FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK, FileDispositionInfo,
    GetFileType, SetFileInformationByHandle,
};

use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_CREATE, FILE_DELETE_ON_CLOSE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE,
            FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION,
            FILE_SYNCHRONOUS_IO_NONALERT, FILE_WRITE_THROUGH, FileRenameInformation,
            FileRenameInformationEx, NtCreateFile, NtSetInformationFile,
        },
    },
    Win32::{
        Foundation::{
            GENERIC_EXECUTE, GENERIC_READ, GENERIC_WRITE, HANDLE, OBJ_CASE_INSENSITIVE,
            RtlNtStatusToDosError, UNICODE_STRING,
        },
        Security::SECURITY_DESCRIPTOR,
        Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_WRITE_THROUGH,
            FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
            SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

use super::is_indirect;

pub(crate) mod entries;

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidInput)
}

/// Обычные компоненты Win32, без отдельных потоков (ADS), устройств
/// DOS и неоднозначных имён, нормализуемых Win32.
pub(crate) fn valid_name(name: &OsStr) -> bool {
    let mut last = None;
    for c in name.encode_wide() {
        if c < 32
            || matches!(
                c,
                0x5c | 0x2f | 0x3a | 0x2a | 0x3f | 0x22 | 0x3c | 0x3e | 0x7c
            )
        {
            return false;
        }
        last = Some(c);
    }
    if matches!(last, None | Some(0x2e | 0x20)) {
        return false;
    }
    let text = name.to_string_lossy();
    let stem = text.split('.').next().unwrap_or("").trim_end();
    !["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
        && !stem.get(..3).is_some_and(|prefix| {
            (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
                && matches!(
                    &stem[3..],
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
        })
}

#[derive(Clone)]
pub(crate) struct PinnedDir {
    path: PathBuf,
    ancestors: Vec<Arc<File>>,
    share: u32,
}

impl PinnedDir {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        Self::open_with_share(path, FILE_SHARE_READ | FILE_SHARE_WRITE)
    }

    /// CreateProcessW использует абсолютный путь, а не HANDLE; держим
    /// более строгую блокировку только на коротком интервале запуска.
    pub(crate) fn open_for_spawn(path: &Path) -> io::Result<Self> {
        Self::open_with_share(path, FILE_SHARE_READ)
    }

    fn open_with_share(path: &Path, share: u32) -> io::Result<Self> {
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
        let file = open_directory(&path, share)?;
        let mut result = Self {
            path,
            ancestors: vec![Arc::new(file)],
            share,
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
        self.child_with(name, FILE_OPEN, std::ptr::null())
    }

    pub(crate) fn create_child(&self, name: &OsStr) -> io::Result<Self> {
        self.child_with(name, FILE_CREATE, std::ptr::null())
    }

    /// Новый только пользовательский каталог: не наследует общий доступ
    /// к записи от выбранного тома. Содержимое наследует закрытый DACL.
    pub(crate) fn create_private_child(&self, name: &OsStr) -> io::Result<Self> {
        use windows_sys::Win32::{
            Foundation::LocalFree,
            Security::Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
        };
        struct Descriptor(*mut std::ffi::c_void);
        impl Drop for Descriptor {
            fn drop(&mut self) {
                // SAFETY: память выделена ConvertStringSecurityDescriptorToSecurityDescriptorW.
                unsafe { LocalFree(self.0) };
            }
        }
        let sddl: Vec<u16> = "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut descriptor = Descriptor(std::ptr::null_mut());
        // SAFETY: SDDL с NUL, действительный выходной указатель.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor.0,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: descriptor владеет действительным DACL до возврата.
        unsafe { self.create_child_with_security(name, descriptor.0.cast()) }
    }

    /// SAFETY: descriptor должен указывать на валидный security descriptor
    /// в течение вызова. ACL применяется атомарно при создании.
    pub(crate) unsafe fn create_child_with_security(
        &self,
        name: &OsStr,
        descriptor: *const SECURITY_DESCRIPTOR,
    ) -> io::Result<Self> {
        self.child_with(name, FILE_CREATE, descriptor)
    }

    fn child_with(
        &self,
        name: &OsStr,
        disposition: u32,
        security: *const SECURITY_DESCRIPTOR,
    ) -> io::Result<Self> {
        let file = self.open_relative(
            name,
            FILE_GENERIC_READ,
            self.share,
            disposition,
            FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
            security,
        )?;
        let meta = file.metadata()?;
        if !meta.is_dir() || is_indirect(&meta) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let mut ancestors = self.ancestors.clone();
        ancestors.push(Arc::new(file));
        Ok(Self {
            path: self.path.join(name),
            ancestors,
            share: self.share,
        })
    }

    fn open_relative(
        &self,
        name: &OsStr,
        access: u32,
        share: u32,
        disposition: u32,
        options: u32,
        security: *const SECURITY_DESCRIPTOR,
    ) -> io::Result<File> {
        if !valid_name(name) {
            return Err(invalid());
        }
        let mut wide: Vec<u16> = name.encode_wide().collect();
        let bytes = u16::try_from(wide.len() * 2).map_err(|_| invalid())?;
        let name_ref = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: wide.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: self.handle().as_raw_handle(),
            ObjectName: &name_ref,
            Attributes: OBJ_CASE_INSENSITIVE,
            SecurityDescriptor: security,
            ..Default::default()
        };
        let mut handle: HANDLE = std::ptr::null_mut();
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: буферы и родительский HANDLE живы весь вызов. FILE_CREATE
        // создаёт объект и возвращает его HANDLE одной операцией.
        let result = unsafe {
            NtCreateFile(
                &mut handle,
                access | SYNCHRONIZE,
                &attributes,
                &mut status,
                std::ptr::null(),
                FILE_ATTRIBUTE_NORMAL,
                share,
                disposition,
                options | FILE_OPEN_REPARSE_POINT,
                std::ptr::null(),
                0,
            )
        };
        if result < 0 {
            return Err(io::Error::from_raw_os_error(
                unsafe { RtlNtStatusToDosError(result) } as i32,
            ));
        }
        // SAFETY: успешный NtCreateFile передаёт принадлежность HANDLE вызывающему.
        Ok(unsafe { File::from_raw_handle(handle) })
    }

    pub(crate) fn contains_identity(&self, identity: &FileIdentity) -> io::Result<bool> {
        for dir in &self.ancestors {
            let current = file_identity(dir)?;
            if current.volume == identity.volume && current.id == identity.id {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn handle(&self) -> &File {
        self.ancestors
            .last()
            .expect("pinned directory always has a handle")
    }

    pub(crate) fn open_file(&self, name: &OsStr, options: &mut FileOptions) -> io::Result<File> {
        self.open_file_flags(name, options, 0)
    }

    pub(crate) fn open_file_flags(
        &self,
        name: &OsStr,
        options: &mut FileOptions,
        flags: u32,
    ) -> io::Result<File> {
        self.open_entry_flags(name, options, flags, false)
    }

    pub(crate) fn open_entry(
        &self,
        name: &OsStr,
        options: &mut FileOptions,
        is_directory: bool,
    ) -> io::Result<File> {
        self.open_entry_flags(name, options, 0, is_directory)
    }

    fn open_entry_flags(
        &self,
        name: &OsStr,
        options: &mut FileOptions,
        flags: u32,
        is_directory: bool,
    ) -> io::Result<File> {
        if flags & !(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_WRITE_THROUGH) != 0 {
            return Err(invalid());
        }
        let mut access = options.access.unwrap_or(
            (if options.read { GENERIC_READ } else { 0 })
                | (if options.write { GENERIC_WRITE } else { 0 }),
        );
        for (generic, specific) in [
            (GENERIC_READ, FILE_GENERIC_READ),
            (GENERIC_WRITE, FILE_GENERIC_WRITE),
            (GENERIC_EXECUTE, FILE_GENERIC_EXECUTE),
        ] {
            if access & generic != 0 {
                access = (access & !generic) | specific;
            }
        }
        let mut native = if is_directory {
            FILE_DIRECTORY_FILE
        } else {
            FILE_NON_DIRECTORY_FILE
        };
        if flags & FILE_FLAG_DELETE_ON_CLOSE != 0 {
            native |= FILE_DELETE_ON_CLOSE;
            access |= DELETE;
        }
        if flags & FILE_FLAG_WRITE_THROUGH != 0 {
            native |= FILE_WRITE_THROUGH;
        }
        let disposition = if options.create_new {
            FILE_CREATE
        } else {
            FILE_OPEN
        };
        let file = self.open_relative(
            name,
            access | FILE_READ_ATTRIBUTES,
            options.share,
            disposition,
            native | FILE_SYNCHRONOUS_IO_NONALERT,
            std::ptr::null(),
        )?;
        let meta = file.metadata()?;
        // SAFETY: File владеет действительным HANDLE.
        if (if is_directory {
            !meta.is_dir()
        } else {
            !meta.is_file()
        }) || is_indirect(&meta)
            || unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK
        {
            return Err(invalid());
        }
        Ok(file)
    }
}

/// Узкий набор параметров без truncate/overwrite: публикация только через
/// проверенный временный файл. NtCreateFile всегда получает родительский HANDLE.
pub(crate) struct FileOptions {
    access: Option<u32>,
    read: bool,
    write: bool,
    create_new: bool,
    share: u32,
}

impl FileOptions {
    pub(crate) fn new() -> Self {
        Self {
            access: None,
            read: false,
            write: false,
            create_new: false,
            share: FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        }
    }
    pub(crate) fn read(&mut self, value: bool) -> &mut Self {
        self.read = value;
        self
    }
    pub(crate) fn write(&mut self, value: bool) -> &mut Self {
        self.write = value;
        self
    }
    pub(crate) fn create_new(&mut self, value: bool) -> &mut Self {
        self.create_new = value;
        self
    }
    pub(crate) fn share_mode(&mut self, value: u32) -> &mut Self {
        self.share = value;
        self
    }
    pub(crate) fn access_mode(&mut self, value: u32) -> &mut Self {
        self.access = Some(value);
        self
    }
}

fn open_directory(path: &Path, share: u32) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(share)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_dir() || is_indirect(&meta) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(file)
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
    let wide: Vec<u16> = name.encode_wide().collect();
    let bytes = wide.len().checked_mul(2).ok_or_else(invalid)?;
    let len = (offset_of!(FILE_RENAME_INFORMATION, FileName) + bytes)
        .max(size_of::<FILE_RENAME_INFORMATION>());
    let len32 = u32::try_from(len).map_err(|_| invalid())?;
    // FILE_RENAME_INFO имеет выравнивание HANDLE; Vec<usize> обеспечивает его.
    let mut words = vec![0usize; len.div_ceil(size_of::<usize>())];
    let ptr = words.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    // SAFETY: буфер выделен с нужным выравниванием, размером и живёт до конца вызова.
    let mut status = IO_STATUS_BLOCK::default();
    let result = unsafe {
        (*ptr).Anonymous.Flags = if replace { 0x1 | 0x2 } else { 0 };
        (*ptr).RootDirectory = dest.handle().as_raw_handle();
        (*ptr).FileNameLength = bytes as u32;
        std::ptr::copy_nonoverlapping(
            wide.as_ptr(),
            std::ptr::addr_of_mut!((*ptr).FileName).cast(),
            wide.len(),
        );
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut status,
            ptr.cast(),
            len32,
            if replace {
                FileRenameInformationEx
            } else {
                FileRenameInformation
            },
        )
    };
    if result < 0 {
        Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::{Read, Write},
        sync::atomic::{AtomicU64, Ordering},
    };
    use windows_sys::Win32::{
        Foundation::GENERIC_READ,
        Storage::FileSystem::{DELETE, FILE_SHARE_DELETE},
    };

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            loop {
                let path = std::env::temp_dir().join(format!(
                    "msstudio-winfs-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("fixture: {e}"),
                }
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn rejects_dos_devices_and_alternate_streams() {
        for name in [
            "", ".", "..", "NUL.txt", "COM1", "LPT3.txt", "COM¹", "a:stream", "a\\b", "a/b", "a.",
            "a ", "a?", "conin$",
        ] {
            assert!(!valid_name(OsStr::new(name)), "{name}");
        }
        assert!(valid_name(OsStr::new("настройки сервера.yml")));
    }

    #[test]
    fn directory_is_pinned_and_child_creation_is_exclusive() {
        let fixture = Fixture::new();
        let root = PinnedDir::open(&fixture.0).unwrap();
        let child = root.create_child(OsStr::new("plugins")).unwrap();
        assert!(root.create_child(OsStr::new("plugins")).is_err());
        assert!(
            child
                .contains_identity(&file_identity(root.handle()).unwrap())
                .unwrap()
        );
        assert!(fs::rename(child.path(), root.path().join("moved")).is_err());
        let target = child.path().join("server.yml");
        fs::write(&target, b"abc").unwrap();
        let file = child
            .open_file(OsStr::new("server.yml"), FileOptions::new().read(true))
            .unwrap();
        assert_eq!(file_identity(&file).unwrap().links, 1);
        assert!(
            child
                .open_file(OsStr::new("server.yml:ads"), FileOptions::new().read(true))
                .is_err()
        );
    }

    #[test]
    fn rename_no_overwrite_and_replace_keep_original_open_handle() {
        let fixture = Fixture::new();
        let dir = PinnedDir::open(&fixture.0).unwrap();
        fs::write(dir.path().join("dest"), b"old").unwrap();
        let mut old = dir
            .open_file(
                OsStr::new("dest"),
                FileOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE),
            )
            .unwrap();
        let mut staged = dir
            .open_file(
                OsStr::new("staged"),
                FileOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .access_mode(GENERIC_READ | 0x40000000 | DELETE)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE),
            )
            .unwrap();
        staged.write_all(b"new").unwrap();
        staged.sync_all().unwrap();
        assert!(rename_file(&staged, &dir, OsStr::new("dest"), false).is_err());
        assert_eq!(fs::read(dir.path().join("dest")).unwrap(), b"old");
        rename_file(&staged, &dir, OsStr::new("dest"), true).unwrap();
        let mut old_bytes = Vec::new();
        old.read_to_end(&mut old_bytes).unwrap();
        assert_eq!(old_bytes, b"old");
        drop(staged);
        assert_eq!(fs::read(dir.path().join("dest")).unwrap(), b"new");
        let cleanup = dir
            .open_file(
                OsStr::new("dest"),
                FileOptions::new()
                    .access_mode(DELETE | GENERIC_READ)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE),
            )
            .unwrap();
        remove_file(&cleanup).unwrap();
        drop(cleanup);
        assert!(!dir.path().join("dest").exists());
    }
}
