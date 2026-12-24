//! Ограниченное чтение известных файлов ZIP/JAR. Не извлекаем архивы на диск.
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};

use zip::{
    read::{Config, ZipReadOptions},
    unstable::read::ZipIterable,
};

use super::artifact_stamp::FileStamp;

const MAX_ENTRIES: usize = 48_000;
pub(super) const MAX_JAR_SIZE: u64 = 128 * 1024 * 1024;
const MAX_JAR_READ: u64 = 8 * 1024 * 1024;

pub(super) fn read_selected(
    mut file: &File,
    remaining: &mut u64,
    selection: impl Fn(&[u8]) -> Option<(&'static [u8], u64)>,
) -> io::Result<HashMap<&'static [u8], Vec<u8>>> {
    let before = FileStamp::for_file(file)?;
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
    // Читаем по одной записи: число элементов не становится размером
    // предварительно выделенной таблицы.
    let mut archive = ZipIterable::try_new(reader, Config::default())?;
    if archive.len() > MAX_ENTRIES {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    let entries = archive.files()?;
    let mut selected = HashMap::new();
    while let Some(entry) = entries.next() {
        let entry = entry?;
        if !entry.is_file() {
            continue;
        }
        let Some((name, limit)) = selection(entry.name_raw()) else {
            continue;
        };
        if selected.contains_key(name) {
            return Err(invalid());
        }
        // Нулевой лимит обозначает проверку наличия, а не чтение данных.
        let mut bytes = Vec::new();
        if limit != 0 {
            if entry.size() > limit || entry.compressed_size() > limit {
                return Err(io::Error::from(io::ErrorKind::FileTooLarge));
            }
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
        }
        selected.insert(name, bytes);
    }
    if before != FileStamp::for_file(file)? {
        return Err(invalid());
    }
    Ok(selected)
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

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}
