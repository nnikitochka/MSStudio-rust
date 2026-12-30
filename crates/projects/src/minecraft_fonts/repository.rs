//! Общий кэш шрифтов приложения. Сеть только по явной команде загрузки.
use std::{
    fs,
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::AtomicBool},
};

use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::{
    local_metadata,
    minecraft_resources::{
        manifest::{AssetSelector, Transfer, check_cancel, valid_version},
        policy::{MAX_TOTAL_FONT_ENTRIES, legacy_resource},
    },
    project_files::safe_open,
    user_paths,
};

use super::{
    DownloadProgress, DownloadStage, FontBundle, FontError, FontProvider,
    resources::{self, BUNDLE_LIMIT, MAX_FONT_ENTRIES, Resources, VERSION_MARKER},
};

pub(crate) const CACHE_LOCK: &str = "minecraft-fonts.lock";
const CACHE_FORMAT: &str = "v1-";
const CACHE_FILE_LIMIT: u64 = BUNDLE_LIMIT + 64 * 1024;
pub(crate) const CACHE_TOTAL_LIMIT: u64 = 128 * 1024 * 1024;
pub(crate) const CACHE_ENTRY_LIMIT: usize = 256;

/// Результат быстрой проверки архива без декодирования шрифта.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FontCacheStatus {
    Missing,
    Cached,
    NeedsUpgrade,
}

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

    /// Проверяет маркер и полноту Unicode-страниц без загрузки PNG.
    /// Это не подтверждает целостность остальных ресурсов или готовность шрифта.
    pub fn probe_cached(&self, version: &str) -> Result<FontCacheStatus, FontError> {
        let filename = cache_filename(version)?;
        let Some(directory) = self.local_directory()? else {
            return Ok(FontCacheStatus::Missing);
        };
        let Some(file) = open_cache(&directory, &filename)? else {
            return Ok(FontCacheStatus::Missing);
        };
        resources::probe_cache_version(file, version)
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
        let (mut bundle, selected) = resolve_selected(version, |name, remaining| {
            transfer.check()?;
            // Встроенные пустые include/unifont.json переопределяются
            // точным объектом assetIndex той же версии клиента.
            if let Some(asset) = index.get(name) {
                let max = resources::resource_limit(name).ok_or(FontError::Format)?;
                Ok(Some(Arc::from(transfer.asset(asset, max.min(remaining))?)))
            } else {
                Ok(jar_entries.remove(name))
            }
        })?;
        transfer.check()?;
        // Недостающие или недопустимые источники не создают частичный кэш.
        report(DownloadProgress::stage(DownloadStage::Save));
        let file = publish(&directory, &filename, version, &selected, || {
            transfer.check().map_err(FontError::from)
        })?;
        use_cache(&mut bundle, file, &directory);
        Ok(bundle)
    }
}

fn resolve_selected(
    version: &str,
    mut get: impl FnMut(&str, u64) -> Result<Option<Arc<[u8]>>, FontError>,
) -> Result<(FontBundle, Resources), FontError> {
    let mut selected = Resources::new();
    let mut total = 0;
    let mut ordinary = 0;
    let bundle = resources::resolve(version, |name| {
        if let Some(data) = selected.get(name) {
            return Ok(Some(Arc::clone(data)));
        }
        let data = get(name, BUNDLE_LIMIT - total)?;
        if let Some(data) = &data {
            total += data.len() as u64;
            if !legacy_resource(name) {
                ordinary += 1;
            }
            if total > BUNDLE_LIMIT
                || selected.len() >= MAX_TOTAL_FONT_ENTRIES
                || ordinary > MAX_FONT_ENTRIES
            {
                return Err(FontError::Limit);
            }
            selected.insert(name.to_owned(), Arc::clone(data));
        }
        Ok(data)
    })?;
    if bundle.needs_legacy_upgrade {
        return Err(FontError::Format);
    }
    Ok((bundle, selected))
}

fn use_cache(bundle: &mut FontBundle, file: fs::File, directory: &Path) {
    let file = Arc::new(Mutex::new(file));
    bundle
        .obfuscation
        .attach_source(directory, Arc::clone(&file));
    for provider in &mut bundle.providers {
        if let FontProvider::LegacyUnicode { pages, .. } = provider {
            pages.use_cache(Arc::clone(&file));
        }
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
        Ok(result) => Ok(result.filter(|bundle| !bundle.needs_legacy_upgrade)),
        Err(error) => Err(error),
    }
}

/// Только собственная версионная запись кэша, не временные или чужие имена.
pub(crate) fn owned_cache_name(name: &str) -> bool {
    name.strip_prefix(CACHE_FORMAT)
        .and_then(|name| name.strip_suffix(".zip"))
        .is_some_and(valid_version)
        || super::render::ObfuscationCache::owns_file(name)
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
    let Some(mut file) = open_cache(directory, filename)? else {
        return Ok(None);
    };
    let entries = resources::read_archive(&mut file, true, &check)?;
    if entries.get(VERSION_MARKER).map(AsRef::as_ref) != Some(version.as_bytes()) {
        return Err(FontError::Integrity);
    }
    let mut bundle = resources::resolve(version, |name| {
        check()?;
        Ok(entries.get(name).cloned())
    })?;
    use_cache(&mut bundle, file, directory);
    Ok(Some(bundle))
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

pub(super) fn check_quota(
    directory: &Path,
    replaces: &str,
    new_size: u64,
) -> Result<(), FontError> {
    let max = if super::render::ObfuscationCache::owns_file(replaces) {
        super::render::ObfuscationCache::FILE_LIMIT
    } else {
        CACHE_FILE_LIMIT
    };
    if new_size > max {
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
        if !name
            .to_str()
            .is_some_and(|name| name != replaces && owned_cache_name(name))
        {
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
) -> Result<fs::File, FontError> {
    check()?;
    let size = resources
        .values()
        .try_fold(version.len() as u64, |sum, data| {
            sum.checked_add(data.len() as u64)
        })
        .ok_or(FontError::Limit)?;
    if size > BUNDLE_LIMIT
        || resources.len() > MAX_TOTAL_FONT_ENTRIES
        || resources
            .keys()
            .filter(|name| !legacy_resource(name))
            .count()
            > MAX_FONT_ENTRIES
    {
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
        .map_err(|_| FontError::Storage)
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
        assert_eq!(
            archive.probe_cached("1.21.4").unwrap(),
            FontCacheStatus::Missing
        );
        assert!(!root.exists());
        fs::create_dir(&root).unwrap();
        let mut files = fixture();
        files.insert(
            "minecraft/font/default.json".into(),
            Arc::from(b"invalid JSON".as_slice()),
        );
        publish(&root, "v1-1.21.4.zip", "1.21.4", &files, || Ok(())).unwrap();
        assert_eq!(
            archive.probe_cached("1.21.4").unwrap(),
            FontCacheStatus::Cached
        );
        assert!(archive.load("1.21.4").is_err());
        assert!(usable_cache(archive.load("1.21.4")).unwrap().is_none());
        publish(&root, "v1-1.21.4.zip", "1.21.0", &fixture(), || Ok(())).unwrap();
        assert_eq!(archive.probe_cached("1.21.4"), Err(FontError::Integrity));
    }

    fn legacy_fixture() -> Resources {
        let mut files = fixture();
        files.insert(
            "minecraft/font/default.json".into(),
            Arc::from(br#"{"providers":[{"type":"bitmap","file":"minecraft:font/ascii.png","ascent":7,"chars":["ab","cd"]},{"type":"legacy_unicode","sizes":"minecraft:font/glyph_sizes.bin","template":"minecraft:font/unicode_page_%s.png"}]}"#.as_slice()),
        );
        files
    }

    fn legacy_page_with_pixel(x: usize) -> Arc<[u8]> {
        use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
        let mut pixels = vec![0; 256 * 256 * 4];
        // ➥ расположен в ячейке A5. Направление цвета проверяем отдельно.
        let at = ((10 * 16 + 3) * 256 + 5 * 16 + x) * 4;
        pixels[at..at + 4].copy_from_slice(&[255; 4]);
        let mut png = Vec::new();
        PngEncoder::new(&mut png)
            .write_image(&pixels, 256, 256, ExtendedColorType::Rgba8)
            .unwrap();
        png.into()
    }

    fn legacy_metrics() -> Vec<u8> {
        let mut metrics = vec![0; 65_536];
        metrics['➥' as usize] = 0x0e;
        metrics
    }

    fn draw_legacy(bundle: &FontBundle) -> crate::minecraft_fonts::render::RasterPreview {
        use crate::minecraft_fonts::render::rasterize_preview;
        use msstudio_editor::text_colors::{FormatPolicy, parse};
        rasterize_preview(bundle, &parse("&c➥", FormatPolicy::LOGS), [255; 3]).unwrap()
    }

    #[test]
    fn legacy_cache_upgrade_retains_old_preview_then_uses_original_page_from_disk() {
        let area = tempfile::tempdir().unwrap();
        let version = "1.16.5";
        let filename = cache_filename(version).unwrap();
        let repository = FontRepository::new(area.path().to_owned());
        let mut files = legacy_fixture();
        publish(area.path(), &filename, version, &files, || Ok(())).unwrap();
        assert_eq!(
            repository.probe_cached(version).unwrap(),
            FontCacheStatus::NeedsUpgrade
        );
        let old = repository.load(version).unwrap().unwrap();
        assert!(old.needs_legacy_upgrade && old.partial);
        assert!(matches!(old.providers[1], FontProvider::Bitmap { .. }));
        assert_eq!(draw_legacy(&old).fallbacks[0].character, '➥');
        assert!(usable_cache(Ok(Some(old))).unwrap().is_none());

        files.insert(
            "minecraft/font/glyph_sizes.bin".into(),
            legacy_metrics().into(),
        );
        files.insert(
            "minecraft/textures/font/unicode_page_27.png".into(),
            legacy_page_with_pixel(0),
        );
        let (mut downloaded, selected) =
            resolve_selected(version, |name, _| Ok(files.remove(name))).unwrap();
        let file = publish(area.path(), &filename, version, &selected, || Ok(())).unwrap();
        use_cache(&mut downloaded, file, area.path());
        let result = draw_legacy(&downloaded);
        assert_eq!(result.caret_x, [0., 16.]);
        assert_eq!(
            result.rgba[(3 * result.width * 4) as usize..][..4],
            [255, 85, 85, 255]
        );
        assert!(result.fallbacks.is_empty());
        assert_eq!(
            repository.probe_cached(version).unwrap(),
            FontCacheStatus::Cached
        );
        let loaded = repository.load(version).unwrap().unwrap();
        assert!(!loaded.partial);
        assert_eq!(draw_legacy(&loaded).rgba, result.rgba);
    }

    #[test]
    fn lazy_legacy_pages_stay_bound_to_archive_after_atomic_replacement() {
        let area = tempfile::tempdir().unwrap();
        let version = "1.16.5";
        let filename = cache_filename(version).unwrap();
        let repository = FontRepository::new(area.path().to_owned());
        let mut files = legacy_fixture();
        files.insert(
            "minecraft/font/glyph_sizes.bin".into(),
            legacy_metrics().into(),
        );
        files.insert(
            "minecraft/textures/font/unicode_page_27.png".into(),
            legacy_page_with_pixel(0),
        );
        publish(area.path(), &filename, version, &files, || Ok(())).unwrap();
        let old = repository.load(version).unwrap().unwrap();
        let before = draw_legacy(&old).rgba;
        files.insert(
            "minecraft/textures/font/unicode_page_27.png".into(),
            legacy_page_with_pixel(12),
        );
        publish(area.path(), &filename, version, &files, || Ok(())).unwrap();
        let updated = repository.load(version).unwrap().unwrap();
        assert_eq!(draw_legacy(&old).rgba, before);
        assert_ne!(draw_legacy(&updated).rgba, before);
    }

    #[test]
    fn local_legacy_bundle_keeps_available_pages_while_waiting_for_upgrade() {
        use crate::minecraft_fonts::render::rasterize_preview;
        use msstudio_editor::text_colors::{FormatPolicy, parse};
        let area = tempfile::tempdir().unwrap();
        let version = "1.16.5";
        let filename = cache_filename(version).unwrap();
        let repository = FontRepository::new(area.path().to_owned());
        let mut files = legacy_fixture();
        let mut metrics = legacy_metrics();
        metrics['漢' as usize] = 0x0f;
        files.insert("minecraft/font/glyph_sizes.bin".into(), metrics.into());
        files.insert(
            "minecraft/textures/font/unicode_page_27.png".into(),
            legacy_page_with_pixel(0),
        );
        assert_eq!(
            resolve_selected(version, |name, _| Ok(files.get(name).cloned())).unwrap_err(),
            FontError::Format
        );
        publish(area.path(), &filename, version, &files, || Ok(())).unwrap();
        assert_eq!(
            repository.probe_cached(version).unwrap(),
            FontCacheStatus::NeedsUpgrade
        );
        let loaded = repository.load(version).unwrap().unwrap();
        let raster =
            rasterize_preview(&loaded, &parse("➥漢", FormatPolicy::LOGS), [255; 3]).unwrap();
        assert!(loaded.needs_legacy_upgrade && raster.partial);
        assert_eq!(raster.fallbacks.len(), 1);
        assert_eq!(raster.fallbacks[0].character, '漢');
        assert_eq!(raster.fallbacks[0].x, 16.);
    }

    #[test]
    #[ignore = "требуются оригинальные клиентские JAR, сеть не используется"]
    fn production_legacy_paths_load_real_client_assets() {
        use crate::minecraft_fonts::render::rasterize_preview;
        use msstudio_editor::text_colors::{FormatPolicy, parse};
        let clients = std::env::var_os("MSSTUDIO_TEST_MINECRAFT_CLIENTS")
            .expect("укажите каталог версий с minecraft-<version>-client.jar");
        let clients = PathBuf::from(clients);
        let area = tempfile::tempdir().unwrap();
        let repository = FontRepository::new(area.path().to_owned());
        for version in ["1.12.2", "1.16.5", "1.18.2", "1.19.2", "1.19.4"] {
            let client = clients
                .join(version)
                .join(format!("minecraft-{version}-client.jar"));
            let mut entries =
                resources::read_archive(fs::File::open(client).unwrap(), false, || Ok(())).unwrap();
            let (mut prepared, files) =
                resolve_selected(version, |name, _| Ok(entries.remove(name))).unwrap();
            assert_eq!(
                files
                    .keys()
                    .filter(|name| crate::minecraft_resources::policy::legacy_page(name).is_some())
                    .count(),
                221
            );
            assert!(
                !files
                    .keys()
                    .any(|name| name.starts_with("minecraft/sounds/"))
            );
            let filename = cache_filename(version).unwrap();
            let file = publish(area.path(), &filename, version, &files, || Ok(())).unwrap();
            use_cache(&mut prepared, file, area.path());
            let cached = repository.load(version).unwrap().unwrap();
            assert!(!cached.needs_legacy_upgrade, "{version}");
            assert_eq!(
                repository.probe_cached(version).unwrap(),
                FontCacheStatus::Cached
            );
            let sample = parse("&x&f&f&7&3&0&0➥❖✦漢龍", FormatPolicy::LOGS);
            let initial = rasterize_preview(&prepared, &sample, [255; 3]).unwrap();
            let reloaded = rasterize_preview(&cached, &sample, [255; 3]).unwrap();
            assert!(
                reloaded.fallbacks.is_empty(),
                "{version}: {:?}",
                reloaded.fallbacks
            );
            assert_eq!(reloaded.caret_x[1], 16., "{version}");
            assert_eq!(reloaded.rgba, initial.rgba, "{version}");
            let styled = parse("&l➥", FormatPolicy::LOGS);
            let bold = rasterize_preview(&cached, &styled, [255; 3]).unwrap();
            assert_eq!(
                bold.caret_x[1],
                if version == "1.12.2" { 18. } else { 17. },
                "{version}"
            );
        }
        if let Some(directory) = std::env::var_os("MSSTUDIO_TEST_LEGACY_STAGE") {
            // Отдельный новый каталог для проверки полного кэша 1.16.5
            // в приложении; пользовательское хранилище не затрагивается.
            let directory = PathBuf::from(directory);
            fs::create_dir(&directory).unwrap();
            let filename = cache_filename("1.16.5").unwrap();
            fs::copy(area.path().join(&filename), directory.join(&filename)).unwrap();
            let staged = FontRepository::new(directory);
            assert_eq!(
                staged.probe_cached("1.16.5").unwrap(),
                FontCacheStatus::Cached
            );
            assert!(
                draw_legacy(&staged.load("1.16.5").unwrap().unwrap())
                    .fallbacks
                    .is_empty()
            );
        }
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
        assert_eq!(result.unwrap_err(), FontError::Cancelled);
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
