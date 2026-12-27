//! Игровой порт, сообщённый ядром в новом выводе собственного PTY.
//! Это не проверка доступности порта и не сканирование сокетов.
use std::net::Ipv6Addr;

use alacritty_terminal::vte::{Params, Parser, Perform};

use crate::projects::ServerCoreKind;

const MAX_RECORD_BYTES: usize = 320;
// Для Minecraft/Velocity это верхняя граница наблюдения даже при нестандартном
// формате без Done. В проверенном BungeeCord запуск слушателей асинхронный,
// общего сообщения об окончании старта нет. Его результат ограничен именно
// этим начальным префиксом вывода, а не гарантированной фазой startup.
const MAX_STARTUP_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Minecraft,
    Velocity,
    Bungee,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Finding {
    Pending,
    Port(u16),
    Ambiguous,
}

impl Finding {
    fn port(self) -> Option<u16> {
        match self {
            Self::Port(value) => Some(value),
            _ => None,
        }
    }
}

pub(in crate::terminal) struct Observer {
    parser: Parser,
    record: Record,
    remaining: usize,
}

impl Observer {
    pub(in crate::terminal) fn new(core: ServerCoreKind) -> Self {
        let kind = match core {
            ServerCoreKind::Velocity => Kind::Velocity,
            ServerCoreKind::BungeeCord | ServerCoreKind::Waterfall => Kind::Bungee,
            _ => Kind::Minecraft,
        };
        Self {
            parser: Parser::new(),
            record: Record {
                kind,
                finding: Finding::Pending,
                startup_finished: false,
                text: [0; MAX_RECORD_BYTES],
                len: 0,
                invalid: false,
                carriage_return: false,
            },
            remaining: MAX_STARTUP_BYTES,
        }
    }

    /// Вызывать только после штатной проверки размера управляющих строк
    /// терминала. Вход — новые байты сеанса, не сохранённые логи и не сетка.
    /// `Some(None)` отзывает старое значение при разных портах слушателей.
    pub(in crate::terminal) fn observe(&mut self, bytes: &[u8]) -> Option<Option<u16>> {
        if self.finished() {
            return None;
        }
        let count = self.remaining.min(bytes.len());
        let before = self.record.finding.port();
        self.parser.advance(&mut self.record, &bytes[..count]);
        self.remaining -= count;
        let after = self.record.finding.port();
        (before != after).then_some(after)
    }

    pub(in crate::terminal) fn finished(&self) -> bool {
        self.remaining == 0 || self.record.resolved()
    }
}

struct Record {
    kind: Kind,
    finding: Finding,
    startup_finished: bool,
    text: [u8; MAX_RECORD_BYTES],
    len: usize,
    invalid: bool,
    carriage_return: bool,
}

impl Record {
    fn resolved(&self) -> bool {
        self.startup_finished
            || self.finding == Finding::Ambiguous
            || (self.kind != Kind::Bungee && self.finding != Finding::Pending)
    }

    fn reset(&mut self) {
        self.len = 0;
        self.invalid = false;
        self.carriage_return = false;
    }

    fn finish_line(&mut self) {
        if !self.invalid
            && !self.resolved()
            && let Ok(line) = std::str::from_utf8(&self.text[..self.len])
            && let Some(event) = record_event(self.kind, line)
        {
            match event {
                RecordEvent::Port(port) => {
                    self.finding = match self.finding {
                        Finding::Port(previous) if previous != port => Finding::Ambiguous,
                        _ => Finding::Port(port),
                    };
                }
                RecordEvent::StartupFinished => self.startup_finished = true,
            }
        }
        self.reset();
    }

    fn control(&mut self) {
        if self.carriage_return || self.len == 0 {
            self.reset();
        } else {
            self.invalid = true;
        }
    }
}

impl Perform for Record {
    fn print(&mut self, ch: char) {
        if self.carriage_return {
            self.reset();
        }
        if self.invalid || self.resolved() {
            return;
        }
        if ch.is_ascii() && self.len < self.text.len() {
            self.text[self.len] = ch as u8;
            self.len += 1;
        } else {
            self.invalid = true;
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' => self.finish_line(),
            b'\r' => self.carriage_return = true,
            _ => self.invalid = true,
        }
    }

    fn csi_dispatch(&mut self, _: &Params, _: &[u8], ignore: bool, action: char) {
        // SGR не часть текста. Стирание prompt после CR допустимо,
        // перемещение внутри записи не превращаем в сообщение ядра.
        if ignore || action != 'm' {
            self.control();
        }
    }

    fn esc_dispatch(&mut self, _: &[u8], _: bool, _: u8) {
        self.control();
    }

    fn osc_dispatch(&mut self, _: &[&[u8]], _: bool) {
        self.control();
    }

    fn hook(&mut self, _: &Params, _: &[u8], _: bool, _: char) {
        self.control();
    }
}

fn timestamp(line: &str) -> Option<&str> {
    let (time, tail) = line.split_at_checked(8)?;
    let time = time.as_bytes();
    for (index, &byte) in time.iter().enumerate() {
        if if matches!(index, 2 | 5) {
            byte != b':'
        } else {
            !byte.is_ascii_digit()
        } {
            return None;
        }
    }
    Some(tail)
}

enum RecordEvent {
    Port(u16),
    StartupFinished,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    // Штатные console layouts без имени logger; для Minecraft также
    // полный layout с Server thread. Совпадение строки — не аутентификация.
    Standard,
    VelocityListener,
    VelocityMain,
}

fn record_event(kind: Kind, line: &str) -> Option<RecordEvent> {
    let (message, source) = if let Some(tail) = line.strip_prefix('[').and_then(timestamp) {
        if let Some(message) = tail.strip_prefix(" INFO]: ") {
            (message, Source::Standard)
        } else {
            match kind {
                Kind::Minecraft => (
                    tail.strip_prefix("] [Server thread/INFO]: ")?,
                    Source::Standard,
                ),
                Kind::Velocity => {
                    if let Some(message) = tail.strip_prefix(
                        " INFO] [com.velocitypowered.proxy.network.ConnectionManager]: ",
                    ) {
                        (message, Source::VelocityListener)
                    } else {
                        (
                            tail.strip_prefix(" INFO] [com.velocitypowered.proxy.Velocity]: ")?,
                            Source::VelocityMain,
                        )
                    }
                }
                Kind::Bungee => return None,
            }
        }
    } else if kind == Kind::Bungee {
        (timestamp(line)?.strip_prefix(" [INFO] ")?, Source::Standard)
    } else {
        return None;
    };
    if matches!(source, Source::Standard | Source::VelocityListener) {
        let prefix = match kind {
            Kind::Minecraft => "Starting Minecraft server on ",
            Kind::Velocity | Kind::Bungee => "Listening on ",
        };
        if let Some(address) = message.strip_prefix(prefix) {
            return endpoint_port(address).map(RecordEvent::Port);
        }
    }
    if matches!(source, Source::Standard | Source::VelocityMain) && startup_finished(kind, message)
    {
        return Some(RecordEvent::StartupFinished);
    }
    None
}

fn startup_finished(kind: Kind, message: &str) -> bool {
    let Some((duration, suffix)) = message
        .strip_prefix("Done (")
        .and_then(|message| message.split_once("s)!"))
    else {
        return false;
    };
    // Длительность из ядра/DecimalFormat: цифры, максимум один десятичный
    // разделитель (точка/запятая), без знаков, пробелов или произвольного текста.
    let mut parts = duration.split(['.', ',']);
    let digit_part = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !parts.next().is_some_and(digit_part)
        || !parts.next().is_none_or(digit_part)
        || parts.next().is_some()
    {
        return false;
    }
    match kind {
        Kind::Minecraft => matches!(
            suffix,
            " For help, type \"help\"" | " For help, type \"help\" or \"?\""
        ),
        Kind::Velocity => suffix.is_empty(),
        // Bungee/Waterfall без подтверждённого общего startup-end.
        Kind::Bungee => false,
    }
}

fn endpoint_port(address: &str) -> Option<u16> {
    let (host, port) = address.rsplit_once(':')?;
    if port.is_empty() || port.len() > 5 || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let host = if let Some((name, ip)) = host.split_once('/') {
        if !name.is_empty() && !host_name(name) {
            return None;
        }
        ip
    } else {
        host
    };
    let host = match host.strip_prefix('[') {
        Some(value) => value.strip_suffix(']')?,
        None => host,
    };
    let (ip, scope) = host.split_once('%').unwrap_or((host, ""));
    let ipv6 = (scope.is_empty() || host_name(scope)) && ip.parse::<Ipv6Addr>().is_ok();
    if !(host == "*" || host_name(host) || ipv6) {
        return None;
    }
    port.parse::<u16>().ok().filter(|value| *value != 0)
}

fn host_name(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_complete_minecraft_start_record_with_chunked_vt_and_crlf() {
        let mut observer = Observer::new(ServerCoreKind::Paper);
        assert_eq!(observer.observe(b"> pending\r\x1b[2"), None);
        assert_eq!(
            observer.observe(b"K\x1b[32m[06:27:44 INFO]: Starting Minecraft "),
            None
        );
        assert_eq!(observer.observe(b"server on *:25671\x1b[0m\r"), None);
        assert_eq!(observer.observe(b"\n"), Some(Some(25671)));
        assert!(observer.finished());
        assert_eq!(
            observer.observe(b"[06:27:45 INFO]: Starting Minecraft server on *:25566\n"),
            None
        );
    }

    #[test]
    fn checks_server_thread_and_exact_message_without_guessing_other_ports() {
        let mut observer = Observer::new(ServerCoreKind::Vanilla);
        assert_eq!(
            observer.observe(b"[06:27:44] [Server thread/INFO]: RCON running on 0.0.0.0:25575\n"),
            None
        );
        assert_eq!(
            observer.observe(b"[06:27:44 INFO]: [Plugin] Starting Minecraft server on *:8765\n"),
            None
        );
        assert_eq!(
            observer.observe(
                b"[06:27:44] [Another thread/INFO]: Starting Minecraft server on *:8765\n"
            ),
            None
        );
        assert_eq!(
            observer.observe(b"[06:27:44 INFO]: Starting Minecraft server on *:0\n"),
            None
        );
        assert_eq!(
            observer.observe(
                b"[06:27:44] [Server thread/INFO]: Starting Minecraft server on 0.0.0.0:25564\n"
            ),
            Some(Some(25564))
        );
    }

    #[test]
    fn proxy_profiles_ignore_query_and_clear_ambiguous_listener_ports() {
        let mut velocity = Observer::new(ServerCoreKind::Velocity);
        assert_eq!(
            velocity.observe(b"[14:11:56 INFO]: Listening for GS4 query on /1.2.3.4:25577\n"),
            None
        );
        assert_eq!(velocity.observe(b"[14:11:56 INFO] [com.velocitypowered.proxy.network.ConnectionManager]: Listening on /[::]:25564\n"), Some(Some(25564)));
        assert!(velocity.finished());
        let mut bungee = Observer::new(ServerCoreKind::BungeeCord);
        assert_eq!(
            bungee.observe(b"14:11:56 [INFO] Listening on /0.0.0.0:25565\n"),
            Some(Some(25565))
        );
        assert_eq!(
            bungee.observe(b"14:11:56 [INFO] Listening on /127.0.0.1:25565\n"),
            None
        );
        assert_eq!(
            bungee.observe(b"14:11:56 [INFO] Listening on /127.0.0.1:25566\n"),
            Some(None)
        );
        assert!(bungee.finished());
        let mut waterfall = Observer::new(ServerCoreKind::Waterfall);
        assert_eq!(waterfall.observe(b"14:11:56 [INFO] Listening on /0.0.0.0:25565\n14:11:56 [INFO] Listening on /0.0.0.0:25566\n"), None);
        assert!(waterfall.finished());
    }

    #[test]
    fn rejects_escape_payloads_erased_and_oversized_records() {
        let mut observer = Observer::new(ServerCoreKind::Paper);
        assert_eq!(
            observer.observe(b"\x1b]0;[06:27:44 INFO]: Starting Minecraft server on *:25565\x07\n"),
            None
        );
        assert_eq!(
            observer.observe(
                b"[06:27:44 INFO]: Starting Minecraft server on *:25565\rnot a log record\n"
            ),
            None
        );
        let bytes = vec![b'x'; MAX_RECORD_BYTES + 1];
        assert_eq!(observer.observe(&bytes), None);
        assert_eq!(
            observer.observe(b"[06:27:44 INFO]: Starting Minecraft server on *:25565\n"),
            None
        );
        assert_eq!(
            observer.observe(b"[06:27:44 INFO]: Starting Minecraft server on *:25565\n"),
            Some(Some(25565))
        );
    }

    #[test]
    fn minecraft_done_closes_unknown_port_before_later_records_even_in_same_read() {
        let mut observer = Observer::new(ServerCoreKind::Paper);
        assert_eq!(
            observer.observe(b"[06:27:44 INFO]: Starting Minecraft server on *:0\n"),
            None
        );
        assert_eq!(
            observer
                .observe(b"[06:28:30] [Server thread/INFO]: Done (54.231s)! For help, type \"hel"),
            None
        );
        assert!(!observer.finished());
        assert_eq!(
            observer.observe(b"p\"\r\n[07:39:40 INFO]: Starting Minecraft server on *:8765\n"),
            None
        );
        assert!(observer.finished());
        assert_eq!(
            observer.observe(b"[08:00:00 INFO]: Starting Minecraft server on *:8765\n"),
            None
        );
        let mut old = Observer::new(ServerCoreKind::Spigot);
        assert_eq!(
            old.observe(b"[06:27:44 INFO]: Done (1,58s)! For help, type \"help\" or \"?\"\n"),
            None
        );
        assert!(old.finished());
    }

    #[test]
    fn velocity_done_requires_main_logger_and_rejects_late_listener() {
        let mut observer = Observer::new(ServerCoreKind::Velocity);
        for line in [
            b"[14:11:56 INFO] [com.velocitypowered.proxy.Velocity]: Listening on /127.0.0.1:25577\n".as_slice(),
            b"[14:11:56 INFO] [com.velocitypowered.proxy.network.ConnectionManager]: Done (1.3s)!\n",
            b"[14:11:56 INFO] [plugin]: Done (1.3s)!\n",
            b"[14:11:56 INFO]: [plugin] Done (1.3s)!\n",
            b"[14:11:56 INFO]: Done (1.3s)! Extra text\n",
            b"[14:11:56 INFO]: Done (1.3.4s)!\n",
        ] {
            assert_eq!(observer.observe(line), None);
            assert!(!observer.finished());
        }
        assert_eq!(observer.observe(b"\x1b[32m[14:11:56 INFO] [com.velocitypowered.proxy.Velocity]: Done (1,3s)!\x1b[0m\r\n[17:15:12 INFO]: Listening on /127.0.0.1:8765\n"), None);
        assert!(observer.finished());
        let mut unnamed = Observer::new(ServerCoreKind::Velocity);
        assert_eq!(unnamed.observe(b"[14:11:56 INFO]: Done (1s)!\n"), None);
        assert!(unnamed.finished());
    }

    #[test]
    fn unrelated_done_is_not_minecraft_or_bungee_startup_boundary() {
        let mut observer = Observer::new(ServerCoreKind::Vanilla);
        for line in [
            b"[06:27:44 INFO]: Done (1.3s)!\n".as_slice(),
            b"[06:27:44] [Other thread/INFO]: Done (1.3s)! For help, type \"help\"\n",
            b"[06:27:44 INFO]: [plugin] Done (1.3s)! For help, type \"help\"\n",
            b"[06:27:44 INFO]: Done (1.3s)! For help, type \"help\" extra\n",
        ] {
            assert_eq!(observer.observe(line), None);
            assert!(!observer.finished());
        }
        assert_eq!(
            observer.observe(b"[06:27:44 INFO]: Starting Minecraft server on *:25565\n"),
            Some(Some(25565))
        );
        let mut bungee = Observer::new(ServerCoreKind::BungeeCord);
        assert_eq!(bungee.observe(b"14:11:56 [INFO] Done (1.3s)!\n"), None);
        assert!(!bungee.finished());
        assert_eq!(
            bungee.observe(b"14:11:56 [INFO] Listening on /0.0.0.0:25565\n"),
            Some(Some(25565))
        );
        assert!(!bungee.finished());
    }

    #[test]
    fn bounds_startup_and_validates_endpoints() {
        let mut observer = Observer::new(ServerCoreKind::Paper);
        observer.remaining = 8;
        assert_eq!(
            observer.observe(b"[06:27:44 INFO]: Starting Minecraft server on *:25565\n"),
            None
        );
        assert!(observer.finished());
        assert_eq!(endpoint_port("localhost/127.0.0.1:25565"), Some(25565));
        assert_eq!(endpoint_port("/[fe80::a%eth0]:25579"), Some(25579));
        assert_eq!(endpoint_port("::1:25580"), Some(25580));
        for invalid in [
            ":25565",
            "host:65536",
            "host:+22",
            "host:0",
            "/path/foo:80",
            "[::1]:80 # comment",
            "as a sentence:42",
        ] {
            assert_eq!(endpoint_port(invalid), None, "{invalid}");
        }
    }
}
