use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
};

use crate::project_files::safe_open;

use super::{BUILD_CACHE_DIR, Project, ProjectError, ProjectFileId, ServerRootId};

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "import/unix.rs"]
pub(super) mod platform;
#[cfg(windows)]
#[path = "import/windows.rs"]
pub(super) mod platform;
#[cfg(test)]
mod tests;
#[cfg(test)]
#[path = "import/unix_tests.rs"]
mod unix_tests;

/// Решение пользователя для имён, обнаруженных на этапе проверки.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImportMode {
    NoReplace,
    Replace(ImportConflicts),
    Rename,
}

/// Снимок конфликтующих путей. Согласие на замену не распространяется на
/// новые или изменившиеся после проверки файлы.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportConflicts {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    directory: platform::Identity,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    entries: std::collections::HashMap<OsString, platform::Stamp>,
}

impl ImportConflicts {
    pub fn count(&self) -> usize {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        return self.entries.len();
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        return 0;
    }
}

impl Project {
    /// Проверяет источники и назначение без изменений файловой системы.
    pub fn import_conflicts(
        &self,
        root: ServerRootId,
        target: Option<&Path>,
        sources: &[PathBuf],
    ) -> Result<ImportConflicts, ProjectError> {
        let root = self.root(&root)?.path();
        let names = import_names(target, sources)?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        return platform::conflicts(root, target, sources, &names);
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = (root, names);
            Err(ProjectError::ImportUnsupported)
        }
    }

    /// Копирует обычные внешние файлы, возвращая логические пути результатов.
    pub fn import_files(
        &self,
        root: ServerRootId,
        target: Option<&Path>,
        sources: &[PathBuf],
        mode: ImportMode,
    ) -> Result<Vec<ProjectFileId>, ProjectError> {
        let root_path = self.root(&root)?.path();
        let names = import_names(target, sources)?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            let names = platform::copy_files(root_path, target, sources, &names, mode)?;
            let parent = target.unwrap_or_else(|| Path::new(""));
            Ok(names
                .into_iter()
                .map(|name| ProjectFileId::new(root, parent.join(name)))
                .collect())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = (root_path, names, mode);
            Err(ProjectError::ImportUnsupported)
        }
    }
}

fn import_names<'a>(
    target: Option<&Path>,
    sources: &'a [PathBuf],
) -> Result<Vec<&'a OsStr>, ProjectError> {
    #[cfg(windows)]
    if target.is_some_and(|path| {
        path.components()
            .any(|c| super::file_entry::cache_component(c.as_os_str()))
    }) {
        return Err(ProjectError::ImportTargetInvalid);
    }
    if target.is_some_and(|path| {
        !safe_open::valid_relative_path(path) || path.starts_with(BUILD_CACHE_DIR)
    }) {
        return Err(ProjectError::ImportTargetInvalid);
    }
    if sources.is_empty() {
        return Err(ProjectError::ImportSourceInvalid);
    }
    let mut names = Vec::with_capacity(sources.len());
    let mut paths = HashSet::new();
    for path in sources {
        let name = path
            .file_name()
            .filter(|name| path.is_absolute() && *name != BUILD_CACHE_DIR)
            .ok_or(ProjectError::ImportSourceInvalid)?;
        #[cfg(windows)]
        if super::file_entry::cache_component(name) {
            return Err(ProjectError::ImportSourceInvalid);
        }
        let stat = fs::symlink_metadata(path).map_err(|_| ProjectError::ImportSourceInvalid)?;
        if safe_open::is_indirect(&stat) || !stat.is_file() || !paths.insert(path) {
            return Err(ProjectError::ImportSourceInvalid);
        }
        names.push(name);
    }
    Ok(names)
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn numbered_name(original: &OsStr, number: u64) -> OsString {
    let path = Path::new(original);
    let mut name = path.file_stem().unwrap_or(original).to_owned();
    name.push(format!(" ({number})"));
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    name
}
