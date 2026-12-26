//! Один буквальный поиск по ограниченному снимку списка. Никаких распаковок в RAM/на диск.
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::SystemTime,
};

use super::{
    FileStamp, LogEntry, LogError, LogListing, LogScope, LogsRepository, cancelled, log_kind,
};
use crate::project_files::safe_open;
use regex::bytes::RegexBuilder;

pub const MAX_QUERY_CHARS: usize = 256;
const MAX_FILES: usize = 256;
const MAX_BYTES: u64 = 128 * 1024 * 1024;
const CHUNK: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub struct LogHit {
    scope: LogScope,
    relative: PathBuf,
    stamp: FileStamp,
    modified: SystemTime,
    size: u64,
    offset: u64,
    pub(super) length: usize,
    query: Arc<str>,
}
impl LogHit {
    pub fn relative(&self) -> &Path {
        &self.relative
    }
    pub fn offset(&self) -> u64 {
        self.offset
    }
    pub fn query(&self) -> &Arc<str> {
        &self.query
    }
    pub fn matches_entry(&self, entry: &LogEntry) -> bool {
        self.relative == entry.relative
            && self.modified == entry.modified
            && self.size == entry.size
            && entry
                .identity
                .as_ref()
                .is_none_or(|identity| identity.0 == self.stamp)
    }
    pub(super) fn verified(&self, scope: &LogScope, relative: &Path, stamp: &FileStamp) -> bool {
        &self.scope == scope && self.relative == relative && &self.stamp == stamp
    }
}

#[derive(Debug)]
pub struct LogSearchResult {
    pub hits: Vec<LogHit>,
    pub searched: usize,
    pub failed: usize,
    pub limited: bool,
}

fn pattern(query: &str) -> Result<regex::bytes::Regex, LogError> {
    if query.is_empty()
        || query.chars().count() > MAX_QUERY_CHARS
        || query.contains(['\n', '\r', '\0'])
    {
        return Err(LogError::Invalid);
    }
    // Escaped literal with Unicode simple case folding. A bytes regex preserves
    // offsets even when some other bytes in a log are invalid UTF-8.
    RegexBuilder::new(&regex::escape(query))
        .case_insensitive(true)
        .unicode(true)
        .build()
        .map_err(|_| LogError::Invalid)
}

struct InputBudget<'a, R> {
    source: R,
    remaining: &'a mut u64,
    cancel: &'a AtomicBool,
}
impl<R: Read> Read for InputBudget<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("log search cancelled"));
        }
        if out.is_empty() {
            return Ok(0);
        }
        let max = out.len().min(*self.remaining as usize);
        if max == 0 {
            return Err(io::Error::other("log input budget"));
        }
        let n = self.source.read(&mut out[..max])?;
        *self.remaining -= n as u64;
        Ok(n)
    }
}

fn first_match(
    input: &mut impl Read,
    regex: &regex::bytes::Regex,
    overlap: usize,
    remaining: &mut u64,
    cancel: &AtomicBool,
) -> Result<Option<(u64, usize)>, LogError> {
    let mut buffer = vec![0; CHUNK + overlap];
    let mut carry = 0usize;
    let mut consumed = 0u64;
    loop {
        cancelled(cancel)?;
        let nmax = CHUNK.min(*remaining as usize);
        if nmax == 0 {
            return Err(LogError::Limit);
        }
        let n = input.read(&mut buffer[carry..carry + nmax]).map_err(|e| {
            if cancel.load(Ordering::Relaxed) {
                LogError::Cancelled
            } else {
                LogError::Io(e.kind())
            }
        })?;
        if n == 0 {
            return Ok(None);
        }
        *remaining -= n as u64;
        let end = carry + n;
        if let Some(found) = regex.find(&buffer[..end]) {
            return Ok(Some((
                consumed - carry as u64 + found.start() as u64,
                found.len(),
            )));
        }
        consumed += n as u64;
        carry = end.min(overlap);
        buffer.copy_within(end - carry..end, 0);
    }
}

impl LogsRepository<'_> {
    pub fn search(
        &self,
        scope: &LogScope,
        listing: &LogListing,
        query: Arc<str>,
        cancel: &AtomicBool,
    ) -> Result<LogSearchResult, LogError> {
        self.check(scope)?;
        let regex = pattern(&query)?;
        // A Unicode fold can have up to 4 bytes per character, including a
        // scalar split at a read boundary. Carry enough for a whole literal.
        let overlap = query.chars().count() * 4;
        let mut remaining = MAX_BYTES;
        let mut compressed = MAX_BYTES;
        let mut result = LogSearchResult {
            hits: Vec::new(),
            searched: 0,
            failed: 0,
            limited: listing.limited,
        };
        for entry in &listing.rows {
            cancelled(cancel)?;
            if result.searched + result.failed >= MAX_FILES || remaining == 0 || compressed == 0 {
                result.limited = true;
                break;
            }
            let relative = &entry.relative;
            let Some(archive) = log_kind(relative) else {
                result.failed += 1;
                continue;
            };
            let source = match safe_open::open_rotatable_file(scope.binding.path(), relative) {
                Ok(file) => file,
                Err(_) => {
                    result.failed += 1;
                    continue;
                }
            };
            let metadata = match source.metadata() {
                Ok(m) => m,
                Err(_) => {
                    result.failed += 1;
                    continue;
                }
            };
            let stamp = match FileStamp::for_file(&source) {
                Ok(s) => s,
                Err(_) => {
                    result.failed += 1;
                    continue;
                }
            };
            let Ok(modified) = metadata.modified() else {
                result.failed += 1;
                continue;
            };
            // List metadata is the identity shown to the user. Changes while
            // queued are not silently advertised as matches for an old row.
            if modified != entry.modified
                || metadata.len() != entry.size
                || entry
                    .identity
                    .as_ref()
                    .is_some_and(|identity| identity.0 != stamp)
            {
                result.failed += 1;
                continue;
            }
            let scan = if archive {
                let budget = InputBudget {
                    source: (&source).take(stamp.len()),
                    remaining: &mut compressed,
                    cancel,
                };
                let mut decoder = flate2::read::MultiGzDecoder::new(budget);
                first_match(&mut decoder, &regex, overlap, &mut remaining, cancel)
            } else {
                first_match(
                    &mut (&source).take(stamp.len()),
                    &regex,
                    overlap,
                    &mut remaining,
                    cancel,
                )
            };
            let found = match scan {
                Ok(found) => found,
                Err(LogError::Cancelled) => return Err(LogError::Cancelled),
                Err(LogError::Limit) => {
                    result.limited = true;
                    break;
                }
                Err(_) if compressed == 0 || remaining == 0 => {
                    result.limited = true;
                    break;
                }
                Err(_) => {
                    result.failed += 1;
                    continue;
                }
            };
            let current = safe_open::open_rotatable_file(scope.binding.path(), relative);
            if FileStamp::for_file(&source).ok().as_ref() != Some(&stamp)
                || current
                    .ok()
                    .and_then(|file| FileStamp::for_file(&file).ok())
                    .as_ref()
                    != Some(&stamp)
            {
                result.failed += 1;
                continue;
            }
            result.searched += 1;
            if let Some((offset, length)) = found {
                result.hits.push(LogHit {
                    scope: scope.clone(),
                    relative: relative.clone(),
                    stamp,
                    modified,
                    size: metadata.len(),
                    offset,
                    length,
                    query: query.clone(),
                });
            }
        }
        result
            .hits
            .sort_unstable_by(|a, b| a.relative.cmp(&b.relative));
        self.check(scope)?;
        cancelled(cancel)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_case_folding_and_split_literal_exact_offsets() {
        let query = "КлючK";
        let regex = pattern(query).unwrap();
        let wanted = "кЛЮЧk";
        let mut bytes = vec![b'x'; CHUNK - 3];
        let offset = bytes.len();
        bytes.extend(wanted.as_bytes());
        bytes.extend(b" end");
        let mut total = bytes.len() as u64;
        let hit = first_match(
            &mut &bytes[..],
            &regex,
            query.chars().count() * 4,
            &mut total,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(hit, Some((offset as u64, wanted.len())));
        let mut limit = 2;
        assert_eq!(
            first_match(
                &mut &bytes[..],
                &regex,
                20,
                &mut limit,
                &AtomicBool::new(false)
            ),
            Err(LogError::Limit)
        );
        assert_eq!(
            first_match(
                &mut &bytes[..],
                &regex,
                20,
                &mut limit,
                &AtomicBool::new(true)
            ),
            Err(LogError::Cancelled)
        );
    }
}

#[cfg(all(test, any(unix, windows)))]
mod repository_tests {
    use super::*;
    use crate::projects::tests::TestArea;
    use flate2::{Compression, write::GzEncoder};
    use std::{fs, io::Write};
    #[test]
    fn plain_and_gzip_hits_open_at_exact_stamp_and_byte_offset() {
        let area = TestArea::new();
        let repo = area.repo();
        let root = area.dir("server");
        let project = repo.create("Query").unwrap();
        let project = repo.add_root(&project.id(), "A", &root).unwrap();
        let scope = LogScope {
            project: project.id(),
            binding: project.roots()[0].binding(),
        };
        let dir = root.join("logs");
        fs::create_dir(&dir).unwrap();
        let mut bytes = vec![b'x'; CHUNK - 2];
        let offset = bytes.len();
        bytes.extend("СеРвЕр marker".as_bytes());
        fs::write(dir.join("a.log"), &bytes).unwrap();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&bytes).unwrap();
        let archive = encoder.finish().unwrap();
        fs::write(dir.join("b.log.gz"), &archive).unwrap();
        fs::write(dir.join("c.log"), b"nothing").unwrap();
        let logs = LogsRepository::new(&repo);
        let cancel = AtomicBool::new(false);
        let listing = logs.list(&scope, &cancel).unwrap();
        let result = logs
            .search(&scope, &listing, "сервер".into(), &cancel)
            .unwrap();
        assert_eq!(result.hits.len(), 2);
        assert_eq!(result.searched, 3);
        assert!(!result.limited);
        for hit in &result.hits {
            assert_eq!(hit.offset(), offset as u64);
            let (_, page) = logs
                .open_hit(
                    scope.clone(),
                    hit.relative().to_owned(),
                    None,
                    Some(hit),
                    &cancel,
                )
                .unwrap();
            assert_eq!(page.offset, offset as u64);
            assert!(page.text.starts_with("СеРвЕр"));
        }
        assert_eq!(fs::read(dir.join("a.log")).unwrap(), bytes);
        assert_eq!(fs::read(dir.join("b.log.gz")).unwrap(), archive);
        let hit = &result.hits[0];
        let time = fs::metadata(dir.join("a.log")).unwrap().modified().unwrap();
        let replacement = dir.join("replace.tmp");
        fs::write(&replacement, &bytes).unwrap();
        #[cfg(unix)]
        let file = fs::File::open(&replacement).unwrap();
        #[cfg(windows)]
        let file = fs::OpenOptions::new()
            .write(true)
            .open(&replacement)
            .unwrap();
        file.set_times(fs::FileTimes::new().set_modified(time))
            .unwrap();
        #[cfg(windows)]
        drop(file);
        fs::rename(&replacement, dir.join("a.log")).unwrap();
        let newer = logs.list(&scope, &cancel).unwrap();
        assert!(
            !hit.matches_entry(
                newer
                    .rows
                    .iter()
                    .find(|r| r.relative == hit.relative())
                    .unwrap()
            )
        );
        assert_eq!(
            logs.open_hit(
                scope.clone(),
                hit.relative().to_owned(),
                None,
                Some(hit),
                &cancel
            )
            .unwrap_err(),
            LogError::Changed
        );
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            logs.search(&scope, &listing, "сервер".into(), &cancel)
                .unwrap_err(),
            LogError::Cancelled
        );
    }
}
