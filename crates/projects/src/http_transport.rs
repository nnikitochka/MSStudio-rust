//! Общие безопасные диагностические категории HTTPS и системный DNS.
use std::{io, time::Duration};
use ureq::{
    http::{HeaderMap, Uri},
    unversioned::{
        resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
        transport::NextTimeout,
    },
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HttpFailure {
    Dns,
    Timeout,
    Connection,
    RateLimited,
    Server,
    Http,
    Tls,
    Limit,
    UnsafeResponse,
}

impl HttpFailure {
    pub(crate) fn transient(self) -> bool {
        matches!(
            self,
            Self::Dns | Self::Timeout | Self::Connection | Self::RateLimited | Self::Server
        )
    }
}

pub(crate) fn classify_http(status: u16) -> HttpFailure {
    match status {
        429 => HttpFailure::RateLimited,
        500..=599 => HttpFailure::Server,
        _ => HttpFailure::Http,
    }
}

/// Некорректный или слишком длинный Retry-After завершает действие:
/// не повторяем раньше разрешённого сервером времени.
pub(crate) fn retry_after(headers: &HeaderMap) -> Result<Option<Duration>, ()> {
    let Some(value) = headers.get("retry-after") else {
        return Ok(None);
    };
    if headers.get_all("retry-after").iter().count() != 1 {
        return Err(());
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
    delay
        .filter(|delay| *delay <= Duration::from_secs(5))
        .map(Some)
        .ok_or(())
}

pub(crate) fn classify_io(error: &io::Error) -> HttpFailure {
    if let Some(error) = error
        .get_ref()
        .and_then(|source| source.downcast_ref::<ureq::Error>())
    {
        return classify_ureq(error);
    }
    use io::ErrorKind::*;
    match error.kind() {
        TimedOut | WouldBlock => HttpFailure::Timeout,
        ConnectionRefused | ConnectionReset | ConnectionAborted | BrokenPipe | NotConnected
        | UnexpectedEof | Interrupted | HostUnreachable | NetworkUnreachable | NetworkDown
        | AddrNotAvailable => HttpFailure::Connection,
        _ => HttpFailure::UnsafeResponse,
    }
}

pub(crate) fn classify_ureq(error: &ureq::Error) -> HttpFailure {
    use ureq::Error as Net;
    match error {
        Net::HostNotFound | Net::Timeout(ureq::Timeout::Resolve) => HttpFailure::Dns,
        Net::Timeout(_) => HttpFailure::Timeout,
        Net::ConnectionFailed => HttpFailure::Connection,
        Net::StatusCode(status) => classify_http(*status),
        Net::Io(error) => classify_io(error),
        Net::Tls(_) | Net::NativeTls(_) | Net::TlsRequired | Net::Pem(_) | Net::Der(_) => {
            HttpFailure::Tls
        }
        Net::LargeResponseHeader(..) | Net::BodyExceedsLimit(_) => HttpFailure::Limit,
        // Неправильный протокол, TLS и перенаправления не повод ослабить проверку.
        _ => HttpFailure::UnsafeResponse,
    }
}

/// DefaultResolver владеет ограниченным ожиданием системного getaddrinfo.
/// ОС может закончить фоновый lookup позже; собственных DNS-серверов,
/// IP-адресов или отключения TLS здесь нет.
#[derive(Debug, Default)]
pub(crate) struct SystemResolver(DefaultResolver);

impl Resolver for SystemResolver {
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
