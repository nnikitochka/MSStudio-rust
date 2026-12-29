//! Обратная проекция того же перехода, который доступен из открытой подстановки.
//! Инвентарь файлов приходит от дерева; отдельного обхода каталогов, фонового
//! потока, сериализации значений/превью и удержания общего графа в UI нет.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    domain::{
        hocon::resolver::{self, DocumentFacts, Load},
        projects::{Project, ProjectError, ProjectFileId, hocon_index},
    },
    presentation::hocon_graph::Request,
    workspace::{
        HoconDependencyVersion, HoconUsageDeclaration, HoconUsageLenses, HoconUsageSite,
        TextEncoding, TextSource,
    },
};
use sha2::{Digest, Sha256};

const MAX_DISK_BYTES: usize = 8 * 1024 * 1024;
const MAX_DOCUMENT: usize = 1024 * 1024;
const MAX_FACT_BYTES: usize = 12 * 1024 * 1024;
const MAX_SITES: usize = 4096;
const MAX_DECLARATIONS: usize = 4096;
const MAX_LINKS: usize = 32768;
const BUDGET: Duration = Duration::from_secs(2);
static NEXT_STAMP: AtomicU64 = AtomicU64::new(1);

struct Record {
    facts: Arc<DocumentFacts>,
    version: HoconDependencyVersion,
}

struct Reader<'a> {
    project: &'a Project,
    request: &'a Request,
    disk_left: usize,
    deadline: Instant,
}

impl Reader<'_> {
    fn live(&self) -> bool {
        !self.request.cancel.load(Ordering::Relaxed) && Instant::now() < self.deadline
    }

    fn overlay(&self, path: &Path) -> Option<(HoconDependencyVersion, TextSource)> {
        if path == self.request.source.relative_path() {
            return Some((self.request.origin, self.request.document.text.clone()));
        }
        self.request.overlays.get(path).cloned()
    }

    fn read(
        &mut self,
        path: &Path,
        budget: usize,
    ) -> Result<(HoconDependencyVersion, TextSource), ProjectError> {
        let limit = budget.min(MAX_DOCUMENT);
        if let Some((version, text)) = self.overlay(path) {
            return (text.len() <= limit)
                .then_some((version, text))
                .ok_or(ProjectError::FileTooLarge);
        }
        if !self.live() || self.disk_left == 0 {
            return Err(ProjectError::FileTooLarge);
        }
        let source = ProjectFileId::new(self.request.source.root_id(), path.to_owned());
        let (raw, bytes) = self
            .project
            .read_text_limited_metered(&source, limit.min(self.disk_left));
        self.disk_left = self.disk_left.saturating_sub(bytes);
        let raw = raw?;
        let normalized = TextEncoding::detect(&raw).decode(raw.into());
        let digest = Sha256::digest(normalized.as_bytes()).into();
        Ok((
            HoconDependencyVersion::Disk(digest),
            TextSource::Static(normalized),
        ))
    }

    fn include(&mut self, path: &Path, limit: usize, records: &BTreeMap<PathBuf, Record>) -> Load {
        if !self.live() {
            return Load::Unknown;
        }
        if let Some(record) = records.get(path) {
            return if record.facts.source_bytes() <= limit {
                Load::Facts(record.facts.clone())
            } else {
                Load::Unknown
            };
        }
        match self.read(path, limit) {
            Ok((_, text)) => Load::Text(Arc::from(text.as_ref())),
            Err(ProjectError::Io(std::io::ErrorKind::NotFound)) => Load::Missing,
            Err(_) => Load::Unknown,
        }
    }
}

pub(super) fn build(project: &Project, request: &Request) -> Option<HoconUsageLenses> {
    let path = request.source.relative_path();
    let mut reader = Reader {
        project,
        request,
        disk_left: MAX_DISK_BYTES,
        deadline: Instant::now() + BUDGET,
    };
    let active = Arc::new(resolver::parse_facts(&request.document.text)?);
    let mut complete = request.inventory_complete;
    let mut declarations_complete = true;
    let mut ranges: BTreeMap<_, _> = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut uncertain_names = BTreeSet::new();
    for (name, range) in active.declarations() {
        if ranges.len() >= MAX_DECLARATIONS {
            complete = false;
            declarations_complete = false;
            break;
        }
        names.insert(name);
        ranges.insert(
            (range.start, range.end),
            HoconUsageDeclaration {
                complete: true,
                line: request.document.line_index(range.start),
                range,
                usages: Vec::new(),
            },
        );
    }
    let mut records = BTreeMap::from([(
        path.to_owned(),
        Record {
            facts: active.clone(),
            version: request.origin,
        },
    )]);
    let mut fact_bytes = active.storage_bytes();
    let inventory: Vec<_> = request
        .inventory
        .iter()
        .filter(|p| {
            p.as_path() != path
                && crate::domain::project_files::FileKind::from_path(p)
                    == crate::domain::project_files::FileKind::Hocon
        })
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let batch = hocon_index::visit_loaded(
        request.scope.binding.path(),
        &inventory,
        resolver::FACTS_VERSION,
        |candidate, cached: Option<([u8; 32], DocumentFacts)>| {
            if !reader.live() || fact_bytes > MAX_FACT_BYTES {
                complete = false;
                return false;
            }
            let record = if reader.overlay(candidate).is_none()
                && let Some((hash, facts)) = cached
            {
                Some(Record {
                    facts: Arc::new(facts),
                    version: HoconDependencyVersion::Disk(hash),
                })
            } else {
                reader
                    .read(candidate, MAX_DOCUMENT)
                    .ok()
                    .and_then(|(version, text)| {
                        resolver::parse_facts(&text).map(|facts| Record {
                            version,
                            facts: Arc::new(facts),
                        })
                    })
            };
            if let Some(record) = record {
                fact_bytes = fact_bytes.saturating_add(record.facts.storage_bytes());
                if fact_bytes > MAX_FACT_BYTES {
                    complete = false;
                    return false;
                }
                records.insert(candidate.to_owned(), record);
            } else {
                complete = false;
            }
            true
        },
    );
    complete &= batch.is_ok();
    // Отбираем только предков активного файла, а не все попарные комбинации
    // независимых конфигов с одним и тем же популярным именем.
    let mut parents: BTreeMap<&Path, Vec<&Path>> = BTreeMap::new();
    let mut count = 0;
    let mut possible = BTreeSet::new();
    'edges: for (parent, entry) in &records {
        for child in entry.facts.included_paths(parent) {
            count += 1;
            if count > MAX_LINKS || !reader.live() {
                complete = false;
                break 'edges;
            }
            if let Some((known, _)) = records.get_key_value(&child) {
                parents
                    .entry(known.as_path())
                    .or_default()
                    .push(parent.as_path());
            } else if !child.extension().is_some_and(|ext| ext == "properties") {
                // Вне инвентаря может быть явно импортированный JSON или конфиг,
                // недоступный на этапе дерева. Он может транзитивно включать цель.
                possible.insert(parent.as_path());
            }
        }
    }
    let mut relevant = BTreeSet::new();
    let mut queue = Vec::from_iter(possible);
    queue.push(path);
    while let Some(current) = queue.pop() {
        if relevant.insert(current)
            && let Some(paths) = parents.get(current)
        {
            queue.extend(paths);
        }
    }
    let mut n = 0;
    for (candidate, record) in &records {
        if !reader.live() || n >= MAX_SITES {
            complete = false;
            break;
        }
        if !record
            .facts
            .reference_names()
            .any(|name| names.contains(name))
        {
            continue;
        }
        let in_context = parents.contains_key(candidate.as_path());
        if !relevant.contains(candidate.as_path()) && !in_context {
            continue;
        }
        let Some(resolved) = resolver::indexed_references(
            candidate,
            &record.facts,
            in_context,
            |dependency, limit| reader.include(dependency, limit, &records),
        ) else {
            complete = false;
            continue;
        };
        // Не утверждаем, что иначе неразрешимая ссылка в импортированной
        // конфигурации имеет одну определённую цель во всех runtime-контекстах.
        for name in &resolved.uncertain {
            if let Some(&known) = names.get(name.as_str()) {
                uncertain_names.insert(known);
            }
        }
        let mut hits = resolved
            .targets(candidate)
            .filter(|(target, _)| *target == path)
            .map(|(_, r)| (r.source(), r.declaration()))
            .peekable();
        if hits.peek().is_none() {
            continue;
        }
        let Ok((version, text)) = reader.read(candidate, MAX_DOCUMENT) else {
            complete = false;
            continue;
        };
        if version != record.version {
            complete = false;
            continue;
        }
        let candidate: Arc<Path> = Arc::from(candidate.as_path());
        let mut lines = Lines::new(&text);
        for (from, target) in hits {
            if n == MAX_SITES {
                complete = false;
                break;
            }
            let Some((line, column, preview, preview_match)) = lines.row(from.clone()) else {
                complete = false;
                continue;
            };
            let Some(decl) = ranges.get_mut(&(target.start, target.end)) else {
                continue;
            };
            decl.usages.push(HoconUsageSite {
                path: candidate.clone(),
                range: from,
                line,
                column,
                preview,
                preview_match,
                version,
            });
            n += 1;
        }
    }
    for (name, range) in active.declarations() {
        if let Some(declaration) = ranges.get_mut(&(range.start, range.end)) {
            declaration.complete = complete && !uncertain_names.contains(name);
        }
    }
    (!request.cancel.load(Ordering::Relaxed)).then(|| HoconUsageLenses {
        path: Arc::from(path),
        declarations: ranges.into_values().collect(),
        complete,
        declarations_complete,
        stamp: NEXT_STAMP.fetch_add(1, Ordering::Relaxed),
    })
}

/// Ссылки приходят в физическом порядке. Не сканируем весь префикс файла
/// заново ради строки/столбца каждого совпадения; строка предпросмотра ограничена.
struct Lines<'a> {
    text: &'a str,
    scan: usize,
    line: usize,
    column: usize,
    start: usize,
}
impl<'a> Lines<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            scan: 0,
            line: 0,
            column: 0,
            start: 0,
        }
    }
    fn row(
        &mut self,
        range: std::ops::Range<usize>,
    ) -> Option<(usize, usize, Arc<str>, std::ops::Range<usize>)> {
        self.text.get(range.clone())?;
        let between = self.text.get(self.scan..range.start)?;
        for (offset, ch) in between.char_indices() {
            if ch == '\n' {
                self.line += 1;
                self.column = 0;
                self.start = self.scan + offset + 1;
            } else {
                self.column += 1;
            }
        }
        self.scan = range.start;
        // Не позволяем строке в мегабайт порождать мегабайт превью на каждую ссылку.
        let mut start = self
            .text
            .ceil_char_boundary(range.start.saturating_sub(100).max(self.start));
        while start < range.start && self.text.as_bytes()[start].is_ascii_whitespace() {
            start += 1;
        }
        let end = self
            .text
            .floor_char_boundary((start + 240).min(self.text.len()));
        let snippet = self.text.get(start..end)?.split('\n').next()?;
        let snippet = snippet.trim_end();
        let match_start = (range.start - start).min(snippet.len());
        let match_end = (range.end - start).min(snippet.len());
        Some((
            self.line,
            self.column,
            snippet.into(),
            match_start..match_end,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(target_os = "linux", windows))]
    fn from_inputs(target: &Path, definition: &str, user: &Path, uses: &str) -> HoconUsageLenses {
        use crate::project_io::fixtures::EditingFixture;
        let mut f = EditingFixture::for_file("opened.conf", definition);
        for (path, contents) in [(target, definition), (user, uses)] {
            let path = f.root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        let mut request = f.state.take_hocon_request().expect("HOCON editor");
        request.source = ProjectFileId::new(request.source.root_id(), target.to_owned());
        request.inventory = vec![target.to_owned(), user.to_owned()];
        request.inventory_complete = true;
        // Кэш не хранит текстовые строки. Тёплый и холодный ввод обязаны давать те же места.
        let root = request.scope.binding.path();
        let make = |request: &Request| {
            f.repo
                .with_project(&f.project_id, |p| Ok(build(p, request).unwrap()))
                .unwrap()
        };
        let cold = make(&request);
        hocon_index::refresh_paths(
            root,
            &request.inventory,
            true,
            resolver::FACTS_VERSION,
            super::super::hocon_index::parse,
            || false,
        )
        .unwrap();
        let warm = make(&request);
        for (before, after) in cold.declarations.iter().zip(&warm.declarations) {
            assert_eq!(before.range, after.range);
            assert_eq!(before.complete, after.complete);
            assert_eq!(before.usages.len(), after.usages.len());
            for (a, b) in before.usages.iter().zip(&after.usages) {
                assert_eq!(
                    (&a.path, &a.range, &a.preview),
                    (&b.path, &b.range, &b.preview)
                );
                assert_eq!(a.version, b.version);
            }
        }
        warm
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn cold_and_warm_count_physical_sites_including_nested_imports_without_text_matches() {
        let target = Path::new("defs/names.conf");
        let user = Path::new("view/page.conf");
        let definition = "id = 1\nname = 2\nunused = 3";
        let uses = "include required(file(\"defs/names.conf\"))\ninclude required(file(\"defs/names.conf\"))\nlabel = ${id}\nlabel2 = ${id}\n# ${unused}\ninfo=\"name\"";
        let result = from_inputs(target, definition, user, uses);
        assert!(result.complete);
        let [id, name, unused] = result.declarations.as_slice() else {
            panic!("three definitions")
        };
        assert_eq!(
            id.usages
                .iter()
                .map(|u| (u.path.as_ref(), u.line))
                .collect::<Vec<_>>(),
            [(user, 2), (user, 3)]
        );
        assert!(name.usages.is_empty() && unused.usages.is_empty());
        assert!(name.complete && unused.complete);
    }
    #[test]
    fn snippet_marks_the_real_occurrence_after_same_word_and_non_ascii() {
        let text = "π\n  name = ${name} next=${name}\n";
        let a = text.find("${name}").unwrap() + 2;
        let b = text.rfind("${name}").unwrap() + 2;
        let mut lines = Lines::new(text);
        let (line, col, preview, matched) = lines.row(a..a + 4).unwrap();
        assert_eq!((line, col), (1, 11));
        assert_eq!(&preview[matched.clone()], "name");
        assert_ne!(matched.start, preview.find("name").unwrap());
        let (_, _, same, second) = lines.row(b..b + 4).unwrap();
        assert_eq!(same, preview);
        assert!(second.start > matched.end);
        assert!(lines.row(1..2).is_none());
    }
}
