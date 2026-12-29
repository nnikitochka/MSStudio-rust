//! Общий кэш шрифтов приложения. Сеть только по явной команде загрузки.
use std::{
    fs,
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::{
    local_metadata,
    minecraft_resources::manifest::{AssetSelector, Transfer, check_cancel, valid_version},
    project_files::safe_open,
    user_paths,
};

use super::{
    DownloadProgress, DownloadStage, FontBundle, FontError,
    resources::{self, BUNDLE_LIMIT, MAX_FONT_ENTRIES, Resources, VERSION_MARKER},
};

pub(crate) const CACHE_LOCK: &str = "minecraft-fonts.lock";
const CACHE_FORMAT: &str = "v1-";
const CACHE_FILE_LIMIT: u64 = BUNDLE_LIMIT + 64 * 1024;
pub(crate) const CACHE_TOTAL_LIMIT: u64 = 128 * 1024 * 1024;
pub(crate) const CACHE_ENTRY_LIMIT: usize = 256;

/// Общий для всех проектов и сборок локальный каталог версии Minecraft.
/// Чтение и загрузка выполняются вызывающей стороной вне потока интерфейса.
#[derive(Clone, Debug)]
pub struct FontRepository {
    root: PathBuf,
}

impl FontRepository {
    pub fn local() -> Option<Self> {
        let root = user_paths::data_local_dir()?.join("msstudio/minecraft-fonts");
        Some(Self::new(root))
    }

    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Проверяет и читает локальные данные. Не создаёт каталог и не ходит в сеть.
    pub fn load(&self, version: &str) -> Result<Option<FontBundle>, FontError> {
        let filename = cache_filename(version)?;
        let Some(directory) = self.local_directory()? else {
            return Ok(None);
        };
        read_cache(&directory, &filename, version, || Ok(()))
    }

    /// Проверяет маркер локального архива без загрузки данных глифов.
    /// Это не подтверждает целостность остальных ресурсов или готовность шрифта.
    pub fn probe_cached(&self, version: &str) -> Result<bool, FontError> {
        let filename = cache_filename(version)?;
        let Some(directory) = self.local_directory()? else {
            return Ok(false);
        };
        let Some(file) = open_cache(&directory, &filename)? else {
            return Ok(false);
        };
        resources::probe_cache_version(file, version)?;
        Ok(true)
    }

    fn local_directory(&self) -> Result<Option<PathBuf>, FontError> {
        match safe_open::resolve_root(&self.root) {
            Ok(directory) => Ok(Some(directory)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(FontError::Storage),
        }
    }

    /// Получает точную версию Mojang по явной команде. Уже сохранённая версия
    /// возвращается без сети. Сигнал отмены проверяется между чтениями и до
    /// публикации; зависшее сетевое чтение ограничено deadline запроса.
    pub fn download(&self, version: &str, cancel: &AtomicBool) -> Result<FontBundle, FontError> {
        self.download_with_progress(version, cancel, |_| {})
    }

    pub fn download_with_progress(
        &self,
        version: &str,
        cancel: &AtomicBool,
        report: impl Fn(DownloadProgress),
    ) -> Result<FontBundle, FontError> {
        report(DownloadProgress::stage(DownloadStage::Cache));
        let filename = cache_filename(version)?;
        check_cancel(cancel)?;
        if let Some(bundle) = usable_cache(self.load(version))? {
            check_cancel(cancel)?;
            return Ok(bundle);
        }

        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&self.root).map_err(|_| FontError::Storage)?;
        let directory = safe_open::resolve_root(&self.root).map_err(|_| FontError::Storage)?;
        // Не запускаем два скачивания из разных экземпляров приложения.
        // Попытка lock не блокирует worker, когда хранилище занято.
        let _lock = local_metadata::try_cache_lock(&directory, CACHE_LOCK, true)
            .map_err(|_| FontError::Storage)?
            .ok_or(FontError::Storage)?;
        check_cancel(cancel)?;
        if let Some(bundle) = usable_cache(read_cache(&directory, &filename, version, || {
            check_cancel(cancel).map_err(FontError::from)
        }))? {
            return Ok(bundle);
        }
        check_quota(&directory, &filename, 1)?;

        let transfer = Transfer::new(cancel, &report);
        let version_resources = transfer.version(version, AssetSelector::Fonts)?;
        let index = version_resources.objects;
        // Временный клиентский архив не держится в памяти и не остаётся
        // в кэше. Записываем его целиком только в закрытый временный файл.
        let mut jar = tempfile::tempfile_in(&directory).map_err(|_| FontError::Storage)?;
        transfer.client(&version_resources.client, &mut jar)?;
        report(DownloadProgress::stage(DownloadStage::Resources));
        jar.rewind().map_err(|_| FontError::Storage)?;
        let mut jar_entries =
            resources::read_archive(jar, false, || transfer.check().map_err(FontError::from))?;
        let mut selected = Resources::new();
        let mut total = 0;
        let bundle = resources::resolve(version, |name| {
            transfer.check()?;
            if let Some(data) = selected.get(name) {
                return Ok(Some(Arc::clone(data)));
            }
            // Встроенные пустые include/unifont.json переопределяются
            // точным объектом assetIndex той же версии клиента.
            let data = if let Some(asset) = index.get(name) {
                let max = resources::resource_limit(name).ok_or(FontError::Format)?;
                let remaining = BUNDLE_LIMIT - total;
                Some(Arc::from(transfer.asset(asset, max.min(remaining))?))
            } else {
                jar_entries.remove(name)
            };
            if let Some(data) = &data {
                total += data.len() as u64;
                if total > BUNDLE_LIMIT || selected.len() >= MAX_FONT_ENTRIES {
                    return Err(FontError::Limit);
                }
                selected.insert(name.to_owned(), Arc::clone(data));
            }
            Ok(data)
        })?;
        transfer.check()?;
        // Недостающие или недопустимые источники не создают частичный кэш.
        report(DownloadProgress::stage(DownloadStage::Save));
        publish(&directory, &filename, version, &selected, || {
            transfer.check().map_err(FontError::from)
        })?;
        Ok(bundle)
    }
}

fn usable_cache(
    result: Result<Option<FontBundle>, FontError>,
) -> Result<Option<FontBundle>, FontError> {
    match result {
        // Явная повторная загрузка исправляет собственный битый кэш.
        Err(
            FontError::Integrity | FontError::Format | FontError::Unsupported | FontError::Limit,
        ) => Ok(None),
        other => other,
    }
}

/// Только собственная версионная запись кэша, не временные или чужие имена.
pub(crate) fn owned_cache_name(name: &str) -> bool {
    name.strip_prefix(CACHE_FORMAT)
        .and_then(|name| name.strip_suffix(".zip"))
        .is_some_and(valid_version)
}

fn cache_filename(version: &str) -> Result<String, FontError> {
    if !valid_version(version) {
        return Err(FontError::InvalidVersion);
    }
    Ok(format!("{CACHE_FORMAT}{version}.zip"))
}

fn read_cache(
    directory: &Path,
    filename: &str,
    version: &str,
    check: impl Fn() -> Result<(), FontError>,
) -> Result<Option<FontBundle>, FontError> {
    check()?;
    let Some(file) = open_cache(directory, filename)? else {
        return Ok(None);
    };
    let entries = resources::read_archive(file, true, &check)?;
    if entries.get(VERSION_MARKER).map(AsRef::as_ref) != Some(version.as_bytes()) {
        return Err(FontError::Integrity);
    }
    resources::resolve(version, |name| {
        check()?;
        Ok(entries.get(name).cloned())
    })
    .map(Some)
}

fn open_cache(directory: &Path, filename: &str) -> Result<Option<fs::File>, FontError> {
    let file = match safe_open::open_regular_file(directory, Path::new(filename)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(FontError::Storage),
    };
    if file.metadata().map_err(|_| FontError::Storage)?.len() > CACHE_FILE_LIMIT {
        return Err(FontError::Limit);
    }
    Ok(Some(file))
}

fn check_quota(directory: &Path, replaces: &str, new_size: u64) -> Result<(), FontError> {
    if new_size > CACHE_FILE_LIMIT {
        return Err(FontError::Limit);
    }
    let mut total = new_size;
    let entries = fs::read_dir(directory).map_err(|_| FontError::Storage)?;
    for (number, entry) in entries.enumerate() {
        if number >= CACHE_ENTRY_LIMIT {
            return Err(FontError::Limit);
        }
        let entry = entry.map_err(|_| FontError::Storage)?;
        let name = entry.file_name();
        if !name.to_str().is_some_and(|name| {
            name != replaces && name.starts_with(CACHE_FORMAT) && name.ends_with(".zip")
        }) {
            continue;
        }
        let metadata = entry.metadata().map_err(|_| FontError::Storage)?;
        if metadata.is_file() && !safe_open::is_indirect(&metadata) {
            total = total.checked_add(metadata.len()).ok_or(FontError::Limit)?;
            if total > CACHE_TOTAL_LIMIT {
                return Err(FontError::Limit);
            }
        }
    }
    Ok(())
}

fn publish(
    directory: &Path,
    filename: &str,
    version: &str,
    resources: &Resources,
    check: impl Fn() -> Result<(), FontError>,
) -> Result<(), FontError> {
    check()?;
    let size = resources
        .values()
        .try_fold(version.len() as u64, |sum, data| {
            sum.checked_add(data.len() as u64)
        })
        .ok_or(FontError::Limit)?;
    if size > BUNDLE_LIMIT || resources.len() > MAX_FONT_ENTRIES {
        return Err(FontError::Limit);
    }
    let mut temp = tempfile::NamedTempFile::new_in(directory).map_err(|_| FontError::Storage)?;
    let mut archive = ZipWriter::new(temp.as_file_mut());
    // PNG и unihex уже сжаты; не перепаковываем их в CPU-дорогой deflate.
    let stable = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .unix_permissions(0o600);
    archive
        .start_file(VERSION_MARKER, stable)
        .map_err(|_| FontError::Storage)?;
    archive
        .write_all(version.as_bytes())
        .map_err(|_| FontError::Storage)?;
    for (name, data) in resources {
        check()?;
        if !resources::resource_limit(name).is_some_and(|limit| data.len() as u64 <= limit) {
            return Err(FontError::Format);
        }
        archive
            .start_file(name, stable)
            .map_err(|_| FontError::Storage)?;
        archive.write_all(data).map_err(|_| FontError::Storage)?;
    }
    let file = archive.finish().map_err(|_| FontError::Storage)?;
    check_quota(
        directory,
        filename,
        file.metadata().map_err(|_| FontError::Storage)?.len(),
    )?;
    file.sync_all().map_err(|_| FontError::Storage)?;
    check()?;
    // Путь версии публикуется только целой атомарной заменой; в случае
    // ошибки/отмены временный файл уничтожается владельцем RAII.
    temp.persist(directory.join(filename))
        .map_err(|_| FontError::Storage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft_fonts::FontProvider;

    fn fixture() -> Resources {
        Resources::from([
            (
                "minecraft/font/default.json".into(),
                Arc::from(br#"{"providers":[{"type":"bitmap","file":"minecraft:font/ascii.png","ascent":7,"chars":["ab","cd"]}]}"#.as_slice()),
            ),
            (
                "minecraft/textures/font/ascii.png".into(),
                Arc::from(b"\x89PNG\r\n\x1a\nstub".as_slice()),
            ),
        ])
    }

    #[test]
    fn version_cache_is_shared_offline_and_checking_miss_does_not_create_directory() {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().join("fonts");
        let archive = FontRepository::new(root.clone());
        assert!(archive.load("1.21.4").unwrap().is_none());
        assert!(!root.exists());
        fs::create_dir(&root).unwrap();
        publish(&root, "v1-1.21.4.zip", "1.21.4", &fixture(), || Ok(())).unwrap();
        let events = std::cell::RefCell::new(Vec::new());
        let bundle = FontRepository::new(root)
            .download_with_progress("1.21.4", &AtomicBool::new(false), |event| {
                events.borrow_mut().push(event)
            })
            .unwrap();
        assert_eq!(
            events.into_inner(),
            [DownloadProgress::stage(DownloadStage::Cache)]
        );
        assert_eq!(bundle.version, "1.21.4");
        assert!(matches!(bundle.providers[1], FontProvider::Bitmap { .. }));
        assert!(!bundle.partial);
    }

    #[test]
    fn cache_probe_neither_opens_font_payloads_nor_certifies_their_integrity() {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().join("not-created");
        let archive = FontRepository::new(root.clone());
        assert!(!archive.probe_cached("1.21.4").unwrap());
        assert!(!root.exists());
        fs::create_dir(&root).unwrap();
        let mut files = fixture();
        files.insert(
            "minecraft/font/default.json".into(),
            Arc::from(b"invalid JSON".as_slice()),
        );
        publish(&root, "v1-1.21.4.zip", "1.21.4", &files, || Ok(())).unwrap();
        assert!(archive.probe_cached("1.21.4").unwrap());
        assert!(archive.load("1.21.4").is_err());
        assert!(usable_cache(archive.load("1.21.4")).unwrap().is_none());
        publish(&root, "v1-1.21.4.zip", "1.21.0", &fixture(), || Ok(())).unwrap();
        assert_eq!(archive.probe_cached("1.21.4"), Err(FontError::Integrity));
    }

    #[test]
    fn cancellation_and_bad_version_never_publish() {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().join("absent");
        let archive = FontRepository::new(root.clone());
        assert_eq!(
            archive.download("2.0", &AtomicBool::new(true)).unwrap_err(),
            FontError::Cancelled
        );
        assert_eq!(
            archive.load("../other").unwrap_err(),
            FontError::InvalidVersion
        );
        assert!(!root.exists());

        let checks = std::cell::Cell::new(0);
        let result = publish(area.path(), "v1-2.0.zip", "2.0", &fixture(), || {
            checks.set(checks.get() + 1);
            if checks.get() >= 4 {
                Err(FontError::Cancelled)
            } else {
                Ok(())
            }
        });
        assert_eq!(result, Err(FontError::Cancelled));
        assert_eq!(fs::read_dir(area.path()).unwrap().count(), 0);
    }

    #[test]
    fn cache_does_not_accept_a_package_for_another_version() {
        let area = tempfile::tempdir().unwrap();
        publish(
            area.path(),
            "v1-1.21.4.zip",
            "1.21.1",
            &fixture(),
            || Ok(()),
        )
        .unwrap();
        assert_eq!(
            FontRepository::new(area.path().to_owned())
                .load("1.21.4")
                .unwrap_err(),
            FontError::Integrity
        );
    }

    #[cfg(unix)]
    #[test]
    fn existing_symlink_at_cache_path_is_not_followed() {
        let area = tempfile::tempdir().unwrap();
        fs::write(area.path().join("unrelated"), b"keep").unwrap();
        std::os::unix::fs::symlink("unrelated", area.path().join("v1-1.21.4.zip")).unwrap();
        let repository = FontRepository::new(area.path().to_owned());
        assert_eq!(repository.load("1.21.4").unwrap_err(), FontError::Storage);
        assert_eq!(fs::read(area.path().join("unrelated")).unwrap(), b"keep");
    }
}
