//! Типизированные модели фактических публичных каталогов IDEA и Adoptium.
use super::{
    ArchiveFormat, JavaCatalog, JavaCatalogFreshness as Freshness, JavaDownloadError as Error,
    JavaKind, JavaPackage, JavaVersionGroup, MAX_ARCHIVE, MAX_UNPACKED,
    cache::{Cache, FRESH, Key as CacheKey, NEGATIVE},
    check_cancel,
    transfer::{ADOPTIUM_HOSTS, CATALOG_TIME, JETBRAINS_HOSTS, Transfer, valid_archive_url},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    time::SystemTime,
};

const JDK_FEED: &str = "https://download.jetbrains.com/jdk/feed/v1/jdks.json";
const JRE_FEATURES: &str = "https://api.adoptium.net/v3/info/available_releases";
pub(crate) const FEED_LIMIT: u64 = 2 * 1024 * 1024;
pub(crate) const INFO_LIMIT: u64 = 16 * 1024;
const MAX_ITEMS: usize = 2048;

#[derive(Clone, Copy)]
struct Platform {
    jdk_os: &'static str,
    jdk_arch: &'static str,
    jre_os: &'static str,
    jre_arch: &'static str,
}

impl Platform {
    fn current() -> Result<Self, Error> {
        let (jdk_os, jre_os) = match std::env::consts::OS {
            "linux" if !cfg!(target_env = "musl") => ("linux", "linux"),
            "windows" => ("windows", "windows"),
            "macos" => ("macOS", "mac"),
            _ => return Err(Error::Unsupported),
        };
        let (jdk_arch, jre_arch) = match std::env::consts::ARCH {
            "x86_64" => ("x86_64", "x64"),
            "aarch64" => ("aarch64", "aarch64"),
            _ => return Err(Error::Unsupported),
        };
        Ok(Self {
            jdk_os,
            jdk_arch,
            jre_os,
            jre_arch,
        })
    }
}

pub(crate) fn cache_storage_platform() -> Option<String> {
    let platform = Platform::current().ok()?;
    Some(format!("{}-{}", platform.jdk_os, platform.jdk_arch))
}

#[derive(Deserialize)]
struct JdkFeed {
    jdks: Vec<JdkItem>,
}

#[derive(Deserialize)]
struct JdkItem {
    vendor: String,
    product: Option<String>,
    flavour: Option<String>,
    #[serde(default)]
    default: bool,
    listed: Option<bool>,
    #[serde(default)]
    preview: bool,
    filter: Option<Value>,
    jdk_version_major: u32,
    jdk_version: String,
    packages: Vec<JdkArchive>,
}

#[derive(Deserialize)]
struct JdkArchive {
    os: String,
    arch: String,
    version: Option<String>,
    url: String,
    package_type: String,
    unpack_prefix_filter: Option<String>,
    package_root_prefix: String,
    package_to_java_home_prefix: String,
    install_folder_name: String,
    archive_size: u64,
    unpacked_size: u64,
    sha256: String,
    filter: Option<Value>,
}

fn displayable(text: &str, max: usize) -> bool {
    !text.is_empty() && text.len() <= max && !text.chars().any(|c| c.is_control() || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}

fn folder_safe(folder: &str) -> bool {
    !folder.is_empty()
        && folder.len() <= 160
        && !folder.contains("..")
        && folder
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && folder
            .as_bytes()
            .last()
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        && folder
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'+'))
}

fn sha256(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut digest = [0; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    Some(digest)
}

fn known_filter(filter: Option<&Value>, platform: Platform) -> bool {
    match filter {
        None => true,
        Some(value) => {
            value.get("type").and_then(Value::as_str) == Some("supports_arch")
                && value.get("arch").and_then(Value::as_str) == Some(platform.jdk_arch)
        }
    }
}

fn platform_format(kind: &str, platform: Platform) -> Option<ArchiveFormat> {
    match (kind, platform.jdk_os) {
        ("zip", "windows") => Some(ArchiveFormat::Zip),
        ("targz", "linux" | "macOS" | "windows") => Some(ArchiveFormat::TarGz),
        _ => None,
    }
}

fn parse_jdk_feed(
    data: &[u8],
    platform: Platform,
) -> Result<(Vec<JavaPackage>, Vec<usize>), Error> {
    let feed: JdkFeed = serde_json::from_slice(data).map_err(|_| Error::Catalog)?;
    if feed.jdks.len() > MAX_ITEMS {
        return Err(Error::Limit);
    }
    let mut packages = Vec::new();
    let mut recommended = Vec::new();
    let mut identities = HashSet::new();
    for item in feed.jdks {
        if item.listed == Some(false)
            || !known_filter(item.filter.as_ref(), platform)
            || !(1..=99).contains(&item.jdk_version_major)
            || !displayable(&item.vendor, 120)
        {
            continue;
        }
        if item
            .product
            .as_ref()
            .is_some_and(|value| !displayable(value, 120))
            || item
                .flavour
                .as_ref()
                .is_some_and(|value| !displayable(value, 120))
            || item.packages.len() > 64
        {
            continue;
        }
        let mut vendor = item.vendor;
        if let Some(product) = item.product {
            vendor.push(' ');
            vendor.push_str(&product);
        }
        if let Some(flavour) = item.flavour {
            vendor.push_str(" (");
            vendor.push_str(&flavour);
            vendor.push(')');
        }
        for archive in item.packages {
            if archive.os != platform.jdk_os
                || archive.arch != platform.jdk_arch
                || !known_filter(archive.filter.as_ref(), platform)
            {
                continue;
            }
            let Some(format) = platform_format(&archive.package_type, platform) else {
                continue;
            };
            let Some(hash) = sha256(&archive.sha256) else {
                continue;
            };
            let version = archive.version.unwrap_or_else(|| item.jdk_version.clone());
            if !displayable(&version, 100)
                || !folder_safe(&archive.install_folder_name)
                || !valid_archive_url(&archive.url)
                || archive.archive_size == 0
                || archive.archive_size > MAX_ARCHIVE
                || archive.unpacked_size == 0
                || archive.unpacked_size > MAX_UNPACKED
                || archive.package_root_prefix.len() > 4096
                || archive.package_to_java_home_prefix.len() > 4096
                || archive
                    .unpack_prefix_filter
                    .as_ref()
                    .is_some_and(|prefix| prefix.len() > 4096)
            {
                continue;
            }
            if !identities.insert((archive.url.clone(), hash)) {
                continue;
            }
            let label = format!("{vendor} {version}");
            if item.default {
                recommended.push(packages.len());
            }
            packages.push(JavaPackage {
                kind: JavaKind::Jdk,
                vendor: vendor.clone(),
                version,
                label,
                url: archive.url,
                format,
                archive_size: archive.archive_size,
                unpacked_size: Some(archive.unpacked_size),
                sha256: hash,
                install_folder: archive.install_folder_name,
                package_root_prefix: Some(archive.package_root_prefix),
                package_to_java_home_prefix: Some(archive.package_to_java_home_prefix),
                unpack_prefix_filter: archive.unpack_prefix_filter,
                feature: item.jdk_version_major,
                preview: item.preview,
            });
            if packages.len() > MAX_ITEMS {
                return Err(Error::Limit);
            }
        }
    }
    Ok((packages, recommended))
}

#[derive(Deserialize)]
struct JreFeatures {
    available_releases: Vec<u32>,
    most_recent_lts: u32,
}
#[derive(Deserialize)]
struct JreRelease {
    release_type: String,
    version_data: JreVersion,
    binaries: Vec<JreBinary>,
}
#[derive(Deserialize)]
struct JreVersion {
    major: u32,
    openjdk_version: String,
}
#[derive(Deserialize)]
struct JreBinary {
    architecture: String,
    os: String,
    image_type: String,
    jvm_impl: String,
    project: String,
    heap_size: String,
    package: JreArchive,
}
#[derive(Deserialize)]
struct JreArchive {
    name: String,
    link: String,
    size: u64,
    checksum: String,
}

fn parse_jre(data: &[u8], feature: u32, platform: Platform) -> Result<Vec<JavaPackage>, Error> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let feed: Vec<JreRelease> = serde_json::from_slice(data).map_err(|_| Error::Catalog)?;
    if feed.len() > 64 {
        return Err(Error::Limit);
    }
    let mut packages = Vec::new();
    let mut identities = HashSet::new();
    for release in feed {
        if release.release_type != "ga"
            || release.version_data.major != feature
            || !displayable(&release.version_data.openjdk_version, 100)
            || release.binaries.len() > 64
        {
            continue;
        }
        let version = release.version_data.openjdk_version;
        for binary in release.binaries {
            if binary.architecture != platform.jre_arch
                || binary.os != platform.jre_os
                || binary.image_type != "jre"
                || binary.jvm_impl != "hotspot"
                || binary.project != "jdk"
                || binary.heap_size != "normal"
            {
                continue;
            }
            let archive = binary.package;
            let kind = if archive.name.ends_with(".tar.gz") {
                "targz"
            } else if archive.name.ends_with(".zip") {
                "zip"
            } else {
                continue;
            };
            let Some(format) = platform_format(kind, platform) else {
                continue;
            };
            let Some(hash) = sha256(&archive.checksum) else {
                continue;
            };
            let folder = format!("temurin-jre-{version}");
            if !folder_safe(&folder)
                || !valid_archive_url(&archive.link)
                || archive.size == 0
                || archive.size > MAX_ARCHIVE
                || !identities.insert((archive.link.clone(), hash))
            {
                continue;
            }
            let vendor = "Eclipse Temurin".to_owned();
            packages.push(JavaPackage {
                kind: JavaKind::Jre,
                label: format!("{vendor} {version}"),
                vendor,
                version: version.clone(),
                url: archive.link,
                format,
                archive_size: archive.size,
                unpacked_size: None,
                sha256: hash,
                install_folder: folder,
                package_root_prefix: None,
                package_to_java_home_prefix: None,
                unpack_prefix_filter: None,
                feature,
                preview: false,
            });
        }
    }
    Ok(packages)
}

fn numeric_version(version: &str) -> Vec<u32> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|s| (!s.is_empty()).then(|| s.parse::<u32>().ok()).flatten())
        .take(10)
        .collect()
}

fn compare_version(a: &JavaPackage, b: &JavaPackage) -> std::cmp::Ordering {
    a.feature
        .cmp(&b.feature)
        .then_with(|| numeric_version(&a.version).cmp(&numeric_version(&b.version)))
        .then_with(|| a.version.cmp(&b.version))
}

pub(super) fn groups(
    packages: &[JavaPackage],
    features: &[u32],
    recommended: &[usize],
) -> Vec<JavaVersionGroup> {
    features
        .iter()
        .map(|&feature| {
            let mut current: Vec<_> = packages
                .iter()
                .enumerate()
                .filter(|(_, package)| package.feature == feature)
                .map(|(index, _)| index)
                .collect();
            let default = recommended
                .iter()
                .copied()
                .find(|index| current.contains(index))
                .or_else(|| {
                    current
                        .iter()
                        .copied()
                        .find(|&index| !packages[index].preview)
                })
                .or_else(|| current.first().copied());
            let products: HashSet<_> = current
                .iter()
                .map(|&index| packages[index].vendor.as_str())
                .collect();
            let mut nearest = BTreeMap::<&str, usize>::new();
            for (index, package) in packages
                .iter()
                .enumerate()
                .filter(|(_, package)| !products.contains(package.vendor.as_str()))
            {
                nearest
                    .entry(&package.vendor)
                    .and_modify(|previous| {
                        let other = &packages[*previous];
                        // IDEA prefers closest newer version, otherwise closest older.
                        let replace = match (package.feature >= feature, other.feature >= feature) {
                            (true, false) => true,
                            (false, true) => false,
                            (true, true) => compare_version(package, other).is_lt(),
                            (false, false) => compare_version(package, other).is_gt(),
                        };
                        if replace {
                            *previous = index;
                        }
                    })
                    .or_insert(index);
            }
            let by_vendor = |&a: &usize, &b: &usize| {
                packages[a]
                    .vendor
                    .to_lowercase()
                    .cmp(&packages[b].vendor.to_lowercase())
            };
            current.sort_by(by_vendor);
            let mut other: Vec<_> = nearest.into_values().collect();
            other.sort_by(by_vendor);
            JavaVersionGroup {
                feature,
                current,
                other,
                default,
            }
        })
        .collect()
}

pub(crate) fn install_base() -> Option<PathBuf> {
    let home = crate::user_paths::absolute_home_override()?;
    Some(home.join(if cfg!(target_os = "macos") {
        "Library/Java/JavaVirtualMachines"
    } else {
        ".jdks"
    }))
}

fn occupied(base: Option<&Path>) -> Vec<String> {
    let Some(directory) =
        base.and_then(|path| crate::project_files::safe_open::resolve_root(path).ok())
    else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    entries
        .take(1024)
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}

/// Разделяем выбор проверенного снимка и сетевой запрос: один и тот же
/// парсер обрабатывает свежий ответ и локальные байты, включая отрицательный
/// ответ JRE. Только временная сетевая ошибка допускает старый снимок.
struct CatalogFetch<'a> {
    cache: &'a Cache,
    force: bool,
    now: SystemTime,
    cancel: &'a AtomicBool,
}

impl CatalogFetch<'_> {
    fn read<T>(
        &self,
        key: CacheKey,
        max: u64,
        parse: &impl Fn(&[u8]) -> Result<T, Error>,
        negative: &impl Fn(&T) -> bool,
    ) -> Result<Option<(T, Freshness)>, Error> {
        check_cancel(self.cancel)?;
        let cached = self.cache.read(key, max, self.now).and_then(|entry| {
            let value = parse(&entry.payload).ok()?;
            let freshness = if entry.age < if negative(&value) { NEGATIVE } else { FRESH } {
                Freshness::Cached
            } else {
                Freshness::Expired
            };
            Some((value, freshness))
        });
        check_cancel(self.cancel)?;
        Ok(cached)
    }

    fn get<T>(
        &self,
        key: CacheKey,
        max: u64,
        parse: impl Fn(&[u8]) -> Result<T, Error>,
        negative: impl Fn(&T) -> bool,
        fetch: impl FnOnce() -> Result<Vec<u8>, Error>,
    ) -> Result<(T, Freshness), Error> {
        let cached = self.read(key, max, &parse, &negative)?;
        if !self.force
            && cached
                .as_ref()
                .is_some_and(|(_, freshness)| *freshness == Freshness::Cached)
        {
            return Ok(cached.unwrap());
        }
        match fetch() {
            Ok(bytes) => {
                check_cancel(self.cancel)?;
                if bytes.len() as u64 > max {
                    return Err(Error::Limit);
                }
                let value = parse(&bytes)?;
                check_cancel(self.cancel)?;
                self.cache.write(key, &bytes, max, self.now);
                Ok((value, Freshness::Live))
            }
            Err(error) => {
                check_cancel(self.cancel)?;
                if error.is_transient()
                    && let Some((value, _)) = cached
                {
                    return Ok((value, Freshness::Stale(error)));
                }
                Err(error)
            }
        }
    }

    fn select<T>(
        &self,
        key: CacheKey,
        max: u64,
        parse: impl Fn(&[u8]) -> Result<T, Error>,
        negative: impl Fn(&T) -> bool,
        fetch: Option<impl FnOnce() -> Result<Vec<u8>, Error>>,
    ) -> Result<Option<(T, Freshness)>, Error> {
        match fetch {
            Some(fetch) => self.get(key, max, parse, negative, fetch).map(Some),
            None => self.read(key, max, &parse, &negative),
        }
    }
}

fn combined(a: Freshness, b: Freshness) -> Freshness {
    match (a, b) {
        (_, Freshness::Stale(error)) | (Freshness::Stale(error), _) => Freshness::Stale(error),
        (Freshness::Expired, _) | (_, Freshness::Expired) => Freshness::Expired,
        (Freshness::Cached, _) | (_, Freshness::Cached) => Freshness::Cached,
        (Freshness::Live, Freshness::Live) => Freshness::Live,
    }
}

fn parse_jre_features(data: &[u8]) -> Result<JreFeatures, Error> {
    let mut releases: JreFeatures = serde_json::from_slice(data).map_err(|_| Error::Catalog)?;
    if releases.available_releases.len() > 100 {
        return Err(Error::Limit);
    }
    releases
        .available_releases
        .retain(|version| (1..=99).contains(version));
    if releases.available_releases.is_empty() {
        return Err(Error::Catalog);
    }
    Ok(releases)
}

pub(super) fn read_cached(
    kind: JavaKind,
    feature: Option<u32>,
    cancel: &Arc<AtomicBool>,
) -> Result<Option<JavaCatalog>, Error> {
    let platform = Platform::current()?;
    let cache = Cache::new(platform.jdk_os, platform.jdk_arch);
    let request = CatalogFetch {
        cache: &cache,
        force: false,
        now: SystemTime::now(),
        cancel,
    };
    assemble(kind, feature, platform, &request, None, install_base())
}

pub(super) fn load(
    kind: JavaKind,
    feature: Option<u32>,
    force: bool,
    cancel: &Arc<AtomicBool>,
) -> Result<JavaCatalog, Error> {
    let platform = Platform::current()?;
    let cache = Cache::new(platform.jdk_os, platform.jdk_arch);
    let request = CatalogFetch {
        cache: &cache,
        force,
        now: SystemTime::now(),
        cancel,
    };
    // Даже TLS/transport object не создаём, если все нужные снимки свежие.
    // Для нескольких запросов JRE сохраняем один общий сетевой deadline.
    let transport = std::cell::OnceCell::new();
    let transfer = |url: &str, hosts: &[&str], max: u64, missing_ok: bool| {
        transport
            .get_or_init(|| Transfer::new(cancel, CATALOG_TIME))
            .metadata(url, hosts, max, missing_ok)
    };
    assemble(
        kind,
        feature,
        platform,
        &request,
        Some(&transfer),
        install_base(),
    )?
    .ok_or(Error::Catalog)
}

type FetchBytes<'a> = dyn Fn(&str, &[&str], u64, bool) -> Result<Vec<u8>, Error> + 'a;

/// Доменная сборка одинакова для проверенного кэша и свежих ответов.
/// None означает исключительно локальное чтение, без сетевого объекта.
fn assemble(
    kind: JavaKind,
    feature: Option<u32>,
    platform: Platform,
    request: &CatalogFetch<'_>,
    provider: Option<&FetchBytes<'_>>,
    base: Option<PathBuf>,
) -> Result<Option<JavaCatalog>, Error> {
    let (
        packages,
        mut features,
        default_feature,
        default_package,
        recommended,
        freshness,
        packages_complete,
    ) = match kind {
        JavaKind::Jdk => {
            let Some(((packages, recommended), freshness)) = request.select(
                CacheKey::Jdk,
                FEED_LIMIT,
                |bytes| parse_jdk_feed(bytes, platform),
                |(packages, _)| packages.is_empty(),
                provider.map(|fetch| move || fetch(JDK_FEED, JETBRAINS_HOSTS, FEED_LIMIT, false)),
            )?
            else {
                return Ok(None);
            };
            let latest = packages
                .iter()
                .filter(|package| !package.preview)
                .map(|package| package.feature)
                .max();
            let default = recommended
                .iter()
                .copied()
                .filter(|&index| !packages[index].preview)
                .max_by_key(|&index| packages[index].feature)
                .or_else(|| {
                    packages
                        .iter()
                        .enumerate()
                        .filter(|(_, package)| Some(package.feature) == latest && !package.preview)
                        .min_by_key(|(_, package)| package.archive_size)
                        .map(|(index, _)| index)
                })
                .or_else(|| (!packages.is_empty()).then_some(0));
            let features = packages
                .iter()
                .map(|package| package.feature)
                .collect::<Vec<_>>();
            let default_feature = default.map(|index| packages[index].feature);
            (
                packages,
                features,
                default_feature,
                default,
                recommended,
                freshness,
                true,
            )
        }
        JavaKind::Jre => {
            if feature.is_some_and(|version| !(1..=99).contains(&version)) {
                return Err(Error::Catalog);
            }
            let Some((releases, releases_freshness)) = request.select(
                CacheKey::JreFeatures,
                INFO_LIMIT,
                parse_jre_features,
                |_| false,
                provider
                    .map(|fetch| move || fetch(JRE_FEATURES, ADOPTIUM_HOSTS, INFO_LIMIT, false)),
            )?
            else {
                return Ok(None);
            };
            // Если выбранный major исчез после обновления списка, не
            // подменяем явный выбор LTS и не загружаем другой major.
            let selected = feature
                .or_else(|| {
                    releases
                        .available_releases
                        .contains(&releases.most_recent_lts)
                        .then_some(releases.most_recent_lts)
                })
                .or_else(|| releases.available_releases.iter().copied().max());
            let (packages, freshness, packages_complete) = match selected {
                Some(version) if releases.available_releases.contains(&version) => {
                    let url = format!(
                        "https://api.adoptium.net/v3/assets/feature_releases/{version}/ga?architecture={}&image_type=jre&jvm_impl=hotspot&os={}&page=0&page_size=20&project=jdk&sort_method=DATE&sort_order=DESC&vendor=eclipse",
                        platform.jre_arch, platform.jre_os
                    );
                    match request.select(
                        CacheKey::Jre(version),
                        FEED_LIMIT,
                        |bytes| parse_jre(bytes, version, platform),
                        Vec::is_empty,
                        provider.map(|fetch| move || fetch(&url, ADOPTIUM_HOSTS, FEED_LIMIT, true)),
                    )? {
                        Some((packages, packages_freshness)) => (
                            packages,
                            combined(releases_freshness, packages_freshness),
                            true,
                        ),
                        // Версии известны, пакеты ещё нет. Это не
                        // подтверждённый пустой ответ от поставщика.
                        None => (Vec::new(), releases_freshness, false),
                    }
                }
                // Официальный список не содержит выбранную версию.
                // Это полный результат для данного снимка версий.
                _ => (Vec::new(), releases_freshness, true),
            };
            let default = (!packages.is_empty()).then_some(0);
            (
                packages,
                releases.available_releases,
                selected,
                default,
                Vec::new(),
                freshness,
                packages_complete,
            )
        }
    };
    check_cancel(request.cancel)?;
    features.sort_unstable_by(|a, b| b.cmp(a));
    features.dedup();
    let groups = groups(&packages, &features, &recommended);
    let occupied = occupied(base.as_deref());
    check_cancel(request.cancel)?;
    Ok(Some(JavaCatalog {
        kind,
        freshness,
        packages_complete,
        packages,
        features,
        default_feature,
        default_package,
        install_base: base,
        occupied,
        groups,
    }))
}

#[cfg(test)]
mod tests;
