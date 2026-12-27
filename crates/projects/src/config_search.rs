//! Полнотекстовый поиск по снимку зарегистрированных файлов активного проекта.
//! Содержимое читается безопасным API проекта только по запросу; индекс не создаётся.

use std::{
    collections::HashSet,
    ffi::OsStr,
    io,
    ops::Range,
    path::Path,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use crate::{
    project_files::FileKind,
    projects::{
        MAX_FILE_BYTES, Project, ProjectError, ProjectFileId, ProjectId, ProjectRepository,
        is_build_cache_name,
    },
};

#[cfg(test)]
mod tests;

const MAX_MATCHES: usize = 200;
const MAX_FILES: usize = 32_000;
const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
const MAX_ATTEMPT_BYTES: usize = MAX_FILE_BYTES as usize + 1;
pub const MAX_QUERY_CHARS: usize = 256;
const SNIPPET_CONTEXT: usize = 56;
const DEBOUNCE: Duration = Duration::from_millis(180);

#[derive(Clone, Debug)]
pub struct SearchScope {
    project: Project,
    files: Arc<[ProjectFileId]>,
    incomplete_roots: usize,
}

impl SearchScope {
    /// Снимок уже включает закрытые и свёрнутые файлы всех корней. Он повторно
    /// используется при редактировании запроса, а содержимое файлов не кешируется.
    pub fn from_sources<'a>(
        project: Project,
        files: impl IntoIterator<Item = &'a ProjectFileId>,
        incomplete_roots: usize,
    ) -> Self {
        let sources = files.into_iter().collect::<Vec<_>>();
        let world_dirs = sources
            .iter()
            .filter(|file| {
                file.relative_path()
                    .file_name()
                    .is_some_and(|name| eq_ascii(name, "level.dat"))
            })
            .filter_map(|file| Some((file.root_id(), file.relative_path().parent()?)))
            .collect::<HashSet<_>>();
        let files = sources
            .iter()
            .copied()
            .filter(|file| {
                let relative = file.relative_path();
                searchable(relative)
                    && project
                        .roots()
                        .iter()
                        .any(|root| root.id() == file.root_id())
                    && !ignored_directory(relative)
                    && !relative.ancestors().skip(1).any(|parent| {
                        // Мир может называться как угодно, но его реальные
                        // конфиги (в том числе paper-world.yml) не исключаем.
                        let known_world = parent.components().count() == 1
                            && parent.file_name().is_some_and(|name| {
                                ["world", "world_nether", "world_the_end"]
                                    .iter()
                                    .any(|world| eq_ascii(name, world))
                            });
                        (known_world || world_dirs.contains(&(file.root_id(), parent)))
                            && generated_world_data(relative, parent)
                    })
            })
            // Храним только возможные цели поиска и один дополнительный
            // элемент для честного признака достижения общего лимита.
            .take(MAX_FILES + 1)
            .cloned()
            .collect::<Vec<_>>();
        Self {
            project,
            files: files.into(),
            incomplete_roots,
        }
    }

    pub fn project_id(&self) -> ProjectId {
        self.project.id()
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }
}

fn eq_ascii(value: &OsStr, expected: &str) -> bool {
    value.eq_ignore_ascii_case(expected)
}

fn searchable(path: &Path) -> bool {
    // TXT может быть конфигом; MD и LOG не являются конфигами. Открытие файла
    // не ограничено расширением, но фоновый поиск сохраняет этот список форматов.
    FileKind::from_path(path) != FileKind::Other
        && path.extension().is_some_and(|ext| {
            [
                "properties",
                "yml",
                "yaml",
                "toml",
                "json",
                "json5",
                "ini",
                "conf",
                "hocon",
                "sh",
                "bat",
                "cfg",
                "xml",
                "txt",
            ]
            .iter()
            .any(|expected| eq_ascii(ext, expected))
        })
}

fn ignored_directory(path: &Path) -> bool {
    if path.iter().next().is_some_and(is_build_cache_name) {
        return true;
    }
    path.parent().is_some_and(|parent| {
        parent.components().any(|component| {
            let name = component.as_os_str();
            [".git", "logs", "crash-reports"]
                .iter()
                .any(|ignored| eq_ascii(name, ignored))
        })
    })
}

fn generated_world_data(path: &Path, world: &Path) -> bool {
    let Some(directory) = path.strip_prefix(world).ok().and_then(Path::parent) else {
        return false;
    };
    directory.components().next().is_some_and(|component| {
        let name = component.as_os_str();
        [
            "region",
            "entities",
            "poi",
            "playerdata",
            "advancements",
            "stats",
            "data",
            "datapacks",
            "DIM1",
            "DIM-1",
            "dimensions",
        ]
        .iter()
        .any(|generated| eq_ascii(name, generated))
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContentMatch {
    pub file: ProjectFileId,
    /// Строка и колонка: единица отсчёта — 1, колонка считает Unicode-символы.
    pub line: usize,
    pub column: usize,
    /// Байтовые границы в исходной строке; всегда находятся на границах UTF-8.
    pub line_range: Range<usize>,
    /// Ограниченный контекст строки, с многоточиями при обрезке.
    pub snippet: String,
    /// Байтовый диапазон подсветки в snippet.
    pub snippet_range: Range<usize>,
}

#[derive(Debug)]
pub struct ContentReport {
    pub hits: Vec<ContentMatch>,
    pub examined_files: usize,
    pub skipped_files: usize,
    pub incomplete_roots: usize,
    pub limit_reached: bool,
}

impl ContentReport {
    pub fn is_partial(&self) -> bool {
        self.skipped_files != 0 || self.incomplete_roots != 0 || self.limit_reached
    }
}

#[cfg(test)]
fn search(scope: &SearchScope, query: &str, canceled: impl Fn() -> bool) -> Option<ContentReport> {
    search_query(scope, query, canceled, None).unwrap()
}

fn search_query(
    scope: &SearchScope,
    query: &str,
    canceled: impl Fn() -> bool,
    repository: Option<&ProjectRepository>,
) -> Result<Option<ContentReport>, ProjectError> {
    let mut report = ContentReport {
        hits: Vec::new(),
        examined_files: 0,
        skipped_files: 0,
        incomplete_roots: scope.incomplete_roots,
        limit_reached: false,
    };
    if query.trim().is_empty() {
        return Ok(Some(report));
    }
    if query.chars().nth(MAX_QUERY_CHARS).is_some() {
        report.limit_reached = true;
        return Ok(Some(report));
    }
    let folded: String = query.chars().flat_map(char::to_lowercase).collect();
    let mut bytes_read = 0;
    // Короткие транзакции по 64 файла: каталог не меняется во время
    // чтения одного пакета, но не блокируется на весь поиск. Перепривязка
    // между пакетами отменяет весь устаревший результат.
    'batches: for batch in scope.files.chunks(64) {
        if canceled() {
            return Ok(None);
        }
        let mut read_batch = |project: &Project| {
            for file in batch {
                if canceled() {
                    return false;
                }
                if report.examined_files == MAX_FILES
                    || bytes_read > MAX_TOTAL_BYTES - MAX_ATTEMPT_BYTES
                {
                    report.limit_reached = true;
                    return false;
                }
                report.examined_files += 1;
                let (read, consumed) = project.read_text_metered(file);
                bytes_read += consumed;
                let Ok(text) = read else {
                    report.skipped_files += 1;
                    continue;
                };
                for (index, line) in text.lines().enumerate() {
                    if canceled() {
                        return false;
                    }
                    visit_line_matches(line, &folded, |column, line_range| {
                        let (snippet, snippet_range) = snippet(line, &line_range);
                        report.hits.push(ContentMatch {
                            file: file.clone(),
                            line: index + 1,
                            column,
                            line_range,
                            snippet,
                            snippet_range,
                        });
                        report.hits.len() < MAX_MATCHES
                    });
                    if report.hits.len() >= MAX_MATCHES {
                        report.limit_reached = true;
                        return false;
                    }
                }
            }
            true
        };
        let more = if let Some(repo) = repository {
            repo.with_project(&scope.project_id(), |project| {
                project.check_catalog_snapshot(&scope.project)?;
                Ok(read_batch(project))
            })?
        } else {
            read_batch(&scope.project)
        };
        if !more {
            break 'batches;
        }
    }
    if canceled() {
        return Ok(None);
    }
    // Даже при пустом scope/достигнутом лимите сверяем каталожный снимок.
    if let Some(repo) = repository {
        repo.with_project(&scope.project_id(), |project| {
            project.check_catalog_snapshot(&scope.project)
        })?;
    }
    Ok(Some(report))
}

/// Нижний регистр может менять длину символов в UTF-8 и расширять один
/// символ до нескольких. Идём по исходным позициям одновременно с поиском
/// в преобразованной строке, без массива координат на каждый байт.
fn visit_line_matches(line: &str, query: &str, mut visit: impl FnMut(usize, Range<usize>) -> bool) {
    if line.is_ascii() {
        let folded = line.to_ascii_lowercase();
        for (start, _) in folded.match_indices(query) {
            if !visit(start + 1, start..start + query.len()) {
                return;
            }
        }
        return;
    }
    let folded: String = line.chars().flat_map(char::to_lowercase).collect();
    let mut indices = line.char_indices().enumerate();
    let mut folded_end = 0;
    let mut next_span = || {
        let (column, (start, ch)) = indices.next()?;
        folded_end += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        Some((column + 1, start..start + ch.len_utf8(), folded_end))
    };
    let Some(mut span) = next_span() else { return };
    let mut last_end = 0;
    for (offset, _) in folded.match_indices(query) {
        while span.2 <= offset {
            let Some(next) = next_span() else { return };
            span = next;
        }
        let column = span.0;
        let start = span.1.start;
        while span.2 < offset + query.len() {
            let Some(next) = next_span() else { return };
            span = next;
        }
        let end = span.1.end;
        // Части expanded lowercase-символа могут отобразиться в одну и ту же
        // исходную позицию; не показываем одно место дважды.
        if start >= last_end {
            last_end = end;
            if !visit(column, start..end) {
                return;
            }
        }
    }
}

fn snippet(line: &str, found: &Range<usize>) -> (String, Range<usize>) {
    let start = line[..found.start]
        .char_indices()
        .rev()
        .take(SNIPPET_CONTEXT)
        .last()
        .map_or(found.start, |(position, _)| position);
    let end = line[found.end..]
        .char_indices()
        .nth(SNIPPET_CONTEXT)
        .map_or(line.len(), |(position, _)| found.end + position);
    let mut snippet = String::new();
    if start != 0 {
        snippet.push('…');
    }
    let prefix = snippet.len();
    snippet.push_str(&line[start..end]);
    if end != line.len() {
        snippet.push('…');
    }
    (
        snippet,
        prefix + found.start - start..prefix + found.end - start,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SearchRequestId(u64);

pub struct SearchCompletion {
    pub request: SearchRequestId,
    pub project: ProjectId,
    pub report: Result<ContentReport, ProjectError>,
}

struct Job {
    id: SearchRequestId,
    scope: SearchScope,
    query: String,
    ready_at: Instant,
}

#[derive(Default)]
struct Queue {
    latest: Option<Job>,
    completed: Option<SearchCompletion>,
    stopped: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
    generation: AtomicU64,
}

/// Единственный ленивый worker. Новые запросы вытесняют старые, старые
/// результаты не возвращаются. Поток спит без задач, UI будится callback'ом.
pub struct SearchWorker {
    shared: Arc<Shared>,
    wake: Arc<dyn Fn() + Send + Sync>,
    started: bool,
    repository: Result<ProjectRepository, ProjectError>,
}

impl SearchWorker {
    pub fn new(
        repository: Result<ProjectRepository, ProjectError>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            shared: Arc::new(Shared::default()),
            wake: Arc::new(wake),
            started: false,
            repository,
        }
    }

    pub fn submit(&mut self, scope: SearchScope, query: String) -> io::Result<SearchRequestId> {
        if query.chars().nth(MAX_QUERY_CHARS).is_some() {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        if !self.started {
            let shared = Arc::clone(&self.shared);
            let wake = Arc::clone(&self.wake);
            let repository = self.repository.clone();
            thread::Builder::new()
                .name("config-search".into())
                .spawn(move || worker_loop(&shared, &*wake, repository))?;
            self.started = true;
        }

        let mut queue = self.shared.queue.lock().unwrap();
        let id = self.next_id();
        queue.completed = None;
        queue.latest = Some(Job {
            id,
            scope,
            query,
            ready_at: Instant::now() + DEBOUNCE,
        });
        self.shared.changed.notify_one();
        Ok(id)
    }

    pub fn take_completion(&self) -> Option<SearchCompletion> {
        self.shared.queue.lock().unwrap().completed.take()
    }

    pub fn cancel(&self) {
        let mut queue = self.shared.queue.lock().unwrap();
        self.next_id();
        queue.latest = None;
        queue.completed = None;
        self.shared.changed.notify_one();
    }

    fn next_id(&self) -> SearchRequestId {
        SearchRequestId(
            self.shared
                .generation
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1),
        )
    }
}

impl Drop for SearchWorker {
    fn drop(&mut self) {
        let mut queue = self.shared.queue.lock().unwrap();
        self.next_id();
        queue.stopped = true;
        queue.latest = None;
        queue.completed = None;
        self.shared.changed.notify_one();
        // Не блокируем UI ожиданием медленного диска. Worker прекратит работу
        // после ближайшей безопасной точки отмены внутри ограниченного чтения.
    }
}

fn worker_loop(
    shared: &Shared,
    wake: &dyn Fn(),
    repository: Result<ProjectRepository, ProjectError>,
) {
    loop {
        let job = {
            let mut queue = shared.queue.lock().unwrap();
            loop {
                if queue.stopped {
                    return;
                }
                if let Some(job) = &queue.latest {
                    let delay = job.ready_at.saturating_duration_since(Instant::now());
                    if delay.is_zero() {
                        break queue.latest.take().unwrap();
                    }
                    queue = shared.changed.wait_timeout(queue, delay).unwrap().0;
                } else {
                    queue = shared.changed.wait(queue).unwrap();
                }
            }
        };

        let is_stale = || shared.generation.load(Ordering::Relaxed) != job.id.0;
        let report = repository
            .as_ref()
            .map_err(|error| *error)
            .and_then(|repo| search_query(&job.scope, &job.query, is_stale, Some(repo)))
            .transpose();
        if let Some(report) = report {
            let delivered = {
                let mut queue = shared.queue.lock().unwrap();
                if queue.stopped || is_stale() {
                    false
                } else {
                    queue.completed = Some(SearchCompletion {
                        request: job.id,
                        project: job.scope.project_id(),
                        report,
                    });
                    true
                }
            };
            if delivered {
                wake();
            }
        }
    }
}
