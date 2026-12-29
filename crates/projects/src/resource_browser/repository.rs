//! Локальный версионный каталог и общий кэш подтверждённых эффектов.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    local_metadata::{
        self,
        private_cache::{CacheDirectory, open_directory, verify_private_file},
    },
    minecraft_resources::{
        manifest::{
            Asset, AssetSelector, Transfer, check_cancel, valid_hash, valid_version, verify_asset,
        },
        policy::{MAX_SOUND_INDEX_ENTRIES, sound_metadata},
    },
    project_files::safe_open,
    user_paths,
};

use super::{
    MAX_DEFINITIONS_BYTES, MAX_EFFECT_BYTES, SOUND_DEFINITIONS, SoundCatalog, SoundError,
    SoundPreview, catalog,
};

pub(crate) const CACHE_LOCK: &str = "sound-cache.lock";
const CACHE_FORMAT: &str = "v1-";
const CATALOG_LIMIT: u64 = 6 * 1024 * 1024;
pub(crate) const CACHE_LIMIT: u64 = 512_000_000;
pub(crate) const CACHE_ENTRIES: usize = 32_000;
const STAGE_PREFIX: &str = ".sound-stage-";
const STAGE_RANDOM_LEN: usize = 12;

mod preload;
mod quota;
pub use preload::{SoundCacheSnapshot, SoundPreloadProgress};
pub(crate) use quota::{PLAN_LOCK, audio_cache_name, metadata_cache_name, staging_name};

#[derive(Clone, Debug)]
pub struct SoundRepository {
    root: PathBuf,
    // Для штатного расположения не разрешаем перенаправление ни одного
    // из каталогов приложения, начиная с системной папки данных.
    data_base: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct Cache {
    version: String,
    definitions: String,
    objects: BTreeMap<String, Asset>,
}

impl Cache {
    fn validate(&self, version: &str, cancel: &AtomicBool) -> Result<(), SoundError> {
        check_cancel(cancel)?;
        if self.version != version || !valid_version(version) {
            return Err(SoundError::Integrity);
        }
        if self.objects.len() > MAX_SOUND_INDEX_ENTRIES
            || self.definitions.len() as u64 > MAX_DEFINITIONS_BYTES
        {
            return Err(SoundError::Limit);
        }
        for (name, asset) in &self.objects {
            check_cancel(cancel)?;
            if !sound_metadata(name) || !valid_hash(&asset.hash) || asset.size == 0 {
                return Err(SoundError::Format);
            }
        }
        let definitions = self
            .objects
            .get(SOUND_DEFINITIONS)
            .ok_or(SoundError::Unsupported)?;
        verify_asset(
            self.definitions.as_bytes(),
            definitions,
            MAX_DEFINITIONS_BYTES,
            cancel,
        )
    }

    fn catalog(
        &self,
        version: &str,
        verified_in_process: bool,
        cancel: &AtomicBool,
    ) -> Result<SoundCatalog, SoundError> {
        self.validate(version, cancel)?;
        let parsed = catalog(
            version,
            &self.definitions,
            &self.objects,
            verified_in_process,
        )?;
        check_cancel(cancel)?;
        Ok(parsed)
    }
}

impl SoundRepository {
    pub fn local() -> Option<Self> {
        let base = user_paths::data_local_dir()?;
        Some(Self::at_data_base(base))
    }

    fn at_data_base(base: PathBuf) -> Self {
        Self {
            root: base.join("msstudio/minecraft-sounds"),
            data_base: Some(base),
        }
    }

    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            data_base: None,
        }
    }

    fn directory(&self, create: bool) -> Result<Option<CacheDirectory>, SoundError> {
        let result = if let Some(base) = &self.data_base {
            // Системный каталог данных разрешается так же, как у Java.
            // Только этот штатный базовый путь может создаваться рекурсивно.
            if create {
                fs::create_dir_all(base).map_err(|_| SoundError::Storage)?;
            }
            safe_open::resolve_root(base)
                .and_then(|base| open_directory(&base, ["msstudio", "minecraft-sounds"], create))
        } else {
            // Явный корень для локальной фикстуры: доверенный существующий
            // родитель и ровно один дочерний компонент, без mkdir предков.
            let base = self.root.parent().ok_or(SoundError::Storage)?;
            let child = self.root.file_name().ok_or(SoundError::Storage)?;
            safe_open::resolve_root(base).and_then(|base| open_directory(&base, [child], create))
        };
        match result {
            Ok(directory) => Ok(Some(directory)),
            Err(error) if !create && error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(SoundError::Storage),
        }
    }

    /// Только локальные метаданные. Отсутствие каталога не создаёт папку.
    pub fn load(
        &self,
        version: &str,
        cancel: &AtomicBool,
    ) -> Result<Option<SoundCatalog>, SoundError> {
        let filename = catalog_filename(version)?;
        check_cancel(cancel)?;
        let Some(directory) = self.directory(false)? else {
            return Ok(None);
        };
        let Some(file) = open_cache_file(directory.path(), &filename)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        if file.metadata().map_err(|_| SoundError::Storage)?.len() > CATALOG_LIMIT {
            return Err(SoundError::Limit);
        }
        file.take(CATALOG_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| SoundError::Storage)?;
        check_cancel(cancel)?;
        if bytes.len() as u64 > CATALOG_LIMIT {
            return Err(SoundError::Limit);
        }
        let cache: Cache = serde_json::from_slice(&bytes).map_err(|_| SoundError::Format)?;
        cache.catalog(version, false, cancel).map(Some)
    }

    /// Явная загрузка только проверенной карты индекса и sounds.json.
    /// Ни одного OGG и клиентского JAR при построении каталога не получаем.
    pub fn refresh(&self, version: &str, cancel: &AtomicBool) -> Result<SoundCatalog, SoundError> {
        let filename = catalog_filename(version)?;
        check_cancel(cancel)?;
        let transfer = Transfer::new(cancel, &|_| {});
        let objects = transfer.assets(version, AssetSelector::SoundMetadata)?;
        let definitions = objects
            .get(SOUND_DEFINITIONS)
            .ok_or(SoundError::Unsupported)?;
        let definitions = String::from_utf8(transfer.asset(definitions, MAX_DEFINITIONS_BYTES)?)
            .map_err(|_| SoundError::Format)?;
        let cache = Cache {
            version: version.to_owned(),
            definitions,
            objects,
        };
        let catalog = cache.catalog(version, true, cancel)?;
        let bytes =
            local_metadata::encode_json(&cache, CATALOG_LIMIT as usize).map_err(|error| {
                if error.kind() == io::ErrorKind::FileTooLarge {
                    SoundError::Limit
                } else {
                    SoundError::Storage
                }
            })?;
        check_cancel(cancel)?;
        let directory = self.directory(true)?.ok_or(SoundError::Storage)?;
        let _lock = lock(directory.path(), cancel)?;
        quota::reserve_single(
            directory.path(),
            &filename,
            bytes.len() as u64,
            None,
            cancel,
        )?;
        check_cancel(cancel)?;
        local_metadata::atomic_write(directory.path(), &filename, &bytes)
            .map_err(|_| SoundError::Storage)?;
        Ok(catalog)
    }

    /// Только локальное проверенное попадание, без сетевого обращения или
    /// ожидания предзагрузки. Возвращаем именно проверенный дескриптор файла.
    pub fn open_cached_preview(
        &self,
        request: &SoundPreview,
        cancel: &AtomicBool,
    ) -> Result<Option<File>, SoundError> {
        let filename = preview_filename(request)?;
        check_cancel(cancel)?;
        let Some(directory) = self.directory(false)? else {
            return Ok(None);
        };
        usable(open_verified(
            directory.path(),
            &filename,
            &request.asset,
            cancel,
        ))
    }

    /// Отсутствующий объект из дискового каталога требует повторного
    /// подтверждения точного события, записи и хэша официальным источником.
    pub fn open_preview(
        &self,
        request: &SoundPreview,
        cancel: &AtomicBool,
    ) -> Result<File, SoundError> {
        self.open_preview_with(
            request,
            cancel,
            |version| self.refresh(version, cancel),
            |asset, out| Transfer::new(cancel, &|_| {}).asset_into(asset, MAX_EFFECT_BYTES, out),
        )
    }

    fn open_preview_with(
        &self,
        request: &SoundPreview,
        cancel: &AtomicBool,
        refresh: impl FnOnce(&str) -> Result<SoundCatalog, SoundError>,
        fetch: impl FnOnce(&Asset, &mut dyn Write) -> Result<(), SoundError>,
    ) -> Result<File, SoundError> {
        if let Some(file) = self.open_cached_preview(request, cancel)? {
            return Ok(file);
        }
        if !request.verified_in_process {
            let current = refresh(&request.version)?;
            if !matches_official(&current, request) {
                return Err(SoundError::Integrity);
            }
        }
        check_cancel(cancel)?;
        let directory = self.directory(true)?.ok_or(SoundError::Storage)?;
        download_one(directory.path(), request, cancel, fetch, None)
    }
}

fn matches_official(catalog: &SoundCatalog, request: &SoundPreview) -> bool {
    catalog.version() == request.version.as_ref()
        && catalog.verified_in_process
        && catalog.event(&request.event).is_some_and(|event| {
            event.variants.iter().any(|variant| {
                variant.id == request.variant && variant.asset.as_ref() == Some(&request.asset)
            })
        })
}

fn catalog_filename(version: &str) -> Result<String, SoundError> {
    if !valid_version(version) {
        return Err(SoundError::InvalidVersion);
    }
    Ok(format!("{CACHE_FORMAT}{version}.json"))
}

fn preview_filename(request: &SoundPreview) -> Result<String, SoundError> {
    if !valid_version(&request.version) || !valid_hash(&request.asset.hash) {
        return Err(SoundError::Integrity);
    }
    if request.asset.size == 0 || request.asset.size > MAX_EFFECT_BYTES {
        return Err(SoundError::Limit);
    }
    Ok(format!("{}.ogg", request.asset.hash))
}

/// Ни DNS, ни скачивание не происходят под этим lock. Короткая
/// отменяемая повторная попытка нужна при почти одновременной публикации.
fn lock(directory: &Path, cancel: &AtomicBool) -> Result<File, SoundError> {
    for _ in 0..100 {
        check_cancel(cancel)?;
        match local_metadata::try_cache_lock(directory, CACHE_LOCK, true) {
            Ok(Some(file)) => {
                verify_private_file(&file).map_err(|_| SoundError::Storage)?;
                return Ok(file);
            }
            Err(error)
                if error.get_ref().is_some_and(|source| {
                    matches!(
                        source.downcast_ref::<fs::TryLockError>(),
                        Some(fs::TryLockError::WouldBlock)
                    )
                }) =>
            {
                thread::sleep(Duration::from_millis(10))
            }
            _ => return Err(SoundError::Storage),
        }
    }
    Err(SoundError::Storage)
}

/// Данные передаются и проверяются во временном файле без общего lock.
/// Для фонового набора место зарезервировано единожды активным планом;
/// обычная одиночная загрузка проверяет квоту при атомарной публикации.
fn download_one(
    directory: &Path,
    request: &SoundPreview,
    cancel: &AtomicBool,
    fetch: impl FnOnce(&Asset, &mut dyn Write) -> Result<(), SoundError>,
    reserved: Option<&quota::Reservation>,
) -> Result<File, SoundError> {
    let filename = preview_filename(request)?;
    check_cancel(cancel)?;
    if let Some(file) = usable(open_verified(directory, &filename, &request.asset, cancel))? {
        return Ok(file);
    }
    let mut temporary = tempfile::Builder::new()
        .prefix(STAGE_PREFIX)
        .rand_bytes(STAGE_RANDOM_LEN)
        .tempfile_in(directory)
        .map_err(|_| SoundError::Storage)?;
    fetch(&request.asset, temporary.as_file_mut())?;
    temporary
        .as_file_mut()
        .flush()
        .map_err(|_| SoundError::Storage)?;
    verify_open(temporary.as_file_mut(), &request.asset, cancel)?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|_| SoundError::Storage)?;
    check_cancel(cancel)?;
    let _lock = lock(directory, cancel)?;
    if let Some(file) = usable(open_verified(directory, &filename, &request.asset, cancel))? {
        return Ok(file);
    }
    match reserved {
        Some(reservation) if reservation.contains(&filename, request.asset.size) => {}
        Some(_) => return Err(SoundError::Integrity),
        None => quota::reserve_single(
            directory,
            &filename,
            request.asset.size,
            temporary.path().file_name().and_then(|name| name.to_str()),
            cancel,
        )?,
    }
    check_cancel(cancel)?;
    temporary
        .persist(directory.join(filename))
        .map_err(|_| SoundError::Storage)
}

fn open_cache_file(directory: &Path, filename: &str) -> Result<Option<File>, SoundError> {
    match safe_open::open_regular_file(directory, Path::new(filename)) {
        Ok(file) => {
            verify_private_file(&file).map_err(|_| SoundError::Storage)?;
            Ok(Some(file))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(SoundError::Storage),
    }
}

fn open_verified(
    directory: &Path,
    filename: &str,
    asset: &Asset,
    cancel: &AtomicBool,
) -> Result<Option<File>, SoundError> {
    let Some(mut file) = open_cache_file(directory, filename)? else {
        return Ok(None);
    };
    verify_open(&mut file, asset, cancel)?;
    Ok(Some(file))
}

fn verify_open(file: &mut File, asset: &Asset, cancel: &AtomicBool) -> Result<(), SoundError> {
    verify_private_file(file).map_err(|_| SoundError::Storage)?;
    file.rewind().map_err(|_| SoundError::Storage)?;
    verify_asset(&mut *file, asset, MAX_EFFECT_BYTES, cancel)?;
    file.rewind().map_err(|_| SoundError::Storage)?;
    let mut magic = [0; 4];
    file.read_exact(&mut magic)
        .map_err(|_| SoundError::Format)?;
    if &magic != b"OggS" {
        return Err(SoundError::Format);
    }
    file.rewind().map_err(|_| SoundError::Storage)
}

fn usable(result: Result<Option<File>, SoundError>) -> Result<Option<File>, SoundError> {
    match result {
        Err(SoundError::Integrity | SoundError::Limit | SoundError::Format) => Ok(None),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha1::{Digest, Sha1};

    const VERSION: &str = "1.21.4";
    const EVENT: &str = "minecraft:block.test.hit";
    const LEAF: &str = "minecraft/sounds/block/test/hit.ogg";
    // Только заголовок и вымышленные байты: это не звук и не реальная запись.
    const SAMPLE: &[u8] = b"OggS\x00\x01synthetic-not-an-audio-payload";

    fn asset(bytes: &[u8]) -> Asset {
        Asset {
            hash: format!("{:x}", Sha1::digest(bytes)),
            size: bytes.len() as u64,
        }
    }

    fn record() -> Cache {
        let definitions = r#"{"block.test.hit":{"sounds":["block/test/hit"]},"music.fake":{"sounds":["music/example"]}}"#.to_owned();
        Cache {
            version: VERSION.to_owned(),
            objects: BTreeMap::from([
                (SOUND_DEFINITIONS.into(), asset(definitions.as_bytes())),
                (LEAF.into(), asset(SAMPLE)),
                (
                    "minecraft/sounds/music/example.ogg".into(),
                    asset(b"synthetic metadata"),
                ),
            ]),
            definitions,
        }
    }

    fn store(repository: &SoundRepository, record: &Cache) -> PathBuf {
        let directory = repository.directory(true).unwrap().unwrap();
        let filename = catalog_filename(VERSION).unwrap();
        let bytes = local_metadata::encode_json(record, CATALOG_LIMIT as usize).unwrap();
        local_metadata::atomic_write(directory.path(), &filename, &bytes).unwrap();
        directory.path().to_owned()
    }

    #[test]
    fn disk_catalog_and_cached_preview_are_lazy_versioned_and_read_offline() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("sounds");
        let repo = SoundRepository::new(root.clone());
        let cancel = AtomicBool::new(false);
        assert!(repo.load(VERSION, &cancel).unwrap().is_none());
        assert!(!root.exists());
        assert_eq!(
            repo.load("../invalid", &cancel).unwrap_err(),
            SoundError::InvalidVersion
        );
        assert!(!root.exists());
        let cache = record();
        let directory = store(&repo, &cache);
        let catalog = repo.load(VERSION, &cancel).unwrap().unwrap();
        assert_eq!(catalog.version(), VERSION);
        let request = catalog.preview(EVENT, 0).unwrap();
        assert!(!request.verified_in_process);
        assert!(catalog.preview("minecraft:music.fake", 0).is_none());
        let name = preview_filename(&request).unwrap();
        local_metadata::atomic_write(&directory, &name, SAMPLE).unwrap();
        let mut opened = repo.open_preview(&request, &cancel).unwrap();
        let mut bytes = Vec::new();
        opened.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, SAMPLE);
        assert!(repo.load("1.21.5", &cancel).unwrap().is_none());
        cancel.store(true, std::sync::atomic::Ordering::Release);
        assert_eq!(
            repo.open_preview(&request, &cancel).unwrap_err(),
            SoundError::Cancelled
        );
    }

    #[test]
    fn corrupt_or_forged_cache_does_not_skip_official_match_on_remote_miss() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = SoundRepository::new(tmp.path().join("sounds"));
        let cancel = AtomicBool::new(false);
        let legitimate = record();
        let current = legitimate.catalog(VERSION, true, &cancel).unwrap();
        let mut forged = record();
        forged.objects.insert(LEAF.into(), asset(b"OggSforged"));
        store(&repo, &forged);
        let request = repo
            .load(VERSION, &cancel)
            .unwrap()
            .unwrap()
            .preview(EVENT, 0)
            .unwrap();
        assert!(!request.verified_in_process);
        assert!(!matches_official(&current, &request));
        let mut fetched = false;
        assert_eq!(
            repo.open_preview_with(
                &request,
                &cancel,
                |_| Ok(current.clone()),
                |_, _| {
                    fetched = true;
                    Err(SoundError::Network)
                }
            )
            .unwrap_err(),
            SoundError::Integrity
        );
        assert!(!fetched);
        assert!(!repo.root.join(preview_filename(&request).unwrap()).exists());
        assert!(matches_official(
            &current,
            &current.preview(EVENT, 0).unwrap()
        ));
        let stale = legitimate.catalog(VERSION, false, &cancel).unwrap();
        assert!(!matches_official(
            &stale,
            &current.preview(EVENT, 0).unwrap()
        ));
        // Изменение лишь текста файла без соответствующей карты не принимается.
        forged.definitions.push(' ');
        store(&repo, &forged);
        assert_eq!(
            repo.load(VERSION, &cancel).unwrap_err(),
            SoundError::Integrity
        );
        let mut different = record();
        different.version = "1.21.5".into();
        store(&repo, &different);
        assert_eq!(
            repo.load(VERSION, &cancel).unwrap_err(),
            SoundError::Integrity
        );
    }

    #[test]
    fn preview_open_rejects_bad_size_digest_and_non_ogg_before_decode() {
        let area = tempfile::tempdir().unwrap();
        let repo = SoundRepository::new(area.path().join("sounds"));
        let directory = repo.directory(true).unwrap().unwrap();
        let expected = asset(SAMPLE);
        let name = format!("{}.ogg", expected.hash);
        let cancel = AtomicBool::new(false);
        local_metadata::atomic_write(directory.path(), &name, b"OggSbad").unwrap();
        assert_eq!(
            open_verified(directory.path(), &name, &expected, &cancel).unwrap_err(),
            SoundError::Integrity
        );
        let invalid = b"not an OGG";
        let invalid_asset = asset(invalid);
        local_metadata::atomic_write(directory.path(), &name, invalid).unwrap();
        assert_eq!(
            open_verified(directory.path(), &name, &invalid_asset, &cancel).unwrap_err(),
            SoundError::Format
        );
        // Ограничение учитывает все существующие записи, не удаляя их.
        assert_eq!(
            quota::reserve_single(directory.path(), "new", CACHE_LIMIT, None, &cancel),
            Err(SoundError::Limit)
        );
        assert_eq!(fs::read(directory.path().join(name)).unwrap(), invalid);
    }

    #[test]
    fn explicit_preview_only_publishes_verified_bytes_and_reuses_cached_fd() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = SoundRepository::new(tmp.path().join("sounds"));
        let cancel = AtomicBool::new(false);
        let snapshot = record().catalog(VERSION, false, &cancel).unwrap();
        let current = record().catalog(VERSION, true, &cancel).unwrap();
        let request = snapshot.preview(EVENT, 0).unwrap();
        let filename = preview_filename(&request).unwrap();
        let mut refreshed = 0;
        let mut fetched = 0;
        let result = repo.open_preview_with(
            &request,
            &cancel,
            |version| {
                assert_eq!(version, VERSION);
                refreshed += 1;
                Ok(current.clone())
            },
            |asset, out| {
                assert_eq!(asset, &request.asset);
                fetched += 1;
                out.write_all(b"OggSbad").unwrap();
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err(), SoundError::Integrity);
        assert!(!repo.root.join(&filename).exists());
        let result = repo.open_preview_with(
            &request,
            &cancel,
            |_| Ok(current.clone()),
            |_, out| {
                out.write_all(SAMPLE).unwrap();
                cancel.store(true, std::sync::atomic::Ordering::Release);
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err(), SoundError::Cancelled);
        assert!(!repo.root.join(&filename).exists());
        cancel.store(false, std::sync::atomic::Ordering::Release);
        let mut open = repo
            .open_preview_with(
                &request,
                &cancel,
                |_| {
                    refreshed += 1;
                    Ok(current.clone())
                },
                |_, out| {
                    fetched += 1;
                    out.write_all(SAMPLE).unwrap();
                    Ok(())
                },
            )
            .unwrap();
        let mut bytes = Vec::new();
        open.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, SAMPLE);
        assert_eq!((refreshed, fetched), (2, 2));
        let mut open = repo
            .open_preview_with(
                &request,
                &cancel,
                |_| panic!("disk hit must not refresh"),
                |_, _| panic!("disk hit must not fetch"),
            )
            .unwrap();
        bytes.clear();
        open.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, SAMPLE);
    }

    #[test]
    fn explicit_fixture_never_creates_unverified_ancestor_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("absent");
        let repository = SoundRepository::new(parent.join("sounds"));
        assert!(repository.directory(false).unwrap().is_none());
        assert!(matches!(
            repository.directory(true),
            Err(SoundError::Storage)
        ));
        assert!(!parent.exists());
    }

    #[cfg(unix)]
    #[test]
    fn app_owned_intermediate_symlink_never_redirects_cache_creation_or_read() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("data");
        let outside = tmp.path().join("outside");
        fs::create_dir(&base).unwrap();
        fs::create_dir(&outside).unwrap();
        symlink(&outside, base.join("msstudio")).unwrap();
        let repository = SoundRepository::at_data_base(base);
        assert!(matches!(
            repository.directory(false),
            Err(SoundError::Storage)
        ));
        assert!(matches!(
            repository.directory(true),
            Err(SoundError::Storage)
        ));
        assert!(!outside.join("minecraft-sounds").exists());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_and_hardlinked_cache_files_and_foreign_writable_directory() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let tmp = tempfile::tempdir().unwrap();
        let repo = SoundRepository::new(tmp.path().join("sounds"));
        let directory = repo.directory(true).unwrap().unwrap();
        let cache = record();
        let filename = catalog_filename(VERSION).unwrap();
        let outside = tmp.path().join("outside");
        fs::write(
            &outside,
            local_metadata::encode_json(&cache, CATALOG_LIMIT as usize).unwrap(),
        )
        .unwrap();
        let target = directory.path().join(filename);
        symlink(&outside, &target).unwrap();
        let cancel = AtomicBool::new(false);
        assert_eq!(
            repo.load(VERSION, &cancel).unwrap_err(),
            SoundError::Storage
        );
        fs::remove_file(&target).unwrap();
        fs::hard_link(&outside, &target).unwrap();
        assert_eq!(
            repo.load(VERSION, &cancel).unwrap_err(),
            SoundError::Storage
        );
        fs::remove_file(&target).unwrap();
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(
            repo.load(VERSION, &cancel).unwrap_err(),
            SoundError::Storage
        );
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }
}
