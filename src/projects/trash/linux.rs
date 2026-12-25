//! Подмножество Freedesktop Trash: XDG home или личная .Trash-$uid на
//! том же mount. Перенос имени через NOREPLACE, никогда copy+unlink.
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Write},
    os::unix::{ffi::OsStrExt, fs::FileExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use rustix::{
    fd::{AsFd, OwnedFd},
    fs::{self, AtFlags, FileType, Mode, OFlags, RenameFlags, Statx, StatxFlags},
    io::Errno,
};

use super::{DeleteFailure, PhysicalEntry, PhysicalFile, Project, ProjectError, TrashRepository};
use crate::project_files::safe_open::{OPEN_DIRECTORY, open_registered_root, valid_relative_path};

const MASK: StatxFlags = StatxFlags::BASIC_STATS.union(StatxFlags::MNT_ID);
const NOFOLLOW: AtFlags = AtFlags::SYMLINK_NOFOLLOW;
const PRIVATE_DIR: Mode = Mode::RUSR.union(Mode::WUSR).union(Mode::XUSR);
const PRIVATE_FILE: Mode = Mode::RUSR.union(Mode::WUSR);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Identity {
    device: (u32, u32),
    inode: u64,
    mount: u64,
}

impl Identity {
    fn physical(self) -> PhysicalFile {
        PhysicalFile {
            device: self.device,
            inode: self.inode,
        }
    }
    fn of(stat: &Statx) -> Self {
        Self {
            device: (stat.stx_dev_major, stat.stx_dev_minor),
            inode: stat.stx_ino,
            mount: stat.stx_mnt_id,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Revision {
    identity: Identity,
    mode: u16,
    uid: u32,
    gid: u32,
    links: u32,
    size: u64,
    modified: (i64, u32),
    changed: (i64, u32),
}

impl Revision {
    fn of(stat: &Statx) -> Self {
        Self {
            identity: Identity::of(stat),
            mode: stat.stx_mode,
            uid: stat.stx_uid,
            gid: stat.stx_gid,
            links: stat.stx_nlink,
            size: stat.stx_size,
            modified: (stat.stx_mtime.tv_sec, stat.stx_mtime.tv_nsec),
            changed: (stat.stx_ctime.tv_sec, stat.stx_ctime.tv_nsec),
        }
    }
    fn matches_after_move(self, current: Self) -> bool {
        Self {
            changed: current.changed,
            ..self
        } == current
    }
}

#[derive(Debug, Eq, PartialEq)]
struct SourceStamp {
    parent: Identity,
    file: Revision,
}

/// Дескрипторы живут до кнопки подтверждения/отмены. Они не удерживают
/// блокировку, но не дают ОС повторно выдать тот же inode другого файла.
#[derive(Debug)]
pub(in crate::projects) struct FileStamp {
    stamp: SourceStamp,
    parent_guard: OwnedFd,
    file_guard: OwnedFd,
}
impl PartialEq for FileStamp {
    fn eq(&self, other: &Self) -> bool {
        self.stamp == other.stamp
    }
}
impl Eq for FileStamp {}

impl FileStamp {
    pub(in crate::projects) fn physical(&self) -> PhysicalEntry {
        PhysicalEntry {
            file: self.stamp.file.identity.physical(),
            parent: self.stamp.parent.physical(),
        }
    }
}

pub(in crate::projects) fn physical_entry(
    root: &Path,
    relative: &Path,
) -> Result<PhysicalEntry, ProjectError> {
    if !valid_relative_path(relative) {
        return Err(ProjectError::DeleteInvalidFile);
    }
    let parent = open_registered_root(
        &root.join(relative.parent().ok_or(ProjectError::DeleteInvalidFile)?),
    )?;
    let name = relative
        .file_name()
        .ok_or(ProjectError::DeleteInvalidFile)?;
    let fd = fs::openat(
        &parent,
        name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    let info = fd_stat(&fd)?;
    if FileType::from_raw_mode(info.stx_mode.into()) != FileType::RegularFile
        || Identity::of(&info) != Identity::of(&named_stat(&parent, name)?)
    {
        return Err(ProjectError::DeleteInvalidFile);
    }
    Ok(PhysicalEntry {
        file: Identity::of(&info).physical(),
        parent: identity(&parent)?.physical(),
    })
}

fn stat(fd: impl AsFd, name: &OsStr, flags: AtFlags) -> io::Result<Statx> {
    let info = fs::statx(fd, name, flags, MASK)?;
    if !StatxFlags::from_bits_retain(info.stx_mask).contains(MASK) {
        return Err(io::Error::from(io::ErrorKind::Unsupported));
    }
    Ok(info)
}
fn fd_stat(fd: impl AsFd) -> io::Result<Statx> {
    stat(fd, OsStr::new(""), AtFlags::EMPTY_PATH | NOFOLLOW)
}
fn named_stat(fd: &OwnedFd, name: &OsStr) -> io::Result<Statx> {
    stat(fd, name, NOFOLLOW)
}
fn identity(fd: &OwnedFd) -> io::Result<Identity> {
    fd_stat(fd).map(|s| Identity::of(&s))
}
fn revision(fd: &OwnedFd, name: &OsStr) -> io::Result<Revision> {
    named_stat(fd, name).map(|s| Revision::of(&s))
}

struct Source<'a> {
    parent: OwnedFd,
    name: &'a OsStr,
    file: OwnedFd,
    stamp: SourceStamp,
    path: PathBuf,
}

impl<'a> Source<'a> {
    fn open(root: &Path, relative: &'a Path) -> Result<Self, ProjectError> {
        if !valid_relative_path(relative) {
            return Err(ProjectError::DeleteInvalidFile);
        }
        let parent_path = root.join(relative.parent().ok_or(ProjectError::DeleteInvalidFile)?);
        let parent =
            open_registered_root(&parent_path).map_err(|_| ProjectError::DeleteInvalidFile)?;
        let name = relative
            .file_name()
            .ok_or(ProjectError::DeleteInvalidFile)?;
        let before = named_stat(&parent, name).map_err(|_| ProjectError::DeleteInvalidFile)?;
        if FileType::from_raw_mode(before.stx_mode.into()) != FileType::RegularFile
            || before.stx_nlink != 1
        {
            return Err(ProjectError::DeleteInvalidFile);
        }
        // O_PATH удерживает именно этот inode, не читает контент и не
        // запускает/не блокирует FIFO при подмене между stat и open.
        let file = fs::openat(
            &parent,
            name,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| ProjectError::DeleteInvalidFile)?;
        let parent_identity =
            identity(&parent).map_err(|_| ProjectError::DeleteTrashUnavailable)?;
        let file_revision =
            Revision::of(&fd_stat(&file).map_err(|_| ProjectError::DeleteInvalidFile)?);
        if file_revision != Revision::of(&before)
            || file_revision.identity.mount != parent_identity.mount
        {
            return Err(ProjectError::DeleteChanged);
        }
        Ok(Self {
            parent,
            name,
            file,
            stamp: SourceStamp {
                parent: parent_identity,
                file: file_revision,
            },
            path: root.join(relative),
        })
    }

    fn parent_current(&self) -> bool {
        self.path
            .parent()
            .and_then(|path| open_registered_root(path).ok())
            .and_then(|dir| identity(&dir).ok())
            == Some(self.stamp.parent)
    }

    fn unchanged(&self) -> bool {
        self.parent_current()
            && fd_stat(&self.file).ok().map(|s| Revision::of(&s)) == Some(self.stamp.file)
            && revision(&self.parent, self.name).ok() == Some(self.stamp.file)
    }
}

struct Location {
    base: OwnedFd,
    base_path: PathBuf,
    name: OsString,
    path: PathBuf,
    original: PathBuf,
    mount: u64,
    // В home-корзине существующие 0755 files/info допустимы только
    // за проверенной приватной границей; другие пользователи не проходят.
    base_private: bool,
    volume: bool,
}

fn private(info: &Statx) -> bool {
    info.stx_uid == rustix::process::geteuid().as_raw() && info.stx_mode & 0o077 == 0
}
fn owned_unmodifiable_by_others(info: &Statx) -> bool {
    info.stx_uid == rustix::process::geteuid().as_raw() && info.stx_mode & 0o022 == 0
}

fn locate(
    repo: &TrashRepository,
    source: &Source<'_>,
    project: &Project,
) -> Result<Location, ProjectError> {
    let mount = source.stamp.parent.mount;
    let data =
        open_registered_root(&repo.data_home).map_err(|_| ProjectError::DeleteTrashUnavailable)?;
    let info = fd_stat(&data).map_err(|_| ProjectError::DeleteTrashUnavailable)?;
    if !owned_unmodifiable_by_others(&info) {
        return Err(ProjectError::DeleteTrashUnavailable);
    }
    let (base, base_path, name, original, base_private, volume) =
        if Identity::of(&info).mount == mount {
            (
                data,
                repo.data_home.clone(),
                OsString::from("Trash"),
                source.path.clone(),
                private(&info),
                false,
            )
        } else {
            if !repo.volume_trash {
                return Err(ProjectError::DeleteTrashUnavailable);
            }
            // Не угадываем точку монтирования по st_dev: bind mounts имеют
            // тот же device. При обходе фактических nofollow fd сравниваем MNT_ID.
            let parent = source
                .path
                .parent()
                .ok_or(ProjectError::DeleteTrashUnavailable)?;
            let mut top = None;
            for path in parent.ancestors() {
                let fd =
                    open_registered_root(path).map_err(|_| ProjectError::DeleteTrashUnavailable)?;
                if identity(&fd)
                    .map_err(|_| ProjectError::DeleteTrashUnavailable)?
                    .mount
                    != mount
                {
                    break;
                }
                top = Some((fd, path.to_path_buf()));
            }
            let (fd, top) = top.ok_or(ProjectError::DeleteTrashUnavailable)?;
            let relative = source
                .path
                .strip_prefix(&top)
                .map_err(|_| ProjectError::DeleteTrashUnavailable)?
                .to_path_buf();
            if !valid_relative_path(&relative) {
                return Err(ProjectError::DeleteTrashUnavailable);
            }
            (
                fd,
                top,
                OsString::from(format!(".Trash-{}", rustix::process::geteuid().as_raw())),
                relative,
                false,
                true,
            )
        };
    let path = base_path.join(&name);
    if project
        .roots()
        .iter()
        .any(|root| path.starts_with(root.path()) || root.path().starts_with(&path))
    {
        return Err(ProjectError::DeleteTrashUnavailable);
    }
    Ok(Location {
        base,
        base_path,
        name,
        path,
        original,
        mount,
        base_private,
        volume,
    })
}

fn trash_error(_: Errno) -> ProjectError {
    ProjectError::DeleteTrashUnavailable
}
fn open_dir(
    parent: &OwnedFd,
    name: &OsStr,
    mount: u64,
    private_required: bool,
    create: bool,
) -> Result<Option<OwnedFd>, ProjectError> {
    let fd = match fs::openat(parent, name, OPEN_DIRECTORY, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) if !create => return Ok(None),
        Err(Errno::NOENT) => {
            match fs::mkdirat(parent, name, PRIVATE_DIR) {
                Ok(()) => fs::fsync(parent).map_err(trash_error)?,
                Err(Errno::EXIST) => {}
                Err(error) => return Err(trash_error(error)),
            }
            fs::openat(parent, name, OPEN_DIRECTORY, Mode::empty()).map_err(trash_error)?
        }
        Err(error) => return Err(trash_error(error)),
    };
    let info = fd_stat(&fd).map_err(|_| ProjectError::DeleteTrashUnavailable)?;
    if Identity::of(&info).mount != mount
        || !owned_unmodifiable_by_others(&info)
        || (private_required && !private(&info))
    {
        return Err(ProjectError::DeleteTrashUnavailable);
    }
    Ok(Some(fd))
}

struct TrashDirs {
    files: OwnedFd,
    info: OwnedFd,
    path: PathBuf,
    base_identity: Identity,
    trash_identity: Identity,
}

impl Location {
    fn open(&self, create: bool) -> Result<Option<TrashDirs>, ProjectError> {
        let Some(trash) = open_dir(
            &self.base,
            &self.name,
            self.mount,
            self.volume || !self.base_private,
            create,
        )?
        else {
            return Ok(None);
        };
        let files = open_dir(&trash, OsStr::new("files"), self.mount, false, create)?;
        let info = open_dir(&trash, OsStr::new("info"), self.mount, false, create)?;
        let (Some(files), Some(info)) = (files, info) else {
            return Ok(None);
        };
        let base_identity =
            identity(&self.base).map_err(|_| ProjectError::DeleteTrashUnavailable)?;
        let trash_identity = identity(&trash).map_err(|_| ProjectError::DeleteTrashUnavailable)?;
        Ok(Some(TrashDirs {
            files,
            info,
            path: self.path.clone(),
            base_identity,
            trash_identity,
        }))
    }
}

impl TrashDirs {
    fn current(&self, location: &Location) -> bool {
        let Ok(base) = open_registered_root(&location.base_path) else {
            return false;
        };
        let Ok(base_stat) = fd_stat(&base) else {
            return false;
        };
        if Identity::of(&base_stat) != self.base_identity
            || (!location.volume
                && (!owned_unmodifiable_by_others(&base_stat)
                    || (location.base_private && !private(&base_stat))))
        {
            return false;
        }
        let Ok(Some(trash)) = open_dir(
            &base,
            &location.name,
            location.mount,
            location.volume || !location.base_private,
            false,
        ) else {
            return false;
        };
        if identity(&trash).ok() != Some(self.trash_identity) {
            return false;
        }
        [
            (OsStr::new("files"), &self.files),
            (OsStr::new("info"), &self.info),
        ]
        .into_iter()
        .all(|(name, fd)| {
            identity(fd).is_ok_and(|expected| {
                open_dir(&trash, name, location.mount, false, false)
                    .ok()
                    .flatten()
                    .and_then(|dir| identity(&dir).ok())
                    == Some(expected)
            })
        })
    }
}

pub(super) fn prepare(
    repo: &TrashRepository,
    root: &Path,
    relative: &Path,
    project: &Project,
) -> Result<FileStamp, ProjectError> {
    let source = Source::open(root, relative)?;
    // Проверка без создания корзины и метаданных до согласия пользователя.
    locate(repo, &source, project)?.open(false)?;
    Ok(FileStamp {
        stamp: source.stamp,
        parent_guard: source.parent,
        file_guard: source.file,
    })
}

fn encoded_path(path: &Path) -> String {
    let mut encoded = String::new();
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    encoded
}

fn deletion_date() -> Result<String, ProjectError> {
    // Freedesktop требует локальное календарное время, не UTC. Не запускаем
    // date: fork временно наследовал бы advisory lock файлов других workers.
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ProjectError::DeleteTrashUnavailable)?
        .as_secs();
    let seconds =
        libc::time_t::try_from(seconds).map_err(|_| ProjectError::DeleteTrashUnavailable)?;
    let mut time = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: указатель на time_t жив до возврата функции, выходной буфер
    // обладает размером/выравниванием tm. localtime_r заполняет его только
    // при успехе и не использует разделяемый глобальный tm.
    let local = unsafe { libc::localtime_r(&seconds, time.as_mut_ptr()) };
    if local.is_null() {
        return Err(ProjectError::DeleteTrashUnavailable);
    }
    // SAFETY: ненулевой результат localtime_r подтверждает заполненный tm.
    let time = unsafe { time.assume_init() };
    let year = time
        .tm_year
        .checked_add(1900)
        .ok_or(ProjectError::DeleteTrashUnavailable)?;
    if !(0..=9999).contains(&year)
        || !(0..12).contains(&time.tm_mon)
        || !(1..=31).contains(&time.tm_mday)
        || !(0..24).contains(&time.tm_hour)
        || !(0..60).contains(&time.tm_min)
        || !(0..=60).contains(&time.tm_sec)
    {
        return Err(ProjectError::DeleteTrashUnavailable);
    }
    Ok(format!(
        "{year:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        time.tm_mon + 1,
        time.tm_mday,
        time.tm_hour,
        time.tm_min,
        time.tm_sec
    ))
}

struct Reservation<'a> {
    dir: &'a OwnedFd,
    name: OsString,
    file: File,
    identity: Identity,
    sealed: Option<Revision>,
    content: Vec<u8>,
    keep: bool,
}

impl Reservation<'_> {
    fn owns(&self) -> bool {
        named_stat(self.dir, &self.name).is_ok_and(|s| Identity::of(&s) == self.identity)
    }
    fn current(&self) -> bool {
        let Some(sealed) = self.sealed else {
            return false;
        };
        let same_revision = || {
            fd_stat(&self.file).ok().map(|s| Revision::of(&s)) == Some(sealed)
                && revision(self.dir, &self.name).ok() == Some(sealed)
        };
        if !same_revision() {
            return false;
        }
        let mut bytes = vec![0; self.content.len()];
        self.file.read_exact_at(&mut bytes, 0).is_ok() && bytes == self.content && same_revision()
    }
}
impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        // Только созданная нами запись info; содержимое files никогда не
        // удаляется здесь, даже при неудаче rollback.
        if !self.keep && self.owns() && (self.sealed.is_none() || self.current()) {
            let _ = fs::unlinkat(self.dir, &self.name, AtFlags::empty());
            let _ = fs::fsync(self.dir);
        }
    }
}

fn reserve<'a>(
    dirs: &'a TrashDirs,
    original: &Path,
    date: &str,
) -> Result<(OsString, Reservation<'a>), ProjectError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ProjectError::DeleteTrashUnavailable)?
        .as_nanos();
    let content = format!(
        "[Trash Info]\nPath={}\nDeletionDate={date}\n",
        encoded_path(original)
    );
    for _ in 0..64 {
        let name = OsString::from(format!(
            "msstudio-{}-{now:x}-{:x}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match named_stat(&dirs.files, &name) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => continue,
            Err(_) => return Err(ProjectError::DeleteTrashUnavailable),
        }
        let mut info_name = name.clone();
        info_name.push(".trashinfo");
        let fd = match fs::openat(
            &dirs.info,
            &info_name,
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            PRIVATE_FILE,
        ) {
            Ok(fd) => fd,
            Err(Errno::EXIST) => continue,
            Err(error) => return Err(trash_error(error)),
        };
        let identity = identity(&fd).map_err(|_| ProjectError::DeleteTrashUnavailable)?;
        let mut reservation = Reservation {
            dir: &dirs.info,
            name: info_name,
            file: File::from(fd),
            identity,
            sealed: None,
            content: content.as_bytes().to_vec(),
            keep: false,
        };
        fs::fchmod(&reservation.file, PRIVATE_FILE).map_err(trash_error)?;
        reservation
            .file
            .write_all(content.as_bytes())
            .map_err(|_| ProjectError::DeleteTrashUnavailable)?;
        reservation
            .file
            .sync_all()
            .map_err(|_| ProjectError::DeleteTrashUnavailable)?;
        let sealed = Revision::of(
            &fd_stat(&reservation.file).map_err(|_| ProjectError::DeleteTrashUnavailable)?,
        );
        if sealed.identity != identity
            || sealed.size != content.len() as u64
            || sealed.mode & 0o777 != 0o600
            || sealed.uid != rustix::process::geteuid().as_raw()
            || sealed.links != 1
        {
            return Err(ProjectError::DeleteTrashUnavailable);
        }
        reservation.sealed = Some(sealed);
        if !reservation.current() {
            return Err(ProjectError::DeleteTrashUnavailable);
        }
        fs::fsync(&dirs.info).map_err(trash_error)?;
        return Ok((name, reservation));
    }
    Err(ProjectError::DeleteTrashUnavailable)
}

pub(super) fn move_file(
    repo: &TrashRepository,
    root: &Path,
    relative: &Path,
    expected: &FileStamp,
    project: &Project,
) -> Result<(), DeleteFailure> {
    move_checked(
        repo,
        root,
        relative,
        expected,
        project,
        |from, name, to, dest| fs::renameat_with(from, name, to, dest, RenameFlags::NOREPLACE),
    )
}

fn move_checked(
    repo: &TrashRepository,
    root: &Path,
    relative: &Path,
    expected: &FileStamp,
    project: &Project,
    rename: impl FnOnce(&OwnedFd, &OsStr, &OwnedFd, &OsStr) -> rustix::io::Result<()>,
) -> Result<(), DeleteFailure> {
    let source = Source::open(root, relative).map_err(|error| {
        if error == ProjectError::DeleteInvalidFile {
            ProjectError::DeleteChanged
        } else {
            error
        }
    })?;
    if source.stamp != expected.stamp
        || identity(&expected.parent_guard).ok() != Some(expected.stamp.parent)
        || fd_stat(&expected.file_guard).ok().map(|s| Revision::of(&s)) != Some(expected.stamp.file)
    {
        return Err(ProjectError::DeleteChanged.into());
    }
    let location = locate(repo, &source, project)?;
    let date = deletion_date()?;
    let dirs = location
        .open(true)?
        .ok_or(ProjectError::DeleteTrashUnavailable)?;
    let (name, mut reservation) = reserve(&dirs, &location.original, &date)?;
    if !source.unchanged() || !dirs.current(&location) || !reservation.current() {
        return Err(ProjectError::DeleteChanged.into());
    }
    // Все последующие пути адресованы проверенными файловыми дескрипторами.
    // NOREPLACE не уничтожает ни одну уже существующую запись. Согласие не
    // включает новый inode, даже если его подставили в последнюю наносекунду.
    reservation.keep = true;
    let destination = dirs.path.join("files").join(&name);
    if let Err(error) = rename(&source.parent, source.name, &dirs.files, &name) {
        // Ошибка rename на сетевой/FUSE ФС не доказывает, что операция
        // не состоялась. Убираем собственную info только при доказанном
        // сохранении исходной записи и отсутствии назначения.
        if source.unchanged()
            && dirs.current(&location)
            && reservation.current()
            && named_stat(&dirs.files, &name).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            reservation.keep = false;
            return Err(trash_error(error).into());
        }
        return Err(DeleteFailure::Uncertain {
            trash_path: destination,
        });
    }
    let moved = revision(&dirs.files, &name).ok();
    let verified = moved.is_some_and(|moved| {
        expected.stamp.file.matches_after_move(moved)
            && fd_stat(&source.file).is_ok_and(|s| Revision::of(&s) == moved)
    }) && source.parent_current()
        && dirs.current(&location)
        && reservation.current();
    if !verified {
        // Если гонка всё-таки изменила имя, возвращаем только ту запись,
        // которую наблюдали после rename, и только в свободное исходное имя.
        // При невозможности вернуть сохраняем обе версии (+ .trashinfo).
        if let Some(moved) = moved
            && revision(&dirs.files, &name).ok() == Some(moved)
            && fs::renameat_with(
                &dirs.files,
                &name,
                &source.parent,
                source.name,
                RenameFlags::NOREPLACE,
            )
            .is_ok()
            && revision(&source.parent, source.name)
                .is_ok_and(|restored| moved.matches_after_move(restored))
            && fs::fsync(&source.parent).is_ok()
            && fs::fsync(&dirs.files).is_ok()
        {
            reservation.keep = false;
            return Err(ProjectError::DeleteChanged.into());
        }
        return Err(DeleteFailure::Uncertain {
            trash_path: destination,
        });
    }
    if fs::fsync(&source.parent).is_err()
        || fs::fsync(&dirs.files).is_err()
        || fs::fsync(&dirs.info).is_err()
    {
        return Err(DeleteFailure::Uncertain {
            trash_path: destination,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::tests::TestArea;
    use std::fs as stdfs;

    #[test]
    fn last_moment_substitution_is_rolled_back_without_unlinking_any_file() {
        let area = TestArea::new();
        let root = area.dir("root");
        let data = area.dir("data");
        let repo = area.repo();
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "root", &root).unwrap();
        let trash = TrashRepository::home_only(data.clone());
        let file = root.join("x");
        let original = root.join("original");
        stdfs::write(&file, b"original bytes").unwrap();
        let stamp = prepare(&trash, &root, Path::new("x"), &project).unwrap();
        let result = move_checked(
            &trash,
            &root,
            Path::new("x"),
            &stamp,
            &project,
            |from, name, to, dest| {
                stdfs::rename(&file, &original).unwrap();
                stdfs::write(&file, b"replacement bytes").unwrap();
                fs::renameat_with(from, name, to, dest, RenameFlags::NOREPLACE)
            },
        );
        assert_eq!(
            result,
            Err(DeleteFailure::Refused(ProjectError::DeleteChanged))
        );
        assert_eq!(stdfs::read(&file).unwrap(), b"replacement bytes");
        assert_eq!(stdfs::read(&original).unwrap(), b"original bytes");
        assert_eq!(
            stdfs::read_dir(data.join("Trash/files")).unwrap().count(),
            0
        );
        assert_eq!(stdfs::read_dir(data.join("Trash/info")).unwrap().count(), 0);
    }

    #[test]
    fn ambiguous_rename_error_keeps_data_and_restore_record() {
        let area = TestArea::new();
        let root = area.dir("root");
        let data = area.dir("data");
        let repo = area.repo();
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "root", &root).unwrap();
        let trash = TrashRepository::home_only(data.clone());
        stdfs::write(root.join("x"), b"kept bytes").unwrap();
        let stamp = prepare(&trash, &root, Path::new("x"), &project).unwrap();
        let result = move_checked(
            &trash,
            &root,
            Path::new("x"),
            &stamp,
            &project,
            |from, name, to, dest| {
                fs::renameat_with(from, name, to, dest, RenameFlags::NOREPLACE)?;
                Err(Errno::IO)
            },
        );
        let Err(DeleteFailure::Uncertain { trash_path }) = result else {
            panic!("expected uncertain")
        };
        assert_eq!(stdfs::read(&trash_path).unwrap(), b"kept bytes");
        let mut name = trash_path.file_name().unwrap().to_os_string();
        name.push(".trashinfo");
        assert!(data.join("Trash/info").join(name).is_file());
    }

    #[test]
    fn occupied_rollback_destination_keeps_both_versions_and_restore_record() {
        let area = TestArea::new();
        let root = area.dir("root");
        let data = area.dir("data");
        let repo = area.repo();
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "root", &root).unwrap();
        let trash = TrashRepository::home_only(data.clone());
        let file = root.join("x");
        let original = root.join("original");
        stdfs::write(&file, b"original").unwrap();
        let stamp = prepare(&trash, &root, Path::new("x"), &project).unwrap();
        let result = move_checked(
            &trash,
            &root,
            Path::new("x"),
            &stamp,
            &project,
            |from, name, to, dest| {
                stdfs::rename(&file, &original).unwrap();
                stdfs::write(&file, b"replacement").unwrap();
                fs::renameat_with(from, name, to, dest, RenameFlags::NOREPLACE)?;
                stdfs::write(&file, b"new external file").unwrap();
                Ok(())
            },
        );
        let Err(DeleteFailure::Uncertain { trash_path }) = result else {
            panic!("expected uncertain")
        };
        assert_eq!(stdfs::read(&file).unwrap(), b"new external file");
        assert_eq!(stdfs::read(&original).unwrap(), b"original");
        assert_eq!(stdfs::read(&trash_path).unwrap(), b"replacement");
        let mut name = trash_path.file_name().unwrap().to_os_string();
        name.push(".trashinfo");
        assert!(data.join("Trash/info").join(name).is_file());
    }

    #[test]
    fn occupied_trash_slot_never_overwrites_existing_data() {
        let area = TestArea::new();
        let root = area.dir("root");
        let data = area.dir("data");
        let repo = area.repo();
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "root", &root).unwrap();
        let trash = TrashRepository::home_only(data.clone());
        let file = root.join("x");
        stdfs::write(&file, b"source").unwrap();
        let stamp = prepare(&trash, &root, Path::new("x"), &project).unwrap();
        let result = move_checked(
            &trash,
            &root,
            Path::new("x"),
            &stamp,
            &project,
            |from, name, to, dest| {
                let fd = fs::openat(
                    to,
                    dest,
                    OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW,
                    PRIVATE_FILE,
                )?;
                File::from(fd).write_all(b"existing trash data").unwrap();
                fs::renameat_with(from, name, to, dest, RenameFlags::NOREPLACE)
            },
        );
        let Err(DeleteFailure::Uncertain { trash_path }) = result else {
            panic!("expected uncertain collision")
        };
        assert_eq!(stdfs::read(&file).unwrap(), b"source");
        assert_eq!(stdfs::read(&trash_path).unwrap(), b"existing trash data");
    }

    #[test]
    #[ignore = "requires isolated user/mount namespace, see verification report"]
    fn volume_trash_on_private_tmpfs_uses_relative_path_without_cross_device_copy() {
        use std::process::Command;
        assert_eq!(
            std::env::var("MSSTUDIO_PRIVATE_TEST_MOUNT_NS").as_deref(),
            Ok("1")
        );
        let area = TestArea::new();
        let volume = area.dir("volume");
        assert!(
            Command::new("mount")
                .args(["-t", "tmpfs", "-o", "size=8m,mode=0700", "tmpfs"])
                .arg(&volume)
                .status()
                .unwrap()
                .success()
        );
        struct Mount(PathBuf);
        impl Drop for Mount {
            fn drop(&mut self) {
                assert!(
                    std::process::Command::new("umount")
                        .arg(&self.0)
                        .status()
                        .unwrap()
                        .success()
                );
            }
        }
        let _mount = Mount(volume.clone());
        let root = volume.join("server");
        stdfs::create_dir(&root).unwrap();
        let data = area.dir("data");
        let repo = area.repo();
        let project = repo.create("test").unwrap();
        let project = repo.add_root(&project.id(), "root", &root).unwrap();
        stdfs::write(root.join("x"), b"volume data").unwrap();
        assert_eq!(
            prepare(
                &TrashRepository::home_only(data.clone()),
                &root,
                Path::new("x"),
                &project
            ),
            Err(ProjectError::DeleteTrashUnavailable)
        );
        assert!(root.join("x").is_file());
        let native = TrashRepository {
            data_home: data.clone(),
            volume_trash: true,
        };
        let stamp = prepare(&native, &root, Path::new("x"), &project).unwrap();
        assert!(!data.join("Trash").exists());
        let volume_trash = volume.join(format!(".Trash-{}", rustix::process::geteuid().as_raw()));
        assert!(!volume_trash.exists());
        move_file(&native, &root, Path::new("x"), &stamp, &project).unwrap();
        assert!(!root.join("x").exists() && !data.join("Trash").exists());
        let moved = stdfs::read_dir(volume_trash.join("files"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(stdfs::read(&moved).unwrap(), b"volume data");
        let mut info = moved.file_name().unwrap().to_os_string();
        info.push(".trashinfo");
        assert!(
            stdfs::read_to_string(volume_trash.join("info").join(info))
                .unwrap()
                .starts_with("[Trash Info]\nPath=server/x\nDeletionDate=")
        );
    }
}
