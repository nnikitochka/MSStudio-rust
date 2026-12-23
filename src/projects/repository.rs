use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::local_metadata;

use super::{
    CoreDetection, MAX_ROOTS, Project, ProjectError, ProjectId, ServerRoot, ServerRootId,
    safe_open, server_core,
};

const CATALOG_FILE: &str = "projects.json";
const LOCK_FILE: &str = "catalog.lock";
const MAX_METADATA_BYTES: u64 = 1024 * 1024;
const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug)]
pub struct ProjectRepository {
    storage: PathBuf,
}

impl ProjectRepository {
    pub fn new(storage: PathBuf) -> Self {
        Self { storage }
    }

    pub fn default_local() -> Result<Self, ProjectError> {
        let absolute_env = |key| {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        #[cfg(target_os = "macos")]
        let local = absolute_env("HOME").map(|home| home.join("Library/Application Support"));
        #[cfg(windows)]
        let local = absolute_env("LOCALAPPDATA")
            .or_else(|| absolute_env("USERPROFILE").map(|home| home.join("AppData/Local")));
        #[cfg(not(any(windows, target_os = "macos")))]
        let local = absolute_env("XDG_DATA_HOME")
            .or_else(|| absolute_env("HOME").map(|home| home.join(".local/share")));
        let local = local.ok_or(ProjectError::StorageUnavailable)?;
        Ok(Self::new(local.join("msstudio").join("projects")))
    }

    pub fn storage_path(&self) -> &Path {
        &self.storage
    }

    pub fn list(&self) -> Result<Vec<Project>, ProjectError> {
        let mut projects = self.load()?.projects;
        projects.sort_by_cached_key(|project| (project.name.to_lowercase(), project.id));
        Ok(projects)
    }

    pub fn open(&self, id: &ProjectId) -> Result<Project, ProjectError> {
        self.load()?
            .projects
            .into_iter()
            .find(|project| project.id == *id)
            .ok_or(ProjectError::ProjectNotFound)
    }

    pub fn create(&self, name: &str) -> Result<Project, ProjectError> {
        let name = checked_name(name)?;
        self.update(|catalog| {
            if catalog
                .projects
                .iter()
                .any(|project| same_name(&project.name, name))
            {
                return Err(ProjectError::DuplicateProjectName);
            }
            let id = catalog
                .projects
                .iter()
                .map(|project| project.id.0)
                .max()
                .unwrap_or(0);
            let project = Project {
                id: ProjectId(next_id(id)?),
                name: name.into(),
                roots: Vec::new(),
            };
            catalog.projects.push(project.clone());
            Ok(project)
        })
    }

    pub fn add_root(
        &self,
        project_id: &ProjectId,
        name: &str,
        path: &Path,
    ) -> Result<Project, ProjectError> {
        let name = checked_name(name)?;
        let path = safe_open::resolve_root(path).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound
            | io::ErrorKind::NotADirectory
            | io::ErrorKind::InvalidInput => ProjectError::InvalidRoot,
            _ => error.into(),
        })?;
        let storage = resolve_storage_path(&self.storage)?;
        if path.starts_with(&storage) || storage.starts_with(&path) {
            return Err(ProjectError::RootOverlapsStorage);
        }
        self.update(|catalog| {
            let id = catalog
                .projects
                .iter()
                .flat_map(|project| &project.roots)
                .map(|root| root.id.0)
                .max()
                .unwrap_or(0);
            let project = catalog
                .projects
                .iter_mut()
                .find(|project| project.id == *project_id)
                .ok_or(ProjectError::ProjectNotFound)?;
            if project.roots.len() >= MAX_ROOTS {
                return Err(ProjectError::RootLimit);
            }
            if project.roots.iter().any(|root| same_name(&root.name, name)) {
                return Err(ProjectError::DuplicateRootName);
            }
            if project.roots.iter().any(|root| root.path == path) {
                return Err(ProjectError::DuplicateRootPath);
            }
            project.roots.push(ServerRoot {
                id: ServerRootId(next_id(id)?),
                name: name.into(),
                path,
                core: None,
            });
            Ok(project.clone())
        })
    }

    /// Передаётся снимок проекта из этой операции открытия. Тяжёлый JAR I/O
    /// не под блокировкой каталога; запись не может перетереть новый снимок
    /// другого экземпляра MS Studio или изменить привязку корня.
    pub fn refresh_server_cores(
        &self,
        mut project: Project,
        only: Option<ServerRootId>,
    ) -> Project {
        let mut previous = Vec::new();
        for root in &mut project.roots {
            if only.is_some_and(|id| id != root.id) {
                continue;
            }
            let detection = server_core::detect(&root.path);
            if root.core.as_ref() != Some(&detection) {
                previous.push((root.id, root.core.replace(detection)));
            }
        }
        // Невозможность записать необязательные метаданные не закрывает
        // файлы для чтения; рабочий снимок всё равно содержит свежий результат.
        if !previous.is_empty() {
            let _ = self.persist_server_cores(&project, &previous);
        }
        project
    }

    fn persist_server_cores(
        &self,
        scanned: &Project,
        previous: &[(ServerRootId, Option<CoreDetection>)],
    ) -> Result<(), ProjectError> {
        let _lock = local_metadata::write_lock(&self.storage, LOCK_FILE).map_err(metadata_error)?;
        let mut catalog = self.load_locked()?;
        let current = catalog
            .projects
            .iter_mut()
            .find(|entry| entry.id == scanned.id)
            .ok_or(ProjectError::ProjectNotFound)?;
        let mut changed = false;
        for (root_id, expected) in previous {
            let root = scanned.root(root_id)?;
            if let Some(target) = current.roots.iter_mut().find(|entry| entry.id == *root_id)
                && target.path == root.path
                && target.core == *expected
                && target.core != root.core
            {
                target.core = root.core.clone();
                changed = true;
            }
        }
        if changed {
            self.save(&catalog)?;
        }
        Ok(())
    }

    fn load(&self) -> Result<Catalog, ProjectError> {
        let Some(_lock) = local_metadata::read_lock(&self.storage, LOCK_FILE, CATALOG_FILE)
            .map_err(metadata_error)?
        else {
            return Ok(Catalog::default());
        };
        self.load_locked()
    }

    fn load_locked(&self) -> Result<Catalog, ProjectError> {
        let Some(bytes) =
            local_metadata::read_bytes(&self.storage, CATALOG_FILE, MAX_METADATA_BYTES)
                .map_err(metadata_error)?
        else {
            return Ok(Catalog::default());
        };
        let catalog: Catalog =
            serde_json::from_slice(&bytes).map_err(|_| ProjectError::InvalidMetadata)?;
        catalog.validate()?;
        Ok(catalog)
    }

    fn update<T>(
        &self,
        change: impl FnOnce(&mut Catalog) -> Result<T, ProjectError>,
    ) -> Result<T, ProjectError> {
        let _lock = local_metadata::write_lock(&self.storage, LOCK_FILE).map_err(metadata_error)?;
        let mut catalog = self.load_locked()?;
        let result = change(&mut catalog)?;
        self.save(&catalog)?;
        Ok(result)
    }

    fn save(&self, catalog: &Catalog) -> Result<(), ProjectError> {
        catalog.validate()?;
        let bytes = local_metadata::encode_json(catalog, MAX_METADATA_BYTES as usize)
            .map_err(metadata_error)?;
        local_metadata::atomic_write(&self.storage, CATALOG_FILE, &bytes).map_err(metadata_error)
    }
}

// Хранилище может ещё не существовать. Разрешаем его существующего
// предка без создания каталогов, чтобы отклонить пересечение с сервером.
fn resolve_storage_path(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let mut existing = path.as_path();
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(existing) {
            Ok(mut canonical) => {
                for component in missing.into_iter().rev() {
                    canonical.push(component);
                }
                return Ok(canonical);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let name = existing
                    .file_name()
                    .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
                missing.push(name);
                existing = existing
                    .parent()
                    .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
            }
            Err(error) => return Err(error),
        }
    }
}

fn metadata_error(error: io::Error) -> ProjectError {
    match error.kind() {
        io::ErrorKind::InvalidData => ProjectError::InvalidMetadata,
        io::ErrorKind::FileTooLarge => ProjectError::MetadataTooLarge,
        kind => ProjectError::Io(kind),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    version: u32,
    projects: Vec<Project>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            projects: Vec::new(),
        }
    }
}

impl Catalog {
    fn validate(&self) -> Result<(), ProjectError> {
        if self.version != FORMAT_VERSION {
            return Err(ProjectError::InvalidMetadata);
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        let mut root_ids = HashSet::new();
        for project in &self.projects {
            if project.id.0 == 0
                || !ids.insert(project.id)
                || checked_name(&project.name) != Ok(project.name.as_str())
                || !names.insert(project.name.to_lowercase())
                || project.roots.len() > MAX_ROOTS
            {
                return Err(ProjectError::InvalidMetadata);
            }
            let mut root_names = HashSet::new();
            let mut paths = HashSet::new();
            for root in &project.roots {
                if root.id.0 == 0
                    || !root_ids.insert(root.id)
                    || checked_name(&root.name) != Ok(root.name.as_str())
                    || !root_names.insert(root.name.to_lowercase())
                    || !root.path.is_absolute()
                    || root
                        .path
                        .components()
                        .any(|part| matches!(part, Component::ParentDir))
                    || root.core.as_ref().is_some_and(|core| !core.valid())
                    || !paths.insert(&root.path)
                {
                    return Err(ProjectError::InvalidMetadata);
                }
            }
        }
        Ok(())
    }
}

fn checked_name(name: &str) -> Result<&str, ProjectError> {
    let name = name.trim();
    if name.is_empty() || name.len() > 240 || name.chars().any(char::is_control) {
        return Err(ProjectError::InvalidName);
    }
    Ok(name)
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn next_id(id: u64) -> Result<u64, ProjectError> {
    id.checked_add(1).ok_or(ProjectError::IdExhausted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::tests::TestArea;

    #[test]
    fn stale_core_scan_cannot_overwrite_a_newer_result_or_rebound_path() {
        let area = TestArea::new();
        let repo = area.repo();
        let root = area.dir("game");
        let project = repo.create("test").unwrap();
        let initial = repo.add_root(&project.id(), "game", &root).unwrap();
        let root_id = initial.roots()[0].id();
        let latest = repo.refresh_server_cores(initial.clone(), None);
        assert_eq!(latest.roots()[0].core(), Some(&CoreDetection::Unknown));

        let mut stale = initial;
        stale.roots[0].core = Some(CoreDetection::Incomplete);
        repo.persist_server_cores(&stale, &[(root_id, None)])
            .unwrap();
        assert_eq!(repo.open(&latest.id()).unwrap(), latest);

        stale.roots[0].path = area.dir("other");
        repo.persist_server_cores(&stale, &[(root_id, Some(CoreDetection::Unknown))])
            .unwrap();
        assert_eq!(repo.open(&latest.id()).unwrap(), latest);
    }
}
