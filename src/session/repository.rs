use std::path::{Path, PathBuf};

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
        let absolute_env = |key| {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        #[cfg(target_os = "macos")]
        let config = absolute_env("XDG_CONFIG_HOME")
            .or_else(|| absolute_env("HOME").map(|home| home.join("Library/Preferences")));
        #[cfg(windows)]
        let config = absolute_env("APPDATA")
            .or_else(|| absolute_env("USERPROFILE").map(|home| home.join("AppData/Roaming")));
        #[cfg(not(any(windows, target_os = "macos")))]
        let config = absolute_env("XDG_CONFIG_HOME")
            .or_else(|| absolute_env("HOME").map(|home| home.join(".config")));
        let config = config.ok_or(SessionError::StorageUnavailable)?;
        Ok(Self::new(config.join("msstudio")))
    }

    pub fn storage_path(&self) -> &Path {
        &self.storage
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
