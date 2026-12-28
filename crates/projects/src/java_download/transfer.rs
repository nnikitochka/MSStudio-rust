//! HTTPS только к известным узлам официальных каталогов и дистрибутивов.
use super::{JavaDownloadError as Error, JavaPackage, check_cancel};
use std::{
    io::{self, Read, Write},
    sync::Arc,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use ureq::{
    http::{HeaderMap, Uri},
    tls::{RootCerts, TlsConfig, TlsProvider},
    unversioned::{
        resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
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
const MAX_ATTEMPTS: usize = 3;
const MAX_RETRY_AFTER: Duration = Duration::from_secs(5);
const CANCEL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug)]
struct AttemptFailure {
    error: Error,
    retry_after: Option<Duration>,
    retry_allowed: bool,
}

impl From<Error> for AttemptFailure {
    fn from(error: Error) -> Self {
        Self {
            error,
            retry_after: None,
            retry_allowed: error.is_transient(),
        }
    }
}

impl AttemptFailure {
    fn stop(mut self) -> Self {
        self.retry_allowed = false;
        self
    }
}

fn classify_http(status: u16) -> Error {
    match status {
        429 => Error::RateLimited,
        500..=599 => Error::Server,
        _ => Error::Http,
    }
}

fn http_failure(status: u16, headers: &HeaderMap) -> AttemptFailure {
    let mut failure = AttemptFailure::from(classify_http(status));
    if failure.retry_allowed
        && let Some(value) = headers.get("retry-after")
    {
        if headers.get_all("retry-after").iter().count() != 1 {
            return failure.stop();
        }
        let delay = value
            .to_str()
            .ok()
            .and_then(|value| {
                let value = value.trim();
                if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                value.parse::<u64>().ok()
            })
            .map(Duration::from_secs);
        // Не повторяем запрос раньше разрешённого сервером времени.
        // Длинная пауза, HTTP-date и некорректный заголовок завершают
        // текущее действие; не угадываем дату и не зацикливаем клиента.
        if let Some(delay) = delay.filter(|delay| *delay <= MAX_RETRY_AFTER) {
            failure.retry_after = Some(delay);
        } else {
            failure = failure.stop();
        }
    }
    failure
}

fn classify_io(error: &io::Error) -> Error {
    if let Some(error) = error
        .get_ref()
        .and_then(|source| source.downcast_ref::<ureq::Error>())
    {
        return classify_ureq(error);
    }
    use io::ErrorKind::*;
    match error.kind() {
        TimedOut | WouldBlock => Error::Timeout,
        ConnectionRefused | ConnectionReset | ConnectionAborted | BrokenPipe | NotConnected
        | UnexpectedEof | Interrupted | HostUnreachable | NetworkUnreachable | NetworkDown
        | AddrNotAvailable => Error::Connection,
        // Незнакомый сбой нельзя выдавать за временную сеть: это может
        // быть отказ доступа или нарушение протокола.
        _ => Error::UnsafeResponse,
    }
}

fn classify_ureq(error: &ureq::Error) -> Error {
    use ureq::Error as Net;
    match error {
        Net::HostNotFound | Net::Timeout(ureq::Timeout::Resolve) => Error::Dns,
        Net::Timeout(_) => Error::Timeout,
        Net::ConnectionFailed => Error::Connection,
        Net::StatusCode(status) => classify_http(*status),
        Net::Io(error) => classify_io(error),
        Net::Tls(_) | Net::NativeTls(_) | Net::TlsRequired | Net::Pem(_) | Net::Der(_) => {
            Error::Tls
        }
        Net::LargeResponseHeader(..) | Net::BodyExceedsLimit(_) => Error::Limit,
        // В том числе неверный URL, протокол или опасное перенаправление:
        // повтор не должен ослаблять проверку.
        _ => Error::UnsafeResponse,
    }
}

// DefaultResolver отличает свой таймаут, но getaddrinfo может вернуть Io
// произвольного platform-specific kind. Знаем, что отказ произошёл именно
// при разрешении официального DNS-имени, не анализируем текст OS error.
#[derive(Debug, Default)]
struct CatalogResolver(DefaultResolver);
// DefaultResolver владеет собственным ограниченным resolver timeout;
// ОС может закончить getaddrinfo позже. Число попыток и общий срок
// не увеличиваются до завершения системного resolver thread.

impl Resolver for CatalogResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        self.0
            .resolve(uri, config, timeout)
            .map_err(|error| match error {
                ureq::Error::Io(_) => ureq::Error::HostNotFound,
                other => other,
            })
    }
}

struct RetryBudget<'a> {
    deadline: Instant,
    cancel: &'a AtomicBool,
}

impl RetryBudget<'_> {
    fn check(&self) -> Result<(), Error> {
        check_cancel(self.cancel)?;
        if Instant::now() >= self.deadline {
            Err(Error::Timeout)
        } else {
            Ok(())
        }
    }

    fn wait(&self, delay: Duration) -> Result<(), Error> {
        let wake = Instant::now() + delay;
        loop {
            self.check()?;
            let remaining = wake.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(());
            }
            thread::sleep(remaining.min(CANCEL_INTERVAL));
        }
    }

    fn retry<T>(&self, mut fetch: impl FnMut() -> Result<T, AttemptFailure>) -> Result<T, Error> {
        self.retry_with_wait(&mut fetch, |delay| self.wait(delay))
    }

    fn retry_with_wait<T>(
        &self,
        fetch: &mut impl FnMut() -> Result<T, AttemptFailure>,
        mut wait: impl FnMut(Duration) -> Result<(), Error>,
    ) -> Result<T, Error> {
        for attempt in 0..MAX_ATTEMPTS {
            self.check()?;
            match fetch() {
                Ok(data) => {
                    self.check()?;
                    return Ok(data);
                }
                Err(failure) => {
                    check_cancel(self.cancel)?;
                    if !failure.retry_allowed || attempt + 1 == MAX_ATTEMPTS {
                        return Err(failure.error);
                    }

                    let backoff = Duration::from_millis(250 * (1 << attempt));
                    let delay = backoff.max(failure.retry_after.unwrap_or_default());
                    if self.deadline.saturating_duration_since(Instant::now()) <= delay {
                        return Err(failure.error);
                    }
                    wait(delay)?;
                }
            }
        }
        unreachable!("bounded attempts always return after the final result")
    }

    fn metadata(
        &self,
        mut fetch: impl FnMut(&mut dyn Write) -> Result<(), AttemptFailure>,
    ) -> Result<Vec<u8>, Error> {
        self.retry(|| {
            // Не соединяем часть старого JSON с результатом новой попытки.
            let mut data = Vec::new();
            fetch(&mut data)?;
            Ok(data)
        })
    }

    fn archive(
        &self,
        out: &mut dyn Write,
        mut fetch: impl FnMut(&mut dyn Write) -> Result<(), AttemptFailure>,
    ) -> Result<(), Error> {
        self.retry(|| {
            let mut writer = ArchiveAttempt {
                inner: out,
                offered_bytes: false,
            };
            let result = fetch(&mut writer);
            result.map_err(|failure| {
                if writer.offered_bytes {
                    // Установщик уже начал вычислять хеш или записывать
                    // архив; новый запрос не может продолжить этот поток.
                    failure.stop()
                } else {
                    failure
                }
            })
        })
    }
}

struct ArchiveAttempt<'a> {
    inner: &'a mut dyn Write,
    offered_bytes: bool,
}

impl Write for ArchiveAttempt<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.offered_bytes |= !data.is_empty();
        self.inner.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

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
            return Err(ureq::Error::Io(io::Error::from(
                io::ErrorKind::ConnectionAborted,
            )));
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
    budget: RetryBudget<'a>,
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
            .timeout_resolve(Some(Duration::from_secs(15)))
            .timeout_connect(Some(Duration::from_secs(8)))
            .timeout_recv_response(Some(Duration::from_secs(15)))
            .build();
        let connector = TcpConnector::default()
            .chain(GuardConnector(Arc::clone(cancel)))
            .chain(NativeTlsConnector::default());
        let agent = ureq::Agent::with_parts(config, connector, CatalogResolver::default());
        Self {
            agent,
            budget: RetryBudget {
                deadline: Instant::now() + duration,
                cancel,
            },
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
    ) -> Result<(), AttemptFailure> {
        // Каждая попытка начинается с официального исходного URL, а не с
        // подписанного/потенциально истёкшего адреса редиректа.
        let mut uri = checked_url(url, hosts).ok_or(Error::Catalog)?;
        for hop in 0..=MAX_REDIRECTS {
            self.budget.check()?;
            let response = self
                .agent
                .get(uri.clone())
                .header("Accept-Encoding", "identity")
                .config()
                .timeout_global(Some(
                    self.budget
                        .deadline
                        .saturating_duration_since(Instant::now()),
                ))
                .build()
                .call()
                .map_err(|error| {
                    self.budget
                        .check()
                        .err()
                        .unwrap_or_else(|| classify_ureq(&error))
                })?;
            match response.status().as_u16() {
                301 | 302 | 303 | 307 | 308 if hop < MAX_REDIRECTS => {
                    let location = response
                        .headers()
                        .get("location")
                        .and_then(|value| value.to_str().ok())
                        .ok_or(Error::UnsafeResponse)?;
                    uri = redirect(&uri, location, hosts).ok_or(Error::UnsafeResponse)?;
                    continue;
                }
                301 | 302 | 303 | 307 | 308 => return Err(Error::UnsafeResponse.into()),
                404 if missing_ok => return Ok(()),
                200 => {}
                status => return Err(http_failure(status, response.headers())),
            }
            if response
                .headers()
                .get("content-encoding")
                .is_some_and(|header| !header.as_bytes().eq_ignore_ascii_case(b"identity"))
            {
                return Err(Error::UnsafeResponse.into());
            }
            if let Some(length) = response.body().content_length() {
                if length > max {
                    return Err(Error::Limit.into());
                }
                if expected.is_some_and(|size| size != length) {
                    return Err(Error::Integrity.into());
                }
            }
            let mut reader = response.into_body().into_reader();
            let mut buffer = [0u8; 32 * 1024];
            let mut total = 0u64;
            loop {
                self.budget.check()?;
                let size = reader.read(&mut buffer).map_err(|error| {
                    self.budget
                        .check()
                        .err()
                        .unwrap_or_else(|| classify_io(&error))
                })?;
                if size == 0 {
                    break;
                }
                total = total.checked_add(size as u64).ok_or(Error::Limit)?;
                if total > max {
                    return Err(Error::Limit.into());
                }
                out.write_all(&buffer[..size]).map_err(|_| {
                    if self.budget.cancel.load(Ordering::Relaxed) {
                        Error::Cancelled
                    } else {
                        Error::Storage
                    }
                })?;
            }
            self.budget.check()?;
            if expected.is_some_and(|size| size != total) {
                return Err(Error::Integrity.into());
            }
            return Ok(());
        }
        Err(Error::UnsafeResponse.into())
    }

    pub(super) fn metadata(
        &self,
        url: &str,
        hosts: &[&str],
        max: u64,
        missing_ok: bool,
    ) -> Result<Vec<u8>, Error> {
        self.budget
            .metadata(|data| self.fetch(url, hosts, max, None, missing_ok, data))
    }

    pub(super) fn archive(&self, package: &JavaPackage, out: &mut dyn Write) -> Result<(), Error> {
        self.budget.archive(out, |writer| {
            self.fetch(
                &package.url,
                ARCHIVE_HOSTS,
                package.archive_size,
                Some(package.archive_size),
                false,
                writer,
            )
        })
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

    fn budget(cancel: &AtomicBool) -> RetryBudget<'_> {
        RetryBudget {
            deadline: Instant::now() + Duration::from_secs(10),
            cancel,
        }
    }

    #[test]
    fn temporary_dns_and_reset_retries_metadata_with_a_fresh_buffer() {
        let cancel = AtomicBool::new(false);
        let budget = budget(&cancel);
        let mut attempts = 0;
        let result = budget
            .metadata(|out| {
                attempts += 1;
                match attempts {
                    1 => Err(Error::Dns.into()),
                    2 => {
                        out.write_all(b"partial").unwrap();
                        Err(Error::Connection.into())
                    }
                    _ => {
                        out.write_all(b"complete").unwrap();
                        Ok(())
                    }
                }
            })
            .unwrap();
        assert_eq!(attempts, 3);
        assert_eq!(result, b"complete");
    }

    #[test]
    fn exactly_three_attempts_and_one_original_deadline() {
        let cancel = AtomicBool::new(false);
        let budget = budget(&cancel);
        let mut attempts = 0;
        let mut delays = Vec::new();
        let result: Result<(), Error> = budget.retry_with_wait(
            &mut || {
                attempts += 1;
                Err(Error::Server.into())
            },
            |delay| {
                delays.push(delay);
                Ok(())
            },
        );
        assert_eq!(result, Err(Error::Server));
        assert_eq!(attempts, 3);
        assert_eq!(
            delays,
            [Duration::from_millis(250), Duration::from_millis(500)]
        );
        let short = RetryBudget {
            deadline: Instant::now() + Duration::from_millis(100),
            cancel: &cancel,
        };
        let mut attempts = 0;
        let result: Result<(), Error> = short.retry_with_wait(
            &mut || {
                attempts += 1;
                Err(Error::Timeout.into())
            },
            |_| panic!("cannot wait past original deadline"),
        );
        assert_eq!(attempts, 1);
        assert_eq!(result, Err(Error::Timeout));
    }

    #[test]
    fn permanent_errors_and_cancellation_stop_without_retry() {
        let cancel = AtomicBool::new(false);
        let budget = budget(&cancel);
        for error in [
            Error::UnsafeResponse,
            Error::Tls,
            Error::Http,
            Error::Integrity,
            Error::Limit,
            Error::Storage,
            Error::Catalog,
            Error::Cancelled,
        ] {
            let mut attempts = 0;
            let result: Result<(), Error> = budget.retry_with_wait(
                &mut || {
                    attempts += 1;
                    Err(error.into())
                },
                |_| panic!("permanent error must not retry"),
            );
            assert_eq!(result, Err(error));
            assert_eq!(attempts, 1);
        }
        let mut attempts = 0;
        let result: Result<(), Error> = budget.retry_with_wait(
            &mut || {
                attempts += 1;
                Err(Error::Connection.into())
            },
            |delay| {
                cancel.store(true, Ordering::Relaxed);
                budget.wait(delay)
            },
        );
        assert_eq!(attempts, 1);
        assert_eq!(result, Err(Error::Cancelled));
    }

    #[test]
    fn archive_retries_only_before_first_bytes_are_offered_to_installer() {
        let cancel = AtomicBool::new(false);
        let budget = budget(&cancel);
        let mut attempts = 0;
        let mut out = Vec::new();
        budget
            .archive(&mut out, |writer| {
                attempts += 1;
                if attempts == 1 {
                    return Err(Error::Timeout.into());
                }
                writer.write_all(b"verified-archive").unwrap();
                Ok(())
            })
            .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(out, b"verified-archive");

        let mut attempts = 0;
        let mut out = Vec::new();
        assert_eq!(
            budget.archive(&mut out, |writer| {
                attempts += 1;
                writer.write_all(b"partial archive").unwrap();
                Err(Error::Connection.into())
            }),
            Err(Error::Connection)
        );
        assert_eq!(attempts, 1);
        assert_eq!(out, b"partial archive");
    }

    #[test]
    fn archive_writer_error_after_partial_acceptance_does_not_retry() {
        struct ShortWriter(Vec<u8>);
        impl Write for ShortWriter {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                if self.0.is_empty() {
                    self.0.extend_from_slice(&data[..1]);
                    Ok(1)
                } else {
                    Err(io::Error::other("fixture storage failure"))
                }
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let cancel = AtomicBool::new(false);
        let budget = budget(&cancel);
        let mut attempts = 0;
        let mut out = ShortWriter(Vec::new());
        assert_eq!(
            budget.archive(&mut out, |writer| {
                attempts += 1;
                writer
                    .write_all(b"abc")
                    .map_err(|_| AttemptFailure::from(Error::Storage))
            }),
            Err(Error::Storage)
        );
        assert_eq!(attempts, 1);
        assert_eq!(out.0, b"a");
    }

    #[test]
    fn retry_after_never_retries_earlier_than_a_server_has_allowed() {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", "3".parse().unwrap());
        let failure = http_failure(429, &headers);
        assert_eq!(failure.error, Error::RateLimited);
        assert!(failure.retry_allowed);
        assert_eq!(failure.retry_after, Some(Duration::from_secs(3)));

        let cancel = AtomicBool::new(false);
        let budget = budget(&cancel);
        let mut calls = 0;
        let mut delays = Vec::new();
        assert_eq!(
            budget.retry_with_wait(
                &mut || {
                    calls += 1;
                    if calls == 1 { Err(failure) } else { Ok(()) }
                },
                |delay| {
                    delays.push(delay);
                    Ok(())
                },
            ),
            Ok(())
        );
        assert_eq!(delays, [Duration::from_secs(3)]);

        for retry_after in ["120", "garbage", "Wed, 21 Oct 2015 07:28:00 GMT", "-1"] {
            headers.insert("retry-after", retry_after.parse().unwrap());
            assert!(!http_failure(429, &headers).retry_allowed);
        }
        headers.insert("retry-after", "2".parse().unwrap());
        headers.append("retry-after", "100".parse().unwrap());
        assert!(!http_failure(429, &headers).retry_allowed);
        let headers = HeaderMap::new();
        assert!(http_failure(429, &headers).retry_allowed);
        assert!(http_failure(503, &headers).retry_allowed);
        for status in [400, 401, 403, 404, 408, 411] {
            assert!(!http_failure(status, &headers).retry_allowed);
        }
    }

    #[test]
    fn classifies_wrapped_transport_faults_without_retrying_tls_or_protocol() {
        use io::ErrorKind;
        use ureq::{Error as Net, Timeout};
        assert_eq!(classify_ureq(&Net::HostNotFound), Error::Dns);
        assert_eq!(classify_ureq(&Net::Timeout(Timeout::Resolve)), Error::Dns);
        assert_eq!(
            classify_ureq(&Net::Timeout(Timeout::Connect)),
            Error::Timeout
        );
        assert_eq!(
            classify_io(&io::Error::other(Net::Timeout(Timeout::RecvBody))),
            Error::Timeout
        );
        assert_eq!(
            classify_io(&io::Error::from(ErrorKind::ConnectionReset)),
            Error::Connection
        );
        assert_eq!(
            classify_io(&io::Error::from(ErrorKind::UnexpectedEof)),
            Error::Connection
        );
        assert_eq!(classify_ureq(&Net::Tls("invalid certificate")), Error::Tls);
        assert_eq!(classify_ureq(&Net::RedirectFailed), Error::UnsafeResponse);
        assert_eq!(classify_ureq(&Net::TooManyRedirects), Error::UnsafeResponse);
        assert_eq!(
            classify_ureq(&Net::LargeResponseHeader(100, 10)),
            Error::Limit
        );
        assert_eq!(classify_ureq(&Net::StatusCode(500)), Error::Server);
        assert_eq!(classify_ureq(&Net::StatusCode(429)), Error::RateLimited);
        assert_eq!(classify_ureq(&Net::StatusCode(404)), Error::Http);
    }
}
