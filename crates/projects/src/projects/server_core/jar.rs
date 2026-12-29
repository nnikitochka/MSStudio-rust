use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io,
    path::PathBuf,
};

use super::{ServerCore, signatures};
use crate::projects::artifact_zip;

const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_METADATA: u64 = 16 * 1024;

const MANIFEST: &[u8] = b"META-INF/MANIFEST.MF";
const VERSION: &[u8] = b"version.json";
const VERSIONS: &[u8] = b"META-INF/versions.list";
const MAIN: &[u8] = b"META-INF/main-class";

#[derive(Default)]
pub(super) struct JarMetadata {
    pub manifest: HashMap<String, String>,
    pub markers: HashSet<&'static str>,
    pub version: Option<Vec<u8>>,
    pub versions: Option<Vec<u8>>,
    pub bundled_main: Option<Vec<u8>>,
}

impl JarMetadata {
    pub(super) fn field(&self, name: &str) -> Option<&str> {
        self.manifest.get(name).map(String::as_str)
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.markers.contains(name)
    }
}

pub(in crate::projects) fn inspect(
    file: &File,
    remaining: &mut u64,
    relative: PathBuf,
) -> io::Result<Option<ServerCore>> {
    let mut entries = artifact_zip::read_selected(file, remaining, |name| {
        if let Some(marker) = signatures::MARKERS
            .iter()
            .find(|marker| marker.as_bytes() == name)
        {
            return Some((marker.as_bytes(), 0));
        }
        [MANIFEST, VERSION, VERSIONS, MAIN]
            .into_iter()
            .find(|&kind| kind == name)
            .map(|kind| {
                (
                    kind,
                    if kind == MANIFEST {
                        MAX_MANIFEST
                    } else {
                        MAX_METADATA
                    },
                )
            })
    })?;
    let manifest = entries
        .remove(MANIFEST)
        .map(|bytes| manifest(&bytes))
        .transpose()?
        .unwrap_or_default();
    let meta = JarMetadata {
        manifest,
        markers: signatures::MARKERS
            .iter()
            .copied()
            .filter(|marker| entries.contains_key(marker.as_bytes()))
            .collect(),
        version: entries.remove(VERSION),
        versions: entries.remove(VERSIONS),
        bundled_main: entries.remove(MAIN),
    };
    let legacy = meta
        .field("main-class")
        .is_some_and(signatures::is_legacy_paperclip);
    let mut result = signatures::recognize(meta, relative);
    if legacy
        && let Some(core) = &mut result
        && core.kind == super::ServerCoreKind::Paperclip
    {
        use crate::projects::paperclip::{MAX_PATCH_METADATA, PATCH, declaration};
        // Отдельное ограниченное чтение только для старого лаунчера: файл с таким
        // именем внутри произвольного плагина или другого ядра нас не касается.
        let patch = artifact_zip::read_selected(file, remaining, |name| {
            (name == PATCH).then_some((PATCH, MAX_PATCH_METADATA))
        });
        if let Ok(patch) = patch
            && let Some(declared) = patch.get(PATCH).and_then(|bytes| declaration(bytes))
        {
            core.evidence = super::CoreEvidence::LegacyPaperclipPatch;
            if core
                .minecraft_version
                .as_deref()
                .is_none_or(|v| v == declared.version)
            {
                core.minecraft_version = Some(declared.version.to_owned());
            } else {
                core.minecraft_version = None;
                core.protocol_version = None;
                core.minecraft_java_version = None;
            }
        }
    }
    Ok(result)
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

/// Важна только главная секция. Продолжения строк склеиваются до декодирования
/// UTF-8: утилита jar вправе разделить многобайтный символ на две строки.
fn manifest(bytes: &[u8]) -> io::Result<HashMap<String, String>> {
    let mut fields = HashMap::new();
    let mut current: Option<(String, Vec<u8>)> = None;
    for line in bytes.split(|&byte| byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if let Some(value) = line.strip_prefix(b" ") {
            let Some((_, previous)) = &mut current else {
                return Err(invalid());
            };
            previous.extend_from_slice(value);
            continue;
        }
        if let Some((key, value)) = current.take() {
            let value = String::from_utf8(value).map_err(|_| invalid())?;
            if fields.insert(key, value).is_some() {
                return Err(invalid());
            }
        }
        if line.is_empty() {
            break;
        }
        let separator = line
            .iter()
            .position(|&byte| byte == b':')
            .ok_or_else(invalid)?;
        let key = std::str::from_utf8(&line[..separator]).map_err(|_| invalid())?;
        let value = line[separator + 1..]
            .strip_prefix(b" ")
            .ok_or_else(invalid)?;
        current = Some((key.to_ascii_lowercase(), value.to_vec()));
    }
    if let Some((key, value)) = current {
        let value = String::from_utf8(value).map_err(|_| invalid())?;
        if fields.insert(key, value).is_some() {
            return Err(invalid());
        }
    }
    Ok(fields)
}
