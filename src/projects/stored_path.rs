//! Сохраняет обычные пути как строки, а нестандартные имена без потери байт.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum NativePath {
    Text(String),
    Unix { unix_bytes: Vec<u8> },
    Windows { windows_wide: Vec<u16> },
}

pub(super) fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    if let Some(text) = path.to_str() {
        return serializer.serialize_str(text);
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        NativePath::Unix {
            unix_bytes: path.as_os_str().as_bytes().to_vec(),
        }
        .serialize(serializer)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        NativePath::Windows {
            windows_wide: path.as_os_str().encode_wide().collect(),
        }
        .serialize(serializer)
    }
    #[cfg(not(any(unix, windows)))]
    Err(serde::ser::Error::custom("unsupported native path"))
}

pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
    Ok(match NativePath::deserialize(deserializer)? {
        NativePath::Text(text) => PathBuf::from(text),
        #[cfg(unix)]
        NativePath::Unix { unix_bytes } => {
            use std::os::unix::ffi::OsStringExt;
            std::ffi::OsString::from_vec(unix_bytes).into()
        }
        #[cfg(windows)]
        NativePath::Windows { windows_wide } => {
            use std::os::windows::ffi::OsStringExt;
            std::ffi::OsString::from_wide(&windows_wide).into()
        }
        _ => return Err(serde::de::Error::custom("foreign native path")),
    })
}
