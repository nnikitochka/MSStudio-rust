use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
};

use crate::project_files::safe_open::is_indirect;

use super::{
    Error, JavaPackage, JavaProgressStage, Job, MAX_UNPACKED_BYTES, REPORT_INTERVAL,
    stage::ExtractRoot,
};
use crate::java_download::ArchiveFormat;

const MAX_ENTRIES: usize = 12_000;
const MAX_NODES: usize = 20_000;
const MAX_PATH: usize = 2048;
const MAX_DEPTH: usize = 40;
const MAX_NAMES: usize = 8 * 1024 * 1024;
const MAX_TAR_EXTRA: u64 = 64 * 1024 * 1024;
const MAX_PAX: u64 = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryType {
    Directory,
    File,
    SymbolicLink,
    HardLink,
}

struct Node {
    path: PathBuf,
    kind: EntryType,
    declared: bool,
}

struct Link {
    path: PathBuf,
    target: PathBuf,
    hard: bool,
}

/// Имена записей сравниваем и побайтно, и без учёта регистра. Файловая
/// система дополнительно ловит Unicode-алиасы при create_dir/create_new.
#[derive(Default)]
pub(super) struct Tree {
    nodes: BTreeMap<String, Node>,
    links: Vec<Link>,
    names_bytes: usize,
}

impl Tree {
    fn insert(
        &mut self,
        base: &ExtractRoot,
        path: &Path,
        kind: EntryType,
        declared: bool,
    ) -> Result<(), Error> {
        let key = path.to_str().ok_or(Error::Archive)?.to_lowercase();
        if let Some(node) = self.nodes.get_mut(&key) {
            if node.path != path
                || node.kind != EntryType::Directory
                || kind != EntryType::Directory
                || (declared && node.declared)
            {
                return Err(Error::Archive);
            }
            node.declared |= declared;
            return Ok(());
        }
        self.names_bytes += key.len() + path.as_os_str().len();
        if self.names_bytes > MAX_NAMES || self.nodes.len() >= MAX_NODES {
            return Err(Error::Limit);
        }
        if kind == EntryType::Directory {
            create_unique_directory(base, path)?;
        }
        self.nodes.insert(
            key,
            Node {
                path: path.to_path_buf(),
                kind,
                declared,
            },
        );
        Ok(())
    }

    fn register(&mut self, base: &ExtractRoot, path: &Path, kind: EntryType) -> Result<(), Error> {
        if path.as_os_str().is_empty() {
            return if kind == EntryType::Directory {
                Ok(())
            } else {
                Err(Error::Archive)
            };
        }
        let mut current = PathBuf::new();
        let mut parts = path.iter().peekable();
        while let Some(part) = parts.next() {
            current.push(part);
            if parts.peek().is_some() {
                self.insert(base, &current, EntryType::Directory, false)?;
            }
        }
        self.insert(base, path, kind, true)
    }

    pub(super) fn top_directories(&self) -> impl Iterator<Item = &OsStr> {
        self.nodes.values().filter_map(|node| {
            (node.kind == EntryType::Directory
                && node.path.parent().is_some_and(|p| p.as_os_str().is_empty()))
            .then(|| node.path.file_name())
            .flatten()
        })
    }

    fn validated_link_target(&self, link: &Link) -> Result<&Node, Error> {
        let key = link.target.to_str().ok_or(Error::Archive)?.to_lowercase();
        let target = self.nodes.get(&key).ok_or(Error::Archive)?;
        if target.path != link.target
            || (link.hard && target.kind != EntryType::File)
            || !matches!(target.kind, EntryType::Directory | EntryType::File)
        {
            return Err(Error::Archive);
        }
        Ok(target)
    }

    pub(super) fn finish_links(
        &self,
        job: &Job<'_>,
        unpack: &ExtractRoot,
        selected: &Path,
    ) -> Result<(), Error> {
        let selected = selected
            .strip_prefix(unpack.path())
            .map_err(|_| Error::Archive)?;
        for link in &self.links {
            job.check()?;
            if !link.path.starts_with(selected) {
                continue;
            }
            if !link.target.starts_with(selected) {
                return Err(Error::Archive);
            }
            let target = self.validated_link_target(link)?;
            unpack.ensure_link_target(&target.path, target.kind == EntryType::Directory)?;
            if link.hard {
                unpack
                    .hard_link(&target.path, &link.path)
                    .map_err(|_| Error::Storage)?;
            } else {
                let relative = relative_link(&link.path, &target.path)?;
                unpack.symlink(&relative, &link.path)?;
            }
        }
        Ok(())
    }
}

fn relative_link(link: &Path, target: &Path) -> Result<PathBuf, Error> {
    let mut origin = link.parent().ok_or(Error::Archive)?.iter().peekable();
    let mut dest = target.iter().peekable();
    while origin.peek().is_some() && origin.peek() == dest.peek() {
        origin.next();
        dest.next();
    }
    let mut relative = PathBuf::new();
    for _ in origin {
        relative.push("..");
    }
    relative.extend(dest);
    if relative.as_os_str().is_empty() {
        relative.push(".");
    }
    Ok(relative)
}

fn create_unique_directory(base: &ExtractRoot, path: &Path) -> Result<(), Error> {
    base.mkdir(path).map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            Error::Archive
        } else {
            Error::Storage
        }
    })
}

pub(super) fn check_directory(path: &Path) -> Result<(), Error> {
    let meta = fs::symlink_metadata(path).map_err(|_| Error::Archive)?;
    if !meta.is_dir() || is_indirect(&meta) {
        return Err(Error::Archive);
    }
    Ok(())
}

pub(super) fn entry_path(bytes: &[u8]) -> Result<PathBuf, Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Archive)?;
    if text.is_empty() || text.len() > MAX_PATH || text.starts_with('/') {
        return Err(Error::Archive);
    }
    let text = leading_current_dir(text);
    if text.is_empty() || text == "." {
        return Ok(PathBuf::new());
    }
    let mut result = PathBuf::new();
    for (depth, part) in text
        .strip_suffix('/')
        .unwrap_or(text)
        .split('/')
        .enumerate()
    {
        if depth >= MAX_DEPTH || !valid_component(part) {
            return Err(Error::Archive);
        }
        result.push(part);
    }
    Ok(result)
}

fn leading_current_dir(mut text: &str) -> &str {
    while let Some(rest) = text.strip_prefix("./") {
        text = rest;
    }
    text
}

fn valid_component(part: &str) -> bool {
    if part.is_empty()
        || part.len() > 255
        || part.ends_with(['.', ' '])
        || part
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return false;
    }
    let stem = part.split('.').next().unwrap_or("").trim_end();
    let stem = stem.to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn link_target(path: &Path, link: &[u8], hard: bool) -> Result<PathBuf, Error> {
    if hard {
        let target = entry_path(link)?;
        return if target.as_os_str().is_empty() {
            Err(Error::Archive)
        } else {
            Ok(target)
        };
    }
    let text = std::str::from_utf8(link).map_err(|_| Error::Archive)?;
    if text.is_empty() || text.len() > MAX_PATH || text.starts_with('/') {
        return Err(Error::Archive);
    }
    let mut parts: Vec<OsString> = path
        .parent()
        .ok_or(Error::Archive)?
        .iter()
        .map(OsStr::to_owned)
        .collect();
    for (depth, part) in text
        .strip_suffix('/')
        .unwrap_or(text)
        .split('/')
        .enumerate()
    {
        if depth >= MAX_DEPTH {
            return Err(Error::Archive);
        }
        match part {
            "." => {}
            ".." if parts.pop().is_some() => {}
            value if valid_component(value) => parts.push(value.into()),
            _ => return Err(Error::Archive),
        }
        if parts.len() > MAX_DEPTH {
            return Err(Error::Archive);
        }
    }
    let path: PathBuf = parts.into_iter().collect();
    if path.as_os_str().is_empty() || path.as_os_str().len() > MAX_PATH {
        return Err(Error::Archive);
    }
    Ok(path)
}

struct Extractor<'a, 'job> {
    base: &'a ExtractRoot,
    tree: Tree,
    job: &'a Job<'job>,
    entries: usize,
    bytes: u64,
    reported: u64,
    total: Option<u64>,
    buffer: Box<[u8]>,
}

impl Extractor<'_, '_> {
    fn next_entry(&mut self) -> Result<(), Error> {
        self.job.check()?;
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err(Error::Limit);
        }
        Ok(())
    }

    fn directory(&mut self, path: &Path) -> Result<(), Error> {
        self.tree.register(self.base, path, EntryType::Directory)
    }

    fn file(
        &mut self,
        path: &Path,
        size: u64,
        mode: Option<u32>,
        reader: &mut dyn Read,
    ) -> Result<(), Error> {
        if size > MAX_UNPACKED_BYTES - self.bytes {
            return Err(Error::Limit);
        }
        self.tree.register(self.base, path, EntryType::File)?;
        let mut file = self.base.create_file(path).map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                Error::Archive
            } else {
                Error::Storage
            }
        })?;
        let mut copied = 0;
        loop {
            self.job.check()?;
            let got = reader
                .read(&mut self.buffer)
                .map_err(|_| self.job.check().err().unwrap_or(Error::Archive))?;
            if got == 0 {
                break;
            }
            if got as u64 > size - copied {
                return Err(Error::Archive);
            }
            file.write_all(&self.buffer[..got])
                .map_err(|_| Error::Storage)?;
            copied += got as u64;
            self.bytes += got as u64;
            if self.bytes - self.reported >= REPORT_INTERVAL {
                self.reported = self.bytes;
                self.job
                    .emit(JavaProgressStage::Extract, self.bytes, self.total);
            }
        }
        if copied != size {
            return Err(Error::Archive);
        }
        apply_mode(&file, mode)?;
        Ok(())
    }

    fn link(&mut self, path: PathBuf, target: &[u8], hard: bool) -> Result<(), Error> {
        let target = link_target(&path, target, hard)?;
        self.tree.register(
            self.base,
            &path,
            if hard {
                EntryType::HardLink
            } else {
                EntryType::SymbolicLink
            },
        )?;
        self.tree.names_bytes += target.as_os_str().len();
        if self.tree.names_bytes > MAX_NAMES {
            return Err(Error::Limit);
        }
        self.tree.links.push(Link { path, target, hard });
        Ok(())
    }
}

fn apply_mode(file: &File, mode: Option<u32>) -> Result<(), Error> {
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        // Не переносим владение, запись для группы/всех, setuid/setgid
        // и sticky. В staging все каталоги принадлежат текущему юзеру.
        file.set_permissions(fs::Permissions::from_mode(0o600 | (mode & 0o155)))
            .map_err(|_| Error::Storage)?;
    }
    #[cfg(not(unix))]
    let _ = (file, mode);
    Ok(())
}

pub(super) fn extract(
    package: &JavaPackage,
    job: &Job<'_>,
    base: &ExtractRoot,
    stream: File,
) -> Result<Tree, Error> {
    let mut job_tree = Extractor {
        base,
        tree: Tree::default(),
        job,
        entries: 0,
        bytes: 0,
        reported: 0,
        total: package.unpacked_size.filter(|size| *size > 0),
        buffer: vec![0; 64 * 1024].into_boxed_slice(),
    };
    match package.format {
        ArchiveFormat::TarGz => extract_tar(&mut job_tree, stream)?,
        ArchiveFormat::Zip => extract_zip(&mut job_tree, stream)?,
    }
    job.emit(JavaProgressStage::Extract, job_tree.bytes, job_tree.total);
    job.check()?;
    Ok(job_tree.tree)
}

fn extract_zip(extract: &mut Extractor<'_, '_>, stream: File) -> Result<(), Error> {
    use zip::read::{ArchiveOffset, Config};
    use zip::unstable::read::ZipIterable;

    // ZipArchive индексирует имена с overwrite; потоковый ZipIterable
    // не удерживает весь каталог и даёт алгоритму увидеть дубликаты.
    let config = Config {
        archive_offset: ArchiveOffset::Known(0),
    };
    let mut zip = ZipIterable::try_new(BufReader::new(stream), config)
        .map_err(|_| Error::Archive)?
        .enforce_header_consistency(true);
    if zip.len() > MAX_ENTRIES {
        return Err(Error::Limit);
    }
    let entries = zip.files().map_err(|_| Error::Archive)?;
    while let Some(entry) = entries.next() {
        extract.next_entry()?;
        let entry = entry.map_err(|_| Error::Archive)?;
        let path = entry_path(entry.name_raw())?;
        let mode = entry.unix_mode();
        let file_mode = mode.unwrap_or(0) & 0o170000;
        if entry.encrypted() || entry.is_symlink() {
            return Err(Error::Unsupported);
        }
        if entry.is_dir() {
            if entry.size() != 0 || !matches!(file_mode, 0 | 0o040000) {
                return Err(Error::Archive);
            }
            extract.directory(&path)?;
        } else {
            if !matches!(file_mode, 0 | 0o100000) {
                return Err(Error::Archive);
            }
            let size = entry.size();
            let mut reader = entry
                .with_reader(entries.reader_mut(), zip::ZipReadOptions::default())
                .map_err(|_| Error::Archive)?;
            extract.file(&path, size, mode, &mut reader)?;
        }
    }
    Ok(())
}

struct TarBudget<'a, R> {
    reader: R,
    remaining: u64,
    cancel: &'a std::sync::atomic::AtomicBool,
    limit_hit: bool,
}

impl<R: Read> Read for TarBudget<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        use std::sync::atomic::Ordering;
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("Java installation cancelled"));
        }
        let limit = out.len().min(self.remaining.saturating_add(1) as usize);
        let got = self.reader.read(&mut out[..limit])?;
        if got as u64 > self.remaining {
            self.limit_hit = true;
            return Err(io::Error::other("Java archive exceeds decode limit"));
        }
        self.remaining -= got as u64;
        Ok(got)
    }
}

#[derive(Default)]
struct TarPending {
    path: Option<Vec<u8>>,
    target: Option<Vec<u8>>,
    local_pax: bool,
}

impl TarPending {
    fn set_name(slot: &mut Option<Vec<u8>>, bytes: &[u8]) -> Result<(), Error> {
        if bytes.is_empty() || bytes.len() > MAX_PATH || slot.is_some() {
            return Err(Error::Archive);
        }
        *slot = Some(bytes.to_vec());
        Ok(())
    }

    fn dirty(&self) -> bool {
        self.local_pax || self.path.is_some() || self.target.is_some()
    }

    fn metadata<R: Read>(
        &mut self,
        entry: &mut tar::Entry<'_, R>,
        kind: tar::EntryType,
    ) -> Result<bool, Error> {
        if kind.is_gnu_longname() || kind.is_gnu_longlink() {
            if entry.size() > MAX_PATH as u64 + 1 {
                return Err(Error::Limit);
            }
            let mut name = Vec::new();
            entry.read_to_end(&mut name).map_err(|_| Error::Archive)?;
            let name = name.strip_suffix(&[0]).unwrap_or(&name);
            let slot = if kind.is_gnu_longname() {
                &mut self.path
            } else {
                &mut self.target
            };
            Self::set_name(slot, name)?;
            return Ok(true);
        }
        let global = kind.is_pax_global_extensions();
        if !global && !kind.is_pax_local_extensions() {
            return Ok(false);
        }
        if entry.size() > MAX_PAX {
            return Err(Error::Limit);
        }
        if (global && self.dirty()) || (!global && self.local_pax) {
            return Err(Error::Archive);
        }
        let extensions = entry
            .pax_extensions()
            .map_err(|_| Error::Archive)?
            .ok_or(Error::Archive)?;
        for field in extensions {
            let field = field.map_err(|_| Error::Archive)?;
            match field.key_bytes() {
                b"path" if !global => Self::set_name(&mut self.path, field.value_bytes())?,
                b"linkpath" if !global => Self::set_name(&mut self.target, field.value_bytes())?,
                b"path" | b"linkpath" | b"size" => return Err(Error::Unsupported),
                field if field.starts_with(b"GNU.sparse.") || field == b"SCHILY.realsize" => {
                    return Err(Error::Unsupported);
                }
                // Времена, имена владельцев, xattr и прочие метаданные не
                // применяются. Raw size каждого обычного файла проверяем сами.
                _ => {}
            }
        }
        self.local_pax = !global;
        Ok(true)
    }
}

fn extract_tar(extract: &mut Extractor<'_, '_>, stream: File) -> Result<(), Error> {
    let gzip = flate2::bufread::MultiGzDecoder::new(BufReader::new(stream));
    let mut source = TarBudget {
        reader: gzip,
        remaining: MAX_UNPACKED_BYTES + MAX_TAR_EXTRA,
        cancel: extract.job.cancel,
        limit_hit: false,
    };
    let result = read_tar_entries(extract, &mut source);
    if source.limit_hit {
        return Err(Error::Limit);
    }
    extract.job.check()?;
    result
}

fn read_tar_entries(extract: &mut Extractor<'_, '_>, source: &mut impl Read) -> Result<(), Error> {
    let mut archive = tar::Archive::new(source);
    // Raw API preserves every entry and bounds PAX/GNU long names before
    // tar can allocate a buffer. No automatic extraction or sparse materialization.
    let mut pending = TarPending::default();
    for entry in archive.entries().map_err(|_| Error::Archive)?.raw(true) {
        extract.next_entry()?;
        let mut entry = entry.map_err(|_| Error::Archive)?;
        let kind = entry.header().entry_type();
        if pending.metadata(&mut entry, kind)? {
            continue;
        }
        let path = match pending.path.take() {
            Some(path) => entry_path(&path)?,
            None => entry_path(&entry.path_bytes())?,
        };
        let target = pending.target.take();
        pending = TarPending::default();
        if kind.is_file() {
            if target.is_some() {
                return Err(Error::Archive);
            }
            let size = entry.size();
            let mode = entry.header().mode().map_err(|_| Error::Archive)?;
            extract.file(&path, size, Some(mode), &mut entry)?;
        } else if kind.is_dir() && entry.size() == 0 && target.is_none() {
            extract.directory(&path)?;
        } else if (kind.is_hard_link() || kind.is_symlink()) && entry.size() == 0 {
            let raw_target = entry.link_name_bytes();
            let target = target
                .as_deref()
                .or(raw_target.as_deref())
                .ok_or(Error::Archive)?;
            extract.link(path, target, kind.is_hard_link())?;
        } else {
            return Err(Error::Unsupported);
        }
    }
    if pending.dirty() {
        return Err(Error::Archive);
    }
    // Доходим до CRC/EOF gzip. После первого TAR-граничного блока
    // допустимо только нулевое заполнение, не второй скрытый архив.
    let source = archive.into_inner();
    loop {
        let count = source
            .read(&mut extract.buffer)
            .map_err(|_| Error::Archive)?;
        if count == 0 {
            return Ok(());
        }
        if extract.buffer[..count].iter().any(|byte| *byte != 0) {
            return Err(Error::Archive);
        }
    }
}
