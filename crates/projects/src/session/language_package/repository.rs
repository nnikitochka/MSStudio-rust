//! Атомарный индекс доверенных поколений; файлы действующих процессов
//! удерживаются отдельной совместной блокировкой до завершения IDE.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    archive::{PackageArchive, hash_archive},
    manifest::{
        LanguagePackageError as E, LanguagePackageInfo, LanguagePackagePreview, MANIFEST,
        MAX_ARCHIVE_BYTES, MAX_MANIFEST_BYTES, SIGNATURE, SignedManifest, digest_text, hex,
        identifier_component, production_key, signed_manifest,
    },
};
use crate::{
    local_metadata::{
        self,
        private_cache::{self, CacheDirectory},
    },
    project_files::safe_open,
    session::{SessionRepository, extension_package},
};

const DIRECTORY: &str = "language-providers";
const REGISTRY: &str = "registry.json";
const LOCK: &str = "registry.lock";
const MAX_REGISTRY: usize = 64 * 1024;
const MAX_PROVIDERS: usize = 16;
const MAX_RETIRED: usize = 128;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    generation: String,
    version: String,
    publisher_key_id: String,
    package_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Retired {
    id: String,
    generation: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    schema: u32,
    active: Vec<Entry>,
    retired: Vec<Retired>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            schema: 1,
            active: Vec::new(),
            retired: Vec::new(),
        }
    }
}

impl Registry {
    fn validate(&self) -> Result<(), E> {
        if self.schema != 1 || self.active.len() > MAX_PROVIDERS || self.retired.len() > MAX_RETIRED
        {
            return Err(E::InvalidManifest);
        }
        let mut ids = HashSet::new();
        let mut generations = HashSet::new();
        for entry in &self.active {
            if !identifier_component(&entry.id)
                || !digest_text(&entry.generation)
                || !digest_text(&entry.publisher_key_id)
                || !digest_text(&entry.package_sha256)
                || entry.version.len() > 128
                || semver::Version::parse(&entry.version).is_err()
                || !ids.insert(&entry.id)
                || !generations.insert((&entry.id, &entry.generation))
            {
                return Err(E::InvalidManifest);
            }
        }
        for item in &self.retired {
            if !identifier_component(&item.id)
                || !digest_text(&item.generation)
                || !generations.insert((&item.id, &item.generation))
            {
                return Err(E::InvalidManifest);
            }
        }
        Ok(())
    }

    fn retire(&mut self, entry: &Entry) -> Result<(), E> {
        if self.retired.len() == MAX_RETIRED {
            return Err(E::ResourceLimit);
        }
        self.retired.push(Retired {
            id: entry.id.clone(),
            generation: entry.generation.clone(),
        });
        Ok(())
    }
}

/// Действующий снимок, удерживающий именно своё подписанное поколение.
/// Связанные файлы не удаляются, пока хотя бы одна IDE использует запись.
pub struct InstalledLanguageProvider {
    pub info: LanguagePackageInfo,
    pub executable: PathBuf,
    root: PathBuf,
    _lease: File,
}

impl InstalledLanguageProvider {
    /// Повторное подтверждение подписанного манифеста, корневой структуры
    /// и единственного нативного файла непосредственно перед его запуском.
    /// Поставщик подписанной поставки сам проверяет данные лениво при чтении.
    pub fn verify_for_launch(&self) -> Result<(), E> {
        self.verify_with(production_key)
    }

    pub(super) fn verify_with(&self, trusted: impl Fn(&str) -> Option<[u8; 32]>) -> Result<(), E> {
        let signed = read_signed(&self.root, trusted)?;
        if signed.info != self.info
            || self.executable != self.root.join(self.info.descriptor.executable_name())
        {
            return Err(E::Tampered);
        }
        root_layout(&self.root, &signed)?;
        verify_executable(&self.root, &signed)
    }
}

impl SessionRepository {
    pub fn preview_language_package(&self, path: &Path) -> Result<LanguagePackagePreview, E> {
        preview(path, production_key)
    }

    pub fn install_language_package(
        &self,
        path: &Path,
        expected: &LanguagePackagePreview,
        expected_previous: Option<&str>,
    ) -> Result<LanguagePackageInfo, E> {
        install(self, path, expected, expected_previous, production_key)
    }

    pub fn installed_language_packages(&self) -> (Vec<InstalledLanguageProvider>, bool) {
        let result = installed(self, production_key);
        match result {
            Ok(value) => value,
            Err(_) => (Vec::new(), true),
        }
    }

    pub fn remove_language_package(&self, id: &str, expected_generation: &str) -> Result<(), E> {
        remove(self, id, expected_generation)
    }
}

fn selected_file(path: &Path) -> Result<File, E> {
    if !path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("msse"))
    {
        return Err(E::InvalidArchive);
    }
    let parent = safe_open::resolve_root(path.parent().ok_or(E::InvalidArchive)?)?;
    let name = path.file_name().ok_or(E::InvalidArchive)?;
    let file = safe_open::open_regular_file(&parent, Path::new(name))?;
    if file.metadata()?.len() > MAX_ARCHIVE_BYTES {
        return Err(E::ResourceLimit);
    }
    Ok(file)
}

fn check_declarative(file: &mut File) -> Result<(), E> {
    // Только положительно распознанный прежний однофайловый формат.
    // Это не fallback после ошибки проверки подписи нового пакета.
    if file.metadata()?.len() <= 1024 * 1024 {
        file.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        (&mut *file).take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if let Ok(description) = extension_package::descriptor(&bytes)
            && msstudio_extensions::Manifest::parse(&description).is_ok()
        {
            return Err(E::DeclarativePackage);
        }
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(())
}

pub(super) fn preview(
    path: &Path,
    trusted: impl Fn(&str) -> Option<[u8; 32]> + Copy,
) -> Result<LanguagePackagePreview, E> {
    let mut file = selected_file(path)?;
    check_declarative(&mut file)?;
    let (digest, size) = hash_archive(&mut file, None)?;
    let report = {
        let mut package = PackageArchive::open(&mut file, trusted)?;
        package.verify_payloads(None)?;
        package.preview(digest.clone(), size)
    };
    // Даже при повторной записи выбранного обычного файла между чтениями
    // пользователю показываем данные только для того же отпечатка.
    if hash_archive(&mut file, None)? != (digest, size) {
        return Err(E::Tampered);
    }
    Ok(report)
}

fn open_store(repository: &SessionRepository, create: bool) -> Result<Option<CacheDirectory>, E> {
    let storage = repository.storage_path();
    if create {
        fs::create_dir_all(storage)?;
    }
    let root = match safe_open::resolve_root(storage) {
        Ok(root) => root,
        Err(error) if !create && error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    match private_cache::open_directory(&root, [DIRECTORY], create) {
        Ok(directory) => Ok(Some(directory)),
        Err(error) if !create && error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn load_registry(root: &Path) -> Result<Registry, E> {
    let Some(bytes) = local_metadata::read_bytes_registered(
        root,
        REGISTRY,
        MAX_REGISTRY as u64,
        private_cache::verify_private_file,
    )?
    else {
        return Ok(Registry::default());
    };
    let registry: Registry = serde_json::from_slice(&bytes).map_err(|_| E::InvalidManifest)?;
    registry.validate()?;
    Ok(registry)
}

fn save_registry(root: &Path, registry: &Registry) -> Result<(), E> {
    registry.validate()?;
    let bytes = local_metadata::encode_json(registry, MAX_REGISTRY)?;
    local_metadata::atomic_write(root, REGISTRY, &bytes)?;
    // После атомарного переименования ошибка дополнительной синхронизации
    // не должна объявляться откатом уже опубликованного указателя.
    let _ = sync_directory(root);
    Ok(())
}

fn id_directory(root: &Path, id: &str, create: bool) -> Result<CacheDirectory, E> {
    if !identifier_component(id) {
        return Err(E::InvalidManifest);
    }
    private_cache::open_directory(root, [id], create).map_err(E::from)
}

fn generation_directory(root: &Path, id: &str, generation: &str) -> Result<CacheDirectory, E> {
    if !identifier_component(id) || !digest_text(generation) {
        return Err(E::InvalidManifest);
    }
    private_cache::open_directory(root, [id, generation], false).map_err(E::from)
}

fn lease_name(generation: &str) -> String {
    format!("{generation}.lease")
}

fn read_signed(
    root: &Path,
    trusted: impl Fn(&str) -> Option<[u8; 32]>,
) -> Result<SignedManifest, E> {
    let get = |name, limit| {
        local_metadata::read_bytes_registered(
            root,
            name,
            limit,
            private_cache::verify_private_file,
        )?
        .ok_or(E::Tampered)
    };
    let bytes = get(MANIFEST, MAX_MANIFEST_BYTES)?;
    let signature = get(SIGNATURE, 64)?
        .try_into()
        .map_err(|_| E::InvalidSignature)?;
    signed_manifest(bytes, signature, trusted)
}

fn checked_info(entry: &Entry, signed: &SignedManifest) -> Result<(), E> {
    let info = &signed.info;
    if info.descriptor.id != entry.id
        || info.generation != entry.generation
        || info.publisher_key_id != entry.publisher_key_id
        || info.version != entry.version
    {
        return Err(E::Tampered);
    }
    Ok(())
}

fn root_layout(root: &Path, signed: &SignedManifest) -> Result<(), E> {
    let executable = signed.info.descriptor.executable_name();
    let mut expected = HashMap::from([
        (MANIFEST, false),
        (SIGNATURE, false),
        (executable.as_str(), false),
    ]);
    for payload in &signed.manifest.files {
        if let Some((directory, _)) = payload.path.split_once('/') {
            expected.insert(directory, true);
        }
    }
    let mut found = 0;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        found += 1;
        if found > expected.len() {
            return Err(E::Tampered);
        }
        let name = entry.file_name();
        let name = name.to_str().ok_or(E::Tampered)?;
        let directory = *expected.get(name).ok_or(E::Tampered)?;
        let meta = fs::symlink_metadata(entry.path())?;
        if safe_open::is_indirect(&meta)
            || (directory && !meta.is_dir())
            || (!directory && !meta.is_file())
        {
            return Err(E::Tampered);
        }
        if directory {
            private_cache::open_directory(root, [name], false)?;
        } else {
            let file = safe_open::open_regular_file(root, Path::new(name))?;
            private_cache::verify_private_file(&file)?;
        }
    }
    if found != expected.len() {
        return Err(E::Tampered);
    }
    Ok(())
}

/// Полная проверка уже записанного поколения нужна только при явной
/// повторной установке либо восстановлении прерванной транзакции.
/// Не принимаем незаявленные файлы даже внутри каталогов данных.
fn verify_generation(root: &Path, signed: &SignedManifest) -> Result<(), E> {
    root_layout(root, signed)?;
    let mut files = HashSet::from([Path::new(MANIFEST), Path::new(SIGNATURE)]);
    let mut directories = HashSet::new();
    for payload in &signed.manifest.files {
        let relative = Path::new(&payload.path);
        files.insert(relative);
        let mut ancestor = relative.parent();
        while let Some(parent) = ancestor.filter(|path| !path.as_os_str().is_empty()) {
            directories.insert(parent);
            ancestor = parent.parent();
        }
        let file = safe_open::open_regular_file(root, relative)?;
        private_cache::verify_private_file(&file)?;
        if hash_file(file, payload.size)? != (payload.sha256.clone(), payload.size) {
            return Err(E::Tampered);
        }
    }
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        for entry in fs::read_dir(root.join(&relative))? {
            let entry = entry?;
            let relative = relative.join(entry.file_name());
            let meta = fs::symlink_metadata(entry.path())?;
            if safe_open::is_indirect(&meta) {
                return Err(E::Tampered);
            }
            if meta.is_dir() && directories.remove(relative.as_path()) {
                private_cache::open_directory(root, relative.iter(), false)?;
                pending.push(relative);
            } else if !meta.is_file() || !files.remove(relative.as_path()) {
                return Err(E::Tampered);
            }
        }
    }
    if !files.is_empty() || !directories.is_empty() {
        return Err(E::Tampered);
    }
    Ok(())
}

fn verify_executable(root: &Path, signed: &SignedManifest) -> Result<(), E> {
    let executable = signed.info.descriptor.executable_name();
    let payload = signed
        .manifest
        .files
        .iter()
        .find(|file| file.path == executable)
        .ok_or(E::Tampered)?;
    let file = safe_open::open_regular_file(root, Path::new(&executable))?;
    private_cache::verify_private_file(&file)?;
    if file.metadata()?.len() != payload.size {
        return Err(E::Tampered);
    }
    let (hash, size) = hash_file(file, payload.size)?;
    if hash != payload.sha256 || size != payload.size {
        return Err(E::Tampered);
    }
    Ok(())
}

fn hash_file(mut file: File, max: u64) -> Result<(String, u64), E> {
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        size += read as u64;
        if size > max {
            return Err(E::Tampered);
        }
        digest.update(&buffer[..read]);
    }
    Ok((hex(&digest.finalize()), size))
}

pub(super) fn installed(
    repository: &SessionRepository,
    trusted: impl Fn(&str) -> Option<[u8; 32]> + Copy,
) -> Result<(Vec<InstalledLanguageProvider>, bool), E> {
    let Some(directory) = open_store(repository, false)? else {
        return Ok((Vec::new(), false));
    };
    let root = directory.path();
    let Some(mut lock) = local_metadata::read_lock(root, LOCK, REGISTRY)? else {
        return Ok((Vec::new(), false));
    };
    private_cache::verify_private_file(&lock)?;
    let mut registry = load_registry(root)?;
    if !registry.retired.is_empty() {
        drop(lock);
        // Не ждём другой процесс при сборке списка. Очистка — только
        // для подтверждённых выведенных из реестра поколений.
        if let Ok(Some(exclusive)) = local_metadata::try_cache_lock(root, LOCK, true) {
            private_cache::verify_private_file(&exclusive)?;
            let mut current = load_registry(root)?;
            if collect_retired(root, &mut current) {
                save_registry(root, &current)?;
            }
        }
        lock = local_metadata::read_lock(root, LOCK, REGISTRY)?.ok_or(E::Tampered)?;
        private_cache::verify_private_file(&lock)?;
        registry = load_registry(root)?;
    }
    let mut records = Vec::new();
    let mut failed = false;
    for entry in &registry.active {
        let result = (|| {
            let parent = id_directory(root, &entry.id, false)?;
            let lease = local_metadata::read_lock(
                parent.path(),
                &lease_name(&entry.generation),
                &entry.generation,
            )?
            .ok_or(E::Tampered)?;
            private_cache::verify_private_file(&lease)?;
            let generation = generation_directory(root, &entry.id, &entry.generation)?;
            let signed = read_signed(generation.path(), trusted)?;
            checked_info(entry, &signed)?;
            root_layout(generation.path(), &signed)?;
            if signed
                .info
                .descriptor
                .extensions
                .iter()
                .any(|name| builtin_selector(name))
            {
                return Err(E::Conflict);
            }
            Ok(InstalledLanguageProvider {
                executable: generation
                    .path()
                    .join(signed.info.descriptor.executable_name()),
                root: generation.path().to_owned(),
                info: signed.info,
                _lease: lease,
            })
        })();
        match result {
            Ok(provider) => records.push(provider),
            Err(_) => failed = true,
        }
    }
    // Повреждённый индекс не должен давать приоритет первому поставщику
    // в случайном порядке: исключаем всех участников такого конфликта.
    let mut counted = HashMap::<String, usize>::new();
    for record in &records {
        for extension in &record.info.descriptor.extensions {
            *counted.entry(extension.clone()).or_default() += 1;
        }
    }
    records.retain(|record| {
        let valid = record
            .info
            .descriptor
            .extensions
            .iter()
            .all(|extension| counted[extension] == 1);
        failed |= !valid;
        valid
    });
    drop(lock);
    Ok((records, failed))
}

fn builtin_selector(extension: &str) -> bool {
    crate::project_files::FileKind::from_path(Path::new(&format!("document.{extension}")))
        != crate::project_files::FileKind::Other
}

fn check_conflicts(
    repository: &SessionRepository,
    root: &Path,
    registry: &Registry,
    info: &LanguagePackageInfo,
    trusted: impl Fn(&str) -> Option<[u8; 32]> + Copy,
) -> Result<(), E> {
    // Совпадение ID с любым корректным декларативным пакетом конфликтует,
    // даже если пользователь отключил его при следующем запуске.
    if info
        .descriptor
        .extensions
        .iter()
        .any(|extension| builtin_selector(extension))
    {
        return Err(E::Conflict);
    }
    let (descriptions, _) = repository.extension_descriptions();
    if descriptions
        .iter()
        .filter_map(|bytes| msstudio_extensions::Manifest::parse(bytes).ok())
        .any(|manifest| manifest.id() == info.descriptor.id)
    {
        return Err(E::Conflict);
    }
    for entry in &registry.active {
        if entry.id == info.descriptor.id {
            continue;
        }
        let directory = generation_directory(root, &entry.id, &entry.generation)?;
        let signed = read_signed(directory.path(), trusted)?;
        checked_info(entry, &signed)?;
        if signed
            .info
            .descriptor
            .extensions
            .iter()
            .any(|ext| info.descriptor.extensions.contains(ext))
        {
            return Err(E::Conflict);
        }
    }
    Ok(())
}

pub(super) fn install(
    repository: &SessionRepository,
    path: &Path,
    expected: &LanguagePackagePreview,
    expected_previous: Option<&str>,
    trusted: impl Fn(&str) -> Option<[u8; 32]> + Copy,
) -> Result<LanguagePackageInfo, E> {
    let mut source = selected_file(path)?;
    let storage = open_store(repository, true)?.ok_or(E::Tampered)?;
    let root = storage.path();
    let lock = local_metadata::write_lock(root, LOCK)?;
    private_cache::verify_private_file(&lock)?;
    let mut registry = load_registry(root)?;
    let mut copy = tempfile::tempfile_in(root)?;
    let (digest, size) = hash_archive(&mut source, Some(&mut copy))?;
    if digest != expected.package_sha256 || size != expected.archive_bytes {
        return Err(E::Tampered);
    }
    copy.sync_all()?;
    let mut package = PackageArchive::open(&mut copy, trusted)?;
    let actual = package.preview(digest.clone(), size);
    if actual != *expected {
        return Err(E::Tampered);
    }
    let info = actual.info;
    let position = registry
        .active
        .iter()
        .position(|entry| entry.id == info.descriptor.id);
    let previous = position
        .and_then(|index| registry.active.get(index))
        .cloned();
    if previous.as_ref().map(|entry| entry.generation.as_str()) != expected_previous {
        return Err(E::Conflict);
    }
    check_conflicts(repository, root, &registry, &info, trusted)?;
    if let Some(previous) = &previous {
        if previous.publisher_key_id != info.publisher_key_id {
            return Err(E::Conflict);
        }
        if previous.generation == info.generation {
            // Повтор той же подписанной версии не затрагивает живой каталог.
            package.verify_payloads(None)?;
            let directory = generation_directory(root, &previous.id, &previous.generation)?;
            let existing = read_signed(directory.path(), trusted)?;
            checked_info(previous, &existing)?;
            verify_generation(directory.path(), &existing)?;
            return Ok(info);
        }
        let old = semver::Version::parse(&previous.version).map_err(|_| E::InvalidManifest)?;
        let new = semver::Version::parse(&info.version).map_err(|_| E::InvalidManifest)?;
        if new.cmp_precedence(&old).is_le() {
            return Err(E::Conflict);
        }
    } else if registry.active.len() == MAX_PROVIDERS {
        return Err(E::ResourceLimit);
    }

    // Чистый временный каталог в том же файловом томе. Ошибка проверки
    // или записи удаляет только его, не прежнее установленное поколение.
    let parent = id_directory(root, &info.descriptor.id, true)?;
    let parent_path = parent.path();
    let destination = parent_path.join(&info.generation);
    if collect_retired(root, &mut registry) {
        // Очистка касается только уже записанного ранее списка retired.
        // Основной указатель ещё не изменился.
        save_registry(root, &registry)?;
    }
    if registry
        .retired
        .iter()
        .any(|entry| entry.id == info.descriptor.id && entry.generation == info.generation)
    {
        return Err(E::Conflict);
    }
    // Не блокируемся на старой IDE. Чужой или повреждённый каталог
    // сохраняется без изменений; принимаем лишь точную подписанную копию.
    let lease = local_metadata::try_cache_lock(parent_path, &lease_name(&info.generation), true)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                E::Conflict
            } else {
                E::Io(error)
            }
        })?
        .ok_or(E::Conflict)?;
    private_cache::verify_private_file(&lease)?;
    let stage = match fs::symlink_metadata(&destination) {
        Ok(meta) if meta.is_dir() && !safe_open::is_indirect(&meta) => {
            // Сбой мог оставить полностью записанный каталог после rename,
            // но до публикации реестра. Повторно проверяем обе копии.
            let directory = generation_directory(root, &info.descriptor.id, &info.generation)?;
            let existing = read_signed(directory.path(), trusted)?;
            if existing.info != info {
                return Err(E::Tampered);
            }
            verify_generation(directory.path(), &existing)?;
            package.verify_payloads(None)?;
            None
        }
        Ok(_) => return Err(E::Conflict),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let stage = tempfile::Builder::new()
                .prefix(".staging-")
                .tempdir_in(parent_path)?;
            package.verify_payloads(Some(stage.path()))?;
            sync_directory(stage.path())?;
            Some(stage)
        }
        Err(error) => return Err(error.into()),
    };
    if let Some(previous) = &previous {
        registry.retire(previous)?;
    }
    let entry = Entry {
        id: info.descriptor.id.clone(),
        generation: info.generation.clone(),
        version: info.version.clone(),
        publisher_key_id: info.publisher_key_id.clone(),
        package_sha256: digest,
    };
    if let Some(position) = position {
        registry.active[position] = entry;
    } else {
        registry.active.push(entry);
    }
    registry.validate()?;
    let created = stage.is_some();
    if let Some(stage) = &stage {
        fs::rename(stage.path(), &destination)?;
    }
    if let Err(error) = sync_directory(parent_path).and_then(|_| save_registry(root, &registry)) {
        // Откат удаляет только каталог, созданный текущей транзакцией.
        if created {
            let _ = fs::remove_dir_all(&destination);
        }
        return Err(error);
    }
    drop(lease);
    if collect_retired(root, &mut registry) {
        let _ = save_registry(root, &registry);
    }
    drop(lock);
    Ok(info)
}

pub(super) fn remove(repository: &SessionRepository, id: &str, generation: &str) -> Result<(), E> {
    let directory = open_store(repository, false)?.ok_or(E::Conflict)?;
    let root = directory.path();
    let lock = local_metadata::write_lock(root, LOCK)?;
    private_cache::verify_private_file(&lock)?;
    let mut registry = load_registry(root)?;
    let position = registry
        .active
        .iter()
        .position(|entry| entry.id == id && entry.generation == generation)
        .ok_or(E::Conflict)?;
    let entry = registry.active.remove(position);
    registry.retire(&entry)?;
    save_registry(root, &registry)?;
    if collect_retired(root, &mut registry) {
        let _ = save_registry(root, &registry);
    }
    Ok(())
}

fn collect_retired(root: &Path, registry: &mut Registry) -> bool {
    let before = registry.retired.len();
    registry.retired.retain(|entry| {
        // Путь взят только из проверенной записи нашего реестра.
        let parent = match id_directory(root, &entry.id, false) {
            Ok(parent) => parent,
            Err(E::Io(error)) if error.kind() == io::ErrorKind::NotFound => return false,
            Err(_) => return true,
        };
        let lease = lease_name(&entry.generation);
        let Ok(Some(exclusive)) = local_metadata::try_cache_lock(parent.path(), &lease, true)
        else {
            return true;
        };
        if private_cache::verify_private_file(&exclusive).is_err() {
            return true;
        }
        let path = parent.path().join(&entry.generation);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() && !safe_open::is_indirect(&meta) => {
                if fs::remove_dir_all(&path).is_err() {
                    return true;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return true,
        }
        drop(exclusive);
        let _ = fs::remove_file(parent.path().join(lease));
        false
    });
    registry.retired.len() != before
}

fn sync_directory(path: &Path) -> Result<(), E> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
