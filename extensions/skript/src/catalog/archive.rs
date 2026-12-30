//! Потоковое чтение классов из уже открытого локального архива.

use std::{
    collections::{HashSet, hash_map::RandomState},
    hash::BuildHasher,
    io::{self, Read, Seek, SeekFrom},
};

use zip::{
    read::{Config, ZipReadOptions},
    unstable::read::ZipIterable,
};

use super::{CatalogBuilder, CatalogSource, ClassOutcome, MAX_CLASS_BYTES};

const MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ARCHIVE_IO: u64 = 12 * 1024 * 1024;
const MAX_PROFILE_IO: u64 = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 16_384;
const MAX_ENTRY_NAME_BYTES: usize = 1024;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ArchiveReport {
    pub inspected_classes: usize,
    pub contributing_classes: usize,
    pub skipped_classes: usize,
    pub budget_exhausted: bool,
}

impl CatalogBuilder {
    pub fn add_jar(
        &mut self,
        source: &CatalogSource,
        input: impl Read + Seek,
    ) -> io::Result<ArchiveReport> {
        self.add_jar_until(source, input, || false)
    }

    pub fn add_jar_until(
        &mut self,
        source: &CatalogSource,
        input: impl Read + Seek,
        mut cancelled: impl FnMut() -> bool,
    ) -> io::Result<ArchiveReport> {
        let marker = self.mark_output();
        let result = read_jar(self, source, input, &mut cancelled);
        if result.is_err() {
            // Отменённый, повреждённый или неоднозначный архив не публикуем.
            // Уже потраченный бюджет чтения при этом не возвращаем.
            self.restore_output(marker);
        }
        result
    }
}

fn read_jar(
    builder: &mut CatalogBuilder,
    source: &CatalogSource,
    mut input: impl Read + Seek,
    cancelled: &mut impl FnMut() -> bool,
) -> io::Result<ArchiveReport> {
    let mut report = ArchiveReport::default();
    let remaining = MAX_PROFILE_IO.saturating_sub(builder.archive_io);
    if builder.is_exhausted() || remaining == 0 {
        report.budget_exhausted = true;
        return Ok(report);
    }
    if cancelled() {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    let len = input.seek(SeekFrom::End(0))?;
    if len > MAX_ARCHIVE_BYTES {
        return Err(too_large());
    }
    let mut consumed = 0;
    let limit = MAX_ARCHIVE_IO.min(remaining);
    let mut reader = BudgetedRead {
        input,
        len,
        position: len,
        consumed: &mut consumed,
        limit,
    };
    let result = inspect_zip(builder, source, &mut reader, cancelled, &mut report);
    builder.archive_io += consumed;
    result?;
    Ok(report)
}

fn inspect_zip(
    builder: &mut CatalogBuilder,
    source: &CatalogSource,
    reader: &mut BudgetedRead<'_, impl Read + Seek>,
    cancelled: &mut impl FnMut() -> bool,
    report: &mut ArchiveReport,
) -> io::Result<()> {
    check_footer(reader)?;
    // Нет таблицы всех элементов ZIP и нет разархивирования на диск.
    let mut archive = ZipIterable::try_new(reader, Config::default())?;
    if archive.len() > MAX_ENTRIES {
        return Err(too_large());
    }
    let entries = archive.files()?;
    let mut names = HashSet::new();
    let name_hash = RandomState::new();
    let mut data = Vec::new();
    while let Some(entry) = entries.next() {
        if cancelled() {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        let entry = entry?;
        let name = entry.name_raw();
        if !entry.is_file() || !name.ends_with(b".class") {
            continue;
        }
        if name.starts_with(b"META-INF/") {
            report.skipped_classes += 1;
            continue;
        }
        if !names.insert(name_hash.hash_one(name)) {
            return Err(invalid());
        }
        if name.len() > MAX_ENTRY_NAME_BYTES
            || entry.size() > MAX_CLASS_BYTES as u64
            || entry.compressed_size() > MAX_CLASS_BYTES as u64
        {
            report.skipped_classes += 1;
            continue;
        }
        if builder.is_exhausted() {
            report.budget_exhausted = true;
            break;
        }
        data.clear();
        let size = entry.size();
        // Лимит применяем и к заявленным размерам, и к фактическому выводу.
        entry
            .with_reader(
                entries.reader_mut(),
                ZipReadOptions::new().enforce_header_consistency(true),
            )?
            .take(size + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 != size {
            return Err(invalid());
        }
        match builder.add_class(source, &data) {
            ClassOutcome::Inspected { added } => {
                report.inspected_classes += 1;
                report.contributing_classes += usize::from(added > 0);
            }
            ClassOutcome::Skipped => report.skipped_classes += 1,
            ClassOutcome::BudgetExhausted => {
                report.budget_exhausted = true;
                break;
            }
        }
    }
    if cancelled() {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    report.budget_exhausted |= builder.is_exhausted();
    Ok(())
}

struct BudgetedRead<'a, R> {
    input: R,
    len: u64,
    position: u64,
    consumed: &'a mut u64,
    limit: u64,
}

impl<R: Read> Read for BudgetedRead<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.position == self.len {
            return Ok(0);
        }
        let limit = (self.limit - *self.consumed)
            .min(self.len - self.position)
            .min(buf.len() as u64) as usize;
        if limit == 0 {
            return Err(too_large());
        }
        let read = self.input.read(&mut buf[..limit])?;
        self.position += read as u64;
        *self.consumed += read as u64;
        Ok(read)
    }
}

impl<R: Seek> Seek for BudgetedRead<'_, R> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let offset = match position {
            SeekFrom::Start(value) => Some(value),
            SeekFrom::End(delta) => self.len.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
        }
        .filter(|offset| *offset <= self.len)
        .ok_or_else(invalid)?;
        if offset != self.position {
            self.position = self.input.seek(SeekFrom::Start(offset))?;
        }
        Ok(self.position)
    }
}

/// Лимиты рассчитаны на ZIP32. Не даём ZIP64-футеру сформировать
/// неконтролируемый размер центрального каталога на этапе открытия.
fn check_footer(reader: &mut BudgetedRead<'_, impl Read + Seek>) -> io::Result<()> {
    const FOOTER: usize = 22;
    const MAX_TAIL: u64 = FOOTER as u64 + u16::MAX as u64 + 20;
    let size = reader.len.min(MAX_TAIL) as usize;
    let start = reader.len - size as u64;
    let mut tail = vec![0; size];
    reader.seek(SeekFrom::Start(start))?;
    reader.read_exact(&mut tail)?;
    for (offset, candidate) in tail.windows(FOOTER).enumerate().rev() {
        if &candidate[..4] != b"PK\x05\x06" {
            continue;
        }
        let comment = u16::from_le_bytes([candidate[20], candidate[21]]) as usize;
        if offset + FOOTER + comment != tail.len() {
            continue;
        }
        if offset >= 20 && &tail[offset - 20..offset - 16] == b"PK\x06\x07" {
            return Err(invalid());
        }
        if candidate[4..8] != [0; 4]
            || candidate[8..10] != candidate[10..12]
            || candidate[10..12] == [0xff; 2]
            || candidate[12..16] == [0xff; 4]
            || candidate[16..20] == [0xff; 4]
        {
            return Err(invalid());
        }
        let size = u32::from_le_bytes(candidate[12..16].try_into().map_err(|_| invalid())?);
        let pos = u32::from_le_bytes(candidate[16..20].try_into().map_err(|_| invalid())?);
        let end = u64::from(pos) + u64::from(size);
        if end > start + offset as u64 {
            return Err(invalid());
        }
        return Ok(());
    }
    Err(invalid())
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

fn too_large() -> io::Error {
    io::Error::from(io::ErrorKind::FileTooLarge)
}
