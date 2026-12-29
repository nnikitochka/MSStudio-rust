//! Снимок структуры явно выбранного проекта без чтения содержимого файлов.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

mod directory;
pub(crate) mod file_identity;
pub(crate) mod safe_open;
#[cfg(test)]
mod tests;

use crate::projects::is_build_cache_name;

use directory::{Directory, EntryKind};

pub(crate) fn check_registered_root(root: &Path) -> io::Result<()> {
    Directory::open_registered_root(root).map(drop)
}

/// Перечисляет только интересующие обычные файлы непосредственно в
/// зарегистрированном корне, без спуска в каталоги и без открытия файлов.
pub(crate) fn registered_root_files(
    root: &Path,
    max_entries: usize,
    max_matches: usize,
    matches: impl Fn(&Path) -> bool,
) -> io::Result<Vec<PathBuf>> {
    registered_directory_files(root, None, max_entries, max_matches, matches)
}

/// Также умеет проверить один явный каталог внутри корня. Отсутствие каталога
/// не ошибка; ссылка, недоступная папка или обычный файл вместо него — ошибка.
pub(crate) fn registered_directory_files(
    root: &Path,
    child: Option<&OsStr>,
    max_entries: usize,
    max_matches: usize,
    matches: impl Fn(&Path) -> bool,
) -> io::Result<Vec<PathBuf>> {
    registered_directory_files_cancellable(root, child, max_entries, max_matches, matches, &|| {
        false
    })
}

pub(crate) fn registered_directory_files_cancellable(
    root: &Path,
    child: Option<&OsStr>,
    max_entries: usize,
    max_matches: usize,
    matches: impl Fn(&Path) -> bool,
    cancelled: &impl Fn() -> bool,
) -> io::Result<Vec<PathBuf>> {
    check_cancelled(cancelled)?;
    let root_dir = Directory::open_registered_root(root)?;
    let mut directory = match child {
        None => root_dir,
        Some(name) => {
            let path = Path::new(name);
            if !safe_open::valid_relative_path(path)
                || path.components().count() != 1
                || is_build_cache_name(name)
            {
                return Err(io::Error::from(io::ErrorKind::InvalidInput));
            }
            match root_dir.open_child(name) {
                Ok(directory) => directory,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(error) => return Err(error),
            }
        }
    };
    let mut paths = Vec::new();
    let mut visited = 0;
    loop {
        check_cancelled(cancelled)?;
        let Some(entry) = directory.next_entry() else {
            break;
        };
        let entry = entry?;
        if child.is_none() && is_build_cache_name(&entry.name) {
            continue;
        }
        if visited == max_entries {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        visited += 1;
        let path = PathBuf::from(entry.name);
        if matches!(entry.kind, EntryKind::File) && matches(&path) {
            if paths.len() == max_matches {
                return Err(io::Error::from(io::ErrorKind::FileTooLarge));
            }
            paths.push(path);
        }
    }
    Ok(paths)
}

/// Только непосредственные подкаталоги явно заданного каталога. Нужен для
/// хеш-каталогов одной точной координаты Gradle, не для общего поиска.
pub(crate) fn registered_child_directories(root: &Path, limit: usize) -> io::Result<Vec<PathBuf>> {
    let mut directory = match Directory::open_registered_root(root) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut children = Vec::new();
    for visited in 0.. {
        let Some(entry) = directory.next_entry() else {
            break;
        };
        let entry = entry?;
        if visited == limit {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        if matches!(entry.kind, EntryKind::Directory) {
            children.push(PathBuf::from(entry.name));
        }
    }
    children.sort();
    Ok(children)
}

#[derive(Debug)]
pub struct ProjectTree {
    root: PathBuf,
    entries: Vec<ProjectNode>,
    issues: Vec<ScanIssue>,
    omitted_issues: usize,
}

impl ProjectTree {
    /// Читает структуру только указанной папки. При ошибке открытия корня
    /// возвращает ошибку, а ошибки обхода внутри проекта сохраняет в снимке.
    pub fn scan(root: impl AsRef<Path>) -> io::Result<Self> {
        Self::scan_with_limits(root.as_ref(), ScanLimits::DEFAULT)
    }

    fn scan_with_limits(root: &Path, limits: ScanLimits) -> io::Result<Self> {
        // Удаляем замыкающий слеш и «.», чтобы они не обошли запрет ссылок в корне.
        let root: PathBuf = std::path::absolute(root)?.components().collect();
        let directory = Directory::open_root(&root)?;
        Self::scan_directory(root, directory, limits, &|| false)
    }

    /// Зарегистрированный канонический путь не должен сменить назначение
    /// из-за ссылки в одном из каталогов-предков.
    pub(crate) fn scan_registered_root(
        root: &Path,
        cancelled: &impl Fn() -> bool,
    ) -> io::Result<Self> {
        check_cancelled(cancelled)?;
        let directory = Directory::open_registered_root(root)?;
        Self::scan_directory(
            root.to_path_buf(),
            directory,
            ScanLimits::DEFAULT,
            cancelled,
        )
    }

    fn scan_directory(
        root: PathBuf,
        directory: Directory,
        limits: ScanLimits,
        cancelled: &impl Fn() -> bool,
    ) -> io::Result<Self> {
        let mut scan = Scan::new(limits);
        let entries = scan.read_children(directory, Path::new(""), 0, cancelled)?;
        Ok(Self {
            root,
            entries,
            issues: scan.issues,
            omitted_issues: scan.omitted_issues,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn entries(&self) -> &[ProjectNode] {
        &self.entries
    }

    pub fn issues(&self) -> &[ScanIssue] {
        &self.issues
    }

    pub fn omitted_issues(&self) -> usize {
        self.omitted_issues
    }

    /// В live-снимке ошибка чтения подкаталога не доказывает исчезновение
    /// ранее виденных детей. Подставляем прежнюю ветку только в этом
    /// каталоге; доступные соседи остаются новым результатом сканера.
    /// При неизвестном месте ошибки/обрыве перечисления безопаснее
    /// сохранить весь прежний снимок, а не угадывать отсутствующие пути.
    pub fn preserve_unreadable(
        &mut self,
        mut previous: impl FnMut(&Path) -> Option<Vec<ProjectNode>>,
    ) -> bool {
        if self.omitted_issues != 0
            || self.issues.iter().any(|issue| {
                matches!(issue.kind, ScanIssueKind::Io(_))
                    && issue.relative_path.as_os_str().is_empty()
            })
        {
            return false;
        }
        let unreadable: std::collections::HashSet<_> = self
            .issues
            .iter()
            .filter_map(|issue| {
                matches!(issue.kind, ScanIssueKind::Io(_)).then_some(issue.relative_path.as_path())
            })
            .collect();
        fn preserve(
            entries: &mut [ProjectNode],
            unreadable: &std::collections::HashSet<&Path>,
            previous: &mut impl FnMut(&Path) -> Option<Vec<ProjectNode>>,
        ) {
            for entry in entries {
                if let NodeKind::Directory { children } = &mut entry.kind {
                    if unreadable.contains(entry.relative_path.as_path()) {
                        if let Some(old) = previous(&entry.relative_path) {
                            *children = old;
                        }
                    } else {
                        preserve(children, unreadable, previous);
                    }
                }
            }
        }
        if !unreadable.is_empty() {
            preserve(&mut self.entries, &unreadable, &mut previous);
        }
        true
    }

    pub fn is_partial(&self) -> bool {
        !self.issues.is_empty() || self.omitted_issues != 0
    }
}

#[derive(Debug)]
pub struct ProjectNode {
    relative_path: PathBuf,
    kind: NodeKind,
}

impl ProjectNode {
    /// Восстанавливаем узел из уже проверенного индексированного пути,
    /// не открывая файловую систему для недоступной части снимка.
    pub fn from_indexed(relative_path: PathBuf, kind: NodeKind) -> Self {
        debug_assert!(safe_open::valid_relative_path(&relative_path));
        Self {
            relative_path,
            kind,
        }
    }

    pub fn relative_path(&self) -> &Path {
        &self.relative_path
    }

    pub fn name(&self) -> &OsStr {
        self.relative_path
            .file_name()
            .expect("project entries have a file name")
    }

    pub fn kind(&self) -> &NodeKind {
        &self.kind
    }
}

#[derive(Debug)]
pub enum NodeKind {
    Directory { children: Vec<ProjectNode> },
    File(FileKind),
}

impl NodeKind {
    pub fn is_directory(&self) -> bool {
        matches!(self, Self::Directory { .. })
    }
}

/// Предполагаемый тип по расширению, а не результат проверки содержимого.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileKind {
    Properties,
    Yaml,
    Toml,
    Json,
    Json5,
    Xml,
    Ini,
    Conf,
    Hocon,
    Shell,
    Batch,
    Text,
    Other,
}

impl FileKind {
    pub fn from_path(path: &Path) -> Self {
        let Some(extension) = path.extension().and_then(OsStr::to_str) else {
            return Self::Other;
        };
        [
            ("properties", Self::Properties),
            ("yml", Self::Yaml),
            ("yaml", Self::Yaml),
            ("toml", Self::Toml),
            ("json", Self::Json),
            ("json5", Self::Json5),
            ("xml", Self::Xml),
            ("ini", Self::Ini),
            ("conf", Self::Hocon),
            ("hocon", Self::Hocon),
            ("sh", Self::Shell),
            ("bat", Self::Batch),
            ("cfg", Self::Conf),
            ("txt", Self::Text),
            ("md", Self::Text),
            ("log", Self::Text),
        ]
        .into_iter()
        .find_map(|(known, kind)| extension.eq_ignore_ascii_case(known).then_some(kind))
        .unwrap_or(Self::Other)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct ScanIssue {
    /// Пустой путь обозначает корневую папку проекта.
    pub relative_path: PathBuf,
    pub kind: ScanIssueKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScanIssueKind {
    Io(io::ErrorKind),
    DepthLimit,
    EntryLimit,
}

struct ScanLimits {
    entries: usize,
    depth: usize,
    issues: usize,
}

impl ScanLimits {
    const DEFAULT: Self = Self {
        entries: 20_000,
        depth: 48,
        issues: 128,
    };
}

struct Scan {
    limits: ScanLimits,
    visited: usize,
    stopped: bool,
    issues: Vec<ScanIssue>,
    omitted_issues: usize,
}

impl Scan {
    fn new(limits: ScanLimits) -> Self {
        Self {
            limits,
            visited: 0,
            stopped: false,
            issues: Vec::new(),
            omitted_issues: 0,
        }
    }

    fn read_children(
        &mut self,
        mut directory: Directory,
        parent: &Path,
        depth: usize,
        cancelled: &impl Fn() -> bool,
    ) -> io::Result<Vec<ProjectNode>> {
        let mut children = Vec::new();
        while !self.stopped {
            check_cancelled(cancelled)?;
            let Some(entry) = directory.next_entry() else {
                break;
            };
            if depth == 0
                && entry.as_ref().is_ok_and(|entry| {
                    matches!(entry.kind, EntryKind::Directory) && is_build_cache_name(&entry.name)
                })
            {
                continue;
            }
            if self.visited == self.limits.entries {
                self.report(parent, ScanIssueKind::EntryLimit);
                self.stopped = true;
                break;
            }
            self.visited += 1;
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    self.report(parent, ScanIssueKind::Io(error.kind()));
                    continue;
                }
            };

            let relative_path = parent.join(&entry.name);
            let kind = match entry.kind {
                EntryKind::File => NodeKind::File(FileKind::from_path(&relative_path)),
                EntryKind::Directory => {
                    let children = if depth < self.limits.depth {
                        match directory.open_child(&entry.name) {
                            Ok(child) => {
                                self.read_children(child, &relative_path, depth + 1, cancelled)?
                            }
                            Err(error) => {
                                self.report(&relative_path, ScanIssueKind::Io(error.kind()));
                                Vec::new()
                            }
                        }
                    } else {
                        self.report(&relative_path, ScanIssueKind::DepthLimit);
                        Vec::new()
                    };
                    NodeKind::Directory { children }
                }
                // Ссылки и специальные объекты не входят в дерево проекта.
                EntryKind::Ignored => continue,
            };
            children.push(ProjectNode {
                relative_path,
                kind,
            });
        }
        children.sort_unstable_by(|a, b| {
            b.kind
                .is_directory()
                .cmp(&a.kind.is_directory())
                .then_with(|| a.name().cmp(b.name()))
        });
        Ok(children)
    }

    fn report(&mut self, relative_path: &Path, kind: ScanIssueKind) {
        if self.issues.len() < self.limits.issues {
            self.issues.push(ScanIssue {
                relative_path: relative_path.into(),
                kind,
            });
        } else {
            self.omitted_issues += 1;
        }
    }
}

pub(crate) fn check_cancelled(cancelled: &impl Fn() -> bool) -> io::Result<()> {
    if cancelled() {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}
