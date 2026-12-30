//! Закрепляем список справочников при сборке, а не при запуске расширения.

use std::{
    env, fs,
    io::{self, Read},
    path::PathBuf,
};

const INPUT: &str = "MSSTUDIO_SKRIPT_RELEASE_CATALOG_FILE";
const MAX_MANIFEST_BYTES: u64 = 128 * 1024;

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-env-changed={INPUT}");
    let target = PathBuf::from(env::var_os("OUT_DIR").ok_or(io::ErrorKind::NotFound)?);
    let bytes = if let Some(path) = env::var_os(INPUT) {
        let path = PathBuf::from(path);
        let watched = path
            .to_str()
            .filter(|value| !value.contains(['\n', '\r']))
            .ok_or(io::ErrorKind::InvalidInput)?;
        println!("cargo:rerun-if-changed={watched}");

        let file = fs::File::open(&path)?;
        if !file.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut bytes = Vec::new();
        file.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        std::str::from_utf8(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
        bytes
    } else {
        b"[]".to_vec()
    };

    fs::write(target.join("skript-release-catalogs.json"), bytes)
}
