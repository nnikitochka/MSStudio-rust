//! Ограниченный разбор строго канонического ZIP32 и потоковая проверка SHA.
//! Не распаковываем чужие пути и не выделяем память под содержимое пакета.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

use sha2::{Digest, Sha256};
use zip::{
    ZipArchive, ZipReadOptions,
    read::{ArchiveOffset, Config},
};

use super::manifest::{
    LanguagePackageError as E, LanguagePackagePreview, MANIFEST, MAX_ARCHIVE_BYTES, MAX_FILE_BYTES,
    MAX_FILES, MAX_MANIFEST_BYTES, MAX_UNPACKED_BYTES, SIGNATURE, SignedManifest, hex,
    portable_path, signed_manifest,
};

const LOCAL_HEADER: u64 = 30;
const CENTRAL_HEADER: u64 = 46;
const END_RECORD: u64 = 22;
const BUFFER_BYTES: usize = 64 * 1024;

#[derive(Debug)]
struct Record {
    name: String,
    offset: u64,
    flags: u16,
    method: u16,
    size: u64,
    compressed: u64,
    crc: u32,
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("проверенный заголовок"),
    )
}

fn read_exact(file: &mut File, bytes: &mut [u8]) -> Result<(), E> {
    file.read_exact(bytes).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            E::InvalidArchive
        } else {
            E::Io(error)
        }
    })
}

/// Упаковщик пишет простой ZIP32 без расширений, комментариев,
/// data descriptor и скрытых локальных записей. Эти границы отдельно
/// проверяются для всех записей до вызова ZIP-распаковщика.
fn envelope(file: &mut File) -> Result<Vec<Record>, E> {
    let len = file.metadata()?.len();
    if len > MAX_ARCHIVE_BYTES {
        return Err(E::ResourceLimit);
    }
    let footer_offset = len.checked_sub(END_RECORD).ok_or(E::InvalidArchive)?;
    file.seek(SeekFrom::Start(footer_offset))?;
    let mut footer = [0; END_RECORD as usize];
    read_exact(file, &mut footer)?;
    let count = usize::from(u16_at(&footer, 10));
    let central = u64::from(u32_at(&footer, 16));
    let central_size = u64::from(u32_at(&footer, 12));
    if !footer.starts_with(b"PK\x05\x06")
        || u16_at(&footer, 4) != 0
        || u16_at(&footer, 6) != 0
        || usize::from(u16_at(&footer, 8)) != count
        || u16_at(&footer, 20) != 0
        || central.checked_add(central_size) != Some(footer_offset)
        || count < 3
    {
        return Err(E::InvalidArchive);
    }
    if count > MAX_FILES + 2 {
        return Err(E::ResourceLimit);
    }
    file.seek(SeekFrom::Start(central))?;
    let mut records = Vec::with_capacity(count);
    let mut names = HashSet::with_capacity(count);
    let mut total_size = 0u64;
    let mut cursor = central;
    for _ in 0..count {
        if cursor
            .checked_add(CENTRAL_HEADER)
            .is_none_or(|end| end > footer_offset)
        {
            return Err(E::InvalidArchive);
        }
        let mut header = [0; CENTRAL_HEADER as usize];
        read_exact(file, &mut header)?;
        let flags = u16_at(&header, 8);
        let method = u16_at(&header, 10);
        let name_len = usize::from(u16_at(&header, 28));
        let attributes = u32_at(&header, 38);
        // Только обычные записи, никакого шифрования, ZIP64,
        // дополнительных заголовков, каталогов или ссылок.
        if !header.starts_with(b"PK\x01\x02")
            || flags & !(0x800 | 0x6) != 0
            || !matches!(method, 0 | 8)
            || (method == 0 && flags & 0x6 != 0)
            || u16_at(&header, 30) != 0
            || u16_at(&header, 32) != 0
            || u16_at(&header, 34) != 0
            || attributes & 0x410 != 0
            || !matches!((attributes >> 16) & 0o170000, 0 | 0o100000)
            || name_len == 0
            || name_len > 512
        {
            return Err(E::InvalidArchive);
        }
        cursor = cursor
            .checked_add(CENTRAL_HEADER + name_len as u64)
            .ok_or(E::InvalidArchive)?;
        if cursor > footer_offset {
            return Err(E::InvalidArchive);
        }
        let mut name = vec![0; name_len];
        read_exact(file, &mut name)?;
        let name = String::from_utf8(name).map_err(|_| E::InvalidArchive)?;
        if !portable_path(&name) || !names.insert(name.to_ascii_lowercase()) {
            return Err(E::InvalidArchive);
        }
        let size = u64::from(u32_at(&header, 24));
        let compressed = u64::from(u32_at(&header, 20));
        if size > MAX_FILE_BYTES || compressed > MAX_ARCHIVE_BYTES {
            return Err(E::ResourceLimit);
        }
        if (method == 0 && size != compressed) || (size != 0 && compressed == 0) {
            return Err(E::InvalidArchive);
        }
        total_size = total_size.checked_add(size).ok_or(E::ResourceLimit)?;
        if total_size > MAX_UNPACKED_BYTES + MAX_MANIFEST_BYTES + 64 {
            return Err(E::ResourceLimit);
        }
        records.push(Record {
            name,
            offset: u64::from(u32_at(&header, 42)),
            flags,
            method,
            size,
            compressed,
            crc: u32_at(&header, 16),
        });
    }
    if cursor != footer_offset {
        return Err(E::InvalidArchive);
    }
    let mut sorted: Vec<_> = records.iter().collect();
    sorted.sort_unstable_by_key(|record| record.offset);
    let mut offset = 0;
    for record in sorted {
        if record.offset != offset
            || offset
                .checked_add(LOCAL_HEADER)
                .is_none_or(|end| end > central)
        {
            return Err(E::InvalidArchive);
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut header = [0; LOCAL_HEADER as usize];
        read_exact(file, &mut header)?;
        let name_len = usize::from(u16_at(&header, 26));
        if !header.starts_with(b"PK\x03\x04")
            || u16_at(&header, 6) != record.flags
            || u16_at(&header, 8) != record.method
            || u32_at(&header, 14) != record.crc
            || u64::from(u32_at(&header, 18)) != record.compressed
            || u64::from(u32_at(&header, 22)) != record.size
            || name_len != record.name.len()
            || u16_at(&header, 28) != 0
        {
            return Err(E::InvalidArchive);
        }
        offset = offset
            .checked_add(LOCAL_HEADER + name_len as u64)
            .and_then(|start| start.checked_add(record.compressed))
            .ok_or(E::InvalidArchive)?;
        if offset > central {
            return Err(E::InvalidArchive);
        }
        let mut name = vec![0; name_len];
        read_exact(file, &mut name)?;
        if name != record.name.as_bytes() {
            return Err(E::InvalidArchive);
        }
    }
    if offset != central {
        return Err(E::InvalidArchive);
    }
    Ok(records)
}

pub(super) struct PackageArchive<'a> {
    zip: ZipArchive<&'a mut File>,
    entries: HashMap<String, usize>,
    pub signed: SignedManifest,
}

impl<'a> PackageArchive<'a> {
    pub fn open(file: &'a mut File, trusted: impl Fn(&str) -> Option<[u8; 32]>) -> Result<Self, E> {
        let records = envelope(file)?;
        let config = Config {
            archive_offset: ArchiveOffset::Known(0),
        };
        let mut zip = ZipArchive::with_config(config, file).map_err(|_| E::InvalidArchive)?;
        if zip.len() != records.len() || zip.offset() != 0 || !zip.comment().is_empty() {
            return Err(E::InvalidArchive);
        }
        zip.validate_header_consistency()
            .map_err(|_| E::InvalidArchive)?;
        let entries: HashMap<_, _> = records
            .iter()
            .enumerate()
            .map(|(index, record)| (record.name.clone(), index))
            .collect();
        let data = |name| entries.get(name).copied().ok_or(E::InvalidArchive);
        let signed_bytes = read_entry(&mut zip, data(MANIFEST)?, MANIFEST, MAX_MANIFEST_BYTES)?;
        let signature = read_entry(&mut zip, data(SIGNATURE)?, SIGNATURE, 64)?
            .try_into()
            .map_err(|_| E::InvalidSignature)?;
        let signed = signed_manifest(signed_bytes, signature, trusted)?;
        if signed.manifest.files.len() + 2 != records.len() {
            return Err(E::InvalidArchive);
        }
        for item in &signed.manifest.files {
            let record = &records[data(&item.path)?];
            if record.size != item.size {
                return Err(E::Tampered);
            }
        }
        Ok(Self {
            zip,
            entries,
            signed,
        })
    }

    pub fn preview(&self, package_sha256: String, archive_bytes: u64) -> LanguagePackagePreview {
        LanguagePackagePreview {
            info: self.signed.info.clone(),
            package_sha256,
            archive_bytes,
            unpacked_bytes: self.signed.manifest.unpacked_bytes(),
            payload_files: self.signed.manifest.files.len(),
        }
    }

    /// Проверка и запись используют одинаковый поток и одинаковые границы.
    /// При preview запись отсутствует, при установке только новый приватный staging.
    pub fn verify_payloads(&mut self, staging: Option<&Path>) -> Result<(), E> {
        let mut buffer = vec![0; BUFFER_BYTES];
        let executable = self.signed.info.descriptor.executable_name();
        for item in &self.signed.manifest.files {
            let index = *self.entries.get(&item.path).ok_or(E::InvalidArchive)?;
            let mut entry = self
                .zip
                .by_index_with_options(
                    index,
                    ZipReadOptions::new().enforce_header_consistency(true),
                )
                .map_err(|_| E::InvalidArchive)?;
            if entry.name_raw() != item.path.as_bytes()
                || entry.size() != item.size
                || !entry.is_file()
                || entry.encrypted()
            {
                return Err(E::InvalidArchive);
            }
            let mut destination = if let Some(directory) = staging {
                let path = directory.join(&item.path);
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                Some(create_payload(&path, item.path == executable)?)
            } else {
                None
            };
            let mut counter = 0u64;
            let mut digest = Sha256::new();
            loop {
                let read = entry.read(&mut buffer).map_err(|_| E::Tampered)?;
                if read == 0 {
                    break;
                }
                counter = counter.checked_add(read as u64).ok_or(E::ResourceLimit)?;
                if counter > item.size {
                    return Err(E::Tampered);
                }
                digest.update(&buffer[..read]);
                if let Some(file) = &mut destination {
                    file.write_all(&buffer[..read])?;
                }
            }
            if counter != item.size || hex(&digest.finalize()) != item.sha256 {
                return Err(E::Tampered);
            }
            if let Some(file) = destination {
                file.sync_all()?;
            }
        }
        if let Some(directory) = staging {
            for (name, bytes) in [
                (MANIFEST, self.signed.bytes.as_slice()),
                (SIGNATURE, self.signed.signature.as_slice()),
            ] {
                let mut file = create_payload(&directory.join(name), false)?;
                file.write_all(bytes)?;
                file.sync_all()?;
            }
        }
        Ok(())
    }
}

fn read_entry(
    zip: &mut ZipArchive<&mut File>,
    index: usize,
    name: &str,
    limit: u64,
) -> Result<Vec<u8>, E> {
    let entry = zip
        .by_index_with_options(
            index,
            ZipReadOptions::new().enforce_header_consistency(true),
        )
        .map_err(|_| E::InvalidArchive)?;
    if entry.name_raw() != name.as_bytes()
        || entry.size() == 0
        || !entry.is_file()
        || entry.encrypted()
    {
        return Err(E::InvalidArchive);
    }
    if entry.size() > limit {
        return Err(E::ResourceLimit);
    }
    let size = entry.size();
    let mut data = Vec::with_capacity(size as usize);
    entry
        .take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|_| E::Tampered)?;
    if data.len() as u64 != size {
        return Err(E::Tampered);
    }
    Ok(data)
}

fn create_payload(path: &Path, executable: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Выставляем права сами; атрибуты архива не наследуются.
        options.mode(if executable { 0o700 } else { 0o600 });
    }
    #[cfg(not(unix))]
    let _ = executable;
    options.open(path)
}

pub(super) fn hash_archive(
    file: &mut File,
    mut copy: Option<&mut File>,
) -> Result<(String, u64), E> {
    file.seek(SeekFrom::Start(0))?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0; BUFFER_BYTES];
    let mut count = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        count = count.checked_add(read as u64).ok_or(E::ResourceLimit)?;
        if count > MAX_ARCHIVE_BYTES {
            return Err(E::ResourceLimit);
        }
        digest.update(&buffer[..read]);
        if let Some(writer) = &mut copy {
            writer.write_all(&buffer[..read])?;
        }
    }
    Ok((hex(&digest.finalize()), count))
}
