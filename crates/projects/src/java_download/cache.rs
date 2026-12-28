//! Ограниченный кэш исходных официальных JSON. Каждое чтение вновь проходит
//! доменный парсер, а SHA-256 обнаруживает порчу локальной записи, не подписывает её.
use crate::{local_metadata, project_files::safe_open};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAGIC: &[u8; 8] = b"MSJCAT01";
const HEADER_BYTES: usize = MAGIC.len() + 8 + 4 + 32;
const LOCK: &str = "catalog.lock";
const MAX_JRE_ENTRIES: usize = 8;
pub(super) const FRESH: Duration = Duration::from_secs(24 * 60 * 60);
pub(super) const NEGATIVE: Duration = Duration::from_secs(60 * 60);
pub(super) const MAX_STALE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Key {
    Jdk,
    JreFeatures,
    Jre(u32),
}

impl Key {
    fn filename(self) -> Option<String> {
        match self {
            Self::Jdk => Some("jetbrains-feed.cache".into()),
            Self::JreFeatures => Some("adoptium-features.cache".into()),
            Self::Jre(feature) if (1..=99).contains(&feature) => {
                Some(format!("adoptium-jre-{feature}.cache"))
            }
            Self::Jre(_) => None,
        }
    }
}

pub(super) struct Cached {
    pub payload: Vec<u8>,
    pub age: Duration,
}

pub(super) struct Cache {
    base: Option<PathBuf>,
    platform: String,
}

impl Cache {
    pub(super) fn new(os: &str, arch: &str) -> Self {
        Self::at(crate::user_paths::data_local_dir(), os, arch)
    }

    pub(super) fn at(base: Option<PathBuf>, os: &str, arch: &str) -> Self {
        Self {
            base,
            platform: format!("{os}-{arch}"),
        }
    }

    fn directory(&self, create: bool) -> io::Result<CacheDirectory> {
        let base = self.base.as_ref().ok_or(io::ErrorKind::NotFound)?;
        if create {
            fs::create_dir_all(base)?;
        }
        let current = safe_open::resolve_root(base)?;
        open_directory(
            &current,
            ["msstudio", "java-catalog-v1", self.platform.as_str()],
            create,
        )
    }

    fn identity(&self, filename: &str) -> String {
        format!("{}:{filename}", self.platform)
    }

    pub(super) fn read(&self, key: Key, max: u64, now: SystemTime) -> Option<Cached> {
        let directory = self.directory(false).ok()?;
        let name = key.filename()?;
        let _lock = local_metadata::try_cache_lock(directory.path(), LOCK, false).ok()??;
        let bytes = local_metadata::read_bytes_checked(
            directory.path(),
            &name,
            max + HEADER_BYTES as u64,
            verify_private_file,
        )
        .ok()??;
        decode(bytes, &self.identity(&name), max, now)
    }

    pub(super) fn write(&self, key: Key, payload: &[u8], max: u64, now: SystemTime) {
        let Some(name) = key.filename() else {
            return;
        };
        let Some(bytes) = encode(payload, &self.identity(&name), max, now) else {
            return;
        };
        let Ok(directory) = self.directory(true) else {
            return;
        };
        let Ok(Some(_lock)) = local_metadata::try_cache_lock(directory.path(), LOCK, true) else {
            return;
        };
        // Повреждённую обычную запись можно заменить; не трогаем чужие
        // каталоги, FIFO или ссылки с совпавшим именем.
        match fs::symlink_metadata(directory.path().join(&name)) {
            Ok(meta) if !meta.is_file() || safe_open::is_indirect(&meta) => return,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return,
        }
        if matches!(key, Key::Jre(_)) && evict_jre(directory.path(), &name).is_err() {
            return;
        }
        let _ = local_metadata::atomic_write(directory.path(), &name, &bytes);
    }
}

// Для Windows существующий PinnedDir удерживает цепочку без переименования.
// Для Unix каталог принадлежит текущему UID и не допускает чужой записи.
struct CacheDirectory {
    path: PathBuf,
    #[cfg(windows)]
    _pin: safe_open::windows::PinnedDir,
}

impl CacheDirectory {
    fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn unix_private(meta: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_directory(base: &Path, parts: [&str; 3], create: bool) -> io::Result<CacheDirectory> {
    use std::os::unix::fs::DirBuilderExt;
    let mut current = base.to_owned();
    unix_private(&fs::symlink_metadata(&current)?)?;
    for part in parts {
        let next = current.join(part);
        if create {
            match fs::DirBuilder::new().mode(0o700).create(&next) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        current = safe_open::resolve_root(&next)?;
        unix_private(&fs::symlink_metadata(&current)?)?;
    }
    Ok(CacheDirectory { path: current })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn verify_private_file(file: &fs::File) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    unix_private(&meta)?;
    if meta.nlink() != 1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

#[cfg(windows)]
fn open_directory(base: &Path, parts: [&str; 3], create: bool) -> io::Result<CacheDirectory> {
    use safe_open::{windows::PinnedDir, windows_permissions::private_permissions};
    use std::ffi::OsStr;
    let mut current = PinnedDir::open(base)?;
    private_permissions(current.handle())?;
    for part in parts {
        let part = OsStr::new(part);
        current = match current.child(part) {
            Ok(child) => child,
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                match current.create_private_child(part) {
                    Ok(child) => child,
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        current.child(part)?
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        private_permissions(current.handle())?;
    }
    Ok(CacheDirectory {
        path: current.path().to_owned(),
        _pin: current,
    })
}

#[cfg(windows)]
fn verify_private_file(file: &fs::File) -> io::Result<()> {
    if safe_open::windows::file_identity(file)?.links != 1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    safe_open::windows_permissions::private_permissions(file)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn open_directory(_: &Path, _: [&str; 3], _: bool) -> io::Result<CacheDirectory> {
    Err(io::ErrorKind::Unsupported.into())
}
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn verify_private_file(_: &fs::File) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn digest(identity: &str, timestamp: &[u8; 8], payload: &[u8]) -> [u8; 32] {
    let mut sha = Sha256::new();
    sha.update(MAGIC);
    sha.update(identity.as_bytes());
    sha.update(timestamp);
    sha.update(payload);
    sha.finalize().into()
}

fn encode(payload: &[u8], identity: &str, max: u64, now: SystemTime) -> Option<Vec<u8>> {
    if payload.len() as u64 > max {
        return None;
    }
    let length = u32::try_from(payload.len()).ok()?.to_le_bytes();
    let timestamp = now.duration_since(UNIX_EPOCH).ok()?.as_secs().to_le_bytes();
    let hash = digest(identity, &timestamp, payload);
    let mut bytes = Vec::with_capacity(HEADER_BYTES + payload.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&timestamp);
    bytes.extend_from_slice(&length);
    bytes.extend_from_slice(&hash);
    bytes.extend_from_slice(payload);
    Some(bytes)
}

fn decode(mut bytes: Vec<u8>, identity: &str, max: u64, now: SystemTime) -> Option<Cached> {
    if bytes.get(..MAGIC.len())? != MAGIC {
        return None;
    }
    let timestamp: [u8; 8] = bytes.get(8..16)?.try_into().ok()?;
    let len = u32::from_le_bytes(bytes.get(16..20)?.try_into().ok()?) as usize;
    let hash = bytes.get(20..HEADER_BYTES)?;
    let payload = bytes.get(HEADER_BYTES..)?;
    if len != payload.len() || len as u64 > max || hash != digest(identity, &timestamp, payload) {
        return None;
    }
    let time = UNIX_EPOCH.checked_add(Duration::from_secs(u64::from_le_bytes(timestamp)))?;
    let age = now.duration_since(time).ok()?;
    if age > MAX_STALE {
        return None;
    }
    bytes.drain(..HEADER_BYTES);
    Some(Cached {
        payload: bytes,
        age,
    })
}

fn evict_jre(directory: &Path, target: &str) -> io::Result<()> {
    let mut entries = Vec::new();
    // Ограниченный известный набор имён, не обходим пользовательские каталоги.
    for feature in 1..=99 {
        let name = Key::Jre(feature).filename().unwrap();
        if name == target {
            continue;
        }
        let path = directory.join(name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && !safe_open::is_indirect(&metadata) => metadata,
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        entries.push((metadata.modified().unwrap_or(UNIX_EPOCH), path));
    }
    entries.sort_unstable_by_key(|(stamp, _)| *stamp);
    let excess = (entries.len() + 1).saturating_sub(MAX_JRE_ENTRIES);
    for (_, path) in entries.into_iter().take(excess) {
        fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
