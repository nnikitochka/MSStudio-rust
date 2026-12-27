//! Стабильные предпочтения пользователя, не зависящие от имени пакета.
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

const MAX_DISABLED: usize = 256;

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
}

/// Храним только исключения: новый установленный пакет включён по умолчанию.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DisabledExtensions(BTreeSet<String>);

impl DisabledExtensions {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn is_enabled(&self, id: &str) -> bool {
        !self.0.contains(id)
    }
    pub fn valid(&self) -> bool {
        self.0.len() <= MAX_DISABLED && self.0.iter().all(|id| valid_id(id))
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<bool, &'static str> {
        if !valid_id(id) {
            return Err("invalid_id");
        }
        if enabled {
            return Ok(self.0.remove(id));
        }
        if self.0.contains(id) {
            return Ok(false);
        }
        if self.0.len() == MAX_DISABLED {
            return Err("disabled_limit");
        }
        Ok(self.0.insert(id.to_owned()))
    }
}
