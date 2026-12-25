//! Ограниченное чтение pipe Wayland DnD без доступа к объектам compositor.

use std::{
    io::{self, PipeReader, Read},
    os::fd::AsFd as _,
    path::PathBuf,
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{OFlags, fcntl_setfl},
    io::Errno,
};

const MAX_DROP_BYTES: usize = 4 * 1024 * 1024;
const MAX_DROP_FILES: usize = 4096;
const DROP_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DropError {
    Read,
    Invalid,
    TooLarge,
    Busy,
}

pub(super) fn read_pipe(
    mut reader: PipeReader,
    cancel: &PipeReader,
) -> Result<Vec<PathBuf>, DropError> {
    fcntl_setfl(&reader, OFlags::NONBLOCK).map_err(|_| DropError::Read)?;
    let deadline = Instant::now() + DROP_TIMEOUT;
    let mut buffer = [0; 8192];
    let mut bytes = Vec::new();
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(DropError::Read);
        }
        let remaining = deadline - now;
        let timeout = Timespec {
            tv_sec: remaining.as_secs() as _,
            tv_nsec: remaining.subsec_nanos() as _,
        };
        let mut fds = [
            PollFd::from_borrowed_fd(reader.as_fd(), PollFlags::IN),
            PollFd::from_borrowed_fd(cancel.as_fd(), PollFlags::IN),
        ];
        match poll(&mut fds, Some(&timeout)) {
            Err(Errno::INTR) => continue,
            Ok(0) | Err(_) => return Err(DropError::Read),
            Ok(_) if !fds[1].revents().is_empty() => return Err(DropError::Read),
            Ok(_) => {}
        }
        // Читаем максимум лимит + 1, чтобы отличить превышение от
        // естественного EOF на границе. Префикс никогда не публикуется.
        let count = (MAX_DROP_BYTES + 1 - bytes.len()).min(buffer.len());
        match reader.read(&mut buffer[..count]) {
            Ok(0) => break,
            Ok(n) => {
                bytes.extend_from_slice(&buffer[..n]);
                if bytes.len() > MAX_DROP_BYTES {
                    return Err(DropError::TooLarge);
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) => {}
            Err(_) => return Err(DropError::Read),
        }
    }
    parse_uri_list(&bytes)
}

fn parse_uri_list(bytes: &[u8]) -> Result<Vec<PathBuf>, DropError> {
    if bytes.len() > MAX_DROP_BYTES {
        return Err(DropError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| DropError::Invalid)?;
    let mut paths = Vec::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if paths.len() == MAX_DROP_FILES {
            return Err(DropError::TooLarge);
        }
        let bytes = line.as_bytes();
        if bytes.iter().enumerate().any(|(i, &byte)| {
            byte.is_ascii_control()
                || byte == b' '
                || (byte == b'%'
                    && !bytes
                        .get(i + 1..i + 3)
                        .is_some_and(|escape| escape.iter().all(u8::is_ascii_hexdigit)))
        }) {
            return Err(DropError::Invalid);
        }
        let url = url::Url::parse(line).map_err(|_| DropError::Invalid)?;
        if url.scheme() != "file" || url.query().is_some() || url.fragment().is_some() {
            return Err(DropError::Invalid);
        }
        let path = url.to_file_path().map_err(|_| DropError::Invalid)?;
        if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
            return Err(DropError::Invalid);
        }
        paths.push(path);
    }
    if paths.is_empty() {
        return Err(DropError::Invalid);
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use std::{io::Write, path::Path, thread};

    use super::*;

    #[test]
    fn valid_local_paths_and_comments_are_kept() {
        let paths = parse_uri_list(
            b"# local files\r\nfile:///tmp/MS%20Studio.json\r\n\nfile:///tmp/config.yml\n",
        )
        .unwrap();
        assert_eq!(
            paths,
            [
                Path::new("/tmp/MS Studio.json"),
                Path::new("/tmp/config.yml")
            ]
        );
    }

    #[test]
    fn invalid_line_rejects_complete_drop() {
        for invalid in [
            "not a URI",
            "https://example.test/a",
            "file:///tmp/%G0",
            "file:///tmp/%00",
            "file:///tmp/a#b",
        ] {
            let list = format!("file:///tmp/first.yml\n{invalid}\n");
            assert_eq!(
                parse_uri_list(list.as_bytes()),
                Err(DropError::Invalid),
                "{invalid}"
            );
        }
    }

    #[test]
    fn pipe_limit_plus_one_rejects_without_importing_first_path() {
        for size in [MAX_DROP_BYTES - 1, MAX_DROP_BYTES, MAX_DROP_BYTES + 1] {
            let mut list = b"file:///tmp/first.yml\n#".to_vec();
            list.resize(size, b'x');
            let (rx, mut tx) = io::pipe().unwrap();
            let (cancel, _keep_open) = io::pipe().unwrap();
            let sender = thread::spawn(move || {
                let _ = tx.write_all(&list);
            });
            let expected = if size > MAX_DROP_BYTES {
                Err(DropError::TooLarge)
            } else {
                Ok(vec![PathBuf::from("/tmp/first.yml")])
            };
            assert_eq!(read_pipe(rx, &cancel), expected);
            sender.join().unwrap();
        }
    }

    #[test]
    fn shutdown_unblocks_waiting_pipe() {
        let (reader, _writer) = io::pipe().unwrap();
        let (cancel, signal) = io::pipe().unwrap();
        let worker = thread::spawn(move || read_pipe(reader, &cancel));
        drop(signal);
        assert_eq!(worker.join().unwrap(), Err(DropError::Read));
    }
}
