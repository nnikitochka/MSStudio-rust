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
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, Visitor},
};
use sha1::{Digest, Sha1};

use super::{DownloadProgress, DownloadStage, FontError};

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const META_HOSTS: [&str; 2] = ["piston-meta.mojang.com", "launchermeta.mojang.com"];
const DATA_HOSTS: [&str; 2] = ["piston-data.mojang.com", "launcher.mojang.com"];
const MANIFEST_LIMIT: u64 = 2 * 1024 * 1024;
const VERSION_LIMIT: u64 = 512 * 1024;
const INDEX_LIMIT: u64 = 3 * 1024 * 1024;
pub(super) const CLIENT_LIMIT: u64 = 96 * 1024 * 1024;
const TOTAL_TIME: Duration = Duration::from_secs(90);
const REQUEST_TIME: Duration = Duration::from_secs(55);
const MAX_INDEX_OBJECTS: usize = 96;

pub(super) fn valid_version(id: &str) -> bool {
    id.len() <= 64
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn valid_hash(hash: &str) -> bool {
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
pub(super) struct Download {
    url: String,
    sha1: String,
    size: u64,
}

#[derive(Deserialize)]
pub(super) struct Asset {
    hash: String,
    size: u64,
}

#[derive(Deserialize)]
struct AssetIndex {
    #[serde(deserialize_with = "font_objects")]
    objects: BTreeMap<String, Asset>,
}

fn font_objects<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, Asset>, D::Error> {
    struct FontObjects;
    impl<'de> Visitor<'de> for FontObjects {
        type Value = BTreeMap<String, Asset>;

        fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            out.write_str("объекты индекса ресурсов Mojang")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut selected = BTreeMap::new();
            while let Some(name) = map.next_key::<String>()? {
                if super::resources::resource_limit(&name).is_none() {
                    map.next_value::<IgnoredAny>()?;
                    continue;
                }
                if selected.len() >= MAX_INDEX_OBJECTS
                    || selected.insert(name, map.next_value()?).is_some()
                {
                    return Err(serde::de::Error::custom("недопустимый индекс шрифтов"));
                }
            }
            Ok(selected)
        }
    }
    deserializer.deserialize_map(FontObjects)
}

pub(super) struct Transfer<'a> {
    agent: ureq::Agent,
    deadline: Instant,
    cancel: &'a AtomicBool,
    report: &'a dyn Fn(DownloadProgress),
}

impl<'a> Transfer<'a> {
    pub(super) fn new(cancel: &'a AtomicBool, report: &'a dyn Fn(DownloadProgress)) -> Self {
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

    pub(super) fn check(&self) -> Result<(), FontError> {
        check_cancel(self.cancel)?;
        if Instant::now() >= self.deadline {
            return Err(FontError::Network);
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
    ) -> Result<(), FontError> {
        (self.report)(DownloadProgress {
            stage,
            bytes: 0,
            total: size,
        });
        self.check()?;
        if size.is_some_and(|size| size == 0 || size > limit) {
            return Err(FontError::Limit);
        }
        if sha1.is_some_and(|hash| !valid_hash(hash)) {
            return Err(FontError::Integrity);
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
            .map_err(|_| self.check().err().unwrap_or(FontError::Network))?;
        if reply.status().as_u16() != 200
            || reply
                .headers()
                .get("content-encoding")
                .is_some_and(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
        {
            return Err(FontError::Network);
        }
        if let Some(length) = reply.body().content_length() {
            if length > limit {
                return Err(FontError::Limit);
            }
            if size.is_some_and(|size| size != length) {
                return Err(FontError::Integrity);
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

    pub(super) fn version(
        &self,
        id: &str,
    ) -> Result<(Download, BTreeMap<String, Asset>), FontError> {
        if !valid_version(id) {
            return Err(FontError::InvalidVersion);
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
        let root: VersionIndex = serde_json::from_slice(&bytes).map_err(|_| FontError::Format)?;
        let mut matches = root.versions.into_iter().filter(|entry| entry.id == id);
        let entry = matches.next().ok_or(FontError::VersionNotFound)?;
        if matches.next().is_some()
            || !valid_hash(&entry.sha1)
            || !exact_url(
                &META_HOSTS,
                &format!("/v1/packages/{}/{id}.json", entry.sha1),
                &entry.url,
            )
        {
            return Err(FontError::Integrity);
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
            serde_json::from_slice(&bytes).map_err(|_| FontError::Format)?;
        if version.id != id {
            return Err(FontError::Integrity);
        }
        let client = version.downloads.client;
        if !valid_hash(&client.sha1)
            || !exact_url(
                &DATA_HOSTS,
                &format!("/v1/objects/{}/client.jar", client.sha1),
                &client.url,
            )
        {
            return Err(FontError::Integrity);
        }
        let Some(index) = version.asset_index else {
            return Ok((client, BTreeMap::new()));
        };
        if !valid_version(&index.id)
            || !valid_hash(&index.file.sha1)
            || !exact_url(
                &META_HOSTS,
                &format!("/v1/packages/{}/{}.json", index.file.sha1, index.id),
                &index.file.url,
            )
        {
            return Err(FontError::Integrity);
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
        let index: AssetIndex = serde_json::from_slice(&bytes).map_err(|_| FontError::Format)?;
        Ok((client, index.objects))
    }

    pub(super) fn client(&self, client: &Download, out: &mut dyn Write) -> Result<(), FontError> {
        self.fetch(
            DownloadStage::Client,
            &client.url,
            CLIENT_LIMIT,
            Some(client.size),
            Some(&client.sha1),
            out,
        )
    }

    pub(super) fn asset(&self, asset: &Asset, limit: u64) -> Result<Vec<u8>, FontError> {
        if !valid_hash(&asset.hash) {
            return Err(FontError::Integrity);
        }
        let url = format!(
            "https://resources.download.minecraft.net/{}/{}",
            &asset.hash[..2],
            asset.hash
        );
        let mut data = Vec::new();
        self.fetch(
            DownloadStage::Resources,
            &url,
            limit,
            Some(asset.size),
            Some(&asset.hash),
            &mut data,
        )?;
        Ok(data)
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

pub(super) fn check_cancel(cancel: &AtomicBool) -> Result<(), FontError> {
    if cancel.load(Ordering::Acquire) {
        Err(FontError::Cancelled)
    } else {
        Ok(())
    }
}

fn copy_verified(
    mut body: impl Read,
    out: &mut dyn Write,
    limit: u64,
    size: Option<u64>,
    sha1: Option<&str>,
    check: impl Fn() -> Result<(), FontError>,
) -> Result<(), FontError> {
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
                return Err(FontError::Network);
            }
        };
        read += count as u64;
        if read > limit {
            return Err(FontError::Limit);
        }
        if size.is_some_and(|size| read > size) {
            return Err(FontError::Integrity);
        }
        let bytes = &buffer[..count];
        if let Some(digest) = &mut digest {
            digest.update(bytes);
        }
        out.write_all(bytes).map_err(|_| FontError::Storage)?;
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
        return Err(FontError::Integrity);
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
            Err(FontError::Network)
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
            Err(FontError::Limit)
        );
        assert_eq!(
            copy_verified(&b"abd"[..], &mut Vec::new(), 4, Some(3), Some(hash), || Ok(
                ()
            )),
            Err(FontError::Integrity)
        );
        assert_eq!(
            copy_verified(&b"ab"[..], &mut Vec::new(), 4, Some(3), Some(hash), || Ok(
                ()
            )),
            Err(FontError::Integrity)
        );
        assert_eq!(
            copy_verified(
                &b"abc"[..],
                &mut Vec::new(),
                4,
                Some(3),
                Some(hash),
                || Err(FontError::Cancelled)
            ),
            Err(FontError::Cancelled)
        );
    }

    #[test]
    fn asset_index_ignores_all_non_font_objects() {
        let index: AssetIndex = serde_json::from_str(
            r#"{"objects":{"minecraft/sounds/ignore.ogg":{},"minecraft/font/unifont.zip":{"hash":"x","size":1},"minecraft/lang/ru_ru.json":0}}"#,
        )
        .unwrap();
        assert_eq!(index.objects.len(), 1);
        assert!(index.objects.contains_key("minecraft/font/unifont.zip"));
    }
}
