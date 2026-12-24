//! Дескрипторные операции внутри выбранного корня; без следования ссылкам.
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use rustix::{
    fd::OwnedFd,
    fs::{self, AtFlags, FileType, Mode, OFlags},
    io::Errno,
    process::geteuid,
};

use crate::project_files::safe_open::{OPEN_DIRECTORY, open_registered_root};

use super::{CACHE_DIR, CACHE_FILE, MAX_CACHE_BYTES};

const LOCK: &str = "artifacts.lock";
const FILE_FLAGS: OFlags = OFlags::NOFOLLOW
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);
const FILE_MODE: Mode = Mode::RUSR.union(Mode::WUSR);
const DIR_MODE: Mode = FILE_MODE.union(Mode::XUSR);

pub(super) fn read(root: &Path) -> io::Result<Option<Vec<u8>>> {
    let root_fd = open_registered_root(root)?;
    let Some(directory) = open_cache(&root_fd, false)? else {
        return Ok(None);
    };
    read_at(&directory)
}

pub(super) fn write(root: &Path, expected: Option<&[u8]>, bytes: &[u8]) -> io::Result<()> {
    let root_fd = open_registered_root(root)?;
    let directory = open_cache(&root_fd, true)?.ok_or(Errno::NOENT)?;
    let lock = match regular_at(&directory, LOCK, OFlags::RDWR) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match fs::openat(
                &directory,
                LOCK,
                FILE_FLAGS | OFlags::RDWR | OFlags::CREATE | OFlags::EXCL,
                FILE_MODE,
            ) {
                Ok(fd) => File::from(fd),
                Err(Errno::EXIST) => regular_at(&directory, LOCK, OFlags::RDWR)?,
                Err(error) => return Err(error.into()),
            }
        }
        Err(error) => return Err(error),
    };
    lock.try_lock()
        .map_err(|_| io::Error::from(io::ErrorKind::WouldBlock))?;
    if read_at(&directory)?.as_deref() != expected {
        return Ok(());
    }

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let (name, mut file) = (0..32)
        .find_map(|_| {
            let name = format!(
                ".artifacts-{}-{}.tmp",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed),
            );
            match fs::openat(
                &directory,
                name.as_str(),
                FILE_FLAGS | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
                FILE_MODE,
            ) {
                Ok(fd) => Some(Ok((name, File::from(fd)))),
                Err(Errno::EXIST) => None,
                Err(error) => Some(Err(error)),
            }
        })
        .ok_or(Errno::EXIST)??;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        // Каталог мог быть заменён, пока записывали временный файл.
        let current_root = open_registered_root(root)?;
        check_binding(&current_root, &root_fd)?;
        let current = fs::openat(&root_fd, CACHE_DIR, OPEN_DIRECTORY, Mode::empty())?;
        check_binding(&current, &directory)?;
        // Не заменяем неожиданную ссылку/спецфайл даже в самом кэше.
        if read_at(&directory)?.as_deref() != expected {
            return Ok(());
        }
        fs::renameat(&directory, name.as_str(), &directory, CACHE_FILE)?;
        fs::fsync(&directory)?;
        Ok(())
    })();
    // Только созданный нами временный файл (после успешного rename его нет).
    let _ = fs::unlinkat(&directory, name.as_str(), AtFlags::empty());
    result
}

fn read_at(directory: &OwnedFd) -> io::Result<Option<Vec<u8>>> {
    let file = match regular_at(directory, CACHE_FILE, OFlags::RDONLY) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if file.metadata()?.len() > MAX_CACHE_BYTES as u64 {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    let mut bytes = Vec::new();
    file.take(MAX_CACHE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_CACHE_BYTES {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    Ok(Some(bytes))
}

fn open_cache(root: &OwnedFd, create: bool) -> io::Result<Option<OwnedFd>> {
    let directory = match fs::openat(root, CACHE_DIR, OPEN_DIRECTORY, Mode::empty()) {
        Ok(directory) => directory,
        Err(Errno::NOENT) if create => {
            match fs::mkdirat(root, CACHE_DIR, DIR_MODE) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            fs::openat(root, CACHE_DIR, OPEN_DIRECTORY, Mode::empty())?
        }
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let stat = fs::fstat(&directory)?;
    if stat.st_uid != geteuid().as_raw() || stat.st_mode & 0o022 != 0 {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(Some(directory))
}

fn regular_at(directory: &OwnedFd, name: &str, flags: OFlags) -> io::Result<File> {
    let before = fs::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if !valid_file(&before) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let file = fs::openat(directory, name, flags | FILE_FLAGS, Mode::empty())?;
    let after = fs::fstat(&file)?;
    if !valid_file(&after) || after.st_dev != before.st_dev || after.st_ino != before.st_ino {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(File::from(file))
}

fn valid_file(stat: &fs::Stat) -> bool {
    FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
        && stat.st_uid == geteuid().as_raw()
        && stat.st_mode & 0o022 == 0
        && stat.st_nlink == 1
}

fn check_binding(current: &OwnedFd, previous: &OwnedFd) -> io::Result<()> {
    let current = fs::fstat(current)?;
    let previous = fs::fstat(previous)?;
    if current.st_dev != previous.st_dev || current.st_ino != previous.st_ino {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(())
}
