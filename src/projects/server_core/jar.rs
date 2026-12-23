use std::{
    collections::{HashMap, HashSet},
    fs::{File, Metadata},
    io::{self, Read, Seek, SeekFrom},
    path::PathBuf,
};

use zip::{
    read::{Config, ZipReadOptions},
    unstable::read::ZipIterable,
};

use super::{ServerCore, signatures};

const MAX_ENTRIES: usize = 48_000;
const MAX_JAR_SIZE: u64 = 128 * 1024 * 1024;
const MAX_JAR_READ: u64 = 8 * 1024 * 1024;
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

struct BudgetedRead<'a> {
    file: &'a File,
    jar: u64,
    root: &'a mut u64,
    len: u64,
    position: u64,
}

impl Read for BudgetedRead<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.position == self.len {
            return Ok(0);
        }
        let limit = buf
            .len()
            .min(self.jar.min(*self.root).min(self.len - self.position) as usize);
        if limit == 0 {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        let count = self.file.read(&mut buf[..limit])?;
        self.position += count as u64;
        self.jar -= count as u64;
        *self.root -= count as u64;
        Ok(count)
    }
}

impl Seek for BudgetedRead<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let next = match position {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(delta) => self.len.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
        }
        .filter(|offset| *offset <= self.len)
        .ok_or_else(invalid)?;
        if next != self.position {
            self.position = self.file.seek(SeekFrom::Start(next))?;
        }
        Ok(self.position)
    }
}

pub(super) fn inspect(
    mut file: &File,
    remaining: &mut u64,
    relative: PathBuf,
) -> io::Result<Option<ServerCore>> {
    let before = file.metadata()?;
    if before.len() > MAX_JAR_SIZE {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    let mut reader = BudgetedRead {
        file,
        jar: MAX_JAR_READ,
        root: remaining,
        len: before.len(),
        position: file.stream_position()?,
    };
    check_footer(&mut reader, before.len())?;
    let meta = read_metadata(reader)?;
    if !same_revision(&before, &file.metadata()?)? {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(signatures::recognize(meta, relative))
}

fn same_revision(before: &Metadata, after: &Metadata) -> io::Result<bool> {
    let same = before.len() == after.len() && before.modified()? == after.modified()?;
    Ok(same)
}

/// Исключаем ZIP64: серверные архивы в установленных пределах помещаются
/// в ZIP32. Разбор расширенного ZIP64-футера может выделять память до чтения,
/// а обычный бюджет байтов ограничивает только то, что уже читается.
fn check_footer(reader: &mut (impl Read + Seek), len: u64) -> io::Result<()> {
    const HEADER: usize = 22;
    const MAX_TAIL: u64 = 68 * 1024;
    let size = len.min(MAX_TAIL) as usize;
    let mut tail = vec![0; size];
    reader.seek(SeekFrom::Start(len - size as u64))?;
    reader.read_exact(&mut tail)?;
    for (offset, candidate) in tail.windows(HEADER).enumerate() {
        if &candidate[..4] != b"PK\x05\x06" {
            continue;
        }
        let comment = u16::from_le_bytes([candidate[20], candidate[21]]) as usize;
        if offset + HEADER + comment > tail.len() {
            continue;
        }
        if candidate[10..12] == [0xff; 2]
            || candidate[12..16] == [0xff; 4]
            || candidate[16..20] == [0xff; 4]
        {
            return Err(invalid());
        }
    }
    Ok(())
}

fn read_metadata(reader: impl Read + Seek) -> io::Result<JarMetadata> {
    // Читаем каталог ZIP по одной записи: число элементов из заголовка
    // не становится размером предварительно выделенной таблицы.
    let mut archive = ZipIterable::try_new(reader, Config::default())?;
    if archive.len() > MAX_ENTRIES {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    let entries = archive.files()?;
    let mut metadata = JarMetadata::default();
    let mut manifest_seen = false;
    while let Some(entry) = entries.next() {
        let entry = entry?;
        if !entry.is_file() {
            continue;
        }
        let name = entry.name_raw();
        if let Some(marker) = signatures::MARKERS
            .iter()
            .find(|marker| marker.as_bytes() == name)
        {
            if !metadata.markers.insert(marker) {
                return Err(invalid());
            }
            continue;
        }
        let Some(kind) = [MANIFEST, VERSION, VERSIONS, MAIN]
            .into_iter()
            .find(|&kind| kind == name)
        else {
            continue;
        };
        let limit = match kind {
            MANIFEST if !manifest_seen => MAX_MANIFEST,
            VERSION if metadata.version.is_none() => MAX_METADATA,
            VERSIONS if metadata.versions.is_none() => MAX_METADATA,
            MAIN if metadata.bundled_main.is_none() => MAX_METADATA,
            MANIFEST | VERSION | VERSIONS | MAIN => return Err(invalid()),
            _ => continue,
        };
        if entry.size() > limit || entry.compressed_size() > limit {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        let mut bytes = Vec::new();
        entry
            .with_reader(
                entries.reader_mut(),
                ZipReadOptions::new().enforce_header_consistency(true),
            )?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        match kind {
            MANIFEST => {
                metadata.manifest = manifest(&bytes)?;
                manifest_seen = true;
            }
            VERSION => metadata.version = Some(bytes),
            VERSIONS => metadata.versions = Some(bytes),
            MAIN => metadata.bundled_main = Some(bytes),
            _ => unreachable!(),
        }
    }
    Ok(metadata)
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
