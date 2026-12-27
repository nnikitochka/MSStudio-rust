//! Доказательство пересечения заданного bind с TCP LISTEN в Linux.
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    time::{Duration, Instant},
};

use rustix::{
    io::Errno,
    net::{self, AddressFamily, SocketFlags, SocketType, sockopt},
};

use super::{Address, Check, Observation, ProcessOwner};
use crate::projects::ProcessIdentity;

const MAX_TCP_TABLE: u64 = 2 * 1024 * 1024;
const MAX_OWNER_SCAN: Duration = Duration::from_millis(120);
const MAX_PROCESSES: usize = 4096;
const MAX_FDS: usize = 32_768;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Listener {
    addr: IpAddr,
    inode: u64,
}

pub(super) fn check((target, port): (Address, u16)) -> Check<Observation> {
    let v4 = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
    let v6 = IpAddr::V6(Ipv6Addr::UNSPECIFIED);
    let families = match target {
        Address::Ip(addr) if !addr.is_unspecified() => [Some(addr.to_canonical()), None],
        Address::Ip(_) | Address::Any => [Some(v4), Some(v6)],
    };
    let mut free = true;
    let failed = families.map(|addr| {
        let addr = addr?;
        let result = probe(SocketAddr::new(addr, port));
        free &= result.is_ok();
        (result == Err(Errno::ADDRINUSE)).then_some(addr)
    });
    if failed.iter().all(Option::is_none) {
        return if free {
            Check::NotObserved
        } else {
            Check::Unknown
        };
    }
    let Some(initial) = listeners(port) else {
        return Check::Unknown;
    };
    let direct = |entry: &Listener| {
        failed
            .into_iter()
            .flatten()
            .any(|addr| intersects(addr, entry.addr))
    };
    let mut matched = initial.iter().filter(|entry| direct(entry));
    let first = matched.next().or_else(|| {
        // Linux не раскрывает через tcp6, является ли :: IPv6-only.
        // В сочетании с отказом bind IPv4 это только кандидат. Не
        // приписываем ему чужой сокет и не показываем неподтверждённый PID.
        let v4_refused = failed.into_iter().flatten().any(|addr| addr.is_ipv4());
        initial.iter().find(|entry| v4_refused && entry.addr == v6)
    });
    let Some(&first) = first else {
        return Check::Unknown;
    };
    let owner = (direct(&first) && matched.all(|entry| entry.inode == first.inode))
        .then(|| lookup_owner(first.inode))
        .flatten();
    // Владелец мог закрыть сокет во время поиска PID. Показываем только
    // те сведения, которые ещё подтверждает таблица LISTEN.
    let Some(rechecked) = listeners(port) else {
        return Check::Unknown;
    };
    if !rechecked.contains(&first) {
        return Check::Unknown;
    }
    let confirmed = families.into_iter().flatten().all(|addr| {
        failed.contains(&Some(addr)) && rechecked.iter().any(|entry| intersects(addr, entry.addr))
    });
    let matching = || rechecked.iter().filter(|entry| direct(entry));
    let single_address = matching().all(|entry| entry.addr == first.addr);
    let owner = owner.filter(|_| matching().all(|entry| entry.inode == first.inode));
    let observation = Observation {
        inode: first.inode,
        address: single_address.then_some(first.addr),
        owner,
    };
    if confirmed {
        Check::Conflict(observation)
    } else {
        Check::Possible(observation)
    }
}

fn probe(addr: SocketAddr) -> rustix::io::Result<()> {
    let domain = if addr.is_ipv4() {
        AddressFamily::INET
    } else {
        AddressFamily::INET6
    };
    let socket = net::socket_with(domain, SocketType::STREAM, SocketFlags::CLOEXEC, None)?;
    // Мы проверяем семейства независимо. IPv6 :: не доказывает пересечение
    // с IPv4 без недоступного в procfs атрибута IPV6_V6ONLY.
    if addr.is_ipv6() {
        sockopt::set_ipv6_v6only(&socket, true)?;
    }
    sockopt::set_socket_reuseaddr(&socket, true)?;
    net::bind(&socket, &addr)
}

fn intersects(target: IpAddr, listener: IpAddr) -> bool {
    target.is_ipv4() == listener.is_ipv4()
        && (target == listener || target.is_unspecified() || listener.is_unspecified())
}

fn listeners(port: u16) -> Option<Vec<Listener>> {
    let mut found = Vec::new();
    for (path, v6) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if v6 && error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        let mut reader = BufReader::new(file.take(MAX_TCP_TABLE + 1));
        let mut line = String::new();
        let mut bytes = 0;
        loop {
            let count = reader.read_line(&mut line).ok()?;
            if count == 0 {
                break;
            }
            bytes += count as u64;
            if bytes > MAX_TCP_TABLE {
                return None;
            }
            if let Some(listener) = parse_listener(&line, port, v6) {
                found.push(listener);
            }
            line.clear();
        }
    }
    Some(found)
}

fn parse_listener(row: &str, port: u16, v6: bool) -> Option<Listener> {
    let mut fields = row.split_ascii_whitespace();
    let (hex_ip, hex_port) = fields.nth(1)?.split_once(':')?;
    if u16::from_str_radix(hex_port, 16).ok()? != port || fields.nth(1)? != "0A" {
        return None;
    }
    let inode = fields.nth(5)?.parse().ok()?;
    if inode == 0 {
        return None;
    }
    let addr = if v6 && hex_ip.len() == 32 {
        let mut bytes = [0; 16];
        for (i, dst) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            dst.copy_from_slice(&decode_word(hex_ip.get(i * 8..i * 8 + 8)?)?);
        }
        IpAddr::V6(Ipv6Addr::from(bytes)).to_canonical()
    } else if !v6 && hex_ip.len() == 8 {
        IpAddr::V4(Ipv4Addr::from(decode_word(hex_ip)?))
    } else {
        return None;
    };
    Some(Listener { addr, inode })
}

fn decode_word(hex: &str) -> Option<[u8; 4]> {
    Some(u32::from_str_radix(hex, 16).ok()?.to_ne_bytes())
}

fn lookup_owner(inode: u64) -> Option<ProcessOwner> {
    let target = format!("socket:[{inode}]");
    let target = Path::new(&target);
    let deadline = Instant::now() + MAX_OWNER_SCAN;
    let mut matched = None;
    let mut left = MAX_FDS;
    for (index, proc) in fs::read_dir("/proc").ok()?.enumerate() {
        if index >= MAX_PROCESSES || Instant::now() >= deadline {
            return None;
        }
        let proc = proc.ok()?;
        let Some(pid) = proc
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(fds) = fs::read_dir(proc.path().join("fd")) else {
            continue;
        };
        for fd in fds {
            if left == 0 || Instant::now() >= deadline {
                return None;
            }
            left -= 1;
            let Ok(fd) = fd else {
                continue;
            };
            if !fs::read_link(fd.path()).is_ok_and(|link| link == target) {
                continue;
            }
            if matched.is_some() {
                return None;
            }
            let identity = ProcessIdentity::capture(pid);
            let name = process_name(pid);
            if fs::read_link(fd.path()).is_ok_and(|link| link == target)
                && ProcessIdentity::capture(pid) == identity
            {
                matched = Some(ProcessOwner {
                    pid,
                    name,
                    identity,
                });
            }
            break;
        }
    }
    matched
}

fn process_name(pid: u32) -> Option<String> {
    let proc = Path::new("/proc").join(pid.to_string());
    let mut name = String::new();
    File::open(proc.join("comm"))
        .ok()?
        .take(64)
        .read_to_string(&mut name)
        .ok()?;
    let name = name.trim();
    (!name.is_empty()
        && !name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\')))
    .then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn loopback_conflict_has_owner_and_is_gone_after_release() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let target = (Address::Ip(addr.ip()), addr.port());
        let Check::Conflict(Observation {
            owner: Some(owner), ..
        }) = check(target)
        else {
            panic!("TCP LISTEN не обнаружен");
        };
        assert_eq!(owner.pid, std::process::id());
        assert_eq!(
            owner.identity(),
            ProcessIdentity::capture(std::process::id())
        );
        assert_eq!(
            check((Address::Ip("127.0.0.2".parse().unwrap()), addr.port())),
            Check::NotObserved
        );
        // Не выдаём занятую IPv4-половину за доказанное пересечение при
        // неизвестном семействе Java wildcard.
        assert!(matches!(
            check((Address::Any, addr.port())),
            Check::Possible(_)
        ));
        drop(listener);
        assert_eq!(check(target), Check::NotObserved);
    }

    #[test]
    fn both_wildcard_families_confirm_conflict_without_ambiguous_pid() {
        let v6 = net::socket(AddressFamily::INET6, SocketType::STREAM, None).unwrap();
        sockopt::set_ipv6_v6only(&v6, true).unwrap();
        net::bind(&v6, &SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), 0)).unwrap();
        net::listen(&v6, 1).unwrap();
        let addr = SocketAddr::try_from(net::getsockname(&v6).unwrap()).unwrap();
        let _v4 = TcpListener::bind(("0.0.0.0", addr.port())).unwrap();
        assert!(matches!(
            check((Address::Any, addr.port())),
            Check::Conflict(Observation {
                address: None,
                owner: None,
                ..
            })
        ));
    }

    #[test]
    fn bind_only_socket_is_not_a_confirmed_listener() {
        let socket = net::socket(AddressFamily::INET, SocketType::STREAM, None).unwrap();
        net::bind(&socket, &SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0)).unwrap();
        let addr = SocketAddr::try_from(net::getsockname(&socket).unwrap()).unwrap();
        assert_eq!(check((Address::Ip(addr.ip()), addr.port())), Check::Unknown);
    }

    #[test]
    fn dual_stack_wildcard_listener_is_not_silently_ignored_for_ipv4() {
        let socket = net::socket(AddressFamily::INET6, SocketType::STREAM, None).unwrap();
        sockopt::set_ipv6_v6only(&socket, false).unwrap();
        net::bind(&socket, &SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), 0)).unwrap();
        net::listen(&socket, 1).unwrap();
        let addr = SocketAddr::try_from(net::getsockname(&socket).unwrap()).unwrap();
        assert!(matches!(
            check((Address::Ip(Ipv4Addr::LOCALHOST.into()), addr.port())),
            Check::Possible(Observation { address: Some(IpAddr::V6(address)), owner: None, .. })
                if address.is_unspecified()
        ));
        assert!(matches!(
            check((Address::Any, addr.port())),
            Check::Possible(_)
        ));
    }

    #[test]
    fn v6_only_listener_is_not_reported_for_the_other_family() {
        let socket = net::socket(AddressFamily::INET6, SocketType::STREAM, None).unwrap();
        sockopt::set_ipv6_v6only(&socket, true).unwrap();
        net::bind(&socket, &SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), 0)).unwrap();
        net::listen(&socket, 1).unwrap();
        let addr = SocketAddr::try_from(net::getsockname(&socket).unwrap()).unwrap();
        assert_eq!(
            check((Address::Ip(Ipv4Addr::LOCALHOST.into()), addr.port())),
            Check::NotObserved
        );
        assert!(matches!(
            check((Address::Ip(Ipv6Addr::LOCALHOST.into()), addr.port())),
            Check::Conflict(_)
        ));
        assert!(matches!(
            check((Address::Any, addr.port())),
            Check::Possible(_)
        ));
    }
}
