//! Общие операции с небольшими файлами метаданных самого приложения.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::project_files::safe_open;

pub(crate) mod private_cache;

fn private_file_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options
}

fn open_lock(directory: &Path, lock_name: &str, create: bool) -> io::Result<File> {
    let path = directory.join(lock_name);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if safe_open::is_indirect(&metadata) || !metadata.is_file() => {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(_) => {}
        Err(error) if create && error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let lock = private_file_options()
        .read(true)
        .write(create)
        .create(create)
        .open(path)?;
    let metadata = lock.metadata()?;
    if !metadata.is_file() || safe_open::is_indirect(&metadata) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(lock)
}

/// Чтение отсутствующего хранилища не создаёт ничего на диске.
pub(crate) fn read_lock(
    directory: &Path,
    lock_name: &str,
    file_name: &str,
) -> io::Result<Option<File>> {
    // Windows возвращает PATH_NOT_FOUND и для попытки открыть дочернее
    // имя обычного файла. Не считать повреждённое хранилище пустым.
    #[cfg(windows)]
    match fs::symlink_metadata(directory) {
        Ok(meta) if !meta.is_dir() || safe_open::is_indirect(&meta) => {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let lock = match open_lock(directory, lock_name, false) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match fs::symlink_metadata(directory.join(file_name)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
                Ok(_) => {}
            }
            // Первое сохранение могло завершиться после попытки открыть lock.
            open_lock(directory, lock_name, false).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    io::Error::from(io::ErrorKind::InvalidData)
                } else {
                    error
                }
            })?
        }
        Err(error) => return Err(error),
    };
    lock.lock_shared()?;
    Ok(Some(lock))
}

pub(crate) fn write_lock(directory: &Path, lock_name: &str) -> io::Result<File> {
    fs::create_dir_all(directory)?;
    let lock = open_lock(directory, lock_name, true)?;
    lock.lock()?;
    Ok(lock)
}

/// Best-effort cache lock. Unlike catalog writes, derived caches are allowed
/// to miss when a second process is busy; interactive work must not wait.
pub(crate) fn try_cache_lock(
    directory: &Path,
    lock_name: &str,
    write: bool,
) -> io::Result<Option<File>> {
    if write {
        fs::create_dir_all(directory)?;
    }
    let lock = match open_lock(directory, lock_name, write) {
        Ok(lock) => lock,
        Err(error) if !write && error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if write {
        lock.try_lock().map_err(io::Error::other)?;
    } else {
        lock.try_lock_shared().map_err(io::Error::other)?;
    }
    Ok(Some(lock))
}

pub(crate) fn read_bytes(
    directory: &Path,
    file_name: &str,
    max_bytes: u64,
) -> io::Result<Option<Vec<u8>>> {
    read_bytes_checked(directory, file_name, max_bytes, |_| Ok(()))
}

/// Дополнительная проверка контракта конкретного хранилища на том же
/// открытом обычном файле, который будет прочитан, без повторного lookup.
pub(crate) fn read_bytes_checked(
    directory: &Path,
    file_name: &str,
    max_bytes: u64,
    check: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<Option<Vec<u8>>> {
    let storage = match fs::canonicalize(directory) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    read_bytes_registered(&storage, file_name, max_bytes, check)
}

/// Уже подтверждённый каталог: не разрешаем его повторно через symlink.
/// Ограниченный reader остаётся единым для метаданных профиля и пакетов.
pub(crate) fn read_bytes_registered(
    storage: &Path,
    file_name: &str,
    max_bytes: u64,
    check: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<Option<Vec<u8>>> {
    let file = match safe_open::open_regular_file(storage, Path::new(file_name)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Err(error) => return Err(error),
    };
    check(&file)?;
    if file.metadata()?.len() > max_bytes {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    Ok(Some(bytes))
}

pub(crate) fn encode_json<T: Serialize>(value: &T, max_bytes: usize) -> io::Result<Vec<u8>> {
    struct BoundedBuffer {
        bytes: Vec<u8>,
        max_bytes: usize,
    }

    impl Write for BoundedBuffer {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if data.len() > self.max_bytes - self.bytes.len() {
                return Err(io::Error::from(io::ErrorKind::FileTooLarge));
            }
            self.bytes.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut buffer = BoundedBuffer {
        bytes: Vec::new(),
        max_bytes,
    };
    serde_json::to_writer_pretty(&mut buffer, value).map_err(|error| {
        io::Error::from(error.io_error_kind().unwrap_or(io::ErrorKind::InvalidData))
    })?;
    Ok(buffer.bytes)
}

pub(crate) fn atomic_write(directory: &Path, file_name: &str, bytes: &[u8]) -> io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = loop {
        let temp = directory.join(format!(
            ".metadata-{}-{}.tmp",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed),
        ));
        match private_file_options()
            .write(true)
            .create_new(true)
            .open(&temp)
        {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // Временный файл целиком записан в том же каталоге, что и основной.
        fs::rename(&temp, directory.join(file_name))
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
