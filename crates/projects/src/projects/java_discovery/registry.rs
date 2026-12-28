//! Только известные read-only регистрации JavaSoft; запуск reg.exe не нужен.
use std::{
    ffi::{OsStr, OsString},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    ptr::{null, null_mut},
};

use windows_sys::Win32::{
    Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS},
    System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, KEY_WOW64_32KEY,
        KEY_WOW64_64KEY, REG_SAM_FLAGS, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
        RegOpenKeyExW,
    },
};

use super::{MAX_PATH_BYTES, admissible};

const MAX_SUBKEYS: u32 = 32;
const MAX_REGISTRY_HOMES: usize = 64;

struct Key(HKEY);

impl Key {
    fn open(name: &str, view: REG_SAM_FLAGS) -> Option<Self> {
        let name: Vec<u16> = OsStr::new(name).encode_wide().chain([0]).collect();
        let mut key = null_mut();
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                name.as_ptr(),
                0,
                view | KEY_QUERY_VALUE | KEY_ENUMERATE_SUB_KEYS,
                &mut key,
            )
        };
        (status == ERROR_SUCCESS).then(|| Self(key))
    }

    fn java_home(&self, subkey: *const u16) -> Option<PathBuf> {
        let mut value = [0u16; MAX_PATH_BYTES / 2 + 1];
        let mut bytes = std::mem::size_of_val(&value) as u32;
        let status = unsafe {
            RegGetValueW(
                self.0,
                subkey,
                windows_sys::w!("JavaHome"),
                RRF_RT_REG_SZ,
                null_mut(),
                value.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if status != ERROR_SUCCESS || bytes % 2 != 0 {
            return None;
        }
        let units = value.get(..bytes as usize / 2)?.strip_suffix(&[0])?;
        if units.contains(&0) {
            return None;
        }
        let path = PathBuf::from(OsString::from_wide(units));
        admissible(&path).then_some(path)
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // Only successful opens are retained.
        unsafe { RegCloseKey(self.0) };
    }
}

pub(super) fn java_homes() -> Vec<PathBuf> {
    let mut homes = Vec::new();
    let mut add = |path: Option<PathBuf>| {
        if homes.len() < MAX_REGISTRY_HOMES
            && let Some(path) = path
            && !homes.contains(&path)
        {
            homes.push(path);
        }
    };
    for name in [
        r"SOFTWARE\JavaSoft\JDK",
        r"SOFTWARE\JavaSoft\Java Development Kit",
        r"SOFTWARE\JavaSoft\JRE",
        r"SOFTWARE\JavaSoft\Java Runtime Environment",
    ] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let Some(key) = Key::open(name, view) else {
                continue;
            };
            add(key.java_home(null()));
            for index in 0..MAX_SUBKEYS {
                let mut subkey = [0u16; 256];
                let mut length = subkey.len() as u32;
                let status = unsafe {
                    RegEnumKeyExW(
                        key.0,
                        index,
                        subkey.as_mut_ptr(),
                        &mut length,
                        null(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    )
                };
                if status == ERROR_NO_MORE_ITEMS {
                    break;
                }
                if status == ERROR_SUCCESS && (length as usize) < subkey.len() {
                    subkey[length as usize] = 0;
                    add(key.java_home(subkey.as_ptr()));
                }
            }
        }
    }
    homes
}
