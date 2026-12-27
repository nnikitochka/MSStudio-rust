//! Локальная диагностика самого приложения, отдельно от логов серверов.
use std::{
    fs,
    io::{self, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{local_metadata, project_files::safe_open, session::SessionRepository};

const MAX_LOG_BYTES: u64 = 1024 * 1024;
const FILE: &str = "msstudio.log";
const LOCK: &str = "msstudio.log.lock";

pub(crate) fn warn(message: &str) {
    let result = SessionRepository::default_local()
        .map_err(|_| io::Error::from(io::ErrorKind::NotFound))
        .and_then(|repository| append(&repository.storage_path().join("logs"), message));
    if let Err(error) = result {
        let _ = writeln!(
            io::stderr().lock(),
            "MS Studio WARN: {message} (application log unavailable: {error})"
        );
    }
}

fn append(directory: &Path, message: &str) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let metadata = fs::symlink_metadata(directory)?;
    if !metadata.is_dir() || safe_open::is_indirect(&metadata) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let _lock = local_metadata::write_lock(directory, LOCK)?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    // Экранируем управляющие символы, чтобы имя архива не создало ложную запись.
    let line = format!("[{timestamp}] WARN {}\n", message.escape_debug());
    let mut bytes = match local_metadata::read_bytes(directory, FILE, MAX_LOG_BYTES) {
        Ok(bytes) => bytes.unwrap_or_default(),
        Err(error) if error.kind() == io::ErrorKind::FileTooLarge => Vec::new(),
        Err(error) => return Err(error),
    };
    if bytes.len() + line.len() > MAX_LOG_BYTES as usize {
        bytes.clear();
    }
    if line.len() > MAX_LOG_BYTES as usize {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    bytes.extend_from_slice(line.as_bytes());
    local_metadata::atomic_write(directory, FILE, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_warning_and_bounds_log_in_isolated_directory() {
        let directory =
            std::env::temp_dir().join(format!("msstudio-log-test-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let result = std::panic::catch_unwind(|| {
            append(&directory, "fixture.jar: 1048577 > 1048576\nforged").unwrap();
            append(&directory, "next warning").unwrap();
            let text = fs::read_to_string(directory.join(FILE)).unwrap();
            assert_eq!(text.lines().count(), 2);
            assert!(text.contains("1048577 > 1048576"));
            assert!(text.contains("next warning"));
            fs::write(directory.join(FILE), vec![b'x'; MAX_LOG_BYTES as usize]).unwrap();
            append(&directory, "after rotation").unwrap();
            let text = fs::read_to_string(directory.join(FILE)).unwrap();
            assert!(text.contains("after rotation"));
            assert_eq!(text.lines().count(), 1);
        });
        fs::remove_dir_all(&directory).unwrap();
        result.unwrap();
    }
}
