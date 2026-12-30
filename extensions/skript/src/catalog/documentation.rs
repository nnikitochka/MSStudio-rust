//! Нормализация локальных снимков документации, а не загрузка сайтов.

use std::{
    fmt,
    fs::OpenOptions,
    io::{self, Read},
    ops::Deref,
    path::Path,
    sync::Arc,
};

use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::{
    Availability, Catalog, CatalogBuilder, CatalogLineDialect, CatalogSource, DefinitionGroup,
    DefinitionKind, MAX_DOC_BYTES, MAX_TITLE_BYTES, valid_text,
};

const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 128 * 1024;
const MAX_MANIFEST_ENTRIES: usize = 512;
const MAX_PROFILE_JSON: usize = 12 * 1024 * 1024;
const MAX_PROVENANCE_BYTES: usize = 256;
const MAX_PATTERNS_PER_ENTRY: usize = 96;
const MAX_EXAMPLES: usize = 3;
const MAX_EXAMPLE_BYTES: usize = 512;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogDocumentation {
    pub provenance: Arc<CatalogProvenance>,
    pub documentation_id: Option<Box<str>>,
    pub since: Box<str>,
    pub examples: Box<[Box<str>]>,
    pub returns: Option<Box<str>>,
    pub requirements: Box<[Box<str>]>,
}

impl Deref for CatalogDocumentation {
    type Target = CatalogProvenance;

    fn deref(&self) -> &Self::Target {
        &self.provenance
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogProvenance {
    pub reference: Arc<str>,
    pub pattern_source: DocumentationPatternSource,
    pub source_tag: Option<Arc<str>>,
    pub source_revision_only: bool,
    pub source_license: Option<Arc<str>>,
    pub source_tree_sha256: Option<Arc<str>>,
    pub documentation_sha256: Option<Arc<str>>,
    /// Заявленная контрольная сумма релизного артефакта, не доказательство
    /// идентичности локального JAR.
    pub release_sha256: Option<Arc<str>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentationPatternSource {
    CleanedExport,
    ReleaseSnapshot,
    LocalClassSnapshot,
}

impl CatalogDocumentation {
    pub(super) fn memory_charge(&self) -> usize {
        std::mem::size_of::<Self>()
            + self
                .documentation_id
                .as_ref()
                .map_or(0, |value| value.len())
            + self.since.len()
            + self.returns.as_ref().map_or(0, |name| name.len())
            + self
                .examples
                .iter()
                .map(|value| std::mem::size_of::<Box<str>>() + value.len())
                .sum::<usize>()
            + self
                .requirements
                .iter()
                .map(|value| std::mem::size_of::<Box<str>>() + value.len())
                .sum::<usize>()
    }
}

impl CatalogProvenance {
    fn memory_charge(&self) -> usize {
        const ARC_OVERHEAD: usize = 2 * std::mem::size_of::<usize>();
        std::mem::size_of::<Self>()
            + 2 * ARC_OVERHEAD
            + self.reference.len()
            + [
                &self.source_tag,
                &self.source_license,
                &self.source_tree_sha256,
                &self.documentation_sha256,
                &self.release_sha256,
            ]
            .into_iter()
            .filter_map(Option::as_ref)
            .map(|value| ARC_OVERHEAD + value.len())
            .sum::<usize>()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentationError {
    TooLarge,
    InvalidJson,
    UnsupportedSchema,
    DifferentSource,
    InvalidReference,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DocumentationReport {
    pub added_patterns: usize,
    pub partial: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DocumentationSelection {
    pub loaded_sources: usize,
    pub missing_sources: usize,
    pub rejected_sources: usize,
    pub partial: bool,
}

#[derive(Deserialize)]
struct Snapshot<'a> {
    schema: Option<String>,
    version: Option<JsonVersion>,
    source: Source,
    #[serde(borrow)]
    events: Option<&'a RawValue>,
    #[serde(borrow)]
    structures: Option<&'a RawValue>,
    #[serde(borrow)]
    sections: Option<&'a RawValue>,
    #[serde(borrow)]
    effects: Option<&'a RawValue>,
    #[serde(borrow)]
    conditions: Option<&'a RawValue>,
    #[serde(borrow)]
    expressions: Option<&'a RawValue>,
    #[serde(borrow)]
    types: Option<&'a RawValue>,
    #[serde(borrow)]
    functions: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct JsonVersion {
    major: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestEntry {
    name: String,
    version: String,
    file: String,
    sha256: String,
    reference: Option<String>,
}

#[derive(Deserialize)]
struct Source {
    name: String,
    version: Option<String>,
    tag: Option<String>,
    revision_only: Option<bool>,
    line_dialect: Option<CatalogLineDialect>,
    license: Option<String>,
    artifact_sha256: Option<String>,
    source_tree_sha256: Option<String>,
    documentation_sha256: Option<String>,
}

#[derive(Deserialize)]
struct Entry {
    name: Option<String>,
    id: Option<String>,
    documentation_id: Option<String>,
    patterns: Option<Vec<String>>,
    description: Option<Text>,
    since: Option<Text>,
    examples: Option<Text>,
    returns: Option<ReturnType>,
    requirements: Option<Vec<String>>,
    conditional: Option<bool>,
}

struct StreamEntries<F>(F);

impl<'de, F: FnMut(Entry) -> bool> Visitor<'de> for StreamEntries<F> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("список объявлений")
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut entries: A) -> Result<(), A::Error> {
        while let Some(entry) = entries.next_element::<Entry>()? {
            if !(self.0)(entry) {
                // Проверяем синтаксис оставшихся записей, но больше не
                // материализуем их описания и строки шаблонов.
                while entries.next_element::<IgnoredAny>()?.is_some() {}
                break;
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Text {
    String(String),
    Lines(Vec<String>),
}

impl Text {
    fn lines(self) -> Vec<String> {
        match self {
            Self::String(value) => vec![value],
            Self::Lines(lines) => lines,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ReturnType {
    Name(String),
    Documented { name: String },
}

impl ReturnType {
    fn name(self) -> String {
        match self {
            Self::Name(name) | Self::Documented { name } => name,
        }
    }
}

impl CatalogSource {
    /// Каждая пара имя+точная версия соответствует одному локальному файлу,
    /// без подстановки «ближайшей» версии или запроса к сети.
    pub fn documentation_filename(&self) -> Option<String> {
        let safe = |value: &str| {
            !value.starts_with('.')
                && !value.is_empty()
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
        };
        (safe(&self.name) && safe(&self.version) && self.name.len() + self.version.len() + 6 <= 255)
            .then(|| format!("{}@{}.json", self.name, self.version))
    }
}

impl CatalogBuilder {
    /// Принимает данные официального JSONGenerator (схема 2.x) либо
    /// нормализованный снимок релизных исходников (схема MS Studio 1).
    /// Все записи остаются подсказками: экспорт не гарантирует загрузку
    /// аддона, наличие зависимости или применимость синтаксиса в контексте.
    pub fn add_documentation_json(
        &mut self,
        source: &CatalogSource,
        reference: &str,
        bytes: &[u8],
    ) -> Result<DocumentationReport, DocumentationError> {
        self.add_documentation_json_inner(source, reference, bytes, false)
    }

    fn add_documentation_json_inner(
        &mut self,
        source: &CatalogSource,
        reference: &str,
        bytes: &[u8],
        pinned: bool,
    ) -> Result<DocumentationReport, DocumentationError> {
        if bytes.len() > MAX_JSON_BYTES
            || self.documentation_input_bytes.saturating_add(bytes.len()) > MAX_PROFILE_JSON
        {
            return Err(DocumentationError::TooLarge);
        }
        if reference.trim().is_empty() || !valid_text(reference, MAX_PROVENANCE_BYTES) {
            return Err(DocumentationError::InvalidReference);
        }
        self.documentation_input_bytes += bytes.len();
        let snapshot: Snapshot<'_> =
            serde_json::from_slice(bytes).map_err(|_| DocumentationError::InvalidJson)?;
        let pattern_source = match (snapshot.schema.as_deref(), &snapshot.version) {
            (None, Some(JsonVersion { major: 2 })) => DocumentationPatternSource::CleanedExport,
            (Some("msstudio.skript.catalog.v1"), None) => {
                DocumentationPatternSource::ReleaseSnapshot
            }
            (Some("msstudio.skript.literal-registry.v1"), None) => {
                DocumentationPatternSource::LocalClassSnapshot
            }
            _ => return Err(DocumentationError::UnsupportedSchema),
        };
        if snapshot.source.name != source.name.as_ref()
            || snapshot.source.version.as_deref() != Some(source.version.as_ref())
        {
            return Err(DocumentationError::DifferentSource);
        }
        let reference: Arc<str> = Arc::from(reference);
        let source_tag: Option<Arc<str>> = snapshot
            .source
            .tag
            .filter(|value| !value.trim().is_empty() && valid_text(value, MAX_PROVENANCE_BYTES))
            .map(Arc::from);
        let source_license: Option<Arc<str>> = snapshot
            .source
            .license
            .filter(|value| !value.trim().is_empty() && valid_text(value, MAX_TITLE_BYTES))
            .map(Arc::from);
        if pattern_source == DocumentationPatternSource::ReleaseSnapshot
            && (source_tag.is_none() || source_license.is_none())
        {
            return Err(DocumentationError::InvalidReference);
        }
        let source_tree_sha256: Option<Arc<str>> = snapshot
            .source
            .source_tree_sha256
            .filter(|value| valid_sha256(value))
            .map(Arc::from);
        let documentation_sha256: Option<Arc<str>> = snapshot
            .source
            .documentation_sha256
            .filter(|value| valid_sha256(value))
            .map(Arc::from);
        let release_sha256: Option<Arc<str>> = snapshot
            .source
            .artifact_sha256
            .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .map(Arc::from);
        let line_dialect = if pinned
            && source.name.as_ref() == "Skript"
            && pattern_source == DocumentationPatternSource::ReleaseSnapshot
            && snapshot.source.revision_only != Some(true)
        {
            snapshot.source.line_dialect
        } else {
            None
        };
        let provenance = Arc::new(CatalogProvenance {
            reference,
            pattern_source,
            source_tag,
            source_revision_only: snapshot.source.revision_only.unwrap_or(false),
            source_license,
            source_tree_sha256,
            documentation_sha256,
            release_sha256,
        });
        let marker = self.mark_output();
        let mut report = DocumentationReport::default();
        let shared_charge = provenance.memory_charge();
        if self.catalog_bytes.saturating_add(shared_charge) > super::MAX_CATALOG_BYTES {
            report.partial = true;
            return Ok(report);
        }
        self.catalog_bytes += shared_charge;
        for (kind, group) in [
            (DefinitionKind::Event, snapshot.events),
            (DefinitionKind::Structure, snapshot.structures),
            (DefinitionKind::Section, snapshot.sections),
            (DefinitionKind::Effect, snapshot.effects),
            (DefinitionKind::Condition, snapshot.conditions),
            (DefinitionKind::Expression, snapshot.expressions),
            (DefinitionKind::Type, snapshot.types),
            (DefinitionKind::Function, snapshot.functions),
        ] {
            let Some(group) = group else {
                continue;
            };
            let mut reader = serde_json::Deserializer::from_str(group.get());
            let stream = StreamEntries(|entry: Entry| {
                if self.output_exhausted() {
                    report.partial = true;
                    return false;
                }
                let Some(patterns) = entry.patterns else {
                    return true;
                };
                let Some(title) = entry.name.filter(|name| valid_text(name, MAX_TITLE_BYTES))
                else {
                    report.partial = true;
                    return true;
                };
                let title: Arc<str> = Arc::from(title);
                let availability = if pinned
                    && pattern_source == DocumentationPatternSource::LocalClassSnapshot
                    && provenance.release_sha256.is_some()
                    && entry.conditional == Some(false)
                {
                    Availability::SnapshotRegistration
                } else {
                    Availability::Conditional
                };
                let description: Arc<str> =
                    Arc::from(limited_text(entry.description, MAX_DOC_BYTES));
                let metadata = Arc::new(CatalogDocumentation {
                    provenance: Arc::clone(&provenance),
                    documentation_id: entry
                        .documentation_id
                        .or(entry.id)
                        .filter(|value| valid_text(value, MAX_TITLE_BYTES))
                        .map(String::into_boxed_str),
                    since: limited_text(entry.since, MAX_TITLE_BYTES).into_boxed_str(),
                    examples: entry
                        .examples
                        .into_iter()
                        .flat_map(Text::lines)
                        .take(MAX_EXAMPLES)
                        .map(|example| {
                            limited_text(Some(Text::String(example)), MAX_EXAMPLE_BYTES)
                                .into_boxed_str()
                        })
                        .filter(|example| !example.is_empty())
                        .collect(),
                    returns: entry
                        .returns
                        .map(ReturnType::name)
                        .filter(|value| valid_text(value, MAX_TITLE_BYTES))
                        .map(String::into_boxed_str),
                    requirements: entry
                        .requirements
                        .into_iter()
                        .flatten()
                        .take(16)
                        .filter(|value| valid_text(value, MAX_TITLE_BYTES))
                        .map(String::into_boxed_str)
                        .collect(),
                });
                let mut group = DefinitionGroup {
                    source,
                    kind,
                    title,
                    documentation: description,
                    availability,
                    metadata: Some(metadata),
                    shared_charged: false,
                };
                report.partial |= patterns.len() > MAX_PATTERNS_PER_ENTRY;
                for pattern in patterns.into_iter().take(MAX_PATTERNS_PER_ENTRY) {
                    if self.store(&mut group, &pattern) {
                        report.added_patterns += 1;
                    } else {
                        report.partial = true;
                    }
                }
                true
            });
            if reader
                .deserialize_seq(stream)
                .and_then(|_| reader.end())
                .is_err()
            {
                self.restore_output(marker);
                return Err(DocumentationError::InvalidJson);
            }
        }
        if report.added_patterns == 0 {
            self.restore_output(marker);
        } else if let Some(line_dialect) = line_dialect {
            self.line_dialect = Some(line_dialect);
        }
        Ok(report)
    }
}

/// Каталог пакета: читаем только точные имена файлов для выбранных источников.
/// Корень задаёт доверенный загрузчик расширения, а не редактор документа.
pub fn load_documentation_catalog(
    directory: &Path,
    sources: &[CatalogSource],
    manifest: &str,
) -> (Catalog, DocumentationSelection) {
    let mut builder = CatalogBuilder::default();
    let mut selection = DocumentationSelection::default();
    const MAX_SOURCES: usize = 32;
    selection.partial = sources.len() > MAX_SOURCES;
    let Some(entries) = read_manifest(manifest) else {
        selection.rejected_sources = sources.len().min(MAX_SOURCES);
        selection.partial |= selection.rejected_sources != 0;
        return (builder.finish(), selection);
    };
    if !entries.is_empty()
        && !std::fs::symlink_metadata(directory).is_ok_and(|entry| entry.is_dir())
    {
        selection.rejected_sources = sources.len().min(MAX_SOURCES);
        selection.partial |= selection.rejected_sources != 0;
        return (builder.finish(), selection);
    }
    let mut remaining_read = MAX_PROFILE_JSON as u64;
    for source in sources.iter().take(MAX_SOURCES) {
        let Some(name) = source.documentation_filename() else {
            selection.rejected_sources += 1;
            continue;
        };
        let mut matching = entries.iter().filter(|entry| {
            entry.name == source.name.as_ref() && entry.version == source.version.as_ref()
        });
        let Some(entry) = matching.next() else {
            selection.missing_sources += 1;
            continue;
        };
        if matching.next().is_some() || entry.file != name || !valid_sha256(&entry.sha256) {
            selection.rejected_sources += 1;
            continue;
        }
        let path = directory.join(&name);
        match read_snapshot(&path, &mut remaining_read) {
            Ok(bytes) if entry.sha256.eq_ignore_ascii_case(&hex_digest(&bytes)) => {
                let reference = entry.reference.as_deref().unwrap_or(&name);
                match builder.add_documentation_json_inner(source, reference, &bytes, true) {
                    Ok(report) if report.added_patterns != 0 => {
                        selection.loaded_sources += 1;
                        selection.partial |= report.partial;
                    }
                    Ok(_) | Err(_) => selection.rejected_sources += 1,
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => selection.missing_sources += 1,
            Ok(_) | Err(_) => selection.rejected_sources += 1,
        }
        if builder.output_exhausted() {
            selection.partial = true;
            break;
        }
    }
    selection.partial |= selection.missing_sources != 0 || selection.rejected_sources != 0;
    (builder.finish(), selection)
}

fn read_manifest(manifest: &str) -> Option<Vec<ManifestEntry>> {
    if manifest.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let entries: Vec<ManifestEntry> = serde_json::from_str(manifest).ok()?;
    (entries.len() <= MAX_MANIFEST_ENTRIES).then_some(entries)
}

pub(super) fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn hex_digest(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    Sha256::digest(bytes)
        .iter()
        .flat_map(|byte| [HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]])
        .map(char::from)
        .collect()
}

fn read_snapshot(path: &Path, remaining: &mut u64) -> io::Result<Vec<u8>> {
    let entry = std::fs::symlink_metadata(path)?;
    if !entry.is_file() || entry.len() > (MAX_JSON_BYTES as u64).min(*remaining) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    *remaining -= entry.len();
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Не следуем подменённой ссылке и не блокируемся на FIFO.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let opened = file.metadata()?;
    if !same_snapshot(&entry, &opened)? {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut bytes = Vec::with_capacity(opened.len() as usize);
    (&file).take(opened.len() + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != opened.len() || !same_snapshot(&opened, &file.metadata()?)? {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(bytes)
}

fn same_snapshot(left: &std::fs::Metadata, right: &std::fs::Metadata) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if left.ino() != right.ino()
            || left.dev() != right.dev()
            || left.ctime() != right.ctime()
            || left.ctime_nsec() != right.ctime_nsec()
        {
            return Ok(false);
        }
    }
    Ok(right.is_file() && left.len() == right.len() && left.modified()? == right.modified()?)
}

fn limited_text(input: Option<Text>, limit: usize) -> String {
    let mut text = String::new();
    for line in input.into_iter().flat_map(Text::lines) {
        if !text.is_empty() && text.len() < limit {
            text.push('\n');
        }
        for ch in line.trim().chars() {
            if ch.is_control() && !matches!(ch, '\n' | '\t') {
                continue;
            }
            if text.len() + ch.len_utf8() > limit {
                return text;
            }
            text.push(ch);
        }
    }
    text
}
