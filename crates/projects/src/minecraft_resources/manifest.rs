//! Только официальные идентификаторы Java Edition и адреса Mojang.
//! SHA-1 здесь — идентификатор/проверка содержимого по метаданным Mojang;
//! источник проверяется TLS, пользовательские ссылки не принимаются.
use std::{
    collections::BTreeMap,
    fmt, io,
    io::{Read, Write},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{DeserializeSeed, IgnoredAny, MapAccess, Visitor},
};
use sha1::{Digest, Sha1};

use super::{
    DownloadProgress, DownloadStage, ResourceError,
    policy::{MAX_FONT_ENTRIES, MAX_SOUND_INDEX_ENTRIES, font_resource_limit, sound_metadata},
};

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const META_HOSTS: [&str; 2] = ["piston-meta.mojang.com", "launchermeta.mojang.com"];
const DATA_HOSTS: [&str; 2] = ["piston-data.mojang.com", "launcher.mojang.com"];
const MANIFEST_LIMIT: u64 = 2 * 1024 * 1024;
const VERSION_LIMIT: u64 = 512 * 1024;
const INDEX_LIMIT: u64 = 3 * 1024 * 1024;
pub(crate) const CLIENT_LIMIT: u64 = 96 * 1024 * 1024;
const TOTAL_TIME: Duration = Duration::from_secs(90);
const REQUEST_TIME: Duration = Duration::from_secs(55);

pub(crate) fn valid_version(id: &str) -> bool {
    id.len() <= 64
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

pub(crate) fn valid_hash(hash: &str) -> bool {
    hash.len() == 40
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

/// Сравнение полных канонических адресов исключает нормализацию пути,
/// нестандартный порт, userinfo, редиректы и подмену домена суффиксом.
fn exact_url(hosts: &[&str], suffix: &str, actual: &str) -> bool {
    hosts.iter().any(|host| {
        actual
            .strip_prefix("https://")
            .and_then(|url| url.strip_prefix(host))
            == Some(suffix)
    })
}

#[derive(Deserialize)]
struct VersionIndex {
    versions: Vec<VersionEntry>,
}

#[derive(Deserialize)]
struct VersionEntry {
    id: String,
    url: String,
    sha1: String,
}

#[derive(Deserialize)]
struct VersionDocument {
    id: String,
    #[serde(rename = "assetIndex", default)]
    asset_index: Option<NamedDownload>,
    downloads: Downloads,
}

#[derive(Deserialize)]
struct NamedDownload {
    id: String,
    #[serde(flatten)]
    file: Download,
}

#[derive(Deserialize)]
struct Downloads {
    client: Download,
}

#[derive(Deserialize)]
pub(crate) struct Download {
    url: String,
    sha1: String,
    size: u64,
}

/// Метаданные объекта; содержимое всегда проверяется при чтении.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub(crate) struct Asset {
    pub(crate) hash: String,
    pub(crate) size: u64,
}

/// Ограниченная проекция общего индекса. Запись звука (в том числе музыки)
/// в SoundMetadata описывает доступные имена, а не разрешение на загрузку.
#[derive(Clone, Copy)]
pub(crate) enum AssetSelector {
    Fonts,
    SoundMetadata,
}

impl AssetSelector {
    fn includes(self, name: &str) -> bool {
        match self {
            Self::Fonts => font_resource_limit(name).is_some(),
            Self::SoundMetadata => sound_metadata(name),
        }
    }

    fn limit(self) -> usize {
        match self {
            Self::Fonts => MAX_FONT_ENTRIES,
            Self::SoundMetadata => MAX_SOUND_INDEX_ENTRIES,
        }
    }
}

pub(crate) struct VersionResources {
    pub(crate) client: Download,
    pub(crate) objects: BTreeMap<String, Asset>,
}

fn parse_asset_index(
    bytes: &[u8],
    selector: AssetSelector,
) -> Result<BTreeMap<String, Asset>, ResourceError> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let selected = IndexSeed(selector)
        .deserialize(&mut deserializer)
        .map_err(|_| ResourceError::Format)?;
    deserializer.end().map_err(|_| ResourceError::Format)?;
    Ok(selected)
}

#[derive(Clone, Copy)]
struct IndexSeed(AssetSelector);

impl<'de> DeserializeSeed<'de> for IndexSeed {
    type Value = BTreeMap<String, Asset>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for IndexSeed {
    type Value = BTreeMap<String, Asset>;

    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("индекс ресурсов Mojang")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut selected = None;
        while let Some(key) = map.next_key::<String>()? {
            if key == "objects" {
                if selected.is_some() {
                    return Err(serde::de::Error::duplicate_field("objects"));
                }
                selected = Some(map.next_value_seed(ObjectSeed(self.0))?);
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        selected.ok_or_else(|| serde::de::Error::missing_field("objects"))
    }
}

struct ObjectSeed(AssetSelector);

impl<'de> DeserializeSeed<'de> for ObjectSeed {
    type Value = BTreeMap<String, Asset>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for ObjectSeed {
    type Value = BTreeMap<String, Asset>;

    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("объекты индекса ресурсов Mojang")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut selected = BTreeMap::new();
        while let Some(name) = map.next_key::<String>()? {
            if !self.0.includes(&name) {
                map.next_value::<IgnoredAny>()?;
                continue;
            }
            if selected.len() >= self.0.limit() {
                return Err(serde::de::Error::custom("превышен лимит объектов индекса"));
            }
            let asset: Asset = map.next_value()?;
            // Сохраняем прежний font-контракт: только достигнутый ресурс
            // проверяется перед загрузкой; звук использует всю карту имён.
            if matches!(self.0, AssetSelector::SoundMetadata)
                && (!valid_hash(&asset.hash) || asset.size == 0)
            {
                return Err(serde::de::Error::custom("недопустимый объект звуков"));
            }
            if selected.insert(name, asset).is_some() {
                return Err(serde::de::Error::custom("дублирующийся объект индекса"));
            }
        }
        Ok(selected)
    }
}

pub(crate) struct Transfer<'a> {
    agent: ureq::Agent,
    deadline: Instant,
    cancel: &'a AtomicBool,
    report: &'a dyn Fn(DownloadProgress),
}

impl<'a> Transfer<'a> {
    pub(crate) fn new(cancel: &'a AtomicBool, report: &'a dyn Fn(DownloadProgress)) -> Self {
        use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
        let agent = ureq::Agent::config_builder()
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .https_only(true)
            .proxy(None)
            .max_redirects(0)
            .max_response_header_size(16 * 1024)
            .timeout_connect(Some(Duration::from_secs(8)))
            .timeout_recv_response(Some(Duration::from_secs(12)))
            .build()
            .into();
        Self {
            agent,
            deadline: Instant::now() + TOTAL_TIME,
            cancel,
            report,
        }
    }

    pub(crate) fn check(&self) -> Result<(), ResourceError> {
        check_cancel(self.cancel)?;
        if Instant::now() >= self.deadline {
            return Err(ResourceError::Network);
        }
        Ok(())
    }

    fn fetch(
        &self,
        stage: DownloadStage,
        url: &str,
        limit: u64,
        size: Option<u64>,
        sha1: Option<&str>,
        out: &mut dyn Write,
    ) -> Result<(), ResourceError> {
        (self.report)(DownloadProgress {
            stage,
            bytes: 0,
            total: size,
        });
        self.check()?;
        if size.is_some_and(|size| size == 0 || size > limit) {
            return Err(ResourceError::Limit);
        }
        if sha1.is_some_and(|hash| !valid_hash(hash)) {
            return Err(ResourceError::Integrity);
        }
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        let reply = self
            .agent
            .get(url)
            .header("Accept-Encoding", "identity")
            .config()
            .timeout_global(Some(remaining.min(REQUEST_TIME)))
            .build()
            .call()
            .map_err(|_| self.check().err().unwrap_or(ResourceError::Network))?;
        if reply.status().as_u16() != 200
            || reply
                .headers()
                .get("content-encoding")
                .is_some_and(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
        {
            return Err(ResourceError::Network);
        }
        if let Some(length) = reply.body().content_length() {
            if length > limit {
                return Err(ResourceError::Limit);
            }
            if size.is_some_and(|size| size != length) {
                return Err(ResourceError::Integrity);
            }
        }
        let total = size.or_else(|| reply.body().content_length());
        let mut writer = ProgressWriter {
            out,
            report: self.report,
            state: DownloadProgress {
                stage,
                bytes: 0,
                total,
            },
            last: Instant::now(),
        };
        (self.report)(writer.state);
        copy_verified(
            reply.into_body().into_reader(),
            &mut writer,
            limit,
            size,
            sha1,
            || self.check(),
        )?;
        (self.report)(writer.state);
        Ok(())
    }

    pub(crate) fn version(
        &self,
        id: &str,
        selector: AssetSelector,
    ) -> Result<VersionResources, ResourceError> {
        if !valid_version(id) {
            return Err(ResourceError::InvalidVersion);
        }
        let mut bytes = Vec::new();
        self.fetch(
            DownloadStage::Manifest,
            MANIFEST,
            MANIFEST_LIMIT,
            None,
            None,
            &mut bytes,
        )?;
        let root: VersionIndex =
            serde_json::from_slice(&bytes).map_err(|_| ResourceError::Format)?;
        let mut matches = root.versions.into_iter().filter(|entry| entry.id == id);
        let entry = matches.next().ok_or(ResourceError::VersionNotFound)?;
        if matches.next().is_some()
            || !valid_hash(&entry.sha1)
            || !exact_url(
                &META_HOSTS,
                &format!("/v1/packages/{}/{id}.json", entry.sha1),
                &entry.url,
            )
        {
            return Err(ResourceError::Integrity);
        }
        bytes.clear();
        self.fetch(
            DownloadStage::Version,
            &entry.url,
            VERSION_LIMIT,
            None,
            Some(&entry.sha1),
            &mut bytes,
        )?;
        let version: VersionDocument =
            serde_json::from_slice(&bytes).map_err(|_| ResourceError::Format)?;
        if version.id != id {
            return Err(ResourceError::Integrity);
        }
        let client = version.downloads.client;
        if !valid_hash(&client.sha1)
            || !exact_url(
                &DATA_HOSTS,
                &format!("/v1/objects/{}/client.jar", client.sha1),
                &client.url,
            )
        {
            return Err(ResourceError::Integrity);
        }
        let Some(index) = version.asset_index else {
            return Ok(VersionResources {
                client,
                objects: BTreeMap::new(),
            });
        };
        if !valid_version(&index.id)
            || !valid_hash(&index.file.sha1)
            || !exact_url(
                &META_HOSTS,
                &format!("/v1/packages/{}/{}.json", index.file.sha1, index.id),
                &index.file.url,
            )
        {
            return Err(ResourceError::Integrity);
        }
        bytes.clear();
        self.fetch(
            DownloadStage::AssetIndex,
            &index.file.url,
            INDEX_LIMIT,
            Some(index.file.size),
            Some(&index.file.sha1),
            &mut bytes,
        )?;
        let objects = parse_asset_index(&bytes, selector)?;
        Ok(VersionResources { client, objects })
    }

    /// Только карта объектов, без скачивания клиентского JAR.
    pub(crate) fn assets(
        &self,
        id: &str,
        selector: AssetSelector,
    ) -> Result<BTreeMap<String, Asset>, ResourceError> {
        Ok(self.version(id, selector)?.objects)
    }

    pub(crate) fn client(
        &self,
        client: &Download,
        out: &mut dyn Write,
    ) -> Result<(), ResourceError> {
        self.fetch(
            DownloadStage::Client,
            &client.url,
            CLIENT_LIMIT,
            Some(client.size),
            Some(&client.sha1),
            out,
        )
    }

    pub(crate) fn asset(&self, asset: &Asset, limit: u64) -> Result<Vec<u8>, ResourceError> {
        let mut data = Vec::new();
        self.asset_into(asset, limit, &mut data)?;
        Ok(data)
    }

    /// Явная последовательность отдельных объектов использует тот же Agent,
    /// но получает самостоятельный сетевой срок на каждое обращение.
    /// Загрузчик шрифта и метаданных сохраняет общий deadline операции.
    pub(crate) fn asset_into_next(
        &mut self,
        asset: &Asset,
        limit: u64,
        out: &mut dyn Write,
    ) -> Result<(), ResourceError> {
        self.deadline = Instant::now() + TOTAL_TIME;
        self.asset_into(asset, limit, out)
    }

    /// Вызывается только после выбора разрешённого ресурса доменной логикой.
    /// Произвольные URL не принимаются; ошибка не позволяет публиковать поток.
    pub(crate) fn asset_into(
        &self,
        asset: &Asset,
        limit: u64,
        out: &mut dyn Write,
    ) -> Result<(), ResourceError> {
        verify_bounds(asset, limit)?;
        let url = format!(
            "https://resources.download.minecraft.net/{}/{}",
            &asset.hash[..2],
            asset.hash
        );
        self.fetch(
            DownloadStage::Resources,
            &url,
            limit,
            Some(asset.size),
            Some(&asset.hash),
            out,
        )
    }
}

/// События ограничены по частоте; счётчик обновляется только после записи байтов.
struct ProgressWriter<'a> {
    out: &'a mut dyn Write,
    report: &'a dyn Fn(DownloadProgress),
    state: DownloadProgress,
    last: Instant,
}

impl Write for ProgressWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let count = self.out.write(buf)?;
        self.state.bytes += count as u64;
        if self.last.elapsed() >= Duration::from_millis(100) {
            (self.report)(self.state);
            self.last = Instant::now();
        }
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

pub(crate) fn check_cancel(cancel: &AtomicBool) -> Result<(), ResourceError> {
    if cancel.load(Ordering::Acquire) {
        Err(ResourceError::Cancelled)
    } else {
        Ok(())
    }
}

/// Проверка локального объекта тем же алгоритмом размера и SHA-1,
/// без сетевой операции и без загрузки целого payload в память.
pub(crate) fn verify_asset(
    reader: impl Read,
    asset: &Asset,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<(), ResourceError> {
    verify_bounds(asset, limit)?;
    copy_verified(
        reader,
        &mut io::sink(),
        limit,
        Some(asset.size),
        Some(&asset.hash),
        || check_cancel(cancel),
    )
}

fn verify_bounds(asset: &Asset, limit: u64) -> Result<(), ResourceError> {
    if asset.size == 0 || asset.size > limit {
        return Err(ResourceError::Limit);
    }
    if !valid_hash(&asset.hash) {
        return Err(ResourceError::Integrity);
    }
    Ok(())
}

fn copy_verified(
    mut body: impl Read,
    out: &mut dyn Write,
    limit: u64,
    size: Option<u64>,
    sha1: Option<&str>,
    check: impl Fn() -> Result<(), ResourceError>,
) -> Result<(), ResourceError> {
    let mut buffer = [0; 32 * 1024];
    let mut read = 0;
    let mut digest = sha1.map(|_| Sha1::new());
    loop {
        check()?;
        // Читаем сверх предела не более одного байта; не сохраняем его.
        let len = buffer.len().min((limit + 1 - read) as usize);
        let count = match body.read(&mut buffer[..len]) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                check()?;
                return Err(ResourceError::Network);
            }
        };
        read += count as u64;
        if read > limit {
            return Err(ResourceError::Limit);
        }
        if size.is_some_and(|size| read > size) {
            return Err(ResourceError::Integrity);
        }
        let bytes = &buffer[..count];
        if let Some(digest) = &mut digest {
            digest.update(bytes);
        }
        out.write_all(bytes).map_err(|_| ResourceError::Storage)?;
    }
    check()?;
    if size.is_some_and(|size| size != read)
        || sha1.zip(digest).is_some_and(|(expected, digest)| {
            digest
                .finalize()
                .iter()
                .zip(expected.as_bytes().as_chunks::<2>().0.iter())
                .any(|(&byte, pair)| {
                    const HEX: &[u8] = b"0123456789abcdef";
                    *pair != [HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]]
                })
        })
    {
        return Err(ResourceError::Integrity);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn byte_progress_counts_written_data_and_throttles_events() {
        let mut out = Vec::new();
        let events = std::cell::RefCell::new(Vec::new());
        let report = |event| events.borrow_mut().push(event);
        let mut writer = ProgressWriter {
            out: &mut out,
            report: &report,
            state: DownloadProgress {
                stage: DownloadStage::Client,
                bytes: 0,
                total: Some(5),
            },
            last: Instant::now() - Duration::from_secs(1),
        };
        writer.write_all(b"ab").unwrap();
        writer.write_all(b"cde").unwrap();
        assert_eq!(writer.state.bytes, 5);
        assert_eq!(
            events.borrow()[0],
            DownloadProgress {
                stage: DownloadStage::Client,
                bytes: 2,
                total: Some(5)
            }
        );
        assert_eq!(out, b"abcde");
    }

    #[test]
    fn https_transport_returns_error_instead_of_panicking() {
        // Закрытый локальный порт: проверяем создание штатного TLS-транспорта
        // без внешней сети и без отключения проверки сертификатов.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let cancel = AtomicBool::new(false);
        let transfer = Transfer::new(&cancel, &|_| {});
        assert_eq!(
            transfer.fetch(
                DownloadStage::Manifest,
                &format!("https://{address}/"),
                1024,
                None,
                None,
                &mut Vec::new()
            ),
            Err(ResourceError::Network)
        );
    }

    #[test]
    fn version_and_urls_only_accept_exact_safe_addresses() {
        for id in [
            "", "..", "a..b", "../1.21", "a/b", "a\\b", "1.21.", "1?x", "1:2",
        ] {
            assert!(!valid_version(id), "{id}");
        }
        for id in ["1.21.4", "26.2-pre-1", "25w31a", "1_2_3"] {
            assert!(valid_version(id), "{id}");
        }
        let relative = "/v1/packages/abc/1.21.4.json";
        assert!(exact_url(
            &META_HOSTS,
            relative,
            "https://piston-meta.mojang.com/v1/packages/abc/1.21.4.json",
        ));
        for host in [
            "http://piston-meta.mojang.com",
            "https://piston-meta.mojang.com.bad",
            "https://piston-meta.mojang.com:443",
            "https://piston-meta.mojang.com@localhost",
            "https://piston-meta.mojang.com/%2e%2e",
        ] {
            assert!(!exact_url(
                &META_HOSTS,
                relative,
                &format!("{host}{relative}")
            ));
        }
    }

    #[test]
    fn streaming_checks_size_digest_and_cancellation() {
        let hash = "a9993e364706816aba3e25717850c26c9cd0d89d";
        let mut out = Vec::new();
        assert_eq!(
            copy_verified(&b"abc"[..], &mut out, 4, Some(3), Some(hash), || Ok(())),
            Ok(())
        );
        assert_eq!(out, b"abc");
        assert_eq!(
            copy_verified(&b"abcd"[..], &mut Vec::new(), 3, None, None, || Ok(())),
            Err(ResourceError::Limit)
        );
        assert_eq!(
            copy_verified(&b"abd"[..], &mut Vec::new(), 4, Some(3), Some(hash), || Ok(
                ()
            )),
            Err(ResourceError::Integrity)
        );
        assert_eq!(
            copy_verified(&b"ab"[..], &mut Vec::new(), 4, Some(3), Some(hash), || Ok(
                ()
            )),
            Err(ResourceError::Integrity)
        );
        assert_eq!(
            copy_verified(
                &b"abc"[..],
                &mut Vec::new(),
                4,
                Some(3),
                Some(hash),
                || Err(ResourceError::Cancelled)
            ),
            Err(ResourceError::Cancelled)
        );
    }

    #[test]
    fn asset_index_ignores_all_non_font_objects() {
        let objects = parse_asset_index(
            br#"{"objects":{"minecraft/sounds/ignore.ogg":{},"minecraft/font/unifont.zip":{"hash":"x","size":1},"minecraft/lang/ru_ru.json":0}}"#,
            AssetSelector::Fonts,
        ).unwrap();
        assert_eq!(objects.len(), 1);
        assert!(objects.contains_key("minecraft/font/unifont.zip"));
    }

    #[test]
    fn sounds_index_keeps_metadata_but_skips_other_values_and_unsafe_names() {
        let bytes = br#"{"virtual":true,"objects":{
            "minecraft/sounds.json":{"hash":"a9993e364706816aba3e25717850c26c9cd0d89d","size":3},
            "minecraft/sounds/block/test/hit.ogg":{"hash":"a9993e364706816aba3e25717850c26c9cd0d89d","size":3},
            "minecraft/sounds/music/example.ogg":{"hash":"a9993e364706816aba3e25717850c26c9cd0d89d","size":3},
            "minecraft/sounds/../escape.ogg":null,
            "minecraft/sounds/test.mp3":null,
            "minecraft/sounds/Bad.ogg":null,
            "minecraft/sounds/a//b.ogg":null,
            "other/sounds/example.ogg":null,
            "minecraft/font/unifont.zip":null
        }}"#;
        let selected = parse_asset_index(bytes, AssetSelector::SoundMetadata).unwrap();
        assert_eq!(selected.len(), 3);
        assert!(selected.contains_key("minecraft/sounds.json"));
        assert!(selected.contains_key("minecraft/sounds/block/test/hit.ogg"));
        // Каталог содержит только безопасные метаданные имени/размера/хэша;
        // даже музыка в списке не означает её скачивания.
        assert!(selected.contains_key("minecraft/sounds/music/example.ogg"));
    }

    #[test]
    fn sound_index_rejects_bad_hash_zero_size_duplicates_and_excess_entries() {
        let hash = "a9993e364706816aba3e25717850c26c9cd0d89d";
        for malformed in [
            String::from(r#"{"objects":{"minecraft/sounds.json":{"hash":"invalid","size":3}}}"#),
            format!(r#"{{"objects":{{"minecraft/sounds.json":{{"hash":"{hash}","size":0}}}}}}"#),
            format!(
                r#"{{"objects":{{"minecraft/sounds.json":{{"hash":"{hash}","size":3}},"minecraft/sounds.json":{{"hash":"{hash}","size":3}}}}}}"#
            ),
            String::from(r#"{"objects":{},"objects":{}}"#),
            String::from(r#"{"objects":{}} null"#),
        ] {
            assert_eq!(
                parse_asset_index(malformed.as_bytes(), AssetSelector::SoundMetadata),
                Err(ResourceError::Format)
            );
        }
        let assets: BTreeMap<String, Asset> = (0..=MAX_SOUND_INDEX_ENTRIES)
            .map(|index| {
                (
                    format!("minecraft/sounds/test/{index}.ogg"),
                    Asset {
                        hash: hash.into(),
                        size: 3,
                    },
                )
            })
            .collect();
        let bytes = serde_json::to_vec(&serde_json::json!({"objects": assets})).unwrap();
        assert_eq!(
            parse_asset_index(&bytes, AssetSelector::SoundMetadata),
            Err(ResourceError::Format)
        );
    }

    #[test]
    fn font_selector_retains_original_96_entry_limit() {
        let assets: BTreeMap<String, Asset> = (0..=MAX_FONT_ENTRIES)
            .map(|index| {
                (
                    format!("minecraft/font/test/{index}.json"),
                    Asset {
                        hash: "x".into(),
                        size: 1,
                    },
                )
            })
            .collect();
        let bytes = serde_json::to_vec(&serde_json::json!({"objects": assets})).unwrap();
        assert_eq!(
            parse_asset_index(&bytes, AssetSelector::Fonts),
            Err(ResourceError::Format)
        );
    }

    #[test]
    fn locally_cached_object_uses_same_bounded_sha1_and_size_checks_without_network() {
        let cancel = AtomicBool::new(false);
        let asset = Asset {
            hash: "a9993e364706816aba3e25717850c26c9cd0d89d".into(),
            size: 3,
        };
        assert_eq!(verify_asset(&b"abc"[..], &asset, 4, &cancel), Ok(()));
        assert_eq!(
            verify_asset(&b"abd"[..], &asset, 4, &cancel),
            Err(ResourceError::Integrity)
        );
        assert_eq!(
            verify_asset(&b"ab"[..], &asset, 4, &cancel),
            Err(ResourceError::Integrity)
        );
        assert_eq!(
            verify_asset(&b"abcd"[..], &asset, 4, &cancel),
            Err(ResourceError::Integrity)
        );
        assert_eq!(
            verify_asset(&b"abc"[..], &asset, 2, &cancel),
            Err(ResourceError::Limit)
        );
        cancel.store(true, Ordering::Release);
        assert_eq!(
            verify_asset(&b"abc"[..], &asset, 4, &cancel),
            Err(ResourceError::Cancelled)
        );
        let invalid = Asset {
            hash: "x".into(),
            size: 3,
        };
        assert_eq!(
            verify_asset(&b"abc"[..], &invalid, 4, &cancel),
            Err(ResourceError::Integrity)
        );
    }
}
