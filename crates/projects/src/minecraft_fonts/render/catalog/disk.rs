//! Версионный производный индекс. На кадр читаются только записи уже
//! выбранных случайных глифов. Cache storage очищает его вместе со шрифтами.
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    local_metadata,
    minecraft_fonts::{
        FontBundle,
        repository::{self, CACHE_LOCK},
    },
    minecraft_resources::manifest::valid_version,
    project_files::safe_open,
};

use super::{
    Backing, Bucket, Coverage, Entry, MAX_GLYPHS, MAX_INK_BYTES, ObfuscationCatalog, Sample,
    Storage,
};

const MAGIC: &[u8; 8] = b"MSOBF\0\x01\0";
const PREFIX: usize = 8 + 32 + 4 + 4;
const RECORD: usize = 28;
const GROUP: usize = 12;
const HASH: usize = 32;
const MAX_GROUPS: usize = 128;
const MAX_SOURCE_BYTES: u64 = 9 * 1024 * 1024;
pub(in crate::minecraft_fonts) const FILE_LIMIT: u64 =
    (PREFIX + GROUP * MAX_GROUPS + HASH + RECORD * MAX_GLYPHS + MAX_INK_BYTES) as u64;
pub(super) const MAX_SAMPLES: usize = 1024;
pub(super) const SAMPLE_LIMIT: usize = 128_000;
const PREFIX_NAME: &str = "obf-v1-";
type Key = (i32, usize);
type Selection = Vec<(Key, Sample)>;

pub(in crate::minecraft_fonts) fn owned_name(name: &str) -> bool {
    name.strip_prefix(PREFIX_NAME)
        .and_then(|name| name.strip_suffix(".bin"))
        .is_some_and(valid_version)
}

#[derive(Clone, Debug, Default)]
pub struct ObfuscationCache(Arc<Mutex<State>>);

#[derive(Debug, Default)]
struct State {
    source: Option<Source>,
    backing: Weak<ObfuscationCatalog>,
    invalid: Arc<AtomicBool>,
}

#[derive(Debug)]
struct Source {
    directory: PathBuf,
    file: Arc<Mutex<File>>,
    fingerprint: Option<[u8; 32]>,
}

impl ObfuscationCache {
    pub fn is_empty(&self) -> bool {
        self.0
            .lock()
            .map_or(true, |s| s.backing.strong_count() == 0)
    }

    pub(in crate::minecraft_fonts) fn attach_source(
        &self,
        directory: &Path,
        file: Arc<Mutex<File>>,
    ) {
        if let Ok(mut state) = self.0.lock() {
            state.source = Some(Source {
                directory: directory.to_owned(),
                file,
                fingerprint: None,
            });
        }
    }

    pub(in crate::minecraft_fonts) fn owns_file(name: &str) -> bool {
        owned_name(name)
    }

    pub(in crate::minecraft_fonts) const FILE_LIMIT: u64 = FILE_LIMIT;

    pub(super) fn load(&self, bundle: &FontBundle) -> Option<Arc<ObfuscationCatalog>> {
        let mut state = self.0.lock().ok()?;
        let stale = state.invalid.load(Ordering::Acquire);
        if !stale && let Some(catalog) = state.backing.upgrade() {
            return Some(catalog);
        }
        let has_source = state.source.is_some();
        let invalid = Arc::new(AtomicBool::new(false));
        let backing = state.source.as_mut().and_then(|source| {
            if source.fingerprint.is_none() {
                let mut file = source.file.lock().ok()?;
                source.fingerprint = Some(fingerprint(&mut file)?);
            }
            let fingerprint = source.fingerprint?;
            let directory = safe_open::resolve_root(&source.directory).ok()?;
            if !valid_version(&bundle.version) {
                return None;
            }
            let name = format!("{PREFIX_NAME}{}.bin", bundle.version);
            if !stale
                && let Some(backing) =
                    read_sidecar(&directory, &name, fingerprint, Arc::clone(&invalid))
            {
                return Some(backing);
            }
            let _lock = local_metadata::try_cache_lock(&directory, CACHE_LOCK, true).ok()??;
            if !stale
                && let Some(backing) =
                    read_sidecar(&directory, &name, fingerprint, Arc::clone(&invalid))
            {
                return Some(backing);
            }
            let data = ObfuscationCatalog::build(bundle).ok()?;
            write_sidecar(&directory, &name, fingerprint, &data.backing)?;
            read_sidecar(&directory, &name, fingerprint, Arc::clone(&invalid))
        });
        let catalog = if let Some(backing) = backing {
            ObfuscationCatalog::new(
                Arc::new(backing),
                super::FontRules::for_version(&bundle.version),
            )
        } else if !has_source {
            // Синтетические наборы без репозитория не записывают ничего
            // на диск. Большой каталог даже в этом режиме не удерживаем.
            let catalog = ObfuscationCatalog::build(bundle).ok()?;
            let Storage::Memory { entries, ink } = &catalog.backing.storage else {
                return None;
            };
            (entries.len() * std::mem::size_of::<Entry>() + ink.len() <= SAMPLE_LIMIT)
                .then_some(catalog)?
        } else {
            // Производственный кэш недоступен: не строить весь каталог ещё
            // раз после ошибки записи и не удерживать его в RAM.
            return None;
        };
        let catalog = Arc::new(catalog);
        state.backing = Arc::downgrade(&catalog);
        state.invalid = invalid;
        Some(catalog)
    }
}

fn fingerprint(file: &mut File) -> Option<[u8; 32]> {
    let len = file.metadata().ok()?.len();
    if len == 0 || len > MAX_SOURCE_BYTES {
        return None;
    }
    file.rewind().ok()?;
    let mut sha = Sha256::new();
    let mut buf = [0; 8192];
    let mut stream = file.take(len + 1);
    let mut read = 0u64;
    loop {
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
        read += n as u64;
    }
    (read == len).then(|| sha.finalize().into())
}

fn read_sidecar(
    root: &Path,
    name: &str,
    fingerprint: [u8; 32],
    invalid: Arc<AtomicBool>,
) -> Option<Backing> {
    let file = safe_open::open_regular_file(root, Path::new(name)).ok()?;
    let len = file.metadata().ok()?.len();
    if len > FILE_LIMIT {
        return None;
    }
    let mut reader = BufReader::new(file);
    let mut header = vec![0; PREFIX];
    reader.read_exact(&mut header).ok()?;
    if &header[..8] != MAGIC || header[8..40] != fingerprint {
        return None;
    }
    let count = u32::from_le_bytes(header[40..44].try_into().ok()?) as usize;
    let ink_size = u32::from_le_bytes(header[44..48].try_into().ok()?) as usize;
    if count > MAX_GROUPS || ink_size > MAX_INK_BYTES {
        return None;
    }
    header.resize(PREFIX + count * GROUP, 0);
    reader.read_exact(&mut header[PREFIX..]).ok()?;
    let mut hash = [0; HASH];
    reader.read_exact(&mut hash).ok()?;
    if Sha256::digest(&header).as_slice() != hash {
        return None;
    }
    let mut groups = BTreeMap::new();
    let mut entries = 0usize;
    let mut previous = None;
    for chunk in header[PREFIX..].chunks_exact(GROUP) {
        let bucket = i32::from_le_bytes(chunk[..4].try_into().ok()?);
        let count = u32::from_le_bytes(chunk[4..8].try_into().ok()?) as usize;
        let extent = [chunk[8] as usize, chunk[9] as usize];
        if previous.is_some_and(|p| bucket <= p)
            || !(-32..=64).contains(&bucket)
            || count == 0
            || extent.iter().any(|side| *side > 64)
            || chunk[10..] != [0; 2]
        {
            return None;
        }
        previous = Some(bucket);
        let end = entries.checked_add(count)?;
        if end > MAX_GLYPHS {
            return None;
        }
        groups.insert(
            bucket,
            Bucket {
                range: entries..end,
                extent,
            },
        );
        entries = end;
    }
    let record_start = (header.len() + HASH) as u64;
    let ink_start = record_start + (entries * RECORD) as u64;
    if ink_start + ink_size as u64 != len {
        return None;
    }
    Some(Backing {
        groups,
        storage: Storage::Disk(DiskCatalog {
            file: Mutex::new(reader.into_inner()),
            record_start,
            ink_start,
            ink_size,
            fingerprint,
            invalid,
        }),
    })
}

fn write_sidecar(root: &Path, name: &str, fingerprint: [u8; 32], backing: &Backing) -> Option<()> {
    let Storage::Memory { entries, ink } = &backing.storage else {
        return None;
    };
    let size =
        (PREFIX + backing.groups.len() * GROUP + HASH + entries.len() * RECORD + ink.len()) as u64;
    repository::check_quota(root, name, size).ok()?;
    let mut header = Vec::with_capacity(PREFIX + backing.groups.len() * GROUP);
    header.extend_from_slice(MAGIC);
    header.extend_from_slice(&fingerprint);
    header.extend_from_slice(&(backing.groups.len() as u32).to_le_bytes());
    header.extend_from_slice(&(ink.len() as u32).to_le_bytes());
    for (&bucket, group) in &backing.groups {
        header.extend_from_slice(&bucket.to_le_bytes());
        header.extend_from_slice(&(group.range.len() as u32).to_le_bytes());
        header.extend_from_slice(&[group.extent[0] as u8, group.extent[1] as u8, 0, 0]);
    }
    let mut temp = tempfile::NamedTempFile::new_in(root).ok()?;
    {
        let mut out = std::io::BufWriter::new(temp.as_file_mut());
        out.write_all(&header).ok()?;
        out.write_all(&Sha256::digest(&header)).ok()?;
        for (i, &entry) in entries.iter().enumerate() {
            let at = entry.start as usize;
            let bytes = ink.get(at..at + entry.ink_len())?;
            let record = encode(entry);
            out.write_all(&record).ok()?;
            out.write_all(&record_hash(fingerprint, i, &record, bytes))
                .ok()?;
        }
        out.write_all(ink).ok()?;
        out.flush().ok()?;
    }
    temp.as_file().sync_all().ok()?;
    temp.persist(root.join(name)).ok()?;
    Some(())
}

fn encode(entry: Entry) -> [u8; 12] {
    let mut record = [0; 12];
    record[..4].copy_from_slice(&entry.start.to_le_bytes());
    record[4..10].copy_from_slice(&[
        entry.width,
        entry.height,
        entry.ascent as u8,
        entry.bold_offset as u8,
        entry.bucket as u8,
        match entry.encoding {
            Coverage::Mono => 0,
            Coverage::Rgba => 1,
        },
    ]);
    record
}

fn decode(record: &[u8], bucket: i32, extent: [usize; 2], ink_size: usize) -> Option<Entry> {
    let entry = Entry {
        start: u32::from_le_bytes(record[..4].try_into().ok()?),
        width: record[4],
        height: record[5],
        ascent: record[6] as i8,
        bold_offset: record[7] as i8,
        bucket: record[8] as i8,
        encoding: match record[9] {
            0 => Coverage::Mono,
            1 => Coverage::Rgba,
            _ => return None,
        },
    };
    (entry.width <= 64
        && entry.height <= 64
        && usize::from(entry.width) <= extent[0]
        && usize::from(entry.height) <= extent[1]
        && (entry.width == 0) == (entry.height == 0)
        && (-64..=64).contains(&entry.ascent)
        && (0..=2).contains(&entry.bold_offset)
        && i32::from(entry.bucket) == bucket
        && record[10..12] == [0; 2]
        && (entry.start as usize).checked_add(entry.ink_len())? <= ink_size)
        .then_some(entry)
}

fn record_hash(fingerprint: [u8; 32], index: usize, record: &[u8], ink: &[u8]) -> [u8; 16] {
    let mut hash = Sha256::new();
    hash.update(fingerprint);
    hash.update((index as u32).to_le_bytes());
    hash.update(record);
    hash.update(ink);
    hash.finalize()[..16].try_into().unwrap()
}

#[derive(Debug)]
pub(super) struct DiskCatalog {
    file: Mutex<File>,
    record_start: u64,
    ink_start: u64,
    ink_size: usize,
    fingerprint: [u8; 32],
    invalid: Arc<AtomicBool>,
}

type RecordSelection = (Key, usize, Entry, [u8; 16]);
impl DiskCatalog {
    pub(super) fn sample(
        &self,
        indices: Vec<(Key, usize)>,
        budget: usize,
        groups: &BTreeMap<i32, Bucket>,
    ) -> Option<Selection> {
        if self.invalid.load(Ordering::Acquire) {
            return None;
        }
        let result = self.read_samples(indices, budget, groups);
        // Budget rejection is not corruption of the file. Only I/O and
        // validation errors invalidate the persistent generation.
        match result {
            Ok(samples) => samples,
            Err(()) => {
                self.invalid.store(true, Ordering::Release);
                None
            }
        }
    }

    fn read_samples(
        &self,
        mut indices: Vec<(Key, usize)>,
        mut budget: usize,
        groups: &BTreeMap<i32, Bucket>,
    ) -> Result<Option<Selection>, ()> {
        let mut file = self.file.lock().map_err(|_| ())?;
        indices.sort_unstable_by_key(|&(_, index)| index);
        let mut records = Vec::<RecordSelection>::with_capacity(indices.len());
        let mut scratch = [0; 4096];
        // Сортируем и объединяем близкие фиксированные записи.
        for segment in segments(
            &indices,
            |&(_, index)| self.record_start + index as u64 * RECORD as u64,
            |_| RECORD,
        ) {
            let (start, len, rows) = segment;
            file.seek(SeekFrom::Start(start)).map_err(|_| ())?;
            file.read_exact(&mut scratch[..len]).map_err(|_| ())?;
            for &(key, index) in rows {
                let offset = (self.record_start + index as u64 * RECORD as u64 - start) as usize;
                let raw = &scratch[offset..offset + RECORD];
                let extent = groups.get(&key.0).ok_or(())?.extent;
                let entry = decode(raw, key.0, extent, self.ink_size).ok_or(())?;
                let Some(remaining) = budget.checked_sub(entry.ink_len()) else {
                    return Ok(None);
                };
                budget = remaining;
                records.push((key, index, entry, raw[12..].try_into().map_err(|_| ())?));
            }
        }
        records.sort_unstable_by_key(|(_, _, entry, _)| entry.start);
        let mut out = Vec::with_capacity(records.len());
        // Большие цветные bitmap читаются отдельно; mono mask (обычно
        // 16–64 байт) объединяется с соседними без чтения целой ширины.
        for segment in segments(
            &records,
            |(_, _, entry, _)| self.ink_start + entry.start as u64,
            |(_, _, entry, _)| entry.ink_len(),
        ) {
            let (start, len, rows) = segment;
            if len > scratch.len() {
                let (key, index, entry, expected) = rows[0];
                let mut bytes = vec![0; len].into_boxed_slice();
                file.seek(SeekFrom::Start(start)).map_err(|_| ())?;
                file.read_exact(&mut bytes).map_err(|_| ())?;
                if record_hash(self.fingerprint, index, &encode(entry), &bytes) != expected {
                    return Err(());
                }
                out.push((key, Sample { entry, bytes }));
                continue;
            }
            file.seek(SeekFrom::Start(start)).map_err(|_| ())?;
            file.read_exact(&mut scratch[..len]).map_err(|_| ())?;
            for &(key, index, entry, expected) in rows {
                let offset = (self.ink_start + entry.start as u64 - start) as usize;
                let bytes = &scratch[offset..offset + entry.ink_len()];
                if record_hash(self.fingerprint, index, &encode(entry), bytes) != expected {
                    return Err(());
                }
                out.push((
                    key,
                    Sample {
                        entry,
                        bytes: bytes.into(),
                    },
                ));
            }
        }
        out.sort_unstable_by_key(|(key, _)| *key);
        Ok(Some(out))
    }
}

/// Sorted ranges; at most 4KB scratch read and at most 128 excess bytes
/// between requested records. A single oversized sprite remains bounded.
fn segments<'a, T>(
    rows: &'a [T],
    offset: impl Fn(&T) -> u64 + 'a,
    len: impl Fn(&T) -> usize + 'a,
) -> impl Iterator<Item = (u64, usize, &'a [T])> + 'a {
    let mut at = 0;
    std::iter::from_fn(move || {
        let first = rows.get(at)?;
        let start = offset(first);
        let mut end = start + len(first) as u64;
        let from = at;
        at += 1;
        while let Some(row) = rows.get(at) {
            let next = offset(row);
            let stop = next + len(row) as u64;
            if next > end + 128 || end.max(stop) - start > 4096 {
                break;
            }
            end = end.max(stop);
            at += 1;
        }
        Some((start, (end - start) as usize, &rows[from..at]))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft_fonts::FontProvider;
    #[test]
    fn decoded_glyph_must_fit_the_declared_width_group() {
        let entry = Entry::new(8, 16, 14, 1, 10.);
        let record = encode(entry);
        assert!(decode(&record, 5, [8, 16], 16).is_some());
        assert!(decode(&record, 5, [7, 16], 16).is_none());
        assert!(decode(&record, 5, [8, 15], 16).is_none());
        assert!(decode(&record, 6, [8, 16], 16).is_none());
    }

    #[test]
    fn disk_samples_are_exact_bounded_lazy_and_rebuild_corrupt_record() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("source");
        std::fs::write(&original, b"original v1").unwrap();
        let bundle = FontBundle {
            version: "26.2".into(),
            providers: vec![FontProvider::Space {
                advances: BTreeMap::from([(' ', 4.), ('x', 4.), ('y', 9.)]),
            }],
            partial: false,
            needs_legacy_upgrade: false,
            obfuscation: Default::default(),
        };
        bundle.obfuscation.attach_source(
            root.path(),
            Arc::new(Mutex::new(File::open(original).unwrap())),
        );
        assert!(bundle.obfuscation.is_empty());
        let catalog = ObfuscationCatalog::open(&bundle).unwrap();
        assert_eq!(catalog.bucket_len(4), 2);
        assert!(matches!(catalog.backing.storage, Storage::Disk(_)));
        assert!(Arc::ptr_eq(
            &catalog,
            &ObfuscationCatalog::open(&bundle).unwrap()
        ));
        let samples = catalog.sample(&[(4, 1), (4, 1), (9, 0)], 128_000).unwrap();
        assert_eq!(samples.sprites.len(), 2);
        assert_eq!(samples.sprite(4, 1).unwrap().width, 0);
        assert!(samples.sprite(4, 0).is_none());
        assert!(catalog.sample(&[(4, 0)], 0).is_err());
        let Storage::Disk(disk) = &catalog.backing.storage else {
            panic!()
        };
        let filename = root.path().join("obf-v1-26.2.bin");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open(&filename)
            .unwrap();
        file.seek(SeekFrom::Start(disk.record_start + 12)).unwrap();
        file.write_all(&[0; 16]).unwrap();
        drop(file);
        assert!(catalog.sample(&[(4, 0)], 128_000).is_err());
        drop(catalog);
        assert!(bundle.obfuscation.is_empty());
        let repaired = ObfuscationCatalog::open(&bundle).unwrap();
        assert_eq!(
            repaired
                .sample(&[(4, 0)], 128_000)
                .unwrap()
                .sprite(4, 0)
                .unwrap()
                .width,
            0
        );
        // Same version, different resource fingerprint: no stale index hit.
        let other = FontBundle {
            providers: vec![FontProvider::Space {
                advances: BTreeMap::from([('x', 6.)]),
            }],
            obfuscation: Default::default(),
            ..bundle
        };
        let source = root.path().join("new-source");
        std::fs::write(&source, b"changed v2").unwrap();
        other.obfuscation.attach_source(
            root.path(),
            Arc::new(Mutex::new(File::open(source).unwrap())),
        );
        let latest = ObfuscationCatalog::open(&other).unwrap();
        assert_eq!(latest.bucket_len(4), 0);
        assert_eq!(latest.bucket_len(6), 1);
    }
}
