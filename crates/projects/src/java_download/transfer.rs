//! HTTPS только к известным узлам официальных каталогов и дистрибутивов.
use super::{JavaDownloadError as Error, JavaPackage, check_cancel};
use std::{
    io::{self, Read, Write},
    sync::Arc,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use ureq::{
    http::Uri,
    tls::{RootCerts, TlsConfig, TlsProvider},
    unversioned::{
        resolver::DefaultResolver,
        transport::{
            self, Buffers, ConnectionDetails, Connector, NativeTlsConnector, NextTimeout,
            TcpConnector, Transport,
        },
    },
};

pub(super) const JETBRAINS_HOSTS: &[&str] =
    &["download.jetbrains.com", "download-cdn.jetbrains.com"];
pub(super) const ADOPTIUM_HOSTS: &[&str] = &["api.adoptium.net"];
const ARCHIVE_HOSTS: &[&str] = &[
    "github.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
    "github-releases.githubusercontent.com",
    "cdn.azul.com",
    "download.java.net",
    "corretto.aws",
    "cache-redirector.jetbrains.com",
    "download.jetbrains.com",
    "download-cdn.jetbrains.com",
    "aka.ms",
    "download.microsoft.com",
    "download.visualstudio.microsoft.com",
    "d2xrhe97vsfxuc.cloudfront.net",
    "download.oracle.com",
];
pub(super) const CATALOG_TIME: Duration = Duration::from_secs(40);
pub(super) const ARCHIVE_TIME: Duration = Duration::from_secs(20 * 60);
const MAX_REDIRECTS: usize = 6;

fn checked_url(url: &str, hosts: &[&str]) -> Option<Uri> {
    if url.len() > 8192
        || !url.starts_with("https://")
        || url
            .bytes()
            .any(|byte| byte.is_ascii_control() || matches!(byte, b'\\' | b'#'))
    {
        return None;
    }
    let parsed = url.parse::<Uri>().ok()?;
    let host = parsed.host()?;
    // Не допускаем userinfo, нестандартные порты, IP вместо официального имени,
    // подстановки по суффиксу и протокол-relative redirects.
    if parsed.scheme_str() != Some("https")
        || !hosts
            .iter()
            .any(|allowed| host.eq_ignore_ascii_case(allowed))
        || !parsed.authority()?.as_str().eq_ignore_ascii_case(host)
        || !parsed.path().starts_with('/')
    {
        return None;
    }
    Some(parsed)
}

pub(super) fn valid_archive_url(url: &str) -> bool {
    checked_url(url, ARCHIVE_HOSTS).is_some()
}

fn redirect(from: &Uri, location: &str, hosts: &[&str]) -> Option<Uri> {
    if location.starts_with('/') && !location.starts_with("//") {
        let url = format!("https://{}{location}", from.authority()?);
        checked_url(&url, hosts)
    } else {
        checked_url(location, hosts)
    }
}

// Используем штатные TCP и NativeTLS коннекторы ureq. Ограничиваем отдельное
// ожидание сокета, чтобы отмена не зависела до 20 минут от зависшего чтения
// TLS body. Это публичная точка расширения точной закреплённой версии ureq.
#[derive(Debug)]
struct GuardConnector(Arc<AtomicBool>);

#[derive(Debug)]
struct GuardTransport<T> {
    inner: T,
    cancel: Arc<AtomicBool>,
}

impl<T: Transport> Connector<T> for GuardConnector {
    type Out = GuardTransport<T>;

    fn connect(
        &self,
        _details: &ConnectionDetails,
        chained: Option<T>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        Ok(chained.map(|inner| GuardTransport {
            inner,
            cancel: Arc::clone(&self.0),
        }))
    }
}

impl<T> GuardTransport<T> {
    fn guarded_timeout(&self, timeout: NextTimeout) -> Result<NextTimeout, ureq::Error> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(ureq::Error::Io(io::Error::from(io::ErrorKind::Interrupted)));
        }
        Ok(NextTimeout {
            after: timeout.after.min(transport::time::Duration::from_secs(8)),
            ..timeout
        })
    }
}

impl<T: Transport> Transport for GuardTransport<T> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }
    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        let timeout = self.guarded_timeout(timeout)?;
        self.inner.transmit_output(amount, timeout)
    }
    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let timeout = self.guarded_timeout(timeout)?;
        self.inner.await_input(timeout)
    }
    fn is_open(&mut self) -> bool {
        !self.cancel.load(Ordering::Relaxed) && self.inner.is_open()
    }
    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

pub(super) struct Transfer<'a> {
    agent: ureq::Agent,
    deadline: Instant,
    cancel: &'a AtomicBool,
}

impl<'a> Transfer<'a> {
    pub(super) fn new(cancel: &'a Arc<AtomicBool>, duration: Duration) -> Self {
        let config = ureq::Agent::config_builder()
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .https_only(true)
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .max_response_header_size(32 * 1024)
            .timeout_resolve(Some(Duration::from_secs(8)))
            .timeout_connect(Some(Duration::from_secs(8)))
            .timeout_recv_response(Some(Duration::from_secs(15)))
            .build();
        let connector = TcpConnector::default()
            .chain(GuardConnector(Arc::clone(cancel)))
            .chain(NativeTlsConnector::default());
        let agent = ureq::Agent::with_parts(config, connector, DefaultResolver::default());
        Self {
            agent,
            deadline: Instant::now() + duration,
            cancel,
        }
    }

    fn check(&self) -> Result<(), Error> {
        check_cancel(self.cancel)?;
        if Instant::now() >= self.deadline {
            Err(Error::Network)
        } else {
            Ok(())
        }
    }

    fn fetch(
        &self,
        url: &str,
        hosts: &[&str],
        max: u64,
        expected: Option<u64>,
        missing_ok: bool,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        let mut uri = checked_url(url, hosts).ok_or(Error::Catalog)?;
        for hop in 0..=MAX_REDIRECTS {
            self.check()?;
            let response = self
                .agent
                .get(uri.clone())
                .header("Accept-Encoding", "identity")
                .config()
                .timeout_global(Some(
                    self.deadline.saturating_duration_since(Instant::now()),
                ))
                .build()
                .call()
                .map_err(|_| self.check().err().unwrap_or(Error::Network))?;
            match response.status().as_u16() {
                301 | 302 | 303 | 307 | 308 if hop < MAX_REDIRECTS => {
                    let location = response
                        .headers()
                        .get("location")
                        .and_then(|value| value.to_str().ok())
                        .ok_or(Error::Network)?;
                    uri = redirect(&uri, location, hosts).ok_or(Error::Network)?;
                    continue;
                }
                404 if missing_ok => return Ok(()),
                200 => {}
                _ => return Err(Error::Network),
            }
            if response
                .headers()
                .get("content-encoding")
                .is_some_and(|header| !header.as_bytes().eq_ignore_ascii_case(b"identity"))
            {
                return Err(Error::Network);
            }
            if let Some(length) = response.body().content_length() {
                if length > max {
                    return Err(Error::Limit);
                }
                if expected.is_some_and(|size| size != length) {
                    return Err(Error::Integrity);
                }
            }
            let mut reader = response.into_body().into_reader();
            let mut buffer = [0u8; 32 * 1024];
            let mut total = 0u64;
            loop {
                self.check()?;
                let size = reader
                    .read(&mut buffer)
                    .map_err(|_| self.check().err().unwrap_or(Error::Network))?;
                if size == 0 {
                    break;
                }
                total = total.checked_add(size as u64).ok_or(Error::Limit)?;
                if total > max {
                    return Err(Error::Limit);
                }
                out.write_all(&buffer[..size])
                    .map_err(|_| self.check().err().unwrap_or(Error::Storage))?;
            }
            self.check()?;
            if expected.is_some_and(|size| size != total) {
                return Err(Error::Integrity);
            }
            return Ok(());
        }
        Err(Error::Network)
    }

    pub(super) fn metadata(
        &self,
        url: &str,
        hosts: &[&str],
        max: u64,
        missing_ok: bool,
    ) -> Result<Vec<u8>, Error> {
        let mut data = Vec::new();
        self.fetch(url, hosts, max, None, missing_ok, &mut data)?;
        Ok(data)
    }

    pub(super) fn archive(&self, package: &JavaPackage, out: &mut dyn Write) -> Result<(), Error> {
        self.fetch(
            &package.url,
            ARCHIVE_HOSTS,
            package.archive_size,
            Some(package.archive_size),
            false,
            out,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_and_archive_redirects_only_allow_exact_official_https_authority() {
        let base = checked_url(
            "https://download.jetbrains.com/jdk/feed/v1/jdks.json",
            JETBRAINS_HOSTS,
        )
        .unwrap();
        assert!(
            redirect(
                &base,
                "https://download-cdn.jetbrains.com/feed",
                JETBRAINS_HOSTS
            )
            .is_some()
        );
        assert!(redirect(&base, "/new-feed", JETBRAINS_HOSTS).is_some());
        for bad in [
            "http://download.jetbrains.com/feed",
            "https://download.jetbrains.com.evil.test/feed",
            "https://bad@download.jetbrains.com/feed",
            "https://download.jetbrains.com:123/feed",
            "//evil.test/feed",
            "https://127.0.0.1/feed",
            "https://download.jetbrains.com/#secret",
            "https://github.com/archive",
        ] {
            assert!(redirect(&base, bad, JETBRAINS_HOSTS).is_none(), "{bad}");
        }
        assert!(valid_archive_url(
            "https://github.com/adoptium/releases/download/jre.tar.gz"
        ));
        let base = checked_url(
            "https://github.com/adoptium/releases/download/jre.tar.gz",
            ARCHIVE_HOSTS,
        )
        .unwrap();
        assert!(
            redirect(
                &base,
                "https://release-assets.githubusercontent.com/asset?temporary=signature",
                ARCHIVE_HOSTS
            )
            .is_some()
        );
        assert!(!valid_archive_url("https://github.com.evil.test/archive"));
    }
}
