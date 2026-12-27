use std::{
    io::{self, Cursor, Read},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::local_metadata;

use super::{MAX_STATE_BYTES, SessionError, SessionState};

const SESSION_FILE: &str = "session.json";
const LOCK_FILE: &str = "session.lock";
const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug)]
pub struct SessionRepository {
    storage: PathBuf,
}

impl SessionRepository {
    pub fn new(storage: PathBuf) -> Self {
        Self { storage }
    }

    pub fn default_local() -> Result<Self, SessionError> {
        let config = crate::user_paths::preference_dir().ok_or(SessionError::StorageUnavailable)?;
        Ok(Self::new(config.join("msstudio")))
    }

    pub fn storage_path(&self) -> &Path {
        &self.storage
    }

    /// Явно установленные декларативные пакеты. Не сканируем серверные JAR;
    /// используем тот же безопасный reader, что для метаданных профиля.
    pub fn extension_descriptions(&self) -> (Vec<Vec<u8>>, bool) {
        let folder = self.storage.join("extensions");
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (Vec::new(), false);
            }
            Err(_) => return (Vec::new(), true),
        };
        let mut names = Vec::new();
        let mut failed = false;
        for (index, entry) in entries.enumerate() {
            if index >= 256 {
                return (Vec::new(), true);
            }
            let Ok(entry) = entry else {
                failed = true;
                continue;
            };
            if entry
                .path()
                .extension()
                .is_some_and(|ext| ext == "json" || ext == "jar")
            {
                let Ok(name) = entry.file_name().into_string() else {
                    failed = true;
                    continue;
                };
                names.push(name);
            }
        }
        if names.len() > msstudio_extensions::MAX_EXTENSIONS {
            return (Vec::new(), true);
        }
        names.sort_unstable();
        let descriptions = names
            .iter()
            .filter_map(|name| match read_extension(&folder, name) {
                Ok(bytes) => Some(bytes),
                Err(_) => {
                    failed = true;
                    None
                }
            })
            .collect();
        (descriptions, failed)
    }

    pub fn load(&self) -> Result<SessionState, SessionError> {
        let Some(_lock) = local_metadata::read_lock(&self.storage, LOCK_FILE, SESSION_FILE)? else {
            return Ok(SessionState::default());
        };
        let Some(bytes) =
            local_metadata::read_bytes(&self.storage, SESSION_FILE, MAX_STATE_BYTES as u64)?
        else {
            return Ok(SessionState::default());
        };
        let stored: StoredSession<SessionState> =
            serde_json::from_slice(&bytes).map_err(|_| SessionError::InvalidState)?;
        if stored.version != FORMAT_VERSION {
            return Err(SessionError::InvalidState);
        }
        stored.state.validate()?;
        Ok(stored.state)
    }

    pub fn save(&self, state: &SessionState) -> Result<(), SessionError> {
        state.validate()?;
        let bytes = local_metadata::encode_json(
            &StoredSession {
                version: FORMAT_VERSION,
                state,
            },
            MAX_STATE_BYTES,
        )?;
        let _lock = local_metadata::write_lock(&self.storage, LOCK_FILE)?;
        // Сессия — целостный снимок; последнее успешно сохранённое состояние
        // выигрывает, если одновременно работают несколько окон приложения.
        local_metadata::atomic_write(&self.storage, SESSION_FILE, &bytes)?;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredSession<T> {
    version: u32,
    state: T,
}

// Декларативный JAR является контейнером данных: не загружаем классы,
// не читаем другие записи и не извлекаем ничего на файловую систему.
fn read_extension(folder: &Path, name: &str) -> io::Result<Vec<u8>> {
    const MAX_PACKAGE_BYTES: u64 = 1024 * 1024;
    const DESCRIPTOR: &str = "META-INF/msstudio-extension.json";
    let jar = name.ends_with(".jar");
    let limit = msstudio_extensions::MAX_MANIFEST_BYTES as u64;
    let bytes =
        local_metadata::read_bytes(folder, name, if jar { MAX_PACKAGE_BYTES } else { limit })?
            .ok_or(io::ErrorKind::NotFound)?;
    if !jar {
        return Ok(bytes);
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    if archive.len() > 256 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let entry = archive.by_name(DESCRIPTOR)?;
    if !entry.is_file() || entry.size() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut descriptor = Vec::new();
    entry.take(limit + 1).read_to_end(&mut descriptor)?;
    if descriptor.len() as u64 > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(descriptor)
}

#[cfg(test)]
mod extension_tests {
    use super::*;
    use std::{fs, io::Write};

    #[test]
    fn declarative_jar_is_read_as_data_and_invalid_package_is_reported() {
        let temp = tempfile::tempdir().unwrap();
        let repo = SessionRepository::new(temp.path().to_path_buf());
        let dir = temp.path().join("extensions");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("a.json"), b"json description").unwrap();
        let mut archive = zip::ZipWriter::new(fs::File::create(dir.join("b.jar")).unwrap());
        archive
            .start_file(
                "META-INF/msstudio-extension.json",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        archive.write_all(b"jar description").unwrap();
        archive
            .start_file("Example.class", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(b"not executed").unwrap();
        archive.finish().unwrap();
        fs::write(dir.join("c.jar"), b"not a zip").unwrap();
        fs::write(dir.join("ignored.txt"), b"ignored").unwrap();
        let (descriptions, failed) = repo.extension_descriptions();
        assert!(failed);
        assert_eq!(
            descriptions,
            [b"json description".to_vec(), b"jar description".to_vec()]
        );
    }
}
