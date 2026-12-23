use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use super::{MAX_ROOTS, Project, ProjectError, ProjectId, ServerRoot, ServerRootId, safe_open};

const CATALOG_FILE: &str = "projects.json";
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
            });
            Ok(project.clone())
        })
    }

    fn load(&self) -> Result<Catalog, ProjectError> {
        let lock_path = self.storage.join("catalog.lock");
        let lock = match self.open_lock(false) {
            Ok(lock) => lock,
            Err(ProjectError::Io(io::ErrorKind::NotFound)) => {
                match fs::symlink_metadata(self.storage.join(CATALOG_FILE)) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        return Ok(Catalog::default());
                    }
                    Err(error) => return Err(error.into()),
                    Ok(_) => {}
                }
                // Первый процесс мог создать lock и каталог после нашей
                // первой попытки открытия. Повторяем без создания файлов.
                if !lock_path.exists() {
                    return Err(ProjectError::InvalidMetadata);
                }
                self.open_lock(false)?
            }
            Err(error) => return Err(error),
        };
        lock.lock_shared()?;
        self.load_locked()
    }

    fn load_locked(&self) -> Result<Catalog, ProjectError> {
        let storage = match fs::canonicalize(&self.storage) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Catalog::default()),
            Err(error) => return Err(error.into()),
        };
        let file = match safe_open::open_regular_file(&storage, Path::new(CATALOG_FILE)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Catalog::default()),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                return Err(ProjectError::InvalidMetadata);
            }
            Err(error) => return Err(error.into()),
        };
        if file.metadata()?.len() > MAX_METADATA_BYTES {
            return Err(ProjectError::MetadataTooLarge);
        }
        let mut bytes = Vec::new();
        file.take(MAX_METADATA_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_METADATA_BYTES {
            return Err(ProjectError::MetadataTooLarge);
        }
        let catalog: Catalog =
            serde_json::from_slice(&bytes).map_err(|_| ProjectError::InvalidMetadata)?;
        catalog.validate()?;
        Ok(catalog)
    }

    fn update<T>(
        &self,
        change: impl FnOnce(&mut Catalog) -> Result<T, ProjectError>,
    ) -> Result<T, ProjectError> {
        fs::create_dir_all(&self.storage)?;
        let lock = self.open_lock(true)?;
        // Сериализуем изменения между экземплярами приложения, чтобы они не
        // потеряли изменения друг друга. Освобождение файла снимет блокировку.
        lock.lock()?;
        let mut catalog = self.load_locked()?;
        let result = change(&mut catalog)?;
        self.save(&catalog)?;
        Ok(result)
    }

    fn open_lock(&self, create: bool) -> Result<File, ProjectError> {
        let path = self.storage.join("catalog.lock");
        match fs::symlink_metadata(&path) {
            Ok(metadata) if safe_open::is_indirect(&metadata) || !metadata.is_file() => {
                return Err(ProjectError::InvalidMetadata);
            }
            Ok(_) => {}
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let mut options = private_file_options();
        let lock = options.read(true).write(create).create(create).open(path)?;
        if !lock.metadata()?.is_file() {
            return Err(ProjectError::InvalidMetadata);
        }
        Ok(lock)
    }

    fn save(&self, catalog: &Catalog) -> Result<(), ProjectError> {
        catalog.validate()?;
        let bytes =
            serde_json::to_vec_pretty(catalog).map_err(|_| ProjectError::InvalidMetadata)?;
        if bytes.len() as u64 > MAX_METADATA_BYTES {
            return Err(ProjectError::MetadataTooLarge);
        }
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        let (temp, mut file) = loop {
            let temp = self.storage.join(format!(
                ".projects-{}-{}.tmp",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed),
            ));
            match private_file_options()
                .write(true)
                .create_new(true)
                .open(&temp)
            {
                Ok(file) => break (temp, file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        };
        let result = (|| {
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            // Сначала полностью записываем новый файл в том же каталоге.
            // Читатели получат либо старый, либо новый целый каталог.
            fs::rename(&temp, self.storage.join(CATALOG_FILE))
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        Ok(result?)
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

fn private_file_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    options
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
